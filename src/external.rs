//! Comparing two files that do not fit in memory, for `--max-memory`.
//!
//! An external merge sort. Each file is read one row at a time. Rows are
//! gathered until the memory limit is reached, sorted by key, and written to
//! disk as a "run". The runs are merged until few enough are left to read at
//! once. Then both files come back in key order, and one pass over the two
//! side by side finds what was removed, added and changed.
//!
//! The report is as large as the difference, so its lists go to disk too.
//!
//! The rules for what counts as a difference are not repeated here: rows come
//! from [`Records`] and are compared by the functions in [`crate::diff`], the
//! same ones the in-memory mode uses.

use crate::csv::Records;
use crate::diff::{self, Change, Key, List, Report, Schema, Tolerance};
use std::cmp::Ordering;
use std::collections::BinaryHeap;
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub struct Options {
    /// About how much memory to use, in bytes.
    pub max_memory: usize,
    /// Where the temporary files go.
    pub temp_dir: PathBuf,
    /// How many items of each list the caller will read back. The rest are
    /// counted and not stored.
    pub keep: usize,
}

/// The most runs merged at once. Each one costs a read buffer.
const MOST_RUNS: usize = 128;

pub fn compare(
    before: &str,
    after: &str,
    delimiter: char,
    keys: &[String],
    ignore: &[String],
    tol: Tolerance,
    options: &Options,
) -> Result<Report<Spool<Key>, Spool<Change>>, String> {
    let budget = options.max_memory;
    let mut temp = Temp {
        dir: options.temp_dir.clone(),
        made: 0,
    };
    // One row has to be in memory whole, so there is a largest row. A quote
    // that never closes would otherwise read the whole file into one field.
    let largest_row = (budget / 16).clamp(64 << 10, 1 << 30);
    let buffer = (budget / 1024).clamp(512, 64 << 10);

    let mut sorter = Sorter::new(budget / 4 * 3)?;
    let sort = |path: &str, which: &str, sorter: &mut Sorter, temp: &mut Temp| {
        let input = Input {
            path,
            which,
            delimiter,
            largest_row,
            buffer,
        };
        sort_file(&input, keys, sorter, temp)
    };
    let first = sort(before, "first", &mut sorter, &mut temp)?;
    let second = sort(after, "second", &mut sorter, &mut temp)?;
    let longest = sorter.longest;
    drop(sorter);

    // Key errors wait until both files have been read, so that a file that
    // cannot be parsed is reported first, as in memory.
    let (first_runs, second_runs) = (first.runs?, second.runs?);
    let schema = diff::schema(&first.header, &second.header, ignore);

    // A quarter of the budget for each file's read buffers and current rows.
    let at_once = (budget / 4 / (buffer + longest)).clamp(2, MOST_RUNS);
    let temp_error = temp.describe();
    let first_runs = reduce(first_runs, at_once, buffer, &mut temp)?;
    let second_runs = reduce(second_runs, at_once, buffer, &mut temp)?;

    let mut report = Report {
        added_columns: Vec::new(),
        removed_columns: Vec::new(),
        reordered: false,
        added_rows: Spool::new(temp.file()?, options.keep),
        removed_rows: Spool::new(temp.file()?, options.keep),
        changed: Spool::new(temp.file()?, options.keep),
        duplicate_keys: Spool::new(temp.file()?, options.keep),
        unchanged: 0,
    };
    join(&first_runs, &second_runs, buffer, &schema, tol, &mut report)
        .map_err(|e| temp_error(&e))?;
    report.added_columns = schema.added_columns;
    report.removed_columns = schema.removed_columns;
    report.reordered = schema.reordered;
    Ok(report)
}

