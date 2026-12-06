//! Looking at a stopped program: its stack, variables, expressions, and for
//! binaries its instructions and memory.

use base64::Engine;
use serde::Serialize;
use serde_json::{json, Value};

use super::DebugSession;

/// Variables listed per scope or expansion, at most.
const MAX_VARIABLES: usize = 60;
/// Memory read at once, at most.
pub const MAX_MEMORY_BYTES: u64 = 4096;
/// Instructions disassembled at once, at most.
pub const MAX_INSTRUCTIONS: i64 = 200;

#[derive(Debug, Clone, Serialize)]
pub struct Frame {
    /// The index the tool uses (0 is the innermost frame).
    pub index: usize,
    #[serde(skip)]
    pub id: i64,
    pub name: String,
    /// `path:line`, or the module or address when there is no source.
    pub location: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instruction: Option<String>,
}

impl DebugSession {
    fn require_stopped(&self) -> Result<(), String> {
        if self.state.run_state().is_stopped() {
            Ok(())
        } else {
            Err(
                "the program is not stopped: set a breakpoint and wait for it, or pause it"
                    .to_string(),
            )
        }
    }

    /// The stopped thread's innermost `levels` frames.
    pub async fn stack(&mut self, levels: usize) -> Result<Vec<Frame>, String> {
        self.require_stopped()?;
        let thread = self.thread().await?;
        let body = self
            .request(
                "stackTrace",
                json!({ "threadId": thread, "startFrame": 0, "levels": levels }),
            )
            .await?;
        let frames: Vec<Frame> = body["stackFrames"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
            .map(|(index, frame)| Frame {
                index,
                id: frame["id"].as_i64().unwrap_or_default(),
                name: frame["name"].as_str().unwrap_or("?").to_string(),
                location: location(frame),
                instruction: frame["instructionPointerReference"]
                    .as_str()
                    .map(str::to_string),
            })
            .collect();
        self.frames = frames.clone();
        Ok(frames)
    }

    async fn frame(&mut self, index: usize) -> Result<Frame, String> {
        if self.frames.len() <= index {
            self.stack(index.max(19) + 1).await?;
        }
        self.frames
            .get(index)
            .cloned()
            .ok_or_else(|| format!("there is no frame {index}"))
    }

    /// The scopes of frame `index` with their variables, or the children of
    /// a variable when `reference` is given.
    pub async fn variables(
        &mut self,
        index: usize,
        reference: Option<i64>,
    ) -> Result<Value, String> {
        self.require_stopped()?;
        if let Some(reference) = reference {
            return self
                .children(reference)
                .await
                .map(|vars| json!({ "variables": vars }));
        }
        let frame = self.frame(index).await?;
        let scopes = self
            .request("scopes", json!({ "frameId": frame.id }))
            .await?;
        let mut listed = Vec::new();
        for scope in scopes["scopes"].as_array().into_iter().flatten() {
            let name = scope["name"].as_str().unwrap_or("?");
            let expensive = scope["expensive"].as_bool() == Some(true);
            let reference = scope["variablesReference"].as_i64().unwrap_or(0);
            if expensive || name.eq_ignore_ascii_case("registers") {
                listed.push(json!({ "scope": name, "reference": reference, "note": "not listed: pass reference to expand" }));
                continue;
            }
            listed.push(json!({ "scope": name, "variables": self.children(reference).await? }));
        }
        Ok(json!({ "frame": frame.name, "scopes": listed }))
    }

    async fn children(&self, reference: i64) -> Result<Vec<Value>, String> {
        let body = self
            .request("variables", json!({ "variablesReference": reference }))
            .await?;
        let all = body["variables"].as_array().cloned().unwrap_or_default();
        let mut shown: Vec<Value> = all
            .iter()
            .take(MAX_VARIABLES)
            .map(|v| {
                let mut shown = json!({
                    "name": v["name"],
                    "value": v["value"],
                });
                if let Some(kind) = v["type"].as_str() {
                    shown["type"] = json!(kind);
                }
                if v["variablesReference"].as_i64().unwrap_or(0) > 0 {
                    shown["reference"] = v["variablesReference"].clone();
                }
                shown
            })
            .collect();
        if all.len() > MAX_VARIABLES {
            shown.push(json!({ "note": format!("{} more not shown", all.len() - MAX_VARIABLES) }));
        }
        Ok(shown)
    }

    /// Evaluates `expression` in frame `index`.
    pub async fn evaluate(&mut self, expression: &str, index: usize) -> Result<Value, String> {
        self.require_stopped()?;
        let frame = self.frame(index).await?;
        let body = self
            .request(
                "evaluate",
                json!({ "expression": expression, "frameId": frame.id, "context": "repl" }),
            )
            .await?;
        let mut result = json!({ "result": body["result"] });
        if let Some(kind) = body["type"].as_str() {
            result["type"] = json!(kind);
        }
        if body["variablesReference"].as_i64().unwrap_or(0) > 0 {
            result["reference"] = body["variablesReference"].clone();
        }
        Ok(result)
    }

    /// `count` instructions from `address` (default: where frame 0 is),
    /// starting `offset` instructions before or after it.
    pub async fn disassemble(
        &mut self,
        address: Option<String>,
        offset: i64,
        count: i64,
    ) -> Result<Value, String> {
        if !self.supports("supportsDisassembleRequest") {
            return Err(format!(
                "the {} adapter cannot disassemble",
                self.kind.as_str()
            ));
        }
        let address = match address {
            Some(address) => address,
            None => {
                self.require_stopped()?;
                self.frame(0)
                    .await?
                    .instruction
                    .ok_or("frame 0 has no instruction address; pass address")?
            }
        };
        let body = self
            .request(
                "disassemble",
                json!({
                    "memoryReference": address,
                    "instructionOffset": offset,
                    "instructionCount": count.clamp(1, MAX_INSTRUCTIONS),
                    "resolveSymbols": true,
                }),
            )
            .await?;
        let lines: Vec<String> = body["instructions"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|i| {
                let mut line = format!(
                    "{}  {}",
                    i["address"].as_str().unwrap_or("?"),
                    i["instruction"].as_str().unwrap_or("")
                );
                if let Some(symbol) = i["symbol"].as_str() {
                    line.push_str(&format!("  ; {symbol}"));
                }
                line
            })
            .collect();
        Ok(json!({ "address": address, "instructions": lines }))
    }

    /// `count` bytes at `address`, as a hex dump.
    pub async fn read_memory(
        &mut self,
        address: &str,
        offset: i64,
        count: u64,
    ) -> Result<Value, String> {
        if !self.supports("supportsReadMemoryRequest") {
            return Err(format!(
                "the {} adapter cannot read memory",
                self.kind.as_str()
            ));
        }
        let body = self
            .request(
                "readMemory",
                json!({
                    "memoryReference": address,
                    "offset": offset,
                    "count": count.clamp(1, MAX_MEMORY_BYTES),
                }),
            )
            .await?;
        let data = body["data"].as_str().unwrap_or_default();
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|e| format!("the adapter sent unreadable memory: {e}"))?;
        let start = body["address"].as_str().unwrap_or(address);
        Ok(json!({ "address": start, "bytes": bytes.len(), "dump": hex_dump(&bytes) }))
    }
}

