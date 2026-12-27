//! Comparing two tables.
//!
//! The comparison is keyed, not positional. Diffing two exports line by line
//! reports every row after the first insertion as changed, which is true of the
//! text and useless about the data. Matching on a key column instead means a
//! row that moved is unchanged, and only a row whose fields differ is reported
//! as changed.

use crate::csv::Table;
use std::collections::{HashMap, HashSet};

#[derive(Debug)]
pub struct Report {
    pub added_columns: Vec<String>,
    pub removed_columns: Vec<String>,
    pub reordered: bool,
    pub added_rows: Vec<Key>,
    pub removed_rows: Vec<Key>,
    pub changed: Vec<Change>,
    pub duplicate_keys: Vec<Key>,
    pub unchanged: usize,
}

#[derive(Debug)]
pub struct Change {
    pub key: Key,
    /// Column, before, after.
    pub fields: Vec<(String, String, String)>,
}

impl Report {
    /// Whether anything at all differs. Drives the exit code, so a script can
    /// branch on "did this dataset move" without parsing the output.
    pub fn any(&self) -> bool {
        !self.added_columns.is_empty()
            || !self.removed_columns.is_empty()
            || self.reordered
            || !self.added_rows.is_empty()
            || !self.removed_rows.is_empty()
            || !self.changed.is_empty()
    }
}

/// A row's identity: one field per key column, in the order they were named.
///
/// Held as a vector rather than a joined string on purpose. Joining on a
/// separator makes ("a,b", "c") and ("a", "b,c") the same key, which would
/// silently pair two unrelated rows, and any separator can appear in data, so
/// there is no character that makes the problem go away. The vector is only
/// flattened for display, where a collision costs nothing.
type Key = Vec<String>;

/// Render a key for output. Single keys print bare, so the common case reads
/// exactly as it did before composite keys existed.
pub fn show_key(k: &[String]) -> String {
    k.join(" · ")
}

/// A key with each part in quotes, so that where one part ends and the next
/// begins cannot be mistaken. Backslashes and quotes inside a part are escaped.
pub fn quoted_key(k: &[String], style: Style) -> String {
    let parts: Vec<String> = k
        .iter()
        .map(|p| {
            let escaped = p.replace('\\', "\\\\").replace('"', "\\\"");
            // The backslashes are doubled already, and spaces show in quotes.
            let style = Style {
                double: false,
                ends: false,
                ..style
            };
            format!("\"{}\"", shown_name(&escaped, style))
        })
        .collect();
    show_key(&parts)
}

/// Index a table by its key columns, remembering keys that appear twice.
///
/// Duplicates are reported rather than silently resolved: with a repeated key
/// there is no single "before" row to compare against, and picking one quietly
/// would make the diff depend on file order.
///
/// The repeated keys are a set, not a list. Looking a key up in a list takes
/// longer the more keys it holds, so a file where most keys repeat took time
/// growing with the square of its size.
fn index<'a>(t: &'a Table, keys: &[usize]) -> (HashMap<Key, &'a Vec<String>>, HashSet<Key>) {
    let mut map = HashMap::new();
    let mut dupes = HashSet::new();
    for row in &t.rows {
        let k: Key = keys.iter().map(|&i| t.field(row, i).to_string()).collect();
        if map.insert(k.clone(), row).is_some() {
            dupes.insert(k);
        }
    }
    (map, dupes)
}

/// How two field values are judged equal.
pub enum Tolerance {
    /// Byte equality. "1.0" and "1.00" are different.
    Exact,
    /// Numeric where both sides are numbers, byte equality otherwise. Holds
    /// epsilon as it was written, so it is not rounded either.
    Absolute(String),
}