/// Walk both files in key order and sort every key into one list.
fn join(
    first: &Runs,
    second: &Runs,
    buffer: usize,
    schema: &Schema,
    tol: Tolerance,
    report: &mut Report<Spool<Key>, Spool<Change>>,
) -> io::Result<()> {
    let mut before = Keys::new(Merge::new(&first.file, &first.segments(), buffer)?)?;
    let mut after = Keys::new(Merge::new(&second.file, &second.segments(), buffer)?)?;
    let (mut b, mut a) = (Vec::new(), Vec::new());
    // `Some(true)` means the key appeared more than once in that file.
    let mut b_key = before.next(&mut b)?;
    let mut a_key = after.next(&mut a)?;

    loop {
        let order = match (b_key, a_key) {
            (Some(_), Some(_)) => key_bytes(&b).cmp(key_bytes(&a)),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => break,
        };
        let in_before = order != Ordering::Greater;
        let in_after = order != Ordering::Less;
        let key = key_bytes(if in_before { &b } else { &a });

        if (in_before && b_key == Some(true)) || (in_after && a_key == Some(true)) {
            report.duplicate_keys.push(&decode_key(key))?;
        }
        match order {
            Ordering::Less => report.removed_rows.push(&decode_key(key))?,
            Ordering::Greater => report.added_rows.push(&decode_key(key))?,
            Ordering::Equal => {
                let fields = diff::changed_fields(&schema.shared, &fields(&b), &fields(&a), tol);
                if fields.is_empty() {
                    report.unchanged += 1;
                } else {
                    report.changed.push(&Change {
                        key: decode_key(key),
                        fields,
                    })?;
                }
            }
        }

        if in_before {
            b_key = before.next(&mut b)?;
        }
        if in_after {
            a_key = after.next(&mut a)?;
        }
    }

    report.added_rows.finish()?;
    report.removed_rows.finish()?;
    report.changed.finish()?;
    report.duplicate_keys.finish()
}

// ---- Reading the input ----

struct Input<'a> {
    path: &'a str,
    which: &'a str,
    delimiter: char,
    largest_row: usize,
    buffer: usize,
}

struct Sorted {
    header: Vec<String>,
    /// The sorted runs, or why this file could not be sorted.
    runs: Result<Runs, String>,
}

fn sort_file(
    input: &Input,
    keys: &[String],
    sorter: &mut Sorter,
    temp: &mut Temp,
) -> Result<Sorted, String> {
    let path = input.path;
    let file = File::open(path).map_err(|e| format!("{path}: {e}"))?;
    let mut chars = FileChars::new(file);
    let records = Records::new(&mut chars, input.delimiter, input.largest_row);
    let sorted = sort_records(input, records, keys, sorter, temp);
    // A read error looks like the end of the file to the parser, so whatever it
    // made of the file does not count.
    match chars.error {
        Some(e) => Err(format!("{path}: {e}")),
        None => sorted,
    }
}

fn sort_records(
    input: &Input,
    mut records: impl Iterator<Item = Result<Vec<String>, String>>,
    keys: &[String],
    sorter: &mut Sorter,
    temp: &mut Temp,
) -> Result<Sorted, String> {
    let path = input.path;
    let header = records
        .next()
        .unwrap_or_else(|| Err("file is empty".to_string()))
        .map_err(|e| format!("{path}: {e}"))?;
    let columns = diff::key_indices(&header, keys, input.which);
    let temp_error = temp.describe();
    let mut out = RunWriter::new(temp.file()?, input.buffer);

    for record in records {
        let record = record.map_err(|e| format!("{path}: {e}"))?;
        // Without the key columns nothing can be sorted, but the rest of the
        // file is still read, to find anything else wrong with it.
        if let Ok(columns) = &columns {
            sorter
                .push(&record, columns, &mut out)
                .map_err(|e| temp_error(&e))?;
        }
    }
    sorter.spill(&mut out).map_err(|e| temp_error(&e))?;
    let runs = match columns {
        Ok(_) => Ok(out.finish().map_err(|e| temp_error(&e))?),
        Err(e) => Err(e),
    };
    Ok(Sorted { header, runs })
}

