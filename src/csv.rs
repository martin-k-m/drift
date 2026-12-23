//! A CSV reader, because the alternative is a dependency tree for a hundred
//! lines of work.
//!
//! Covers RFC 4180 as it actually appears: quoted fields, doubled quotes inside
//! them, embedded commas and newlines, and both line endings. The field
//! delimiter is configurable, so TSV and other single-character separated files
//! read the same way; the quoting rules are unchanged, a delimiter inside a
//! quoted field is data. It does not do comments or encoding detection, those
//! are the features that turn a parser into a library, and this is not trying to
//! be one.

use std::iter::Peekable;

/// One parsed file: a header and the rows under it.
#[derive(Debug)]
pub struct Table {
    pub header: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

// The in-memory diff resolves columns from the header once, so the binary no
// longer calls these two. They stay as the way to read a `Table` by name.
#[allow(dead_code)]
impl Table {
    /// Index of a named column.
    pub fn column(&self, name: &str) -> Option<usize> {
        self.header.iter().position(|h| h == name)
    }

    /// A field, or "" when the row is short.
    ///
    /// Ragged rows are common in exported data and are not worth refusing to
    /// run over; a missing field reads as empty, which is what a diff should
    /// then report as a change.
    pub fn field<'a>(&self, row: &'a [String], idx: usize) -> &'a str {
        field(row, idx)
    }
}

/// The same rule for a row that is not inside a [`Table`].
pub fn field<S: AsRef<str>>(row: &[S], idx: usize) -> &str {
    row.get(idx).map(AsRef::as_ref).unwrap_or("")
}

/// Parse a whole CSV document with a comma delimiter. The tests reach for the
/// common case by this name; the binary always goes through [`parse_with`].
#[cfg(test)]
pub fn parse(input: &str) -> Result<Table, String> {
    parse_with(input, ',')
}

/// Parse a whole document, splitting fields on `delim`.
///
/// The delimiter is only special outside a quoted field; inside one it is data,
/// exactly as a comma is in stock CSV, so a tab or a semicolon can appear in a
/// quoted value without ending the field.
pub fn parse_with(input: &str, delim: char) -> Result<Table, String> {
    let mut records = Records::new(input.chars(), delim, usize::MAX);
    let header = records
        .next()
        .ok_or_else(|| "file is empty".to_string())??;
    Ok(Table {
        header,
        rows: records.collect::<Result<_, _>>()?,
    })
}

/// What one field costs in memory on top of its text, roughly.
const FIELD_COST: usize = 32;

/// The records of a document, read one at a time from a stream of characters.
///
/// Both modes of drift use this, so they cannot disagree about what a row is.
/// It holds one record at a time and never looks more than one character ahead.
pub struct Records<I: Iterator<Item = char>> {
    chars: Peekable<I>,
    delim: char,
    line: usize,
    /// The most one record may hold before it is refused.
    limit: usize,
}

impl<I: Iterator<Item = char>> Records<I> {
    pub fn new(chars: I, delim: char, limit: usize) -> Self {
        let mut chars = chars.peekable();
        // A leading UTF-8 BOM is common in exports (Excel writes one) and would
        // otherwise glue itself to the first column name, so `--key id` fails
        // with "no column id" over a file that plainly has one. Drop a single
        // leading BOM. This is not encoding detection: the bytes are still read
        // as UTF-8.
        if chars.peek() == Some(&'\u{feff}') {
            chars.next();
        }
        Records {
            chars,
            delim,
            line: 1,
            limit,
        }
    }
}

impl<I: Iterator<Item = char>> Iterator for Records<I> {
    type Item = Result<Vec<String>, String>;

    fn next(&mut self) -> Option<Self::Item> {
        let mut field = String::new();
        let mut record: Vec<String> = Vec::new();
        let mut held = 0usize;
        let mut in_quotes = false;
        // Whether the current record opened a quoted field. A line holding only
        // `""` is a record with one empty value; a line holding nothing is not a
        // record, and the two look the same once the quotes are gone.
        let mut quoted = false;

        while let Some(c) = self.chars.next() {
            if held + field.len() > self.limit {
                return Some(Err(format!(
                    "the row at line {} is larger than the memory limit allows \
                     (an unclosed quote does this); raise --max-memory",
                    self.line
                )));
            }
            if in_quotes {
                match c {
                    '"' => {
                        // A doubled quote inside a quoted field is one literal
                        // quote; a single one closes the field.
                        if self.chars.peek() == Some(&'"') {
                            self.chars.next();
                            field.push('"');
                        } else {
                            in_quotes = false;
                        }
                    }
                    '\n' => {
                        self.line += 1;
                        field.push('\n');
                    }
                    _ => field.push(c),
                }
                continue;
            }

            match c {
                '"' if field.is_empty() => {
                    in_quotes = true;
                    quoted = true;
                }
                c if c == self.delim => {
                    held += field.len() + FIELD_COST;
                    record.push(std::mem::take(&mut field));
                }
                '\r' | '\n' => {
                    // Swallow the \n of a \r\n pair so it is one line break.
                    if c == '\r' && self.chars.peek() == Some(&'\n') {
                        self.chars.next();
                    }
                    self.line += 1;
                    if ends_a_record(&record, &field, quoted) {
                        record.push(field);
                        return Some(Ok(record));
                    }
                }
                _ => field.push(c),
            }
        }

        if in_quotes {
            return Some(Err(format!(
                "unterminated quote starting before line {}",
                self.line
            )));
        }

        // A file not ending in a newline still has a final record.
        if ends_a_record(&record, &field, quoted) {
            record.push(field);
            return Some(Ok(record));
        }
        None
    }
}

