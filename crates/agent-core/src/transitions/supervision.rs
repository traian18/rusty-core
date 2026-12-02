//! The run monitor (`rusty-supervision`) on this agent's run: tool results,
//! usage and proposed final answers feed it; what reaches a level is
//! announced as a `SupervisionSignal`, and a counter's note is added to the
//! tool result. Only when the active profile turns `supervision.monitor` on.

use rusty_protocol::effects::AgentEffect;
use rusty_protocol::events::AgentEvent;
use rusty_protocol::tools::ToolCall;
use rusty_protocol::usage::ModelUsage;
use rusty_supervision::{preview_text, prompt_tokens, Level, Limits, Signal, SignalKind};

use crate::agent::Agent;

impl Agent {
    /// The monitor's limits, when the active profile turns it on.
    fn monitor_limits(&self) -> Option<Limits> {
        self.state
            .behavior
            .profile
            .profile
            .supervision
            .as_ref()
            .filter(|settings| settings.monitor)
            .map(|_| Limits::run())
    }

    pub(super) fn monitor_enabled(&self) -> bool {
        self.monitor_limits().is_some()
    }

    /// Hands the advise-level signals to the supervisor and announces them all.
    fn route_signals(&mut self, signals: Vec<Signal>) -> Vec<AgentEffect> {
        signals
            .into_iter()
            .map(|signal| {
                match signal.kind {
                    SignalKind::TodosCancelled => {
                        self.state.behavior.run.advice.plan_dropped = true;
                    }
                    kind if signal.level == Level::Advise && !kind.is_decision_point() => {
                        self.want_background_advice(kind.as_str(), &signal.message);
                    }
                    _ => {}
                }
                signal_effect(signal)
            })
            .collect()
    }

    /// A finished tool call: notes go on the result, every signal is announced.
    pub(super) fn monitor_tool_result(
        &mut self,
        call: &ToolCall,
        has_error: bool,
        preview: &mut String,
        effects: &mut Vec<AgentEffect>,
    ) {
        let Some(limits) = self.monitor_limits() else {
            return;
        };
        let text = preview_text(preview);
        let signals = self.state.behavior.run.monitor.on_tool_result(
            &limits,
            &call.name,
            &call.arguments,
            has_error,
            &text,
        );
        for signal in &signals {
            if let Some(note) = signal.note() {
                preview.push_str("\n\n[supervisor] ");
                preview.push_str(note);
            }
        }
        let announced = self.route_signals(signals);
        effects.extend(announced);
        if let Some(steer) = self.take_background_steer() {
            preview.push_str("\n\n[supervisor] ");
            preview.push_str(&steer);
        }
    }

    /// A model request finished with this usage.
    pub(super) fn monitor_request(&mut self, usage: &ModelUsage) -> Vec<AgentEffect> {
        let tokens = prompt_tokens(
            usage.input_tokens.value(),
            usage.cache_read_tokens.value(),
            usage.cache_write_tokens.value(),
        );
        let (Some(limits), Some(tokens)) = (self.monitor_limits(), tokens) else {
            return Vec::new();
        };
        let signals = self.state.behavior.run.monitor.on_request(&limits, tokens);
        self.route_signals(signals)
    }

    /// The model proposed a final answer: one that is not done is a decision
    /// point. Returns the announcements and, for an answer that is not done,
    /// why the supervisor should look at it.
    pub(super) fn monitor_final_answer(&mut self) -> (Vec<AgentEffect>, Option<String>) {
        let Some(limits) = self.monitor_limits() else {
            return (Vec::new(), None);
        };
        let status = crate::behavior::final_status(&self.final_response_text());
        let signals = self
            .state
            .behavior
            .run
            .monitor
            .on_final_answer(&limits, &status);
        let not_done = signals.first().map(|signal| signal.message.clone());
        (signals.into_iter().map(signal_effect).collect(), not_done)
    }
}

fn signal_effect(signal: Signal) -> AgentEffect {
    AgentEffect::Emit {
        event: AgentEvent::SupervisionSignal {
            signal: signal.kind.as_str().to_owned(),
            key: signal.key,
            value: signal.value,
            level: signal.level.as_str().to_owned(),
            message: signal.message,
            decision_point: signal.kind.is_decision_point(),
        },
    }
}
