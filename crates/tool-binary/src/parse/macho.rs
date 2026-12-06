//! Mach-O (one architecture) into an [`Image`].
//!
//! Imports come from the symbol table's undefined externals (present with
//! dyld info and with chained fixups alike), their stubs and pointer slots
//! from the indirect symbol table: that is how `bl 0x100003f68` gets its
//! name `_strcmp`.

use std::collections::HashMap;

use goblin::mach::constants::cputype::{
    CPU_TYPE_ARM, CPU_TYPE_ARM64, CPU_TYPE_X86, CPU_TYPE_X86_64,
};
use goblin::mach::header::{MH_BUNDLE, MH_DYLIB, MH_EXECUTE, MH_OBJECT, MH_PIE};
use goblin::mach::load_command::CommandVariant;
use goblin::mach::symbols::{N_EXT, N_SECT, N_STAB, N_TYPE};
use goblin::mach::MachO;

use crate::image::{Arch, Format, Image, Import, Section, Symbol};

const S_ATTR_PURE_INSTRUCTIONS: u32 = 0x8000_0000;
const S_ATTR_SOME_INSTRUCTIONS: u32 = 0x0000_0400;
const S_NON_LAZY_SYMBOL_POINTERS: u32 = 0x6;
const S_LAZY_SYMBOL_POINTERS: u32 = 0x7;
const S_SYMBOL_STUBS: u32 = 0x8;
const INDIRECT_SYMBOL_LOCAL: u32 = 0x8000_0000;
const INDIRECT_SYMBOL_ABS: u32 = 0x4000_0000;
const VM_PROT_WRITE: u32 = 0x2;

/// `arm64e` (pointer authentication) is a subtype of arm64.
pub fn arch_name(cputype: u32, cpusubtype: u32) -> String {
    match (arch(cputype), cpusubtype & 0xff) {
        (Arch::Arm64, 2) => "arm64e".to_string(),
        (arch, _) => arch.as_str().to_string(),
    }
}

pub fn arch(cputype: u32) -> Arch {
    match cputype {
        CPU_TYPE_ARM64 => Arch::Arm64,
        CPU_TYPE_X86_64 => Arch::X86_64,
        CPU_TYPE_X86 => Arch::X86,
        CPU_TYPE_ARM => Arch::Arm,
        other => Arch::Other(format!("cputype {other:#x}")),
    }
}