/// Whether a line break closes a record. A blank line does not.
///
/// A blank line is noise wherever it falls, not a row with an empty key: left
/// in, one in the middle of a file showed up in the diff as an added or removed
/// row keyed by nothing.
fn ends_a_record(record: &[String], field: &str, quoted: bool) -> bool {
    !record.is_empty() || !field.is_empty() || quoted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_rows() {
        let t = parse("a,b\n1,2\n3,4\n").unwrap();
        assert_eq!(t.header, ["a", "b"]);
        assert_eq!(t.rows, [["1", "2"], ["3", "4"]]);
    }

    #[test]
    fn quoted_commas_and_newlines_stay_in_the_field() {
        let t = parse("a,b\n\"x,y\",\"line\nbreak\"\n").unwrap();
        assert_eq!(t.rows[0], ["x,y", "line\nbreak"]);
    }

    #[test]
    fn doubled_quote_is_one_quote() {
        let t = parse("a\n\"he said \"\"hi\"\"\"\n").unwrap();
        assert_eq!(t.rows[0][0], r#"he said "hi""#);
    }

    #[test]
    fn crlf_is_one_line_break() {
        let t = parse("a,b\r\n1,2\r\n").unwrap();
        assert_eq!(t.rows.len(), 1);
        assert_eq!(t.rows[0], ["1", "2"]);
    }

    #[test]
    fn no_trailing_newline_still_yields_the_last_row() {
        let t = parse("a,b\n1,2").unwrap();
        assert_eq!(t.rows, [["1", "2"]]);
    }

    #[test]
    fn ragged_rows_read_short_fields_as_empty() {
        let t = parse("a,b,c\n1,2\n").unwrap();
        assert_eq!(t.field(&t.rows[0], 2), "");
    }

    #[test]
    fn unterminated_quote_is_an_error_not_a_panic() {
        assert!(parse("a\n\"oops\n").unwrap_err().contains("unterminated"));
    }

    #[test]
    fn empty_input_is_an_error() {
        assert!(parse("").is_err());
    }

    #[test]
    fn a_leading_bom_is_dropped_so_the_first_column_is_named() {
        // Excel-style export: a UTF-8 BOM ahead of the header. Without dropping
        // it the first column reads as "\u{feff}id" and no key matches.
        let t = parse("\u{feff}id,v\n1,a\n").unwrap();
        assert_eq!(t.header, ["id", "v"]);
        assert_eq!(t.column("id"), Some(0));
    }

    #[test]
    fn only_one_leading_bom_is_dropped() {
        // A second BOM is data, not a marker, and stays on the field.
        let t = parse("\u{feff}\u{feff}id\n1\n").unwrap();
        assert_eq!(t.header, ["\u{feff}id"]);
    }

    #[test]
    fn a_bare_cr_is_a_line_break() {
        // Old-Mac line endings: a lone \r with no following \n still ends a row.
        let t = parse("a,b\r1,2\r").unwrap();
        assert_eq!(t.rows, [["1", "2"]]);
    }

    #[test]
    fn a_quoted_field_may_be_empty() {
        let t = parse("a,b\n\"\",x\n").unwrap();
        assert_eq!(t.rows[0], ["", "x"]);
    }

    #[test]
    fn a_quoted_field_may_hold_a_comma_only() {
        let t = parse("a\n\",\"\n").unwrap();
        assert_eq!(t.rows[0], [","]);
    }

    #[test]
    fn trailing_blank_lines_are_not_rows() {
        let t = parse("a\n1\n\n\n").unwrap();
        assert_eq!(t.rows, [["1"]]);
    }

    #[test]
    fn blank_lines_inside_the_file_are_not_rows() {
        let t = parse("\na,b\n1,2\n\n\r\n3,4\n").unwrap();
        assert_eq!(t.header, ["a", "b"]);
        assert_eq!(t.rows, [["1", "2"], ["3", "4"]]);
    }

    #[test]
    fn a_quoted_empty_value_is_still_a_row() {
        let t = parse("a\n\"\"\n1\n\"\"").unwrap();
        assert_eq!(t.rows, [[""], ["1"], [""]]);
    }

    #[test]
    fn a_header_only_file_has_no_rows() {
        let t = parse("a,b\n").unwrap();
        assert_eq!(t.header, ["a", "b"]);
        assert!(t.rows.is_empty());
    }

    #[test]
    fn a_tab_delimiter_splits_fields() {
        let t = parse_with("a\tb\n1\t2\n", '\t').unwrap();
        assert_eq!(t.header, ["a", "b"]);
        assert_eq!(t.rows, [["1", "2"]]);
    }

    #[test]
    fn a_tab_inside_a_quoted_field_stays_in_the_field() {
        // The quoting rules hold with any delimiter: a tab between quotes is
        // data, not a field boundary.
        let t = parse_with("a\tb\n\"x\ty\"\tz\n", '\t').unwrap();
        assert_eq!(t.rows[0], ["x\ty", "z"]);
    }

    #[test]
    fn a_semicolon_delimiter_splits_fields() {
        let t = parse_with("a;b\n1;2\n", ';').unwrap();
        assert_eq!(t.rows, [["1", "2"]]);
    }

    #[test]
    fn a_comma_is_data_under_a_non_comma_delimiter() {
        // Unquoted commas are ordinary bytes when the delimiter is a tab.
        let t = parse_with("a\tb\n1,2\t3\n", '\t').unwrap();
        assert_eq!(t.rows[0], ["1,2", "3"]);
    }
}