/// The characters of a file, read a block at a time and checked to be UTF-8.
struct FileChars {
    file: File,
    bytes: Box<[u8]>,
    /// Bytes at the front of `bytes` that start a character not yet complete.
    partial: usize,
    text: String,
    at: usize,
    error: Option<io::Error>,
}

impl FileChars {
    fn new(file: File) -> Self {
        FileChars {
            file,
            bytes: vec![0; 64 << 10].into_boxed_slice(),
            partial: 0,
            text: String::new(),
            at: 0,
            error: None,
        }
    }

    /// Read the next block. False at the end of the file, or on an error.
    fn refill(&mut self) -> io::Result<bool> {
        // The same words std uses, so both modes print the same message.
        let not_utf8 = || {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "stream did not contain valid UTF-8",
            )
        };
        self.text.clear();
        self.at = 0;
        while self.text.is_empty() {
            let read = match self.file.read(&mut self.bytes[self.partial..]) {
                Ok(0) if self.partial > 0 => return Err(not_utf8()),
                Ok(0) => return Ok(false),
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            let filled = self.partial + read;
            let whole = match std::str::from_utf8(&self.bytes[..filled]) {
                Ok(_) => filled,
                // A character cut in half by the end of the block is not an
                // error: its first bytes wait for the next block.
                Err(e) if e.error_len().is_none() => e.valid_up_to(),
                Err(_) => return Err(not_utf8()),
            };
            self.text
                .push_str(std::str::from_utf8(&self.bytes[..whole]).map_err(|_| not_utf8())?);
            self.bytes.copy_within(whole..filled, 0);
            self.partial = filled - whole;
        }
        Ok(true)
    }
}

impl Iterator for FileChars {
    type Item = char;

    fn next(&mut self) -> Option<char> {
        loop {
            if let Some(c) = self.text[self.at..].chars().next() {
                self.at += c.len_utf8();
                return Some(c);
            }
            if self.error.is_some() {
                return None;
            }
            match self.refill() {
                Ok(true) => {}
                Ok(false) => return None,
                Err(e) => self.error = Some(e),
            }
        }
    }
}

// ---- How a row is stored ----
//
// The key length (4 bytes), the key, then every field as its length (4 bytes)
// and its bytes. Where rows are written back to back, each has its own total
// length in front.

/// Write key parts so that comparing the bytes orders keys the same way as
/// comparing the lists of strings. A zero byte inside a part is written as
/// `0 255`, and every part ends with `0 1`, which sorts before anything that
/// could continue the part.
fn encode_key<'a>(parts: impl Iterator<Item = &'a str>, out: &mut Vec<u8>) {
    for part in parts {
        for &byte in part.as_bytes() {
            out.push(byte);
            if byte == 0 {
                out.push(255);
            }
        }
        out.extend_from_slice(&[0, 1]);
    }
}

fn decode_key(bytes: &[u8]) -> Key {
    let mut key = Vec::new();
    let mut part = Vec::new();
    let mut bytes = bytes.iter().copied();
    while let Some(byte) = bytes.next() {
        if byte != 0 {
            part.push(byte);
        } else if bytes.next() == Some(255) {
            part.push(0);
        } else {
            let text = String::from_utf8(std::mem::take(&mut part));
            key.push(text.expect("a key part was written from a string"));
        }
    }
    key
}

fn encode_row(record: &[String], key_columns: &[usize], out: &mut Vec<u8>) {
    out.clear();
    out.extend_from_slice(&[0; 4]);
    let parts = key_columns.iter().map(|&i| crate::csv::field(record, i));
    encode_key(parts, out);
    let key_length = (out.len() - 4) as u32;
    out[..4].copy_from_slice(&key_length.to_le_bytes());
    for field in record {
        out.extend_from_slice(&(field.len() as u32).to_le_bytes());
        out.extend_from_slice(field.as_bytes());
    }
}

