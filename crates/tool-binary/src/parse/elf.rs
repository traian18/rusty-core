//! ELF into an [`Image`]. Imports are the undefined dynamic symbols; their
//! GOT slots come from the PLT relocations (objdump names `puts@plt` itself).

use std::collections::HashMap;

use goblin::elf::header::{EM_386, EM_AARCH64, EM_ARM, EM_X86_64, ET_DYN, ET_EXEC, ET_REL};
use goblin::elf::program_header::{PF_X, PT_GNU_STACK, PT_INTERP};
use goblin::elf::section_header::{SHF_EXECINSTR, SHF_WRITE, SHT_NOBITS};
use goblin::elf::sym::{STB_GLOBAL, STB_WEAK, STT_FUNC};
use goblin::elf::Elf;

use crate::image::{Arch, Format, Image, Import, Section, Symbol};

pub fn parse(elf: &Elf, bytes: &[u8]) -> Image {
    let arch = match elf.header.e_machine {
        EM_X86_64 => Arch::X86_64,
        EM_AARCH64 => Arch::Arm64,
        EM_386 => Arch::X86,
        EM_ARM => Arch::Arm,
        other => Arch::Other(format!("e_machine {other}")),
    };
    let has_interp = elf.program_headers.iter().any(|p| p.p_type == PT_INTERP);
    let kind = match elf.header.e_type {
        ET_EXEC => "executable",
        ET_DYN if has_interp => "executable",
        ET_DYN => "shared library",
        ET_REL => "object",
        _ => "other",
    };
    let sections = elf
        .section_headers
        .iter()
        .filter(|s| s.sh_size > 0)
        .map(|s| {
            let nobits = s.sh_type == SHT_NOBITS;
            Section {
                name: elf.shdr_strtab.get_at(s.sh_name).unwrap_or("?").to_string(),
                segment: None,
                address: s.sh_addr,
                size: s.sh_size,
                offset: (!nobits).then_some(s.sh_offset),
                file_size: if nobits { 0 } else { s.sh_size },
                code: s.sh_flags & SHF_EXECINSTR as u64 != 0,
                writable: s.sh_flags & SHF_WRITE as u64 != 0,
            }
        })
        // A relocatable object's sections all sit at 0: keep them apart by
        // giving them their file offsets as addresses.
        .map(|mut s| {
            if elf.header.e_type == ET_REL {
                s.address = s.offset.unwrap_or(0);
            }
            s
        })
        .collect();
    let entry = (elf.entry != 0).then_some(elf.entry);
    let mut image = Image::new(
        Format::Elf,
        arch,
        if elf.is_64 { 64 } else { 32 },
        kind.to_string(),
        entry,
        0,
        sections,
        bytes.to_vec(),
    );
    image.libraries = elf.libraries.iter().map(|l| l.to_string()).collect();

    let mut imports: Vec<Import> = Vec::new();
    let mut by_name: HashMap<String, usize> = HashMap::new();
    let mut import = |imports: &mut Vec<Import>, name: &str| {
        by_name.entry(name.to_string()).or_insert_with(|| {
            imports.push(Import {
                name: name.to_string(),
                library: None,
                addresses: Vec::new(),
            });
            imports.len() - 1
        });
    };
    for sym in elf.syms.iter() {
        // `.L` names are the assembler's local labels.
        let Some(name) = elf
            .strtab
            .get_at(sym.st_name)
            .filter(|n| !n.is_empty() && !n.starts_with(".L"))
        else {
            continue;
        };
        if sym.st_shndx == 0 {
            // An object file's calls out are its undefined symbols.
            if elf.header.e_type == ET_REL && matches!(sym.st_bind(), STB_GLOBAL | STB_WEAK) {
                import(&mut imports, name);
            }
            continue;
        }
        if sym.st_type() > STT_FUNC {
            continue;
        }
        let address = if elf.header.e_type == ET_REL {
            elf.section_headers
                .get(sym.st_shndx)
                .map(|s| s.sh_offset + sym.st_value)
                .unwrap_or(sym.st_value)
        } else {
            sym.st_value
        };
        image.symbols.push(Symbol {
            name: name.to_string(),
            address,
            size: (sym.st_size > 0).then_some(sym.st_size),
            global: matches!(sym.st_bind(), STB_GLOBAL | STB_WEAK),
            function: sym.st_type() == STT_FUNC,
        });
    }
    for sym in elf.dynsyms.iter() {
        let Some(name) = elf.dynstrtab.get_at(sym.st_name).filter(|n| !n.is_empty()) else {
            continue;
        };
        if sym.st_shndx == 0 {
            import(&mut imports, name);
        } else if matches!(sym.st_bind(), STB_GLOBAL | STB_WEAK) {
            image.exports.push(Symbol {
                name: name.to_string(),
                address: sym.st_value,
                size: (sym.st_size > 0).then_some(sym.st_size),
                global: true,
                function: sym.st_type() == STT_FUNC,
            });
        }
    }
    for reloc in elf.pltrelocs.iter().chain(elf.dynrelas.iter()) {
        let Some(sym) = elf.dynsyms.get(reloc.r_sym) else {
            continue;
        };
        let Some(name) = elf.dynstrtab.get_at(sym.st_name) else {
            continue;
        };
        if let Some(index) = by_name.get(name) {
            imports[*index].addresses.push(reloc.r_offset);
        }
    }
    image.imports = imports;
    image.facts.pie = Some(elf.header.e_type == ET_DYN && has_interp);
    image.facts.nx = elf
        .program_headers
        .iter()
        .find(|p| p.p_type == PT_GNU_STACK)
        .map(|p| p.p_flags & PF_X == 0);
    image.facts.stripped = elf.syms.is_empty();
    image.index();
    image
}