impl Tolerance {
    fn same(&self, a: &str, b: &str) -> bool {
        if a == b {
            return true;
        }
        match self {
            Tolerance::Exact => false,
            // Only when *both* sides are numbers. A column holding "1" and
            // "one" must not be quietly declared equal because one side
            // failed to parse. NaN and infinity are not numbers here.
            Tolerance::Absolute(eps) => match (
                Decimal::parse(a.trim()),
                Decimal::parse(b.trim()),
                Decimal::parse(eps),
            ) {
                (Some(x), Some(y), Some(eps)) => {
                    // |x - y| <= eps, asked once in each direction.
                    sign_of_sum([(1, &x), (-1, &y), (-1, &eps)]) <= 0
                        && sign_of_sum([(-1, &x), (1, &y), (-1, &eps)]) <= 0
                }
                _ => false,
            },
        }
    }
}

/// A finite decimal number, read from its text so no digit is lost. As f64,
/// two long values that differ can round to one number and read as unchanged.
pub struct Decimal<'a> {
    negative: bool,
    /// From the first digit that is not zero. May hold the decimal point.
    digits: &'a str,
    /// The power of ten of that first digit.
    top: i64,
}

impl<'a> Decimal<'a> {
    pub fn parse(s: &'a str) -> Option<Self> {
        let negative = s.starts_with('-');
        let s = s.strip_prefix(['-', '+']).unwrap_or(s);
        let (mantissa, exponent) = match s.split_once(['e', 'E']) {
            Some((m, e)) => (m, Some(e)),
            None => (s, None),
        };
        let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
        let all_digits = |p: &str| p.bytes().all(|c| c.is_ascii_digit());
        if whole.len() + fraction.len() == 0 || !all_digits(whole) || !all_digits(fraction) {
            return None;
        }
        if let Some(e) = exponent {
            let e = e.strip_prefix(['-', '+']).unwrap_or(e);
            if e.is_empty() || !all_digits(e) {
                return None;
            }
        }
        let digits = mantissa.trim_start_matches(['0', '.']);
        if digits.is_empty() {
            // Zero, whatever its exponent says.
            return Some(Decimal {
                negative,
                digits,
                top: 0,
            });
        }
        let exponent: i64 = exponent.map_or(Some(0), |e| e.parse().ok())?;
        // Far past any real value, and far enough from overflowing.
        if exponent.unsigned_abs() > 1_000_000_000_000_000 {
            return None;
        }
        let skipped = mantissa[..mantissa.len() - digits.len()]
            .bytes()
            .filter(|&c| c == b'0')
            .count();
        Some(Decimal {
            negative,
            digits,
            top: whole.len() as i64 - 1 - skipped as i64 + exponent,
        })
    }
}

/// The sign of three decimals added together, each taken as is or negated.
///
/// Adds them a place at a time from the top. What is left below a place is
/// less than one unit of it for each term, so a running total of three or more
/// settles the sign. Gaps are jumped over, so the work follows the number of
/// digits and not the size of an exponent.
fn sign_of_sum(terms: [(i32, &Decimal); 3]) -> i32 {
    let mut terms = terms.map(|(sign, d)| {
        let sign = if d.negative { -sign } else { sign };
        let digits = d.digits.bytes().filter(|&c| c != b'.').peekable();
        (sign, d.top, digits)
    });
    let mut total = 0;
    let mut place = 0;
    loop {
        if total == 0 {
            let next = terms
                .iter_mut()
                .filter_map(|(_, top, digits)| digits.peek().map(|_| *top))
                .max();
            match next {
                Some(p) => place = p,
                None => return 0,
            }
        }
        total *= 10;
        for (sign, top, digits) in &mut terms {
            if *top == place {
                if let Some(c) = digits.next() {
                    total += *sign * i32::from(c - b'0');
                    *top -= 1;
                }
            }
        }
        if !(-2..=2).contains(&total) {
            return total.signum();
        }
        place -= 1;
    }
}

