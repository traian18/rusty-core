//! Bytes into an [`Image`]: Mach-O (one slice of a universal binary), ELF
//! or PE. Anything else is refused, so the tool only ever reads executables.

mod elf;
mod macho;
mod pe;

use goblin::mach::{Mach, MachO};
use goblin::Object;

use crate::image::Image;

pub struct Parsed {
    pub image: Image,
    /// The architectures of a universal binary (one entry otherwise).
    pub arches: Vec<String>,
}

/// The architecture to read when a universal binary has several.
fn host_arch() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x86_64"
    }
}

pub fn parse(data: &[u8], want: Option<&str>) -> Result<Parsed, String> {
    let object = Object::parse(data).map_err(|e| format!("not a readable executable: {e}"))?;
    match object {
        Object::Elf(elf) => Ok(single(elf::parse(&elf, data))),
        Object::PE(pe) => Ok(single(pe::parse(&pe, data))),
        Object::Mach(Mach::Binary(macho)) => Ok(single(macho::parse(&macho, data))),
        Object::Mach(Mach::Fat(multi)) => {
            let fat = multi
                .arches()
                .map_err(|e| format!("unreadable universal binary: {e}"))?;
            let arches: Vec<String> = fat
                .iter()
                .map(|a| macho::arch_name(a.cputype, a.cpusubtype))
                .collect();
            let index = match want {
                Some(name) => arches.iter().position(|a| a == name).ok_or_else(|| {
                    format!(
                        "no {name} slice; this universal binary has {}",
                        arches.join(", ")
                    )
                })?,
                None => arches
                    .iter()
                    .position(|a| a == host_arch())
                    .or_else(|| arches.iter().position(|a| a.starts_with(host_arch())))
                    .unwrap_or(0),
            };
            let arch = fat.get(index).ok_or("empty universal binary")?;
            let start = arch.offset as usize;
            let slice = data
                .get(start..start + arch.size as usize)
                .ok_or("a universal binary slice runs past the file")?;
            let macho = MachO::parse(slice, 0)
                .map_err(|e| format!("unreadable {} slice: {e}", arches[index]))?;
            Ok(Parsed {
                image: macho::parse(&macho, slice),
                arches,
            })
        }
        Object::Archive(_) => {
            Err("a static library (.a): extract a member with `ar x` and read that".into())
        }
        _ => Err("not an executable this tool reads: Mach-O, ELF and PE only".into()),
    }
}

fn single(image: Image) -> Parsed {
    let arches = vec![image.arch.as_str().to_string()];
    Parsed { image, arches }
}
