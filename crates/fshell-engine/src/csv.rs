// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! CSV records. Every reader of CSV in the shell decodes through [`Decoder`],
//! so a field is unquoted, split and typed the same way wherever it is read,
//! and `@csv` writes its rows through [`Encoder`].

use csv_core::{ReadFieldResult, Reader};
use fshell_core::{FxIndexMap, Val};
use ustr::{Ustr, ustr};

/// A CSV document read as it arrives. Its first record names the fields;
/// every later record becomes a [`Val::Map`] of them. Chunks may split a
/// field, a quoted line break or a line anywhere.
pub struct Decoder {
    reader: Reader,
    field: Vec<u8>,
    filled: usize,
    row: Vec<String>,
    headers: Option<Vec<Ustr>>,
}

impl Default for Decoder {
    fn default() -> Self {
        Self {
            reader: Reader::new(),
            field: vec![0; 128],
            filled: 0,
            row: Vec::new(),
            headers: None,
        }
    }
}

impl Decoder {
    /// Read bytes exactly as they arrived from a process.
    pub fn bytes(&mut self, input: &[u8]) -> Vec<Val> {
        self.read(input, false)
    }

    /// Read text whose trailing line break was removed in transit, as a line
    /// record carries it.
    pub fn line(&mut self, text: &str) -> Vec<Val> {
        let mut records = self.read(text.as_bytes(), false);
        records.extend(self.read(b"\n", false));
        records
    }

    /// End the document, returning the record its last unterminated line held.
    pub fn finish(mut self) -> Vec<Val> {
        self.read(&[], true)
    }

    fn read(&mut self, mut input: &[u8], end: bool) -> Vec<Val> {
        let mut records = Vec::new();
        // An empty input tells the reader the document ended, so a chunk is
        // never passed on once it is used up unless the document did end.
        while end || !input.is_empty() {
            let (result, read, written) = self
                .reader
                .read_field(input, &mut self.field[self.filled..]);
            input = &input[read..];
            self.filled += written;
            match result {
                ReadFieldResult::InputEmpty => {}
                ReadFieldResult::OutputFull => self.field.resize(self.field.len() * 2, 0),
                ReadFieldResult::Field { record_end } => {
                    let field = String::from_utf8_lossy(&self.field[..self.filled]);
                    self.row.push(field.into_owned());
                    self.filled = 0;
                    if record_end && let Some(record) = self.record() {
                        records.push(record);
                    }
                }
                ReadFieldResult::End => break,
            }
        }
        records
    }

    fn record(&mut self) -> Option<Val> {
        let row = std::mem::take(&mut self.row);
        let Some(headers) = &self.headers else {
            self.headers = Some(row.iter().map(|name| ustr(name.trim())).collect());
            return None;
        };
        let mut record = FxIndexMap::with_capacity_and_hasher(
            headers.len().max(row.len()),
            fxhash::FxBuildHasher::default(),
        );
        let mut cells = row.iter().map(|cell| value(cell));
        for name in headers {
            record.insert(*name, cells.next().unwrap_or(Val::Null));
        }
        for (column, cell) in (headers.len()..).zip(cells) {
            record.insert(ustr(&format!("_{column}")), cell);
        }
        Some(Val::Map(record))
    }
}

/// The value a CSV cell denotes: empty and `null` are null, `true` and
/// `false` booleans, a decimal number a number, and anything else the text.
pub fn value(cell: &str) -> Val {
    let cell = cell.trim();
    if cell.is_empty() || cell.eq_ignore_ascii_case("null") {
        return Val::Null;
    }
    if cell.eq_ignore_ascii_case("true") {
        return Val::Bool(true);
    }
    if cell.eq_ignore_ascii_case("false") {
        return Val::Bool(false);
    }
    if let Ok(integer) = cell.parse() {
        return Val::Int(integer);
    }
    // `f64` also parses `inf` and `NaN`, which in a CSV cell are words.
    let decimal = cell.bytes().any(|b| b.is_ascii_digit())
        && cell
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'+' | b'-' | b'.' | b'e' | b'E'));
    if decimal && let Ok(float) = cell.parse() {
        return Val::Float(float);
    }
    Val::String(cell.to_owned())
}

/// Decode a whole CSV document.
pub fn decode(document: &str) -> Vec<Val> {
    let mut decoder = Decoder::default();
    let mut records = decoder.bytes(document.as_bytes());
    records.extend(decoder.finish());
    records
}

/// Records collected into a CSV document. The header is every field the
/// records carry, in the order they first name it, so no field is dropped; a
/// record that lacks a field leaves its cell empty.
#[derive(Default)]
pub struct Encoder {
    headers: FxIndexMap<Ustr, ()>,
    rows: Vec<FxIndexMap<Ustr, Val>>,
}

impl Encoder {
    /// Add a record to the document.
    pub fn push(&mut self, record: FxIndexMap<Ustr, Val>) {
        for name in record.keys() {
            self.headers.insert(*name, ());
        }
        self.rows.push(record);
    }

    /// Whether any record was added.
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// The document: the header line, then one line per record, without a
    /// trailing line break.
    pub fn document(&self) -> String {
        let mut text = String::new();
        write_row(&mut text, self.headers.keys().map(Ustr::as_str));
        for record in &self.rows {
            let cells: Vec<String> = self
                .headers
                .keys()
                .map(|name| record.get(name).map(Val::to_text).unwrap_or_default())
                .collect();
            text.push('\n');
            write_row(&mut text, cells.iter().map(String::as_str));
        }
        text
    }
}

fn write_row<'a>(text: &mut String, cells: impl ExactSizeIterator<Item = &'a str>) {
    let lone = cells.len() == 1;
    for (index, cell) in cells.enumerate() {
        if index > 0 {
            text.push(',');
        }
        // A row of one empty cell is quoted so it does not read back as a
        // blank line, which a reader skips.
        if (lone && cell.is_empty()) || cell.contains([',', '"', '\n', '\r']) {
            text.push('"');
            text.push_str(&cell.replace('"', "\"\""));
            text.push('"');
        } else {
            text.push_str(cell);
        }
    }
}
