//! One executable image (a Mach-O slice, an ELF or a PE file) in a shape
//! that is the same for every format: sections, symbols, imports, and the
//! addresses they live at.

use std::collections::BTreeMap;

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Format {
    MachO,
    Elf,
    Pe,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Arch {
    Arm64,
    X86_64,
    X86,
    Arm,
    Other(String),
}

impl Arch {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Arm64 => "arm64",
            Self::X86_64 => "x86_64",
            Self::X86 => "x86",
            Self::Arm => "arm",
            Self::Other(name) => name,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Section {
    pub name: String,
    /// The Mach-O segment it belongs to (`__TEXT`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub segment: Option<String>,
    pub address: u64,
    pub size: u64,
    /// Where its bytes start in the image (`None`: nothing on disk, like `.bss`).
    #[serde(skip)]
    pub offset: Option<u64>,
    #[serde(skip)]
    pub file_size: u64,
    pub code: bool,
    pub writable: bool,
}

impl Section {
    pub fn label(&self) -> String {
        match &self.segment {
            Some(segment) => format!("{segment},{}", self.name),
            None => self.name.clone(),
        }
    }

    pub fn contains(&self, address: u64) -> bool {
        address >= self.address && address < self.address.saturating_add(self.size)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Symbol {
    pub name: String,
    pub address: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    pub global: bool,
    pub function: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Import {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub library: Option<String>,
    /// Where calls go (a Mach-O stub) or the pointer is read from (GOT, IAT).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub addresses: Vec<u64>,
}

/// What the format says about how the image was built and protected.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Facts {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pie: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nx: Option<bool>,
    pub stripped: bool,
    /// A signature is embedded (Mach-O code signature, PE certificate table).
    pub signed: bool,
    /// Mach-O `LC_ENCRYPTION_INFO` with a non-zero cryptid (App Store DRM).
    pub encrypted: bool,
    /// A .NET assembly (PE with a CLR header).
    pub dotnet: bool,
}

#[derive(Debug, Clone)]
pub struct Image {
    pub format: Format,
    pub arch: Arch,
    pub bits: u8,
    /// executable, dylib, shared library, bundle, object, dll.
    pub kind: String,
    pub entry: Option<u64>,
    pub base: u64,
    pub sections: Vec<Section>,
    pub libraries: Vec<String>,
    pub imports: Vec<Import>,
    pub exports: Vec<Symbol>,
    pub symbols: Vec<Symbol>,
    /// Function entry points the format lists (Mach-O `LC_FUNCTION_STARTS`),
    /// which survive stripping.
    pub function_starts: Vec<u64>,
    /// Names the format implies but has no symbol for (Objective-C stubs).
    pub labels: Vec<(u64, String)>,
    pub facts: Facts,
    /// The image's bytes (one slice of a universal binary).
    pub bytes: Vec<u8>,
    /// Names by address: symbols, import stubs and pointer slots.
    names: BTreeMap<u64, String>,
    /// Function starts by address, for "which function is this in".
    functions: Vec<u64>,
}

impl Image {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        format: Format,
        arch: Arch,
        bits: u8,
        kind: String,
        entry: Option<u64>,
        base: u64,
        sections: Vec<Section>,
        bytes: Vec<u8>,
    ) -> Self {
        Self {
            format,
            arch,
            bits,
            kind,
            entry,
            base,
            sections,
            libraries: Vec::new(),
            imports: Vec::new(),
            exports: Vec::new(),
            symbols: Vec::new(),
            function_starts: Vec::new(),
            labels: Vec::new(),
            facts: Facts::default(),
            bytes,
            names: BTreeMap::new(),
            functions: Vec::new(),
        }
    }

    /// Builds the name and function indexes. Call once the lists are filled.
    pub fn index(&mut self) {
        let mut names = BTreeMap::new();
        for import in &self.imports {
            for (i, address) in import.addresses.iter().enumerate() {
                // The first address is the stub calls go to; later ones are
                // pointer slots.
                let name = if i == 0 && self.format == Format::MachO && self.is_stub(*address) {
                    import.name.clone()
                } else {
                    format!("{}@ptr", import.name)
                };
                names.insert(*address, name);
            }
        }
        for (address, name) in &self.labels {
            names.insert(*address, name.clone());
        }
        for symbol in self.exports.iter().chain(&self.symbols) {
            if symbol.address != 0 && !symbol.name.is_empty() {
                names
                    .entry(symbol.address)
                    .or_insert_with(|| symbol.name.clone());
            }
        }
        let mut functions: Vec<u64> = self
            .symbols
            .iter()
            .chain(&self.exports)
            .filter(|s| s.function || self.is_code(s.address))
            .map(|s| s.address)
            .chain(self.function_starts.iter().copied())
            .chain(self.labels.iter().map(|(a, _)| *a))
            .chain(self.entry)
            .filter(|a| self.is_code(*a))
            .collect();
        functions.sort_unstable();
        functions.dedup();
        self.names = names;
        self.functions = functions;
    }

    fn is_stub(&self, address: u64) -> bool {
        self.section_at(address)
            .is_some_and(|s| s.name.contains("stub"))
    }

    pub fn section_at(&self, address: u64) -> Option<&Section> {
        self.sections
            .iter()
            .find(|s| s.size > 0 && s.contains(address))
    }

    pub fn is_code(&self, address: u64) -> bool {
        self.section_at(address).is_some_and(|s| s.code)
    }

    /// The exact name at `address`.
    pub fn name_at(&self, address: u64) -> Option<&str> {
        self.names.get(&address).map(String::as_str)
    }

    /// `name` or `name+0x10` for an address inside a known function.
    pub fn describe(&self, address: u64) -> Option<String> {
        if let Some(name) = self.name_at(address) {
            return Some(name.to_string());
        }
        let start = self.function_containing(address)?;
        let name = self.function_name(start);
        if start == address {
            return Some(name);
        }
        Some(format!("{name}+{:#x}", address - start))
    }

    /// The start of the function `address` is in (by the nearest start below it).
    pub fn function_containing(&self, address: u64) -> Option<u64> {
        if !self.is_code(address) {
            return None;
        }
        let index = self.functions.partition_point(|start| *start <= address);
        let start = *self.functions.get(index.checked_sub(1)?)?;
        // Two addresses in different sections are never one function.
        let same = self.section_at(start).map(|s| s.address)
            == self.section_at(address).map(|s| s.address);
        same.then_some(start)
    }

    pub fn is_function_start(&self, address: u64) -> bool {
        self.functions.binary_search(&address).is_ok()
    }

    /// The function's symbol, or `sub_<address>` for an unnamed start.
    pub fn function_name(&self, start: u64) -> String {
        self.names
            .get(&start)
            .filter(|name| !name.ends_with("@ptr"))
            .cloned()
            .unwrap_or_else(|| format!("sub_{start:x}"))
    }

    /// Where the function starting at `start` ends: the next start, or the
    /// end of its section.
    pub fn function_end(&self, start: u64) -> u64 {
        let section_end = self
            .section_at(start)
            .map(|s| s.address + s.size)
            .unwrap_or(start + 0x1000);
        let index = self.functions.partition_point(|f| *f <= start);
        self.functions
            .get(index)
            .copied()
            .filter(|next| *next < section_end)
            .unwrap_or(section_end)
    }

    /// The address of a symbol or import by name (`_add` and `add` both match).
    pub fn address_of(&self, name: &str) -> Option<u64> {
        let matches =
            |candidate: &str| candidate == name || candidate.strip_prefix('_') == Some(name);
        self.symbols
            .iter()
            .chain(&self.exports)
            .find(|s| matches(&s.name))
            .map(|s| s.address)
            .or_else(|| {
                self.imports
                    .iter()
                    .find(|i| matches(&i.name))
                    .and_then(|i| i.addresses.first().copied())
            })
    }

    pub fn file_offset(&self, address: u64) -> Option<u64> {
        let section = self.section_at(address)?;
        let offset = section.offset?;
        let delta = address - section.address;
        (delta < section.file_size).then_some(offset + delta)
    }

    pub fn address_of_offset(&self, offset: u64) -> Option<u64> {
        self.sections.iter().find_map(|s| {
            let start = s.offset?;
            (offset >= start && offset < start + s.file_size).then(|| s.address + (offset - start))
        })
    }

    /// Up to `len` bytes at `address`, as far as the section's file data goes.
    pub fn read(&self, address: u64, len: usize) -> Option<&[u8]> {
        let section = self.section_at(address)?;
        let offset = self.file_offset(address)? as usize;
        let end_in_section = (section.offset? + section.file_size) as usize;
        let end = (offset + len).min(end_in_section).min(self.bytes.len());
        self.bytes.get(offset..end)
    }

    /// A pointer stored at `address`. Mach-O chained fixups keep the target
    /// in the low 36 bits (as an address, or as an offset from the base).
    pub fn read_pointer(&self, address: u64) -> Option<u64> {
        let size = (self.bits / 8) as usize;
        let raw = self.read(address, size)?;
        if raw.len() < size {
            return None;
        }
        let value = if size == 8 {
            u64::from_le_bytes(raw.try_into().ok()?)
        } else {
            u32::from_le_bytes(raw.try_into().ok()?) as u64
        };
        if self.section_at(value).is_some() {
            return Some(value);
        }
        let low = value & 0xF_FFFF_FFFF;
        [low, self.base + low]
            .into_iter()
            .find(|candidate| self.section_at(*candidate).is_some())
    }

    /// A printable C string at `address` (at least 2 characters).
    pub fn string_at(&self, address: u64) -> Option<String> {
        let bytes = self.read(address, 200)?;
        let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
        let text = std::str::from_utf8(&bytes[..end]).ok()?;
        let printable = text
            .chars()
            .all(|c| !c.is_control() || c == '\n' || c == '\t');
        (text.chars().count() >= 2 && printable).then(|| text.to_string())
    }

    pub fn code_sections(&self) -> impl Iterator<Item = &Section> {
        self.sections
            .iter()
            .filter(|s| s.code && s.offset.is_some() && s.size > 0)
    }
}
