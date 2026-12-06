//! The `investigation` tool. One executor per session: it remembers which
//! case the session is working (subagents spawned by the session share it),
//! and serializes every change so concurrent subagents never lose a write.

use async_trait::async_trait;
use rusty_tool_api::{
    CancellationToken, ToolDescriptor, ToolError, ToolExecutor, ToolId, ToolInput, ToolResult,
};
use serde_json::{json, Value};
use tokio::sync::Mutex;

use crate::input::{text, Input, Op};
use crate::model::{Investigation, Status};
use crate::ops::{self, Applied};
use crate::render;
use crate::rules;
use crate::store::Store;

pub const INVESTIGATION_TOOL: &str = "investigation";

pub struct InvestigationTool {
    store: Store,
    active: Mutex<Option<String>>,
}

impl InvestigationTool {
    /// Case files go under `root`, normally `<workspace>/.rusty/investigations`.
    pub fn new(root: impl Into<std::path::PathBuf>) -> Self {
        Self {
            store: Store::new(root),
            active: Mutex::new(None),
        }
    }

    async fn run(&self, input: Input) -> ToolResult {
        let now = now();
        let mut active = self.active.lock().await;
        match input.op {
            Op::List => ok(json!({ "investigations": self.store.list() })),
            Op::Start => self.start(&input, &now, &mut active),
            Op::Open => self.open(&input, &now, &mut active),
            Op::Gate => {
                let case = active.as_deref().and_then(|id| self.store.load(id).ok());
                match rules::gate(case.as_ref()) {
                    Ok(()) => ok(json!({ "status": "ok" })),
                    Err(feedback) => error(feedback),
                }
            }
            _ => {
                let Some(id) = active.clone() else {
                    return error(
                        "No investigation is open in this session: start one (op start), or \
                         open one by id (op list shows them).",
                    );
                };
                match self.store.load(&id) {
                    Ok(case) => self.change(case, &input, &now),
                    Err(e) => error(format!("Investigation {id} could not be read: {e}")),
                }
            }
        }
    }

    fn start(&self, input: &Input, now: &str, active: &mut Option<String>) -> ToolResult {
        let date = &now[..10].replace('-', "");
        let id = self
            .store
            .new_id(date, text(&input.title).unwrap_or("investigation"));
        let case = match ops::start(input, id, now) {
            Ok(case) => case,
            Err(reason) => return error(reason),
        };
        if let Err(e) = self.store.save(&case) {
            return error(format!("The case file could not be written: {e}"));
        }
        *active = Some(case.id.clone());
        board(&case, Vec::new())
    }

    fn open(&self, input: &Input, now: &str, active: &mut Option<String>) -> ToolResult {
        let Some(id) = text(&input.id)
            .map(str::to_string)
            .or_else(|| active.clone())
        else {
            return error("open needs the investigation id (op list shows them).");
        };
        let mut case = match self.store.load(&id) {
            Ok(case) => case,
            Err(e) => return error(format!("Investigation {id} could not be read: {e}")),
        };
        ops::reopen(&mut case, now);
        case.updated_at = now.to_string();
        if let Err(e) = self.store.save(&case) {
            return error(format!("The case file could not be written: {e}"));
        }
        *active = Some(case.id.clone());
        board(&case, Vec::new())
    }

    fn change(&self, mut case: Investigation, input: &Input, now: &str) -> ToolResult {
        if input.op == Op::Status {
            return board(&case, Vec::new());
        }
        if case.status == Status::Concluded {
            return error(format!(
                "Investigation {} is concluded; op open re-opens it.",
                case.id
            ));
        }
        let applied = match input.op {
            Op::Phase => ops::phase(&mut case, input, now),
            Op::Hypothesis => ops::hypothesis(&mut case, input, now),
            Op::Evidence => {
                let case_id = case.id.clone();
                ops::evidence(&mut case, input, now, |evidence_id, detail| {
                    self.store
                        .save_detail(&case_id, evidence_id, detail)
                        .map_err(|e| e.to_string())
                })
            }
            Op::Model => ops::model(&mut case, input),
            Op::Conclude => ops::conclude(&mut case, input, now),
            Op::Pause => ops::pause(&mut case, input, now),
            Op::Start | Op::Open | Op::List | Op::Status | Op::Gate => unreachable!(),
        };
        match applied {
            Applied::Refused(reason) => error(reason),
            Applied::Done { warnings } => {
                case.updated_at = now.to_string();
                match self.store.save(&case) {
                    Ok(()) => board(&case, warnings),
                    Err(e) => error(format!("The case file could not be written: {e}")),
                }
            }
        }
    }
}

#[async_trait]
impl ToolExecutor for InvestigationTool {
    fn descriptor(&self) -> ToolDescriptor {
        let schema = schemars::schema_for!(Input);
        ToolDescriptor {
            id: ToolId::new(INVESTIGATION_TOOL),
            name: INVESTIGATION_TOOL.to_string(),
            description: "The case file of a reverse-engineering or debugging investigation, kept \
                 in .rusty/investigations: the question, hypotheses (H1..), the evidence behind \
                 them (E1..) and the behaviour model. A hypothesis is confirmed only with linked \
                 evidence, and a behaviour claim only with runtime evidence. While one is open, \
                 the run cannot end until it is concluded or paused. Subagents you give this tool \
                 write to the same case."
                .to_string(),
            input_schema: serde_json::to_value(schema).unwrap_or(json!({})),
        }
    }

    async fn execute(
        &self,
        input: ToolInput,
        cancel: CancellationToken,
    ) -> Result<ToolResult, ToolError> {
        if cancel.is_cancelled() {
            return Err(ToolError::Timeout);
        }
        let input: Input = match input.parse() {
            Ok(input) => input,
            Err(e) => return Ok(error(format!("Invalid arguments: {e}"))),
        };
        Ok(self.run(input).await)
    }
}

fn board(case: &Investigation, warnings: Vec<String>) -> ToolResult {
    let mut output = json!({
        "status": "ok",
        "id": case.id,
        "board": render::board(case),
        "next": ops::next_step(case),
    });
    if !warnings.is_empty() {
        output["warnings"] = json!(warnings);
    }
    ok(output)
}

fn ok(output: Value) -> ToolResult {
    ToolResult {
        call_id: INVESTIGATION_TOOL.to_string(),
        output,
        is_error: false,
        hints: Vec::new(),
    }
}

fn error(reason: impl Into<String>) -> ToolResult {
    ToolResult {
        call_id: INVESTIGATION_TOOL.to_string(),
        output: json!({ "status": "refused", "reason": reason.into() }),
        is_error: true,
        hints: Vec::new(),
    }
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}
