//! Replays stored trajectories (`.rusty/observability/trajectories/*.jsonl`)
//! through the run monitor and the approach guide triggers (spec 0003, S1),
//! and prints one JSON line per agent session that ran a check: how often
//! one check failed, and when each guide would have been handed over. A
//! summary goes to stderr. No model is called.
//!
//! The triggers come from the bundled guides (`crates/skills/bundled`), and
//! delivery follows the run's rules: the best not-yet-delivered guide per
//! moment (priority, then id), once per run, at most 3 guides and 3,000
//! tokens. Signals from a model request wait for the next tool result, as in
//! agent-core. `--labels FILE` reads `{trace, agent, label}` lines (the
//! Phase 0 labels) and adds a summary of the `bad` sessions.
//!
//! `cargo run -p rusty-agent-core --example approach_replay -- [--labels FILE] DIR... > out.jsonl`

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;

use rusty_supervision::{is_check, preview_text, prompt_tokens, Limits, MonitorState, Signal};
use serde_json::{json, Value};

const MAX_DELIVERIES: usize = 3;
const MAX_TOKENS: usize = 3_000;
/// The guide S1 is about.
const DEBUG_GUIDE: &str = "debug-failing-check";

struct Guide {
    id: String,
    signals: Vec<String>,
    priority: i64,
    tokens: usize,
}

/// The bundled guides' signal triggers, priority and size.
fn bundled_guides() -> Vec<Guide> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../skills/bundled");
    let mut guides: Vec<Guide> = std::fs::read_dir(&root)
        .expect("the bundled guides folder")
        .flatten()
        .filter_map(|entry| std::fs::read_to_string(entry.path().join("SKILL.md")).ok())
        .filter_map(|text| {
            let (front, body) = text.strip_prefix("---\n")?.split_once("\n---\n")?;
            let field = |name: &str| {
                front
                    .lines()
                    .find_map(|line| line.strip_prefix(&format!("{name}:")))
                    .map(str::trim)
                    .unwrap_or_default()
                    .to_owned()
            };
            let signals = field("triggers")
                .trim_matches(|c| c == '[' || c == ']')
                .split(',')
                .filter_map(|trigger| trigger.trim().strip_prefix("signal:").map(str::to_owned))
                .collect();
            Some(Guide {
                id: field("name"),
                signals,
                priority: field("priority").parse().unwrap_or(50),
                tokens: body.len().div_ceil(4),
            })
        })
        .collect();
    guides.sort_by(|a, b| b.priority.cmp(&a.priority).then_with(|| a.id.cmp(&b.id)));
    guides
}

#[derive(Default)]
struct Session {
    monitor: MonitorState,
    calls: u64,
    pending: HashMap<String, (String, Value)>,
    held: Vec<String>,
    delivered: Vec<Value>,
    delivered_ids: HashSet<String>,
    tokens: usize,
    withheld: Vec<String>,
    /// Failures per check (by its arguments), and the call index of each.
    check_failures: HashMap<String, Vec<u64>>,
}

impl Session {
    fn deliver(&mut self, guides: &[Guide], kinds: &[String], check: Option<&str>) {
        if kinds.is_empty() {
            return;
        }
        let Some(guide) = guides.iter().find(|guide| {
            !self.delivered_ids.contains(&guide.id)
                && guide.signals.iter().any(|signal| kinds.contains(signal))
        }) else {
            return;
        };
        if self.delivered.len() >= MAX_DELIVERIES || self.tokens + guide.tokens > MAX_TOKENS {
            if !self.withheld.contains(&guide.id) {
                self.withheld.push(guide.id.clone());
            }
            return;
        }
        let failures = check
            .and_then(|key| self.check_failures.get(key))
            .map_or(0, Vec::len);
        self.delivered_ids.insert(guide.id.clone());
        self.tokens += guide.tokens;
        self.delivered.push(json!({
            "id": guide.id,
            "call": self.calls,
            "check_failures": failures,
            "signals": kinds,
        }));
    }

    /// The call index of the third repeat (fourth failure) of the check
    /// that failed most, if one got that far.
    fn third_repeat(&self) -> Option<u64> {
        self.check_failures
            .values()
            .filter_map(|calls| calls.get(3).copied())
            .min()
    }

    fn most_failures(&self) -> usize {
        self.check_failures
            .values()
            .map(Vec::len)
            .max()
            .unwrap_or(0)
    }

