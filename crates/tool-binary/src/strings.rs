//! Printable strings in an image's data sections, with the address each
//! one lives at (what a cross-reference search starts from).

use regex::Regex;
use serde::Serialize;

use crate::image::{Image, Section};

const MAX_TEXT: usize = 300;

#[derive(Debug, Clone, Serialize)]
pub struct Found {
    #[serde(serialize_with = "crate::hex::serialize")]
    pub address: u64,
    pub section: String,
    pub text: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub wide: bool,
}

pub struct Query {
    pub min_length: usize,
    /// Case-insensitive substring.
    pub filter: Option<String>,
    pub pattern: Option<Regex>,
    /// Only sections whose name contains this.
    pub section: Option<String>,
    /// Also UTF-16LE strings (Windows binaries keep most text this way).
    pub wide: bool,
}

impl Query {
    fn accepts(&self, text: &str) -> bool {
        if text.chars().count() < self.min_length {
            return false;
        }
        if let Some(filter) = &self.filter {
            if !text.to_lowercase().contains(&filter.to_lowercase()) {
                return false;
            }
        }
        self.pattern.as_ref().is_none_or(|p| p.is_match(text))
    }
}

pub struct Page {
    pub items: Vec<Found>,
    pub total: usize,
}

/// Sections that hold names for the linker, not the program's text.
fn scanned(section: &Section) -> bool {
    const SKIP: [&str; 6] = [
        ".strtab",
        ".dynstr",
        ".shstrtab",
        ".symtab",
        ".dynsym",
        ".rela",
    ];
    !section.code && section.offset.is_some() && !SKIP.iter().any(|s| section.name.starts_with(s))
}

/// Every string the query accepts, in address order; `offset`/`limit` page them.
pub fn scan(image: &Image, query: &Query, offset: usize, limit: usize) -> Page {
    let mut page = Page {
        items: Vec::new(),
        total: 0,
    };
    for section in image.sections.iter().filter(|s| scanned(s)) {
        if query
            .section
            .as_ref()
            .is_some_and(|wanted| !section.label().contains(wanted.as_str()))
        {
            continue;
        }
        let Some(start) = section.offset else {
            continue;
        };
        let end = (start + section.file_size) as usize;
        let Some(bytes) = image.bytes.get(start as usize..end.min(image.bytes.len())) else {
            continue;
        };
        let mut emit = |at: usize, text: String, wide: bool| {
            if !query.accepts(&text) {
                return;
            }
            if page.total >= offset && page.items.len() < limit {
                page.items.push(Found {
                    address: section.address + at as u64,
                    section: section.label(),
                    text: cut(text),
                    wide,
                });
            }
            page.total += 1;
        };
        narrow(bytes, query.min_length, &mut emit);
        if query.wide {
            utf16(bytes, query.min_length, &mut emit);
        }
    }
    page
}

fn cut(text: String) -> String {
    if text.chars().count() <= MAX_TEXT {
        return text;
    }
    let mut short: String = text.chars().take(MAX_TEXT).collect();
    short.push('…');
    short
}

fn texty(byte: u8) -> bool {
    (0x20..0x7f).contains(&byte) || byte == b'\t' || byte >= 0x80
}

/// Runs of printable UTF-8. A run that is not valid UTF-8 is split into its
/// ASCII pieces.
fn narrow(bytes: &[u8], min: usize, emit: &mut impl FnMut(usize, String, bool)) {
    let mut i = 0;
    while i < bytes.len() {
        if !texty(bytes[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() && texty(bytes[i]) {
            i += 1;
        }
        let run = &bytes[start..i];
        if run.len() < min {
            continue;
        }
        match std::str::from_utf8(run) {
            Ok(text) => emit(start, text.to_string(), false),
            Err(_) => {
                let mut j = 0;
                while j < run.len() {
                    if run[j] >= 0x80 {
                        j += 1;
                        continue;
                    }
                    let piece = j;
                    while j < run.len() && run[j] < 0x80 {
                        j += 1;
                    }
                    if j - piece >= min {
                        emit(
                            start + piece,
                            String::from_utf8_lossy(&run[piece..j]).into_owned(),
                            false,
                        );
                    }
                }
            }
        }
    }
}

/// UTF-16LE runs of printable ASCII characters.
fn utf16(bytes: &[u8], min: usize, emit: &mut impl FnMut(usize, String, bool)) {
    for parity in 0..2 {
        let mut i = parity;
        while i + 1 < bytes.len() {
            let start = i;
            let mut text = String::new();
            while i + 1 < bytes.len() && bytes[i + 1] == 0 && (0x20..0x7f).contains(&bytes[i]) {
                text.push(bytes[i] as char);
                i += 2;
            }
            if text.len() >= min {
                emit(start, text, true);
            }
            if i == start {
                i += 2;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect(bytes: &[u8], wide: bool) -> Vec<(usize, String)> {
        let mut found = Vec::new();
        let mut emit = |at, text, _| found.push((at, text));
        if wide {
            utf16(bytes, 4, &mut emit);
        } else {
            narrow(bytes, 4, &mut emit);
        }
        found
    }

    #[test]
    fn narrow_strings_keep_utf8_and_split_broken_runs() {
        let found = collect(
            b"\0\0hello world\0ab\0caf\xc3\xa9 au lait\0\xff\xfeKEEP-ME\0",
            false,
        );
        assert_eq!(
            found,
            [
                (2, "hello world".into()),
                (17, "café au lait".into()),
                (33, "KEEP-ME".into())
            ]
        );
    }

    #[test]
    fn wide_strings_are_read_as_utf16() {
        let found = collect(b"\0C\0o\0n\0f\0i\0g\0\0\0", true);
        assert_eq!(found, [(1, "Config".into())]);
    }
}