fn location(frame: &Value) -> String {
    match (frame["source"]["path"].as_str(), frame["line"].as_u64()) {
        (Some(path), Some(line)) if line > 0 => format!("{path}:{line}"),
        _ => frame["moduleId"]
            .as_str()
            .map(str::to_string)
            .or_else(|| {
                frame["instructionPointerReference"]
                    .as_str()
                    .map(str::to_string)
            })
            .unwrap_or_else(|| "unknown".to_string()),
    }
}

/// Sixteen bytes a row: offset, hex, printable text.
pub fn hex_dump(bytes: &[u8]) -> Vec<String> {
    bytes
        .chunks(16)
        .enumerate()
        .map(|(row, chunk)| {
            let hex: Vec<String> = chunk.iter().map(|b| format!("{b:02x}")).collect();
            let text: String = chunk
                .iter()
                .map(|&b| {
                    if b.is_ascii_graphic() || b == b' ' {
                        b as char
                    } else {
                        '.'
                    }
                })
                .collect();
            format!("{:04x}  {:<47}  {text}", row * 16, hex.join(" "))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_dumps_show_offsets_hex_and_text() {
        let dump = hex_dump(b"GET /login HTTP/1.1\r\n");
        assert_eq!(dump.len(), 2);
        assert!(dump[0].starts_with("0000  47 45 54 20"));
        assert!(dump[0].ends_with("GET /login HTTP/"));
        assert!(dump[1].starts_with("0010  31 2e 31 0d 0a"));
        assert!(dump[1].ends_with("1.1.."));
    }

    #[test]
    fn frames_without_source_show_their_module_or_address() {
        assert_eq!(
            location(&json!({"source": {"path": "/a.c"}, "line": 3})),
            "/a.c:3"
        );
        assert_eq!(
            location(&json!({"moduleId": "libsystem_c.dylib", "line": 0})),
            "libsystem_c.dylib"
        );
        assert_eq!(
            location(&json!({"instructionPointerReference": "0x1000"})),
            "0x1000"
        );
    }
}