pub fn parse(macho: &MachO, bytes: &[u8]) -> Image {
    let kind = match macho.header.filetype {
        MH_EXECUTE => "executable",
        MH_DYLIB => "dylib",
        MH_BUNDLE => "bundle",
        MH_OBJECT => "object",
        _ => "other",
    };
    let base = macho
        .segments
        .iter()
        .find(|s| s.name().ok() == Some("__TEXT"))
        .map(|s| s.vmaddr)
        .unwrap_or(0);
    let mut sections = Vec::new();
    for segment in macho.segments.iter() {
        let writable = segment.initprot & VM_PROT_WRITE != 0;
        let Ok(list) = segment.sections() else {
            continue;
        };
        for (section, _) in list {
            let zero_fill = matches!(section.flags & 0xff, 0x1 | 0xc | 0x12);
            sections.push(Section {
                name: section.name().unwrap_or("?").to_string(),
                segment: section.segname().ok().map(str::to_string),
                address: section.addr,
                size: section.size,
                offset: (!zero_fill && section.offset != 0).then_some(section.offset as u64),
                file_size: if zero_fill { 0 } else { section.size },
                code: section.flags & (S_ATTR_PURE_INSTRUCTIONS | S_ATTR_SOME_INSTRUCTIONS) != 0,
                writable,
            });
        }
    }
    let entry = (macho.entry != 0).then_some(macho.entry);
    let mut image = Image::new(
        Format::MachO,
        arch(macho.header.cputype),
        if macho.is_64 { 64 } else { 32 },
        kind.to_string(),
        entry,
        base,
        sections,
        bytes.to_vec(),
    );
    image.libraries = macho
        .libs
        .iter()
        .filter(|l| **l != "self")
        .map(|l| l.to_string())
        .collect();

    let table: Vec<(String, goblin::mach::symbols::Nlist)> = macho
        .symbols()
        .filter_map(Result::ok)
        .map(|(name, nlist)| (name.to_string(), nlist))
        .collect();
    let mut imports: Vec<Import> = Vec::new();
    let mut by_name: HashMap<String, usize> = HashMap::new();
    let mut defined = 0usize;
    for (name, nlist) in &table {
        if nlist.n_type & N_STAB != 0 || name.is_empty() {
            continue;
        }
        let external = nlist.n_type & N_EXT != 0;
        match nlist.n_type & N_TYPE {
            0 if external => {
                let ordinal = (nlist.n_desc >> 8) as usize;
                let library = ordinal
                    .checked_sub(1)
                    .and_then(|i| image.libraries.get(i))
                    .cloned();
                by_name.entry(name.clone()).or_insert_with(|| {
                    imports.push(Import {
                        name: name.clone(),
                        library,
                        addresses: Vec::new(),
                    });
                    imports.len() - 1
                });
            }
            N_SECT => {
                if name != "__mh_execute_header" {
                    defined += 1;
                }
                let function = image.is_code(nlist.n_value);
                image.symbols.push(Symbol {
                    name: name.clone(),
                    address: nlist.n_value,
                    size: None,
                    global: external,
                    function,
                });
            }
            _ => {}
        }
    }
    for (address, symbol) in indirect_slots(macho, bytes) {
        let Some((name, _)) = table.get(symbol as usize) else {
            continue;
        };
        let index = *by_name.entry(name.clone()).or_insert_with(|| {
            imports.push(Import {
                name: name.clone(),
                library: None,
                addresses: Vec::new(),
            });
            imports.len() - 1
        });
        imports[index].addresses.push(address);
    }
    // Stubs first: the first address is the one calls go to.
    for import in &mut imports {
        import.addresses.sort_by_key(|a| !image_is_stub(&image, *a));
    }
    image.imports = imports;
    if let Ok(exports) = macho.exports() {
        image.exports = exports
            .into_iter()
            .map(|e| {
                let address = base + e.offset;
                Symbol {
                    name: e.name,
                    address,
                    size: None,
                    global: true,
                    function: image.is_code(address),
                }
            })
            .collect();
    }
    image.function_starts = function_starts(macho, bytes, base);
    image.index();
    image.labels = objc_stub_names(&image);
    image.facts.pie = Some(macho.header.flags & MH_PIE != 0);
    image.facts.stripped = defined == 0;
    for command in &macho.load_commands {
        match &command.command {
            CommandVariant::CodeSignature(_) => image.facts.signed = true,
            CommandVariant::EncryptionInfo64(info) if info.cryptid != 0 => {
                image.facts.encrypted = true
            }
            CommandVariant::EncryptionInfo32(info) if info.cryptid != 0 => {
                image.facts.encrypted = true
            }
            _ => {}
        }
    }
    image.index();
    image
}

fn image_is_stub(image: &Image, address: u64) -> bool {
    image
        .section_at(address)
        .is_some_and(|s| s.name.contains("stub"))
}

/// `(slot or stub address, symbol index)` from the indirect symbol table,
/// for every stub and pointer section. goblin's `Section` leaves out
/// `reserved1`/`reserved2`, so the section headers are read here.
fn indirect_slots(macho: &MachO, bytes: &[u8]) -> Vec<(u64, u32)> {
    let Some((table_offset, count)) = macho.load_commands.iter().find_map(|c| match &c.command {
        CommandVariant::Dysymtab(d) => Some((d.indirectsymoff as usize, d.nindirectsyms as usize)),
        _ => None,
    }) else {
        return Vec::new();
    };
    let pointer = if macho.is_64 { 8 } else { 4 };
    let mut slots = Vec::new();
    for command in &macho.load_commands {
        let (first, header, nsects, layout) = match &command.command {
            CommandVariant::Segment64(s) => {
                (command.offset + 72, 80, s.nsects as usize, (32, 40, 64))
            }
            CommandVariant::Segment32(s) => {
                (command.offset + 56, 68, s.nsects as usize, (32, 36, 56))
            }
            _ => continue,
        };
        for i in 0..nsects {
            let at = first + i * header;
            let (addr_at, size_at, flags_at) = layout;
            let wide = macho.is_64;
            let (Some(address), Some(size), Some(flags), Some(reserved1), Some(reserved2)) = (
                read_word(bytes, at + addr_at, wide),
                read_word(bytes, at + size_at, wide),
                read_u32(bytes, at + flags_at),
                read_u32(bytes, at + flags_at + 4),
                read_u32(bytes, at + flags_at + 8),
            ) else {
                continue;
            };
            let entry = match flags & 0xff {
                S_SYMBOL_STUBS if reserved2 > 0 => reserved2 as u64,
                S_NON_LAZY_SYMBOL_POINTERS | S_LAZY_SYMBOL_POINTERS => pointer,
                _ => continue,
            };
            for j in 0..size / entry {
                let index = reserved1 as usize + j as usize;
                if index >= count {
                    break;
                }
                let Some(symbol) = read_u32(bytes, table_offset + index * 4) else {
                    break;
                };
                if symbol & (INDIRECT_SYMBOL_LOCAL | INDIRECT_SYMBOL_ABS) == 0 {
                    slots.push((address + j * entry, symbol));
                }
            }
        }
    }
    slots
}