/// Read a 4 byte length and give back that many bytes and what follows them.
fn split(bytes: &[u8]) -> (&[u8], &[u8]) {
    let (length, rest) = bytes.split_at(4);
    let length = u32::from_le_bytes([length[0], length[1], length[2], length[3]]);
    rest.split_at(length as usize)
}

fn key_bytes(row: &[u8]) -> &[u8] {
    split(row).0
}

fn fields(row: &[u8]) -> Vec<&str> {
    let mut rest = split(row).1;
    let mut fields = Vec::new();
    while !rest.is_empty() {
        let (field, after) = split(rest);
        fields.push(std::str::from_utf8(field).expect("a field was written from a string"));
        rest = after;
    }
    fields
}

// ---- Sorting ----

/// Rows waiting to be sorted and written out as one run.
struct Sorter {
    /// Stored rows, back to back, each with its total length in front.
    rows: Vec<u8>,
    /// Where each row begins. Sorting moves these, not the rows.
    starts: Vec<usize>,
    row: Vec<u8>,
    capacity: usize,
    /// The longest stored row seen, for sizing the merge.
    longest: usize,
}

impl Sorter {
    fn new(capacity: usize) -> Result<Self, String> {
        let mut rows = Vec::new();
        rows.try_reserve_exact(capacity)
            .map_err(|_| "--max-memory is more than this machine can give".to_string())?;
        Ok(Sorter {
            rows,
            starts: Vec::new(),
            row: Vec::new(),
            capacity,
            longest: 0,
        })
    }

    fn push(
        &mut self,
        record: &[String],
        key_columns: &[usize],
        out: &mut RunWriter,
    ) -> io::Result<()> {
        encode_row(record, key_columns, &mut self.row);
        self.longest = self.longest.max(self.row.len());
        // 16 bytes a row covers `starts`, including its spare room.
        let needed = self.rows.len() + self.row.len() + 4 + (self.starts.len() + 1) * 16;
        if needed > self.capacity && !self.starts.is_empty() {
            self.spill(out)?;
        }
        self.starts.push(self.rows.len());
        self.rows
            .extend_from_slice(&(self.row.len() as u32).to_le_bytes());
        self.rows.extend_from_slice(&self.row);
        Ok(())
    }

    /// Sort what is held and write it as one run.
    fn spill(&mut self, out: &mut RunWriter) -> io::Result<()> {
        if self.starts.is_empty() {
            return Ok(());
        }
        let rows = &self.rows;
        // Equal keys stay in the order they were read, because the last one
        // is the one that gets compared.
        self.starts.sort_unstable_by(|&x, &y| {
            key_bytes(split(&rows[x..]).0)
                .cmp(key_bytes(split(&rows[y..]).0))
                .then(x.cmp(&y))
        });
        for &start in &self.starts {
            out.row(split(&rows[start..]).0)?;
        }
        out.end_run();
        self.rows.clear();
        self.starts.clear();
        Ok(())
    }
}

/// Sorted runs, one after another in one file.
struct Runs {
    file: File,
    ends: Vec<u64>,
}

impl Runs {
    /// Where each run starts and ends.
    fn segments(&self) -> Vec<(u64, u64)> {
        let starts = std::iter::once(&0).chain(&self.ends);
        starts.copied().zip(self.ends.iter().copied()).collect()
    }
}

struct RunWriter {
    out: BufWriter<File>,
    written: u64,
    ends: Vec<u64>,
}

impl RunWriter {
    fn new(file: File, buffer: usize) -> Self {
        RunWriter {
            out: BufWriter::with_capacity(buffer, file),
            written: 0,
            ends: Vec::new(),
        }
    }

    fn row(&mut self, row: &[u8]) -> io::Result<()> {
        self.out.write_all(&(row.len() as u32).to_le_bytes())?;
        self.out.write_all(row)?;
        self.written += 4 + row.len() as u64;
        Ok(())
    }

    fn end_run(&mut self) {
        self.ends.push(self.written);
    }

