//! Each `debug` op on the live session.

use std::path::Path;
use std::time::Duration;

use serde_json::{json, Value};
use tokio_util_cancel::wait_cancellable;

use super::input::{wait_seconds, ClearTarget, DebugInput, Op, StepKind};
use super::paths::source_path;
use super::report::{output_json, report, MAX_LINES};
use crate::session::state::RunState;
use crate::session::{DebugSession, NamedPoint, Resume, SourcePoint};
use rusty_tool_api::CancellationToken;

/// Runs `input` on `session`. `Err` is a refusal the model can act on.
pub async fn run(
    session: &mut DebugSession,
    input: &DebugInput,
    workspace: &Path,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    match input.op {
        Op::Status => Ok(report(session, Vec::new()).await),
        Op::Logpoint | Op::Breakpoint => {
            let file = source_path(workspace, input.file.as_deref().ok_or("needs file")?)?;
            let line = input.line.ok_or("needs line")?;
            let log_message = if input.op == Op::Logpoint {
                if !session.supports_logpoints() {
                    return Err(format!(
                        "the {} adapter has no logpoints: set a breakpoint and evaluate at the stop instead",
                        session.kind.as_str()
                    ));
                }
                Some(input.message.clone().ok_or("a logpoint needs a message")?)
            } else {
                None
            };
            let point = SourcePoint {
                line,
                condition: input.condition.clone(),
                log_message,
            };
            session.breakpoints.add_source(&file, point);
            let points = session.sync_file(&file).await?;
            Ok(report(session, points).await)
        }
        Op::FunctionBreakpoint => {
            let name = input.name.clone().ok_or("needs the function name")?;
            session.breakpoints.add_function(NamedPoint {
                target: name,
                condition: input.condition.clone(),
            });
            let points = session.sync_functions().await?;
            Ok(report(session, points).await)
        }
        Op::InstructionBreakpoint => {
            let address = input.address.clone().ok_or("needs the address")?;
            session.breakpoints.add_instruction(NamedPoint {
                target: address,
                condition: input.condition.clone(),
            });
            let points = session.sync_instructions().await?;
            Ok(report(session, points).await)
        }
        Op::Clear => clear(session, input, workspace).await,
        Op::Continue => {
            session.resume(Resume::Continue).await?;
            wait(session, wait_seconds(input.wait_seconds, 10.0), cancel).await
        }
        Op::Step => {
            let how = match input.step.unwrap_or(StepKind::Over) {
                StepKind::Over => Resume::Over,
                StepKind::Into => Resume::Into,
                StepKind::Out => Resume::Out,
                StepKind::Instruction => Resume::Instruction,
            };
            session.resume(how).await?;
            wait(session, wait_seconds(input.wait_seconds, 10.0), cancel).await
        }
        Op::Pause => {
            session.pause().await?;
            wait(session, 5.0, cancel).await
        }
        Op::Wait => wait(session, wait_seconds(input.wait_seconds, 10.0), cancel).await,
        Op::Stack => {
            let levels = input.count.unwrap_or(20).clamp(1, 200) as usize;
            Ok(json!({ "frames": session.stack(levels).await? }))
        }
        Op::Variables => {
            session
                .variables(input.frame.unwrap_or(0), input.reference)
                .await
        }
        Op::Evaluate => {
            let expression = input.expression.as_deref().ok_or("needs an expression")?;
            session.evaluate(expression, input.frame.unwrap_or(0)).await
        }
        Op::Disassemble => {
            session
                .disassemble(
                    input.address.clone(),
                    input.offset.unwrap_or(0),
                    input.count.unwrap_or(30),
                )
                .await
        }
        Op::Memory => {
            let address = input.address.as_deref().ok_or("needs the address")?;
            let count = input.count.unwrap_or(256).max(1) as u64;
            session
                .read_memory(address, input.offset.unwrap_or(0), count)
                .await
        }
        Op::Output => {
            let output = session
                .state
                .take_output(MAX_LINES, input.filter.as_deref());
            Ok(json!({ "state": session.state.run_state(), "output": output_json(output) }))
        }
        Op::Stop => unreachable!("the tool ends the session itself"),
    }
}

async fn clear(
    session: &mut DebugSession,
    input: &DebugInput,
    workspace: &Path,
) -> Result<Value, String> {
    let points = match input.target.unwrap_or(ClearTarget::Source) {
        ClearTarget::Source => {
            let file = source_path(workspace, input.file.as_deref().ok_or("needs file")?)?;
            session.breakpoints.remove_source(&file, input.line);
            session.sync_file(&file).await?
        }
        ClearTarget::Functions => {
            session.breakpoints.clear_functions();
            session.sync_functions().await?
        }
        ClearTarget::Instructions => {
            session.breakpoints.clear_instructions();
            session.sync_instructions().await?
        }
    };
    Ok(report(session, points).await)
}

/// Waits for a stop or the end, at most `seconds`, then reports.
pub async fn wait(
    session: &mut DebugSession,
    seconds: f64,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    let state = session.state.clone();
    let settled = |run: &RunState| run.is_stopped() || run.is_over();
    let waited = wait_cancellable(
        cancel,
        state.wait_until(Duration::from_secs_f64(seconds), settled),
    )
    .await;
    if waited.is_none() {
        return Err("cancelled".to_string());
    }
    if state.run_state().is_over() {
        state.wait_ended(Duration::from_secs(2)).await;
    }
    Ok(report(session, Vec::new()).await)
}

mod tokio_util_cancel {
    use rusty_tool_api::CancellationToken;
    use std::future::Future;

    /// `future`'s result, or `None` when `cancel` fires first.
    pub async fn wait_cancellable<T>(
        cancel: &CancellationToken,
        future: impl Future<Output = T>,
    ) -> Option<T> {
        tokio::select! {
            value = future => Some(value),
            () = cancel.cancelled() => None,
        }
    }
}