/// `objc_msgSend$<selector>` for each arm64 `__objc_stubs` entry: its first
/// two instructions (`adrp x1, page; ldr x1, [x1, #off]`) load the selector
/// reference.
fn objc_stub_names(image: &Image) -> Vec<(u64, String)> {
    let Some(section) = image.sections.iter().find(|s| s.name == "__objc_stubs") else {
        return Vec::new();
    };
    if image.arch != crate::image::Arch::Arm64 {
        return Vec::new();
    }
    let mut names = Vec::new();
    let mut stub = section.address;
    while stub + 8 <= section.address + section.size {
        let Some(code) = image.read(stub, 8) else {
            break;
        };
        let first = u32::from_le_bytes([code[0], code[1], code[2], code[3]]);
        let second = u32::from_le_bytes([code[4], code[5], code[6], code[7]]);
        // `adrp x1, ...` then `ldr x1, [x1, #...]`.
        let is_adrp = first & 0x9f00_001f == 0x9000_0001;
        let is_ldr = second & 0xffc0_03ff == 0xf940_0021;
        if is_adrp && is_ldr {
            let immlo = ((first >> 29) & 0x3) as i64;
            let immhi = ((first >> 5) & 0x7_ffff) as i64;
            let mut page_delta = (immhi << 2) | immlo;
            if page_delta & (1 << 20) != 0 {
                page_delta -= 1 << 21;
            }
            let page = ((stub & !0xfff) as i64 + (page_delta << 12)) as u64;
            let slot = page + (((second >> 10) & 0xfff) as u64) * 8;
            if let Some(selector) = image.read_pointer(slot).and_then(|p| image.string_at(p)) {
                names.push((stub, format!("objc_msgSend${selector}")));
            }
        }
        // Stubs are 32 bytes, or 12 when built small: look at every word.
        stub += 4;
    }
    names
}

/// `LC_FUNCTION_STARTS`: ULEB128 deltas from the `__TEXT` segment.
fn function_starts(macho: &MachO, bytes: &[u8], base: u64) -> Vec<u64> {
    let Some((offset, size)) = macho.load_commands.iter().find_map(|c| match &c.command {
        CommandVariant::FunctionStarts(d) => Some((d.dataoff as usize, d.datasize as usize)),
        _ => None,
    }) else {
        return Vec::new();
    };
    let Some(data) = bytes.get(offset..offset + size) else {
        return Vec::new();
    };
    let mut starts = Vec::new();
    let mut address = base;
    let mut i = 0;
    while i < data.len() {
        let (mut delta, mut shift) = (0u64, 0);
        while i < data.len() {
            let byte = data[i];
            i += 1;
            delta |= ((byte & 0x7f) as u64) << shift;
            shift += 7;
            if byte & 0x80 == 0 || shift > 63 {
                break;
            }
        }
        if delta == 0 {
            break;
        }
        address += delta;
        starts.push(address);
    }
    starts
}

fn read_u32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn read_word(bytes: &[u8], at: usize, wide: bool) -> Option<u64> {
    if wide {
        Some(u64::from_le_bytes(bytes.get(at..at + 8)?.try_into().ok()?))
    } else {
        read_u32(bytes, at).map(u64::from)
    }
}