    fn finish(self) -> io::Result<Runs> {
        // `into_inner` flushes and reports a failure. Dropping the writer
        // would flush too, and say nothing if the disk were full.
        let file = self.out.into_inner().map_err(|e| e.into_error())?;
        Ok(Runs {
            file,
            ends: self.ends,
        })
    }
}

/// Merge runs into fewer, longer runs until `at_once` or fewer are left.
fn reduce(mut runs: Runs, at_once: usize, buffer: usize, temp: &mut Temp) -> Result<Runs, String> {
    let temp_error = temp.describe();
    let mut row = Vec::new();
    while runs.ends.len() > at_once {
        let mut out = RunWriter::new(temp.file()?, buffer);
        // Neighbouring runs are merged together and stay in order, so an
        // earlier row is still in an earlier run afterwards.
        for group in runs.segments().chunks(at_once) {
            let mut merge = Merge::new(&runs.file, group, buffer).map_err(|e| temp_error(&e))?;
            while merge.next(&mut row).map_err(|e| temp_error(&e))? {
                out.row(&row).map_err(|e| temp_error(&e))?;
            }
            out.end_run();
        }
        // Replacing `runs` closes the old file, which frees its disk space.
        runs = out.finish().map_err(|e| temp_error(&e))?;
    }
    Ok(runs)
}

// ---- Merging ----

/// The next row of one run, ordered so that the heap gives the smallest key,
/// and for equal keys the earliest run, first.
struct Head {
    row: Vec<u8>,
    run: usize,
}

impl Ord for Head {
    fn cmp(&self, other: &Self) -> Ordering {
        // Reversed: `BinaryHeap` gives the largest first.
        key_bytes(&other.row)
            .cmp(key_bytes(&self.row))
            .then(other.run.cmp(&self.run))
    }
}

impl PartialOrd for Head {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Head {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for Head {}

/// Several sorted runs read as one sorted stream.
struct Merge<'a> {
    runs: Vec<BufReader<Segment<'a>>>,
    heads: BinaryHeap<Head>,
}

impl<'a> Merge<'a> {
    fn new(file: &'a File, segments: &[(u64, u64)], buffer: usize) -> io::Result<Self> {
        let mut runs = Vec::new();
        let mut heads = BinaryHeap::new();
        for (run, &(at, end)) in segments.iter().enumerate() {
            let mut reader = BufReader::with_capacity(buffer, Segment { file, at, end });
            let mut row = Vec::new();
            if read_row(&mut reader, &mut row)? {
                heads.push(Head { row, run });
            }
            runs.push(reader);
        }
        Ok(Merge { runs, heads })
    }

    /// Put the next row in `row`. False when every run is used up.
    fn next(&mut self, row: &mut Vec<u8>) -> io::Result<bool> {
        let Some(mut head) = self.heads.pop() else {
            return Ok(false);
        };
        // The two buffers change places, so no row is allocated twice.
        std::mem::swap(row, &mut head.row);
        if read_row(&mut self.runs[head.run], &mut head.row)? {
            self.heads.push(head);
        }
        Ok(true)
    }
}

fn read_row(run: &mut BufReader<Segment>, row: &mut Vec<u8>) -> io::Result<bool> {
    if run.fill_buf()?.is_empty() {
        return Ok(false);
    }
    let mut length = [0; 4];
    run.read_exact(&mut length)?;
    row.resize(u32::from_le_bytes(length) as usize, 0);
    run.read_exact(row)?;
    Ok(true)
}

/// A merged stream taken one key at a time.
struct Keys<'a> {
    merge: Merge<'a>,
    ahead: Vec<u8>,
    more: bool,
}

impl<'a> Keys<'a> {
    fn new(mut merge: Merge<'a>) -> io::Result<Self> {
        let mut ahead = Vec::new();
        let more = merge.next(&mut ahead)?;
        Ok(Keys { merge, ahead, more })
    }