    fn debug_guide_call(&self) -> Option<u64> {
        self.delivered
            .iter()
            .find(|delivery| delivery["id"] == DEBUG_GUIDE)
            .and_then(|delivery| delivery["call"].as_u64())
    }
}

fn names(signals: &[Signal]) -> Vec<String> {
    signals
        .iter()
        .map(|signal| signal.kind.as_str().to_owned())
        .collect()
}

#[derive(Default)]
struct Tally {
    sessions: usize,
    repeated: usize,
    reached_third: usize,
    before_third: usize,
    any_debug_guide: usize,
    on_third_or_later: usize,
}

impl Tally {
    fn add(&mut self, session: &Session) {
        self.sessions += 1;
        if session.most_failures() >= 3 {
            self.repeated += 1;
        }
        let guide = session.debug_guide_call();
        if guide.is_some() {
            self.any_debug_guide += 1;
        }
        if let Some(third) = session.third_repeat() {
            self.reached_third += 1;
            match guide {
                Some(call) if call < third => self.before_third += 1,
                Some(_) => self.on_third_or_later += 1,
                None => {}
            }
        }
    }

    fn report(&self, name: &str) -> String {
        let share = |part: usize, whole: usize| {
            if whole == 0 {
                "—".to_owned()
            } else {
                format!("{:.0}%", 100.0 * part as f64 / whole as f64)
            }
        };
        format!(
            "{name}: {} sessions with a failed check; {} failed one check 3+ times; {} reached its third repeat (4th failure). \
             Debug guide before the third repeat: {} of {} ({}); at or after it: {}; delivered at all: {}.",
            self.sessions,
            self.repeated,
            self.reached_third,
            self.before_third,
            self.reached_third,
            share(self.before_third, self.reached_third),
            self.on_third_or_later,
            self.any_debug_guide,
        )
    }
}

fn read_labels(path: &str) -> HashMap<(String, String), String> {
    let text = std::fs::read_to_string(path).expect("the labels file");
    text.lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter_map(|row| {
            Some((
                (
                    row["trace"].as_str()?.to_owned(),
                    row["agent"].as_str()?.to_owned(),
                ),
                row["label"].as_str()?.to_owned(),
            ))
        })
        .collect()
}

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let labels = args
        .iter()
        .position(|arg| arg == "--labels")
        .map(|at| {
            let path = args.remove(at + 1);
            args.remove(at);
            read_labels(&path)
        })
        .unwrap_or_default();
    if args.is_empty() {
        eprintln!("usage: approach_replay [--labels FILE] TRAJECTORY_DIR...");
        std::process::exit(2);
    }
    let guides = bundled_guides();
    let limits = Limits::run();
    let mut out = std::io::stdout().lock();
    let mut all = Tally::default();
    let mut bad = Tally::default();
    let mut files: Vec<_> = args
        .iter()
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
                    let check = is_check(&name).then(|| arguments.to_string());
                    if let (Some(key), true) = (&check, failed) {
                        let calls = session.calls;
                        session
                            .check_failures
                            .entry(key.clone())
                            .or_default()
                            .push(calls);
                    }
                    let signals = session
                        .monitor
                        .on_tool_result(&limits, &name, &arguments, failed, &text);
                    let mut kinds = std::mem::take(&mut session.held);
                    kinds.extend(names(&signals));
                    session.deliver(&guides, &kinds, check.as_deref());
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
                    session.held.extend(names(&signals));
                }
                _ => {}
            }
        }
        for (agent, session) in sessions {
            if session.check_failures.is_empty() {
                continue;
            }
            all.add(&session);
            let label = labels.get(&(trace.clone(), agent.clone())).cloned();
            if label.as_deref() == Some("bad") {
                bad.add(&session);
            }
            let line = json!({
                "trace": trace,
                "agent": agent,
                "label": label,
                "calls": session.calls,
                "most_check_failures": session.most_failures(),
                "third_repeat_call": session.third_repeat(),
                "delivered": session.delivered,
                "withheld": session.withheld,
            });
            let _ = writeln!(out, "{line}");
        }
    }
    eprintln!("{}", all.report("all sessions"));
    if !labels.is_empty() {
        eprintln!("{}", bad.report("bad sessions (Phase 0 labels)"));
    }
}
