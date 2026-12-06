//! Who signed a macOS binary and what it is entitled to, from `codesign`:
//! whether a debugger may attach (hardened runtime, `get-task-allow`) and
//! what the app may do (sandbox, library validation).

use std::path::Path;
use std::sync::OnceLock;

use regex::Regex;
use serde::Serialize;
use tokio::process::Command;

#[derive(Debug, Default, Serialize)]
pub struct Signature {
    pub signed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub identifier: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub team: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub authorities: Vec<String>,
    pub adhoc: bool,
    pub hardened_runtime: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub entitlements: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

pub async fn read(path: &Path) -> Result<Signature, String> {
    if !cfg!(target_os = "macos") {
        return Err(
            "codesign is macOS only; for a PE file, info says whether a certificate is embedded"
                .into(),
        );
    }
    let out = Command::new("codesign")
        .args(["-dvvv", "--entitlements", "-", "--xml"])
        .arg(path)
        .output()
        .await
        .map_err(|e| format!("could not run codesign: {e}"))?;
    Ok(parse(
        &String::from_utf8_lossy(&out.stderr),
        &String::from_utf8_lossy(&out.stdout),
    ))
}

fn key_pattern() -> &'static Regex {
    static KEY: OnceLock<Regex> = OnceLock::new();
    KEY.get_or_init(|| {
        Regex::new(r"<key>([^<]+)</key>\s*<(true|false|string|array|dict)").expect("key")
    })
}

pub fn parse(details: &str, entitlements: &str) -> Signature {
    let mut signature = Signature::default();
    if details.contains("not signed at all") {
        signature.notes.push(
            "not signed: it runs only where unsigned code may (local builds, SIP off)".into(),
        );
        return signature;
    }
    signature.signed = details.contains("CodeDirectory");
    for line in details.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key {
            "Identifier" => signature.identifier = Some(value.to_string()),
            "TeamIdentifier" if value != "not set" => signature.team = Some(value.to_string()),
            "Authority" => signature.authorities.push(value.to_string()),
            "Signature" if value == "adhoc" => signature.adhoc = true,
            "CodeDirectory v" => {
                signature.hardened_runtime =
                    value.contains("(runtime") || value.contains(",runtime")
            }
            _ => {}
        }
    }
    for found in key_pattern().captures_iter(entitlements) {
        let key = &found[1];
        let enabled = &found[2] != "false";
        if enabled {
            signature.entitlements.push(key.to_string());
        }
    }
    let has = |key: &str| signature.entitlements.iter().any(|e| e == key);
    if has("com.apple.security.get-task-allow") {
        signature
            .notes
            .push("get-task-allow: a debugger may attach".into());
    } else if signature.hardened_runtime {
        signature
            .notes
            .push("hardened runtime without get-task-allow: a debugger cannot attach (re-sign a copy for local analysis)".into());
    }
    if has("com.apple.security.cs.disable-library-validation") {
        signature
            .notes
            .push("disable-library-validation: it loads libraries signed by anyone".into());
    }
    if has("com.apple.security.app-sandbox") {
        signature
            .notes
            .push("sandboxed: files and network are limited to its entitlements".into());
    }
    signature
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_codesign_details_and_entitlements() {
        let details = "Identifier=com.example.app\nCodeDirectory v=20500 size=1 flags=0x10000(runtime) hashes=1\n\
                       Authority=Developer ID Application: Example (ABCDE12345)\nTeamIdentifier=ABCDE12345\n";
        let entitlements = "<plist><dict><key>com.apple.security.app-sandbox</key><true/>\
                            <key>com.apple.security.get-task-allow</key><false/></dict></plist>";
        let signature = parse(details, entitlements);
        assert!(signature.signed && signature.hardened_runtime && !signature.adhoc);
        assert_eq!(signature.team.as_deref(), Some("ABCDE12345"));
        assert_eq!(signature.entitlements, ["com.apple.security.app-sandbox"]);
        assert!(signature.notes.iter().any(|n| n.contains("cannot attach")));
    }

    #[test]
    fn an_unsigned_binary_says_so() {
        let signature = parse("prog: code object is not signed at all", "");
        assert!(!signature.signed);
        assert_eq!(signature.notes.len(), 1);
    }
}