    /// Put the last row holding the next key in `row`, and say whether that key
    /// appeared more than once. `None` at the end.
    fn next(&mut self, row: &mut Vec<u8>) -> io::Result<Option<bool>> {
        if !self.more {
            return Ok(None);
        }
        let mut repeated = false;
        loop {
            std::mem::swap(row, &mut self.ahead);
            self.more = self.merge.next(&mut self.ahead)?;
            if !self.more || key_bytes(&self.ahead) != key_bytes(row) {
                return Ok(Some(repeated));
            }
            repeated = true;
        }
    }
}

// ---- The report's lists ----

/// Something that can be written to a temporary file and read back.
pub trait Stored: Sized {
    fn write(&self, out: &mut impl Write) -> io::Result<()>;
    fn read(input: &mut impl Read) -> io::Result<Self>;
}

fn write_count(out: &mut impl Write, n: usize) -> io::Result<()> {
    out.write_all(&(n as u32).to_le_bytes())
}

fn read_count(input: &mut impl Read) -> io::Result<usize> {
    let mut n = [0; 4];
    input.read_exact(&mut n)?;
    Ok(u32::from_le_bytes(n) as usize)
}

fn write_text(out: &mut impl Write, text: &str) -> io::Result<()> {
    write_count(out, text.len())?;
    out.write_all(text.as_bytes())
}

fn read_text(input: &mut impl Read) -> io::Result<String> {
    let mut bytes = vec![0; read_count(input)?];
    input.read_exact(&mut bytes)?;
    String::from_utf8(bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

impl Stored for Key {
    fn write(&self, out: &mut impl Write) -> io::Result<()> {
        write_count(out, self.len())?;
        self.iter().try_for_each(|part| write_text(out, part))
    }

    fn read(input: &mut impl Read) -> io::Result<Self> {
        (0..read_count(input)?).map(|_| read_text(input)).collect()
    }
}

impl Stored for Change {
    fn write(&self, out: &mut impl Write) -> io::Result<()> {
        self.key.write(out)?;
        write_count(out, self.fields.len())?;
        for (column, before, after) in &self.fields {
            write_text(out, column)?;
            write_text(out, before)?;
            write_text(out, after)?;
        }
        Ok(())
    }

    fn read(input: &mut impl Read) -> io::Result<Self> {
        let key = Key::read(input)?;
        let fields = (0..read_count(input)?)
            .map(|_| Ok((read_text(input)?, read_text(input)?, read_text(input)?)))
            .collect::<io::Result<_>>()?;
        Ok(Change { key, fields })
    }
}

/// A list of findings kept in a temporary file.
pub struct Spool<T> {
    out: BufWriter<File>,
    written: u64,
    count: usize,
    keep: usize,
    item: Vec<u8>,
    holds: PhantomData<T>,
}

impl<T: Stored> Spool<T> {
    fn new(file: File, keep: usize) -> Self {
        Spool {
            out: BufWriter::new(file),
            written: 0,
            count: 0,
            keep,
            item: Vec::new(),
            holds: PhantomData,
        }
    }

    fn push(&mut self, item: &T) -> io::Result<()> {
        self.count += 1;
        if self.count <= self.keep {
            self.item.clear();
            item.write(&mut self.item)?;
            self.out.write_all(&self.item)?;
            self.written += self.item.len() as u64;
        }
        Ok(())
    }

    /// Must be called before reading. A full disk is often only noticed here.
    fn finish(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

impl<T: Stored> List<T> for Spool<T> {
    fn len(&self) -> usize {
        self.count
    }

    fn each(&self, limit: usize, f: &mut dyn FnMut(&T) -> io::Result<()>) -> io::Result<()> {
        let wanted = limit.min(self.count);
        assert!(wanted <= self.keep, "asked for items that were not kept");
        let mut input = BufReader::new(Segment {
            file: self.out.get_ref(),
            at: 0,
            end: self.written,
        });
        (0..wanted).try_for_each(|_| f(&T::read(&mut input)?))
    }
}

// ---- Temporary files ----

/// Makes temporary files that have no name once they are open, so the system
/// removes them when drift stops, however it stops.
struct Temp {
    dir: PathBuf,
    made: u64,
}

impl Temp {
    /// The message for a failed temporary file, as a function that does not
    /// borrow `self`.
    fn describe(&self) -> impl Fn(&io::Error) -> String {
        let dir = self.dir.display().to_string();
        move |e| format!("temporary file in {dir}: {e} (--temp-dir chooses another place)")
    }

    fn file(&mut self) -> Result<File, String> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let nanos = now.map(|d| d.as_nanos()).unwrap_or(0);
        loop {
            self.made += 1;
            let name = format!(".drift-{}-{nanos}-{}.tmp", std::process::id(), self.made);
            match open_unnamed(&self.dir.join(name)) {
                Ok(file) => return Ok(file),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(self.describe()(&e)),
            }
        }
    }
}

/// Create a file only its owner can read, then delete its name. The open file
/// still works, and its space is freed when it is closed.
#[cfg(unix)]
fn open_unnamed(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    std::fs::remove_file(path)?;
    Ok(file)
}

/// Windows cannot delete the name of an open file, but it can be told to delete
/// the file when the last handle closes, which also happens if drift is killed.
#[cfg(windows)]
fn open_unnamed(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
    OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
        .open(path)
}

#[cfg(not(any(unix, windows)))]
fn open_unnamed(_: &Path) -> io::Result<File> {
    let _ = OpenOptions::new();
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "--max-memory needs Unix or Windows",
    ))
}

/// Part of a file, read by position so that several parts can be open at once.
struct Segment<'a> {
    file: &'a File,
    at: u64,
    end: u64,
}

