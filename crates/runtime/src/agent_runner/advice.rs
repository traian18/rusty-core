//! Asking the run's own model for the supervisor's advice.

use rusty_protocol::commands::AgentCommand;
use rusty_protocol::effects::AdviceRequest;

use super::mailbox::deliver;
use super::AgentRunner;

impl AgentRunner {
    /// Runs the review off the mailbox loop, on the run's own backend (so the
    /// context it assembles, and the provider's prompt cache, are the run's),
    /// and reports the advice back as `AdviceReady`.
    pub(super) fn advise(&mut self, request: AdviceRequest) {
        let token = self.cancel.child_token();
        if let Some(previous) = self.advice_tokens.insert(request.run_id, token.clone()) {
            previous.cancel();
        }
        let backend = self.backend.clone();
        let commands = self.task.commands_tx.clone();
        tokio::spawn(async move {
            let (advice, usage) =
                crate::supervisor::ask(backend.as_ref(), request.execution, token.clone()).await;
            // A cancelled review still spent its request: report it so usage
            // stays truthful (the core ignores the stale advice).
            if token.is_cancelled() && usage.is_none() {
                return;
            }
            let ready = AgentCommand::AdviceReady {
                run_id: request.run_id,
                attempt: request.attempt,
                advice,
                usage,
            };
            deliver(&commands, ready).await;
        });
    }
}
