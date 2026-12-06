//! PE (Windows executables and DLLs) into an [`Image`]. Addresses are
//! virtual (image base + RVA); each import's address is its IAT slot, which
//! `call qword ptr [rip + ...]` reads.

use goblin::pe::PE;

use crate::image::{Arch, Format, Image, Import, Section, Symbol};

const IMAGE_SCN_CNT_CODE: u32 = 0x20;
const IMAGE_SCN_MEM_EXECUTE: u32 = 0x2000_0000;
const IMAGE_SCN_MEM_WRITE: u32 = 0x8000_0000;
const DYNAMIC_BASE: u16 = 0x40;
const NX_COMPAT: u16 = 0x100;

pub fn parse(pe: &PE, bytes: &[u8]) -> Image {
    let arch = match pe.header.coff_header.machine {
        0x8664 => Arch::X86_64,
        0xAA64 => Arch::Arm64,
        0x14c => Arch::X86,
        0x1c0 | 0x1c4 => Arch::Arm,
        other => Arch::Other(format!("machine {other:#x}")),
    };
    let base = pe.image_base;
    let sections = pe
        .sections
        .iter()
        .map(|s| {
            let raw = s.size_of_raw_data as u64;
            Section {
                name: s
                    .real_name
                    .clone()
                    .unwrap_or_else(|| s.name().unwrap_or("?").to_string()),
                segment: None,
                address: base + s.virtual_address as u64,
                size: (s.virtual_size as u64).max(raw),
                offset: (raw > 0).then_some(s.pointer_to_raw_data as u64),
                file_size: raw.min((s.virtual_size as u64).max(raw)),
                code: s.characteristics & (IMAGE_SCN_CNT_CODE | IMAGE_SCN_MEM_EXECUTE) != 0,
                writable: s.characteristics & IMAGE_SCN_MEM_WRITE != 0,
            }
        })
        .collect();
    let kind = if pe.is_lib { "dll" } else { "executable" };
    let entry = (pe.entry != 0).then_some(base + pe.entry as u64);
    let mut image = Image::new(
        Format::Pe,
        arch,
        if pe.is_64 { 64 } else { 32 },
        kind.to_string(),
        entry,
        base,
        sections,
        bytes.to_vec(),
    );
    image.libraries = pe.libraries.iter().map(|l| l.to_string()).collect();
    image.imports = pe
        .imports
        .iter()
        .map(|i| Import {
            name: i.name.to_string(),
            library: Some(i.dll.to_string()),
            addresses: vec![base + i.rva as u64],
        })
        .collect();
    image.exports = pe
        .exports
        .iter()
        .filter_map(|e| {
            let name = e.name?.to_string();
            Some(Symbol {
                name,
                address: base + e.rva as u64,
                size: None,
                global: true,
                function: true,
            })
        })
        .collect();
    if let Some(optional) = pe.header.optional_header {
        let flags = optional.windows_fields.dll_characteristics;
        image.facts.pie = Some(flags & DYNAMIC_BASE != 0);
        image.facts.nx = Some(flags & NX_COMPAT != 0);
    }
    image.facts.signed = !pe.certificates.is_empty();
    image.facts.dotnet = pe.clr_data.is_some();
    image.facts.stripped = true;
    image.index();
    image
}