/// A string with its control characters spelled out, for a terminal. A cell
/// printed raw could move the cursor, clear the screen or forge a line.
pub fn printable(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_control() {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    out
}

/// How a list of names or values is written so that no two of them look alike.
#[derive(Clone, Copy)]
pub struct Style {
    /// Double typed backslashes.
    double: bool,
    /// Spell out invisible characters.
    reveal: bool,
    /// Spell out spaces at either end.
    ends: bool,
}

/// Characters that take no room on the screen.
fn no_width(c: char) -> bool {
    matches!(
        c,
        '\u{ad}'
            | '\u{34f}'
            | '\u{61c}'
            | '\u{115f}'
            | '\u{1160}'
            | '\u{17b4}'
            | '\u{17b5}'
            | '\u{180b}'..='\u{180f}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{3164}'
            | '\u{fe00}'..='\u{fe0f}'
            | '\u{feff}'
            | '\u{ffa0}'
            | '\u{fff0}'..='\u{fffb}'
            | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}'
            | '\u{e0000}'..='\u{e0fff}'
    )
}

/// A space that is not the ordinary one, such as a non-breaking space.
fn odd_space(c: char) -> bool {
    c != ' ' && c.is_whitespace()
}

/// Printable text as a reader sees it. Every space looks the same, and one at
/// either end is hard to see at all.
fn seen(text: &str) -> String {
    let flat: String = text
        .chars()
        .filter(|&c| !no_width(c))
        .map(|c| if odd_space(c) { ' ' } else { c })
        .collect();
    flat.trim_matches(' ').to_string()
}

/// A column name, key or value as it goes to the terminal.
pub fn shown_name(s: &str, style: Style) -> String {
    let text = if style.double {
        printable(&s.replace('\\', "\\\\"))
    } else {
        printable(s)
    };
    if !style.reveal && !style.ends {
        return text;
    }
    // An ordinary space shows between other characters, not at either end.
    let leading = text.len() - text.trim_start_matches(' ').len();
    let trailing = text.trim_end_matches(' ').len();
    let mut out = String::with_capacity(text.len());
    for (i, c) in text.char_indices() {
        let end_space = style.ends && c == ' ' && (i < leading || i >= trailing);
        let invisible = style.reveal && (no_width(c) || odd_space(c));
        if invisible || end_space {
            out.extend(c.escape_unicode());
        } else {
            out.push(c);
        }
    }
    out
}

/// The style for a list: invisible characters are spelled out when two different
/// names would look the same, as "a" and "a" with a zero-width space do, and
/// spaces at either end when only those tell two apart, as in "a" and "a ". Typed
/// backslashes are doubled when two would still print the same, as a real line
/// break and a typed \n do.
pub fn style_for(names: impl Iterator<Item = String>) -> Style {
    let names: Vec<String> = names.collect();
    let reveal = collide(&names, |n| seen(&printable(n)));
    let ends = collide(&names, |n| n.trim_matches(' ').to_string());
    let plain = Style {
        double: false,
        reveal,
        ends,
    };
    let double = collide(&names, |n| shown_name(n, plain));
    Style {
        double,
        reveal,
        ends,
    }
}

/// Whether two different names come out as the same text.
fn collide(names: &[String], as_shown: impl Fn(&str) -> String) -> bool {
    let mut seen = HashMap::new();
    names.iter().any(|name| {
        seen.insert(as_shown(name), name)
            .is_some_and(|other| other != name)
    })
}

/// The position of the column an option names: the exact name, or else the only
/// name that equals it once the spaces around both are trimmed.
pub fn named(t: &Table, name: &str) -> Option<usize> {
    t.column(name).or_else(|| {
        let mut close = t
            .header
            .iter()
            .enumerate()
            .filter(|(_, h)| h.trim() == name.trim());
        let (i, first) = close.next()?;
        close.all(|(_, h)| h == first).then_some(i)
    })
}

/// Resolve key column names to indices in one table, naming the file in the
/// error so a typo says which side it could not be found on.
fn key_indices(t: &Table, keys: &[String], which: &str) -> Result<Vec<usize>, String> {
    keys.iter()
        .map(|k| {
            named(t, k).ok_or_else(|| {
                let style = style_for(t.header.iter().chain([k]).cloned());
                let names: Vec<String> = t.header.iter().map(|h| shown_name(h, style)).collect();
                format!(
                    "no column {k:?} in the {which} file; it has {}",
                    list(&names)
                )
            })
        })
        .collect()
}

