//! Replays stored trajectories (`.rusty/observability/trajectories/*.jsonl`)
//! through the run monitor with the chat limits, and prints one JSON line per
//! agent session: its tool calls and every signal with the call it fired at.
//! No model is called. Used to check the monitor against the Phase 0 labels.
//!
//! `cargo run -p rusty-agent-core --example supervision_replay -- DIR... > out.jsonl`

use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Write};

use rusty_agent_core::behavior::final_status;
use rusty_supervision::{preview_text, prompt_tokens, Limits, MonitorState, Signal};
use serde_json::{json, Value};

#[derive(Default)]
struct Session {
    monitor: MonitorState,
    calls: u64,
    pending: HashMap<String, (String, Value)>,
    texts: BTreeMap<String, String>,
    last_message: Option<String>,
    finished: bool,
    fired: Vec<Value>,
}

impl Session {
    fn record(&mut self, signals: Vec<Signal>) {
        for signal in signals {
            self.fired.push(json!({
                "signal": signal.kind.as_str(),
                "level": signal.level.as_str(),
                "value": signal.value,
                "call": self.calls,
            }));
        }
    }

    fn finish(&mut self, limits: &Limits) {
        if self.finished {
            return;
        }
        self.finished = true;
        let text = self
            .last_message
            .as_ref()
            .and_then(|id| self.texts.get(id))
            .cloned()
            .unwrap_or_default();
        let signals = self.monitor.on_final_answer(limits, &final_status(&text));
        self.record(signals);
    }
}

fn main() {
    let limits = Limits::run();
    let mut out = std::io::stdout().lock();
    let mut files: Vec<_> = std::env::args()
        .skip(1)
        .flat_map(|dir| std::fs::read_dir(dir).into_iter().flatten().flatten())
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension().is_some_and(|e| e == "jsonl")
                && path.file_name().is_some_and(|n| n != "index.jsonl")
        })
        .collect();
    files.sort();
    for path in files {
        let trace = path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .split('.')
            .next()
            .unwrap()
            .to_owned();
        let Ok(file) = std::fs::File::open(&path) else {
            continue;
        };
        let mut sessions: BTreeMap<String, Session> = BTreeMap::new();
        for line in BufReader::new(file).lines().map_while(Result::ok) {
            let mut end = line.len().min(400);
            while !line.is_char_boundary(end) {
                end -= 1;
            }
            let head = &line[..end];
            if head.contains("\"ModelRequestPrepared") || head.contains("\"sessionId\"") {
                continue;
            }
            let Ok(record) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let (Some(agent), Some(source)) = (
                record.get("agentId").and_then(Value::as_str),
                record.get("source").and_then(Value::as_str),
            ) else {
                continue;
            };
            let Some(body) = record.get("payload").and_then(|p| p.get(source)) else {
                continue;
            };
            let session = sessions.entry(agent.to_owned()).or_default();
            match source {
                "ToolCallRequested" => {
                    let call = &body["call"];
                    session.pending.insert(
                        call["id"].as_str().unwrap_or_default().to_owned(),
                        (
                            call["name"].as_str().unwrap_or("?").to_owned(),
                            call["arguments"].clone(),
                        ),
                    );
                }
                "ToolCallCompleted" => {
                    let id = body["call_id"].as_str().unwrap_or_default();
                    let Some((name, arguments)) = session.pending.remove(id) else {
                        continue;
                    };
                    session.calls += 1;
                    let result = &body["result"];
                    let failed = result["has_error"].as_bool().unwrap_or(false);
                    let text = preview_text(result["output_preview"].as_str().unwrap_or_default());
                    let signals = session
                        .monitor
                        .on_tool_result(&limits, &name, &arguments, failed, &text);
                    session.record(signals);
                }
                "UsageUpdated" => {
                    let metrics = &body["usage"]["metrics"];
                    let tokens = prompt_tokens(
                        metrics["input_tokens"].as_u64(),
                        metrics["cache_read_tokens"].as_u64(),
                        metrics["cache_write_tokens"].as_u64(),
                    )
                    .unwrap_or(0);
                    let signals = session.monitor.on_request(&limits, tokens);
                    session.record(signals);
                }
                "AssistantTextDelta" => {
                    let id = body["message_id"].as_str().unwrap_or_default().to_owned();
                    session
                        .texts
                        .entry(id.clone())
                        .or_default()
                        .push_str(body["delta"].as_str().unwrap_or_default());
                    session.last_message = Some(id);
                }
                "Completed" | "Failed" => session.finish(&limits),
                _ => {}
            }
        }
        for (agent, mut session) in sessions {
            session.finish(&limits);
            if session.calls == 0 {
                continue;
            }
            let line = json!({
                "trace": trace,
                "agent": agent,
                "calls": session.calls,
                "fired": session.fired,
            });
            let _ = writeln!(out, "{line}");
        }
    }
}
