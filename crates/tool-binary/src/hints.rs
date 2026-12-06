//! What a binary was likely written in, and whether it defends itself
//! (encryption, packing, anti-debugging): the signs an investigation needs
//! before it decides how to look further.

use memchr::memmem;
use serde::Serialize;

use crate::image::{Format, Image};

#[derive(Debug, Default, Serialize)]
pub struct Hints {
    pub languages: Vec<String>,
    /// Signs the binary resists analysis. Non-empty means: stop and report.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub protections: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

const ANTI_DEBUG: [&str; 6] = [
    "ptrace",
    "IsDebuggerPresent",
    "CheckRemoteDebuggerPresent",
    "NtQueryInformationProcess",
    "NtSetInformationThread",
    "ZwQueryInformationProcess",
];

pub fn hints(image: &Image) -> Hints {
    let mut hints = Hints::default();
    let has_section = |part: &str| image.sections.iter().any(|s| s.name.contains(part));
    let has_library = |part: &str| image.libraries.iter().any(|l| l.contains(part));
    let has_symbol = |test: &dyn Fn(&str) -> bool| {
        image
            .symbols
            .iter()
            .chain(&image.exports)
            .any(|s| test(&s.name))
            || image.imports.iter().any(|i| test(&i.name))
    };
    let has_bytes = |needle: &[u8]| memmem::find(&image.bytes, needle).is_some();

    let mut language = |name: &str, yes: bool| {
        if yes {
            hints.languages.push(name.to_string());
        }
    };
    language(
        "Go",
        has_section("gopclntab")
            || has_section("go.buildinfo")
            || has_section("go_buildinfo")
            || has_symbol(&|n| n.ends_with("runtime.main")),
    );
    language(
        "Rust",
        has_symbol(&|n| n.contains("rust_begin_unwind") || n.contains("rust_panic"))
            || has_bytes(b"/rustc/"),
    );
    language(
        "Swift",
        has_section("__swift5") || has_library("libswiftCore"),
    );
    language(
        "Objective-C",
        has_section("__objc_classlist") || has_section("__objc_methname"),
    );
    language(
        "C++",
        has_library("libc++")
            || has_library("libstdc++")
            || has_library("MSVCP")
            || has_symbol(&|n| n.starts_with("__Z") || n.starts_with("_Z")),
    );
    language(".NET", image.facts.dotnet);
    language(
        "Python (PyInstaller)",
        has_bytes(b"MEI\x0c\x0b\x0a\x0b\x0e") || has_bytes(b"pyi-runtime-tmpdir"),
    );
    language(
        "Python (embedded)",
        has_library("Python.framework") || has_library("libpython") || has_library("python3"),
    );
    language("Electron", has_library("Electron Framework"));
    language(
        "Qt",
        has_library("QtCore") || has_library("Qt5Core") || has_library("Qt6Core"),
    );
    if hints.languages.is_empty() {
        hints
            .languages
            .push("C or C-like (no runtime markers found)".to_string());
    }

    if image.facts.encrypted {
        hints.protections.push("encrypted (LC_ENCRYPTION_INFO, App Store FairPlay): the code on disk is not the code that runs".into());
    }
    if has_section("UPX") || has_bytes(b"UPX!") {
        hints
            .protections
            .push("packed with UPX: the code is unpacked at run time".into());
    } else if let Some(entropy) = code_entropy(image).filter(|e| *e > 7.2) {
        hints.protections.push(format!(
            "code entropy {entropy:.2} of 8: packed or encrypted code"
        ));
    }
    let anti: Vec<&str> = image
        .imports
        .iter()
        .map(|i| i.name.trim_start_matches('_'))
        .filter(|n| ANTI_DEBUG.contains(n))
        .collect();
    if !anti.is_empty() {
        hints.protections.push(format!(
            "imports {} (used to detect or block debuggers)",
            anti.join(", ")
        ));
    }
    if image
        .sections
        .iter()
        .any(|s| s.segment.as_deref() == Some("__RESTRICT"))
    {
        hints
            .notes
            .push("__RESTRICT segment: dyld ignores DYLD_* environment variables for it".into());
    }
    if image.facts.stripped {
        let names = if image.format == Format::MachO && !image.function_starts.is_empty() {
            "functions are named sub_<address> from LC_FUNCTION_STARTS"
        } else {
            "functions have no names; find them from strings and imports"
        };
        hints.notes.push(format!("stripped: {names}"));
    }
    hints
}

/// Shannon entropy (bits per byte) of the code, sampled up to 4 MiB.
fn code_entropy(image: &Image) -> Option<f64> {
    let mut counts = [0u64; 256];
    let mut total = 0u64;
    for section in image.code_sections() {
        let start = section.offset? as usize;
        let end = (start + section.file_size as usize)
            .min(image.bytes.len())
            .min(start + (4 << 20));
        for byte in image.bytes.get(start..end)? {
            counts[*byte as usize] += 1;
            total += 1;
        }
    }
    if total < 4096 {
        return None;
    }
    let entropy = counts
        .iter()
        .filter(|c| **c > 0)
        .map(|c| {
            let p = *c as f64 / total as f64;
            -p * p.log2()
        })
        .sum();
    Some(entropy)
}
