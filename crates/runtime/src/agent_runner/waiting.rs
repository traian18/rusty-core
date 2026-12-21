//! `agent_wait` calls, which the runner carries out itself (see
//! [`crate::wait_tool`]): off the loop, without a tool permit, ended early by
//! the user's messages.

use rusty_protocol::commands::AgentCommand;
use rusty_protocol::ids::ToolCallId;
use rusty_protocol::tools::ToolResult;

use super::mailbox::deliver;
use super::AgentRunner;
use crate::permissions::{PermissionOutcome, PermissionPolicy};
use crate::wait_tool::{self, CheckTool, Checker, ToolChecker, WaitKind, WakeReason};

impl AgentRunner {
    /// Starts the wait `call_id` asked for; its result reaches the mailbox
    /// when it ends.
    pub(super) fn execute_wait_tool(&mut self, call_id: ToolCallId, arguments: &serde_json::Value) {
        let commands = self.task.commands_tx.clone();
        let prepared = wait_tool::parse(arguments).and_then(|request| {
            let checker = match &request.kind {
                WaitKind::Timed { .. } => None,
                WaitKind::Check { check, .. } => Some(self.wait_checker(call_id, check)?),
            };
            Ok((request, checker))
        });
        let (request, checker) = match prepared {
            Ok(prepared) => prepared,
            Err(message) => {
                let result = wait_result(call_id, serde_json::Value::String(message), true);
                tokio::spawn(async move { deliver(&commands, result).await });
                return;
            }
        };
        let token = self.cancel.child_token();
        self.tool_tokens.insert(call_id, token.clone());
        let budget = self.wait_budget.clone();
        let registry = self.tool_registry.clone();
        let owner = self.task.id.to_string();
        let run = self
            .agent
            .state
            .active_run
            .map(|run| run.to_string())
            .unwrap_or_default();
        tokio::spawn(async move {
            let outcome = wait_tool::run(
                request,
                call_id.to_string(),
                owner,
                &run,
                &budget,
                checker,
                token,
            )
            .await;
            registry.note_wait(outcome.waited);
            let (output, is_error) = wait_tool::result(&outcome);
            deliver(&commands, wait_result(call_id, output, is_error)).await;
        });
    }

    /// Ends this agent's waits: the user sent a message.
    pub(super) fn wake_waits_for_message(&self) {
        wait_tool::wake_owner(
            &self.task.id.to_string(),
            WakeReason::Event("the user sent you a message".into()),
        );
    }

    /// The checker for a wait's check: the first command tool this agent may
    /// run without asking the runtime for approval. A session that may not
    /// run commands cannot run checks either.
    fn wait_checker(
        &self,
        call_id: ToolCallId,
        check: &wait_tool::CheckSpec,
    ) -> Result<Box<dyn Checker>, String> {
        let usable = |tool: CheckTool| {
            let name = tool.name();
            let allowed = matches!(
                PermissionPolicy.evaluate(&self.agent.capabilities, name),
                PermissionOutcome::Allow
            ) && self.agent.state.behavior.profile.allows_tool(name);
            allowed
                .then(|| self.tool_registry.get_executor(name))
                .flatten()
                .map(|executor| (tool, executor))
        };
        let (tool, executor) = CheckTool::ALL.into_iter().find_map(usable).ok_or(
            "This session may not run commands, so agent_wait cannot run a check here. \
             Wait with `seconds` alone and check with the tools you have.",
        )?;
        Ok(Box::new(ToolChecker::new(
            tool,
            executor,
            check,
            self.scheduler.clone(),
            call_id.to_string(),
            self.agent.session_id.to_string(),
        )))
    }
}

fn wait_result(call_id: ToolCallId, output: serde_json::Value, is_error: bool) -> AgentCommand {
    AgentCommand::ToolCompleted {
        call_id,
        result: ToolResult {
            call_id,
            output,
            is_error,
            hints: Vec::new(),
        },
    }
}