/// Each column as its name and how many of that name came before it, so two
/// columns sharing a name are two columns and not the first one read twice.
fn columns(header: &[String]) -> Vec<(&str, usize)> {
    let mut seen: HashMap<&str, usize> = HashMap::new();
    header
        .iter()
        .map(|name| {
            let next = seen.entry(name).or_insert(0);
            *next += 1;
            (name.as_str(), *next - 1)
        })
        .collect()
}

pub fn compare(
    before: &Table,
    after: &Table,
    keys: &[String],
    ignore: &[String],
    tol: Tolerance,
) -> Result<Report, String> {
    if keys.is_empty() {
        return Err("at least one key column is needed".into());
    }
    let bk = key_indices(before, keys, "first")?;
    let ak = key_indices(after, keys, "second")?;

    let bcols = columns(&before.header);
    let acols = columns(&after.header);
    let bat: HashMap<(&str, usize), usize> = bcols.iter().copied().zip(0..).collect();
    let aat: HashMap<(&str, usize), usize> = acols.iter().copied().zip(0..).collect();

    let added_columns: Vec<String> = acols
        .iter()
        .filter(|c| !bat.contains_key(*c))
        .map(|c| c.0.to_string())
        .collect();
    let removed_columns: Vec<String> = bcols
        .iter()
        .filter(|c| !aat.contains_key(*c))
        .map(|c| c.0.to_string())
        .collect();

    // Only meaningful when the sets match; otherwise added/removed says it.
    let reordered =
        added_columns.is_empty() && removed_columns.is_empty() && before.header != after.header;

    let (bmap, mut dupes) = index(before, &bk);
    let (amap, adupes) = index(after, &ak);
    dupes.extend(adupes);

    // Compare only the columns both files have; a column that exists on one
    // side is a schema change, already reported, and would otherwise show up
    // again as a change on every single row.
    //
    // Ignored columns drop out here too. The usual reason is a timestamp that
    // moves on every export and drowns the fields anyone cares about, and the
    // point of dropping it at this step is that an ignored column cannot make
    // a row count as changed, it is not compared at all rather than compared
    // and forgiven.
    let ignored: HashSet<&String> = ignore
        .iter()
        .flat_map(|name| {
            [before, after]
                .into_iter()
                .filter_map(move |t| named(t, name).map(|i| &t.header[i]))
        })
        .collect();
    let shared: Vec<(&String, usize, usize)> = bcols
        .iter()
        .enumerate()
        .filter(|(i, _)| !ignored.contains(&before.header[*i]))
        .filter_map(|(i, c)| aat.get(c).map(|&j| (&before.header[i], i, j)))
        .collect();

    let mut added_rows = Vec::new();
    let mut removed_rows = Vec::new();
    let mut changed = Vec::new();
    let mut unchanged = 0usize;

    for (k, brow) in &bmap {
        match amap.get(k) {
            None => removed_rows.push(k.clone()),
            Some(arow) => {
                let mut fields = Vec::new();
                for &(col, i, j) in &shared {
                    let b = before.field(brow, i);
                    let a = after.field(arow, j);
                    if !tol.same(b, a) {
                        fields.push((col.clone(), b.to_string(), a.to_string()));
                    }
                }
                // A row longer than its header still carries data, which an
                // unquoted delimiter in a value produces. Compare what hangs
                // over, position by position.
                let bx = brow.get(before.header.len()..).unwrap_or(&[]);
                let ax = arow.get(after.header.len()..).unwrap_or(&[]);
                for i in 0..bx.len().max(ax.len()) {
                    let b = before.field(bx, i);
                    let a = after.field(ax, i);
                    if !tol.same(b, a) {
                        let name = format!("extra field {}", i + 1);
                        fields.push((name, b.to_string(), a.to_string()));
                    }
                }
                if fields.is_empty() {
                    unchanged += 1;
                } else {
                    changed.push(Change {
                        key: k.clone(),
                        fields,
                    });
                }
            }
        }
    }

    for k in amap.keys() {
        if !bmap.contains_key(k) {
            added_rows.push(k.clone());
        }
    }

    // HashMap and HashSet iteration order is deliberately unspecified, so sort
    // everything: a diff that prints its findings in a different order each run
    // cannot be compared between runs or committed to a fixture.
    added_rows.sort();
    removed_rows.sort();
    let mut duplicate_keys: Vec<Key> = dupes.into_iter().collect();
    duplicate_keys.sort();
    changed.sort_by(|a, b| a.key.cmp(&b.key));

    Ok(Report {
        added_columns,
        removed_columns,
        reordered,
        added_rows,
        removed_rows,
        changed,
        duplicate_keys,
        unchanged,
    })
}

