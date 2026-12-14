//! The run monitor (`rusty-supervision`) on this agent's run: tool results,
//! usage and proposed final answers feed it; what reaches a level is
//! announced as a `SupervisionSignal`, and a counter's note is added to the
//! tool result. Only when the active profile turns `supervision.monitor` on.
//! When approach guides are delivered by the host, the monitor also counts
//! in every other run, but there its signals only trigger guides.

use rusty_protocol::effects::AgentEffect;
use rusty_protocol::events::AgentEvent;
use rusty_protocol::tools::{hinted_changes, hinted_check, ToolCall, ToolHint};
use rusty_protocol::usage::ModelUsage;
use rusty_supervision::{
    file_argument, is_check, preview_text, prompt_tokens, Level, Limits, Signal, SignalKind,
};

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

    /// The limits the monitor counts with: the profile's, or the default
    /// ones when only approach guides need its signals.
    fn counting_limits(&self) -> Option<Limits> {
        self.monitor_limits()
            .or_else(|| self.state.approaches.host_delivery().then(Limits::run))
    }

    /// Counts what outcomes are measured by: failed checks and signals.
    fn count_for_outcomes(&mut self, failed_check: bool, signals: &[Signal]) {
        let ledger = &mut self.state.behavior.run.approaches;
        if failed_check {
            ledger.failed_checks += 1;
        }
        ledger.signals += u32::try_from(signals.len()).unwrap_or(u32::MAX);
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

    /// A finished tool call: notes go on the result, every signal is announced,
    /// and a guide a signal triggers is added to the result.
    pub(super) fn monitor_tool_result(
        &mut self,
        call: &ToolCall,
        has_error: bool,
        hints: &[ToolHint],
        preview: &mut String,
        effects: &mut Vec<AgentEffect>,
    ) {
        let Some(limits) = self.counting_limits() else {
            return;
        };
        let text = preview_text(preview);
        let monitor = &mut self.state.behavior.run.monitor;
        let hinted = hinted_check(hints).map(|(check, passed, _)| (check, passed));
        let changed = hinted_changes(hints);
        let signals = monitor.on_reported_tool_result(
            &limits,
            &call.name,
            &call.arguments,
            has_error,
            &text,
            changed.as_deref(),
            hinted,
        );
        let failed_check = match hinted {
            Some((_, passed)) => !passed,
            None => has_error && is_check(&call.name),
        };
        self.count_for_outcomes(failed_check, &signals);
        let kinds = signal_names(&signals);
        self.note_stall_signals(&kinds, false);
        if self.monitor_enabled() {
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
        let file = file_argument(&call.arguments);
        if let Some(guide) = self.guides_for_signals(kinds, file.as_deref(), effects) {
            preview.push_str("\n\n");
            preview.push_str(&guide);
        }
    }

    /// A model request finished with this usage.
    pub(super) fn monitor_request(&mut self, usage: &ModelUsage) -> Vec<AgentEffect> {
        let tokens = prompt_tokens(
            usage.input_tokens.value(),
            usage.cache_read_tokens.value(),
            usage.cache_write_tokens.value(),
        );
        let (Some(limits), Some(tokens)) = (self.counting_limits(), tokens) else {
            return Vec::new();
        };
        let signals = self.state.behavior.run.monitor.on_request(&limits, tokens);
        self.count_for_outcomes(false, &signals);
        self.hold_signals(signal_names(&signals));
        if self.monitor_enabled() {
            self.route_signals(signals)
        } else {
            Vec::new()
        }
    }

    /// The model proposed a final answer: one that is not done is a decision
    /// point. Returns the announcements and, for an answer that is not done,
    /// why the supervisor should look at it.
    pub(super) fn monitor_final_answer(&mut self) -> (Vec<AgentEffect>, Option<String>) {
        let Some(limits) = self.counting_limits() else {
            return (Vec::new(), None);
        };
        let answer = self.final_response_text();
        let mut status = crate::behavior::final_status(&answer);
        // No status line: a chat answer that opens by saying it is not done is not done.
        if status.is_empty() && rusty_supervision::lead_not_done(&answer) {
            status = "incomplete".into();
        }
        let signals = self
            .state
            .behavior
            .run
            .monitor
            .on_final_answer(&limits, &status);
        self.count_for_outcomes(false, &signals);
        let kinds = signal_names(&signals);
        self.note_stall_signals(&kinds, true);
        self.hold_final_signals(kinds);
        if !self.monitor_enabled() {
            return (Vec::new(), None);
        }
        let not_done = signals.first().map(|signal| signal.message.clone());
        (signals.into_iter().map(signal_effect).collect(), not_done)
    }
}

fn signal_names(signals: &[Signal]) -> Vec<String> {
    signals
        .iter()
        .map(|signal| signal.kind.as_str().to_owned())
        .collect()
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
