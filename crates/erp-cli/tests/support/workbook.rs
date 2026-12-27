// SPDX-License-Identifier: MIT OR Apache-2.0
//! Read back an exported workbook, shared by the report export tests.
#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::panic,
    reason = "shared fixture readers used by different test binaries"
)]
use std::collections::BTreeMap;
use std::io::{Cursor, Read as _};

/// One part of an xlsx archive as text.
pub fn part(book: &[u8], name: &str) -> String {
    let mut archive = zip::ZipArchive::new(Cursor::new(book)).unwrap();
    let mut text = String::new();
    archive
        .by_name(name)
        .unwrap_or_else(|_| panic!("the workbook has {name}"))
        .read_to_string(&mut text)
        .unwrap();
    text
}

/// The cells of one sheet of an xlsx: reference to its text (shared strings resolved) or number.
pub fn sheet_cells(book: &[u8], sheet: &str) -> BTreeMap<String, String> {
    let shared: Vec<String> = part(book, "xl/sharedStrings.xml")
        .split("<si>")
        .skip(1)
        .map(|si| {
            let from = si.find("<t").unwrap();
            let from = from + si[from..].find('>').unwrap() + 1;
            si[from..si.find("</t>").unwrap()].replace("&amp;", "&")
        })
        .collect();
    part(book, sheet)
        .split("<c r=\"")
        .skip(1)
        .filter_map(|cell| {
            let (reference, rest) = cell.split_once('"').unwrap();
            let (attrs, rest) = rest.split_once('>')?;
            if attrs.ends_with('/') {
                return None;
            }
            let value = rest.split_once("<v>")?.1.split_once("</v>")?.0;
            let value = if attrs.contains("t=\"s\"") {
                shared[value.parse::<usize>().unwrap()].clone()
            } else {
                value.to_owned()
            };
            Some((reference.to_owned(), value))
        })
        .collect()
}

/// The first column of a sheet, from `from_row`: the line names.
pub fn first_column(cells: &BTreeMap<String, String>, from_row: u32) -> Vec<String> {
    (from_row..=200)
        .map_while(|row| cells.get(&format!("A{row}")).cloned())
        .collect()
}