fn list(cols: &[String]) -> String {
    if cols.is_empty() {
        "none".into()
    } else {
        cols.join(", ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::csv::parse;

    /// Keys as display strings, so an assertion reads as the output does
    /// rather than as a vector of vectors.
    fn shown(keys: &[Key]) -> Vec<String> {
        keys.iter().map(|k| show_key(k)).collect()
    }

    fn cmp(a: &str, b: &str) -> Report {
        compare(
            &parse(a).unwrap(),
            &parse(b).unwrap(),
            &["id".into()],
            &[],
            Tolerance::Exact,
        )
        .unwrap()
    }

    fn cmp_eps(a: &str, b: &str, eps: f64) -> Report {
        compare(
            &parse(a).unwrap(),
            &parse(b).unwrap(),
            &["id".into()],
            &[],
            Tolerance::Absolute(eps.to_string()),
        )
        .unwrap()
    }

    #[test]
    fn identical_files_report_nothing() {
        let r = cmp("id,v\n1,a\n", "id,v\n1,a\n");
        assert!(!r.any());
        assert_eq!(r.unchanged, 1);
    }

    #[test]
    fn a_moved_row_is_not_a_change() {
        // The whole reason for keying rather than diffing line by line.
        let r = cmp("id,v\n1,a\n2,b\n", "id,v\n2,b\n1,a\n");
        assert!(!r.any());
        assert_eq!(r.unchanged, 2);
    }

    #[test]
    fn changed_field_names_the_column_and_both_values() {
        let r = cmp("id,v\n1,a\n", "id,v\n1,z\n");
        assert_eq!(r.changed.len(), 1);
        assert_eq!(r.changed[0].fields[0], ("v".into(), "a".into(), "z".into()));
    }

    #[test]
    fn added_and_removed_rows() {
        let r = cmp("id,v\n1,a\n2,b\n", "id,v\n2,b\n3,c\n");
        assert_eq!(shown(&r.removed_rows), ["1"]);
        assert_eq!(shown(&r.added_rows), ["3"]);
    }

    #[test]
    fn schema_changes_are_separate_from_row_changes() {
        let r = cmp("id,v\n1,a\n", "id,v,extra\n1,a,x\n");
        assert_eq!(r.added_columns, ["extra"]);
        // The new column must not also be reported as a change on every row.
        assert!(r.changed.is_empty());
        assert_eq!(r.unchanged, 1);
    }

    #[test]
    fn removed_column_is_reported_once_not_per_row() {
        let r = cmp("id,v,gone\n1,a,x\n2,b,y\n", "id,v\n1,a\n2,b\n");
        assert_eq!(r.removed_columns, ["gone"]);
        assert!(r.changed.is_empty());
    }

    #[test]
    fn reordering_columns_is_flagged_but_is_not_a_row_change() {
        let r = cmp("id,a,b\n1,x,y\n", "id,b,a\n1,y,x\n");
        assert!(r.reordered);
        assert!(r.changed.is_empty());
    }

    #[test]
    fn duplicate_keys_are_reported() {
        let r = cmp("id,v\n1,a\n1,b\n", "id,v\n1,a\n");
        assert_eq!(shown(&r.duplicate_keys), ["1"]);
    }

    #[test]
    fn missing_key_column_names_what_is_there() {
        let e = compare(
            &parse("a\n1\n").unwrap(),
            &parse("a\n1\n").unwrap(),
            &["id".into()],
            &[],
            Tolerance::Exact,
        )
        .unwrap_err();
        assert!(e.contains("\"id\""), "{e}");
        assert!(e.contains("it has a"), "{e}");
    }

    #[test]
    fn tolerance_absorbs_float_noise() {
        // The case this exists for: a pipeline re-run that changes the last
        // digit of every float and nothing else.
        let r = cmp_eps(
            "id,v
1,0.1000001
",
            "id,v
1,0.1000002
",
            1e-6,
        );
        assert!(!r.any());
        assert_eq!(r.unchanged, 1);
    }

    #[test]
    fn tolerance_still_reports_a_real_move() {
        let r = cmp_eps(
            "id,v
1,10.0
",
            "id,v
1,10.5
",
            1e-6,
        );
        assert_eq!(r.changed.len(), 1);
    }

    #[test]
    fn tolerance_does_not_apply_to_text() {
        // "one" does not parse, so this must stay a change rather than being
        // waved through because the comparison could not be made.
        let r = cmp_eps(
            "id,v
1,one
",
            "id,v
1,two
",
            1000.0,
        );
        assert_eq!(r.changed.len(), 1);
    }

    #[test]
    fn tolerance_treats_equal_text_as_equal() {
        let r = cmp_eps(
            "id,v
1,abc
",
            "id,v
1,abc
",
            1e-9,
        );
        assert!(!r.any());
    }

    #[test]
    fn nan_is_never_unchanged() {
        let r = cmp_eps(
            "id,v
1,NaN
",
            "id,v
1,NaN
",
            1e9,
        );
        // Byte-equal, so it is unchanged, the guard is that tolerance does not
        // *additionally* declare two different NaN spellings equal.
        assert!(!r.any());
        let r2 = cmp_eps(
            "id,v
1,NaN
",
            "id,v
1,nan
",
            1e9,
        );
        assert_eq!(r2.changed.len(), 1);
    }

    #[test]
    fn exact_mode_sees_formatting_changes() {
        let r = cmp(
            "id,v
1,1.0
",
            "id,v
1,1.00
",
        );
        assert_eq!(r.changed.len(), 1);
        // And tolerance is what makes them the same number.
        assert!(!cmp_eps(
            "id,v
1,1.0
",
            "id,v
1,1.00
",
            0.0
        )
        .any());
    }

    #[test]
    fn output_order_is_stable() {
        let r = cmp("id,v\n3,a\n1,a\n2,a\n", "id,v\n\n");
        assert_eq!(shown(&r.removed_rows), ["1", "2", "3"]);
    }

    fn cmp_keys(a: &str, b: &str, keys: &[&str], ignore: &[&str]) -> Report {
        compare(
            &parse(a).unwrap(),
            &parse(b).unwrap(),
            &keys.iter().map(|k| k.to_string()).collect::<Vec<_>>(),
            &ignore.iter().map(|k| k.to_string()).collect::<Vec<_>>(),
            Tolerance::Exact,
        )
        .unwrap()
    }

    #[test]
    fn composite_key_identifies_a_row_by_both_columns() {
        // Neither column alone is unique; together they are.
        let before = "region,id,v
us,1,a
eu,1,b
";
        let after = "region,id,v
us,1,a
eu,1,CHANGED
";
        let r = cmp_keys(before, after, &["region", "id"], &[]);
        assert_eq!(r.unchanged, 1);
        assert_eq!(
            shown(&r.changed.iter().map(|c| c.key.clone()).collect::<Vec<_>>()),
            ["eu · 1"]
        );
    }

    #[test]
    fn a_single_column_key_is_not_reported_as_a_duplicate_when_composite() {
        // Keyed on id alone these two rows collide; keyed on both they do not.
        let f = "region,id,v
us,1,a
eu,1,b
";
        assert!(cmp_keys(f, f, &["id"], &[]).duplicate_keys.len() == 1);
        assert!(cmp_keys(f, f, &["region", "id"], &[])
            .duplicate_keys
            .is_empty());
    }

    #[test]
    fn key_parts_are_not_joined_into_an_ambiguous_string() {
        // ("a,b", "c") and ("a", "b,c") would be the same key under any
        // separator-joining scheme, which would pair two unrelated rows.
        let before = "x,y,v
\"a,b\",c,1
a,\"b,c\",2
";
        let after = before;
        let r = cmp_keys(before, after, &["x", "y"], &[]);
        assert!(r.duplicate_keys.is_empty(), "{:?}", r.duplicate_keys);
        assert_eq!(r.unchanged, 2);
    }

    #[test]
    fn an_ignored_column_cannot_make_a_row_changed() {
        let before = "id,v,updated
1,a,09:00
";
        let after = "id,v,updated
1,a,17:00
";
        assert_eq!(cmp_keys(before, after, &["id"], &[]).changed.len(), 1);

        let r = cmp_keys(before, after, &["id"], &["updated"]);
        assert!(r.changed.is_empty());
        assert_eq!(r.unchanged, 1);
    }

    #[test]
    fn ignoring_a_column_does_not_hide_a_real_change_elsewhere() {
        let before = "id,v,updated
1,a,09:00
";
        let after = "id,v,updated
1,CHANGED,17:00
";
        let r = cmp_keys(before, after, &["id"], &["updated"]);
        assert_eq!(r.changed.len(), 1);
        // Only the column that actually moved, not the ignored one.
        assert_eq!(r.changed[0].fields.len(), 1);
        assert_eq!(r.changed[0].fields[0].0, "v");
    }

    #[test]
    fn ignoring_a_column_that_does_not_exist_is_harmless() {
        let f = "id,v
1,a
";
        assert_eq!(cmp_keys(f, f, &["id"], &["nosuch"]).unchanged, 1);
    }

    #[test]
    fn a_missing_key_column_says_which_file() {
        let e = compare(
            &parse(
                "id,v
1,a
",
            )
            .unwrap(),
            &parse(
                "v
a
",
            )
            .unwrap(),
            &["id".into()],
            &[],
            Tolerance::Exact,
        )
        .unwrap_err();
        assert!(e.contains("second"), "{e}");
    }

    #[test]
    fn no_key_columns_is_an_error() {
        let t = parse(
            "id
1
",
        )
        .unwrap();
        assert!(compare(&t, &t, &[], &[], Tolerance::Exact).is_err());
    }

    #[test]
    fn a_column_added_and_another_removed_are_both_reported() {
        let r = cmp("id,gone\n1,x\n", "id,fresh\n1,y\n");
        assert_eq!(r.removed_columns, ["gone"]);
        assert_eq!(r.added_columns, ["fresh"]);
        // Neither of the one-sided columns is in the field comparison, so the
        // row is unchanged on its shared columns (there are none besides id).
        assert!(r.changed.is_empty());
        assert_eq!(r.unchanged, 1);
    }

    #[test]
    fn reordering_is_not_flagged_when_a_column_is_also_added() {
        // added/removed already say the sets differ; reordered is only for the
        // case where the sets match but the order does not.
        let r = cmp("id,a,b\n1,x,y\n", "id,b,a,c\n1,y,x,z\n");
        assert_eq!(r.added_columns, ["c"]);
        assert!(!r.reordered);
    }

    #[test]
    fn a_duplicate_on_only_one_side_is_still_reported() {
        let r = cmp("id,v\n1,a\n1,a\n", "id,v\n1,a\n");
        assert_eq!(shown(&r.duplicate_keys), ["1"]);
    }

    #[test]
    fn identical_data_with_duplicate_keys_is_not_a_difference_but_keeps_the_warning() {
        // Regression: the human printer used to return early on `!any()` and
        // swallow this warning. The report itself must carry both facts.
        let r = cmp("id,v\n1,a\n1,a\n", "id,v\n1,a\n1,a\n");
        assert!(!r.any());
        assert_eq!(shown(&r.duplicate_keys), ["1"]);
    }

    #[test]
    fn a_missing_key_field_reads_as_empty_and_pairs_by_that_empty_key() {
        // The second row is short and has no "v", so its key is "". A row keyed
        // on "" on each side pairs like any other. id is ignored so its values
        // do not enter the comparison.
        let r = cmp_keys("id,v\na,x\nb\n", "id,v\na,x\nc\n", &["v"], &["id"]);
        assert_eq!(r.unchanged, 2);
        assert!(r.duplicate_keys.is_empty());
    }

    #[test]
    fn epsilon_treats_integer_and_decimal_spellings_of_one_value_as_equal() {
        let r = cmp_eps("id,v\n1,10\n", "id,v\n1,10.0\n", 0.0);
        assert!(!r.any());
    }

    #[test]
    fn epsilon_ignores_surrounding_whitespace_in_numbers() {
        let r = cmp_eps("id,v\n1,1.0\n", "id,v\n1, 1.0 \n", 1e-9);
        assert!(!r.any());
    }

    #[test]
    fn only_the_fields_that_moved_are_listed_for_a_changed_row() {
        let r = cmp("id,a,b,c\n1,x,y,z\n", "id,a,b,c\n1,x,Y,Z\n");
        assert_eq!(r.changed.len(), 1);
        let cols: Vec<&str> = r.changed[0].fields.iter().map(|f| f.0.as_str()).collect();
        assert_eq!(cols, ["b", "c"]);
    }

    #[test]
    fn changed_rows_are_sorted_by_key() {
        let r = cmp("id,v\n3,a\n1,a\n2,a\n", "id,v\n3,z\n1,z\n2,z\n");
        let keys: Vec<String> = r.changed.iter().map(|c| show_key(&c.key)).collect();
        assert_eq!(keys, ["1", "2", "3"]);
    }

    #[test]
    fn a_change_under_a_repeated_column_name_is_not_lost() {
        let r = cmp("id,v,v\n1,a,b\n", "id,v,v\n1,a,CHANGED\n");
        assert_eq!(r.changed.len(), 1);
        assert_eq!(
            r.changed[0].fields[0],
            ("v".into(), "b".into(), "CHANGED".into())
        );
    }

    #[test]
    fn dropping_one_of_two_same_named_columns_is_a_removed_column() {
        let r = cmp("id,v,v\n1,a,b\n", "id,v\n1,a\n");
        assert_eq!(r.removed_columns, ["v"]);
        assert!(!r.reordered);
    }

    #[test]
    fn a_value_past_the_header_is_still_compared() {
        // An unquoted comma in a value makes exactly this.
        let r = cmp("id,v\n1,hello, world\n", "id,v\n1,hello, there\n");
        assert_eq!(r.changed.len(), 1);
        assert_eq!(r.changed[0].fields[0].0, "extra field 1");
    }

    #[test]
    fn a_trailing_empty_extra_field_is_not_a_change() {
        assert!(!cmp("id,v\n1,a,\n", "id,v\n1,a\n").any());
    }

    #[test]
    fn epsilon_does_not_merge_neighbouring_large_integers() {
        // Both of these round to the same f64.
        let r = cmp_eps(
            "id,n\n1,9007199254740993\n",
            "id,n\n1,9007199254740992\n",
            0.0,
        );
        assert_eq!(r.changed.len(), 1);
    }
}
