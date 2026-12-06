//! The breakpoints and logpoints the session has set. DAP replaces a whole
//! set per request (every breakpoint of one file, all function breakpoints,
//! all instruction breakpoints), so the full sets are kept here and resent.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::{json, Value};

/// A breakpoint, or a logpoint when `log_message` is set (it prints the
/// message, with `{expression}` parts evaluated, and does not stop).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SourcePoint {
    pub line: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log_message: Option<String>,
}

/// A function breakpoint (`connect`, `MyClass::save`) or an instruction
/// breakpoint (an address), by what it is set on.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NamedPoint {
    pub target: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
}

#[derive(Debug, Default)]
pub struct Breakpoints {
    files: BTreeMap<PathBuf, Vec<SourcePoint>>,
    functions: Vec<NamedPoint>,
    instructions: Vec<NamedPoint>,
}

/// What the adapter said about one breakpoint it was given.
#[derive(Debug, Clone, Serialize)]
pub struct Verified {
    pub at: String,
    pub verified: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

impl Breakpoints {
    /// Adds `point` to `file`, replacing one already on that line.
    pub fn add_source(&mut self, file: &Path, point: SourcePoint) {
        let points = self.files.entry(file.to_path_buf()).or_default();
        points.retain(|p| p.line != point.line);
        points.push(point);
    }

    /// Removes the point on `line`, or every point in `file`.
    pub fn remove_source(&mut self, file: &Path, line: Option<u32>) {
        if let Some(points) = self.files.get_mut(file) {
            points.retain(|p| line.is_some_and(|line| p.line != line));
        }
    }

    pub fn source_files(&self) -> Vec<PathBuf> {
        self.files.keys().cloned().collect()
    }

    pub fn add_function(&mut self, point: NamedPoint) {
        self.functions.retain(|p| p.target != point.target);
        self.functions.push(point);
    }

    pub fn add_instruction(&mut self, point: NamedPoint) {
        self.instructions.retain(|p| p.target != point.target);
        self.instructions.push(point);
    }

    pub fn clear_functions(&mut self) {
        self.functions.clear();
    }

    pub fn clear_instructions(&mut self) {
        self.instructions.clear();
    }

    pub fn has_functions(&self) -> bool {
        !self.functions.is_empty()
    }

    pub fn has_instructions(&self) -> bool {
        !self.instructions.is_empty()
    }

    /// The `setBreakpoints` arguments for `file`.
    pub fn source_arguments(&self, file: &Path) -> Value {
        let points: Vec<Value> = self
            .files
            .get(file)
            .into_iter()
            .flatten()
            .map(|p| {
                let mut point = json!({ "line": p.line });
                if let Some(condition) = &p.condition {
                    point["condition"] = json!(condition);
                }
                if let Some(message) = &p.log_message {
                    point["logMessage"] = json!(message);
                }
                point
            })
            .collect();
        json!({
            "source": { "path": file.display().to_string() },
            "breakpoints": points,
        })
    }

    pub fn function_arguments(&self) -> Value {
        let points: Vec<Value> = self
            .functions
            .iter()
            .map(|p| with_condition(json!({ "name": p.target }), &p.condition))
            .collect();
        json!({ "breakpoints": points })
    }

    pub fn instruction_arguments(&self) -> Value {
        let points: Vec<Value> = self
            .instructions
            .iter()
            .map(|p| with_condition(json!({ "instructionReference": p.target }), &p.condition))
            .collect();
        json!({ "breakpoints": points })
    }

    /// Pairs each point of `file` with what the adapter answered for it.
    pub fn verified_source(&self, file: &Path, response: &Value) -> Vec<Verified> {
        let labels = self
            .files
            .get(file)
            .into_iter()
            .flatten()
            .map(|p| {
                let kind = if p.log_message.is_some() {
                    "logpoint"
                } else {
                    "breakpoint"
                };
                format!("{kind} {}:{}", file.display(), p.line)
            })
            .collect();
        verified(labels, response)
    }

    pub fn verified_functions(&self, response: &Value) -> Vec<Verified> {
        verified(
            self.functions
                .iter()
                .map(|p| format!("function {}", p.target))
                .collect(),
            response,
        )
    }

    pub fn verified_instructions(&self, response: &Value) -> Vec<Verified> {
        verified(
            self.instructions
                .iter()
                .map(|p| format!("instruction {}", p.target))
                .collect(),
            response,
        )
    }
}

fn with_condition(mut point: Value, condition: &Option<String>) -> Value {
    if let Some(condition) = condition {
        point["condition"] = json!(condition);
    }
    point
}

fn verified(labels: Vec<String>, response: &Value) -> Vec<Verified> {
    let answers = response["breakpoints"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    labels
        .into_iter()
        .enumerate()
        .map(|(i, at)| {
            let answer = answers.get(i);
            let mut at = at;
            // The adapter may move a point to the next line with code.
            if let Some(line) = answer.and_then(|a| a["line"].as_u64()) {
                if let Some((prefix, asked)) = at.rsplit_once(':') {
                    if asked != line.to_string() {
                        at = format!("{prefix}:{line} (asked {asked})");
                    }
                }
            }
            Verified {
                at,
                verified: answer
                    .and_then(|a| a["verified"].as_bool())
                    .unwrap_or(false),
                message: answer
                    .and_then(|a| a["message"].as_str())
                    .map(str::to_string),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_holds_one_point_and_the_whole_file_is_resent() {
        let mut points = Breakpoints::default();
        let file = Path::new("/w/src/main.rs");
        points.add_source(
            file,
            SourcePoint {
                line: 10,
                condition: None,
                log_message: None,
            },
        );
        points.add_source(
            file,
            SourcePoint {
                line: 10,
                condition: None,
                log_message: Some("x={x}".into()),
            },
        );
        points.add_source(
            file,
            SourcePoint {
                line: 20,
                condition: Some("n > 3".into()),
                log_message: None,
            },
        );
        let arguments = points.source_arguments(file);
        assert_eq!(arguments["breakpoints"].as_array().unwrap().len(), 2);
        assert_eq!(arguments["breakpoints"][0]["logMessage"], "x={x}");
        assert_eq!(arguments["breakpoints"][1]["condition"], "n > 3");

        let answer = json!({"breakpoints": [{"verified": true, "line": 11}, {"verified": false, "message": "no code"}]});
        let verified = points.verified_source(file, &answer);
        assert_eq!(verified[0].at, "logpoint /w/src/main.rs:11 (asked 10)");
        assert!(!verified[1].verified);

        points.remove_source(file, Some(10));
        assert_eq!(
            points.source_arguments(file)["breakpoints"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        points.remove_source(file, None);
        assert!(points.source_arguments(file)["breakpoints"]
            .as_array()
            .unwrap()
            .is_empty());
    }
}
