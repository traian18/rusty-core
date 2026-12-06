//! Steering: a message the user sends while a run is working joins the conversation at the run's
//! next step, and the run carries on with it.
//!
//! The next step is the next model request: once every pending tool call has returned (a user
//! message may not sit between a tool call and its result), or, when the model has just given its
//! final answer, in place of finishing. A run that is cancelled or fails drops what it had not
//! delivered, and a steer that arrives with no run active is dropped too (the run it was meant for
//! has just ended; starting a new one nobody follows would be worse). The host still has those
//! messages: any it saw no `UserInputDelivered` for, it gives back to the user.

use rusty_protocol::commands::UserInput;
use rusty_protocol::effects::AgentEffect;
use rusty_protocol::events::AgentEvent;
use rusty_protocol::messages::{AgentMessage, ContentBlock, MessageRole};

use super::run_start::{attachment_to_content_block, validate_attachments};
use crate::agent::Agent;

impl Agent {
    /// Holds the message for the run's next step. With no run active it is dropped (see above).
    pub(super) fn steer(&mut self, input: UserInput) -> Vec<AgentEffect> {
        if self.state.active_run.is_none() {
            return Vec::new();
        }
        if let Err(error) = validate_attachments(&input.attachments) {
            return self.fail("ATTACHMENT_TOO_LARGE", error);
        }
        self.state.pending_steers.push_back(input);
        Vec::new()
    }

    pub(super) fn has_pending_steers(&self) -> bool {
        self.state.active_run.is_some() && !self.state.pending_steers.is_empty()
    }

    /// Adds the waiting steer messages to the conversation, in the order they were sent. Call it
    /// only where a user message is valid: no tool call is waiting for its result.
    pub(super) fn deliver_steers(&mut self) -> Vec<AgentEffect> {
        if self.state.active_run.is_none() || !self.state.pending_tools.is_empty() {
            return Vec::new();
        }
        let mut effects = Vec::new();
        while let Some(input) = self.state.pending_steers.pop_front() {
            let message_id = self.next_message_id();
            let created_at = self.next_timestamp();
            let text = input.text;
            let mut content = vec![ContentBlock::Text { text: text.clone() }];
            content.extend(
                input
                    .attachments
                    .into_iter()
                    .map(attachment_to_content_block),
            );
            self.state.messages.push(AgentMessage {
                id: message_id,
                role: MessageRole::User,
                content,
                created_at,
            });
            effects.push(AgentEffect::Emit {
                event: AgentEvent::UserInputDelivered { message_id, text },
            });
        }
        effects
    }

    /// The model gave its final answer but the user has steered since: the steer joins the
    /// conversation and the run takes another turn instead of finishing.
    pub(super) fn continue_for_steers(&mut self) -> Option<Vec<AgentEffect>> {
        if !self.has_pending_steers() || self.state.backend_in_flight {
            return None;
        }
        let mut effects = self.deliver_steers();
        effects.extend(self.continue_after_tools());
        Some(effects)
    }

    /// A run that ends without finishing (cancelled, failed) drops what it had not delivered.
    pub(super) fn drop_pending_steers(&mut self) {
        self.state.pending_steers.clear();
    }
}