impl Read for Segment<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let left = usize::try_from(self.end - self.at).unwrap_or(usize::MAX);
        let wanted = buffer.len().min(left);
        if wanted == 0 {
            return Ok(0);
        }
        let read = read_at(self.file, &mut buffer[..wanted], self.at)?;
        if read == 0 {
            // Never treat a short file as a finished one.
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        self.at += read as u64;
        Ok(read)
    }
}

#[cfg(unix)]
fn read_at(file: &File, buffer: &mut [u8], at: u64) -> io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(file, buffer, at)
}

#[cfg(windows)]
fn read_at(file: &File, buffer: &mut [u8], at: u64) -> io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(file, buffer, at)
}

#[cfg(not(any(unix, windows)))]
fn read_at(_: &File, _: &mut [u8], _: u64) -> io::Result<usize> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The sort compares bytes. This is what makes that the same order as
    /// comparing the keys themselves.
    #[test]
    fn encoded_keys_sort_like_the_keys() {
        let parts = ["", "a", "b", "ab", "\0", "a\0", "a\u{1}", "\u{1}", "é", "~"];
        let mut keys: Vec<Key> = Vec::new();
        for x in parts {
            for y in parts {
                keys.push(vec![x.to_string(), y.to_string()]);
            }
        }
        let encode = |key: &Key| {
            let mut out = Vec::new();
            encode_key(key.iter().map(String::as_str), &mut out);
            out
        };
        for x in &keys {
            assert_eq!(&decode_key(&encode(x)), x);
            for y in &keys {
                assert_eq!(encode(x).cmp(&encode(y)), x.cmp(y), "{x:?} {y:?}");
            }
        }
    }

    /// A character split across two reads is put back together.
    #[test]
    fn characters_survive_the_block_edge() {
        let dir = std::env::temp_dir();
        let path = dir.join(format!("drift-chars-{}", std::process::id()));
        // One byte, then two byte characters, so one of them straddles 64 KiB.
        let text = format!("a{}", "é".repeat(100_000));
        std::fs::write(&path, &text).unwrap();
        let mut chars = FileChars::new(File::open(&path).unwrap());
        assert_eq!(chars.by_ref().collect::<String>(), text);
        assert!(chars.error.is_none());
        std::fs::remove_file(&path).unwrap();
    }
}
