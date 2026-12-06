//! What the case file insists on: no claim settled without evidence, no
//! behaviour confirmed by reading alone, no investigation concluded with
//! claims still open. Pure functions over an [`Investigation`].

use crate::model::{ClaimKind, Hypothesis, HypothesisStatus, Investigation, Phase, Stance, Status};

/// Why `hypothesis` may not move to `status`, if it may not.
pub fn transition_problem(
    investigation: &Investigation,
    hypothesis: &Hypothesis,
    status: HypothesisStatus,
) -> Option<String> {
    let id = hypothesis.id.as_str();
    match status {
        HypothesisStatus::Open => None,
        HypothesisStatus::Confirmed => confirm_problem(investigation, hypothesis),
        HypothesisStatus::Refuted => investigation
            .evidence_for(id, Stance::Refutes)
            .next()
            .is_none()
            .then(|| {
                format!(
                    "{id} has no refuting evidence. Record the evidence that contradicts it \
                     (op \"evidence\", stance \"refutes\", hypotheses [\"{id}\"]) first."
                )
            }),
        HypothesisStatus::Dropped => hypothesis
            .note
            .trim()
            .is_empty()
            .then(|| format!("Dropping {id} needs a note saying why it no longer matters.")),
    }
}

fn confirm_problem(investigation: &Investigation, hypothesis: &Hypothesis) -> Option<String> {
    let id = hypothesis.id.as_str();
    let mut supporting = investigation.evidence_for(id, Stance::Supports).peekable();
    if supporting.peek().is_none() {
        return Some(format!(
            "{id} has no supporting evidence. Record what shows it (op \"evidence\", stance \
             \"supports\", hypotheses [\"{id}\"]) before confirming it."
        ));
    }
    let runtime = supporting.any(|e| e.kind.is_runtime());
    if hypothesis.kind == ClaimKind::Behaviour && !runtime && !hypothesis.static_only {
        return Some(format!(
            "{id} is a claim about behaviour, and all its evidence comes from reading. Confirm \
             it with runtime evidence (command, trace, debugger, capture or observation). If the \
             target cannot be run here, set static_only true and say why in note."
        ));
    }
    if hypothesis.static_only && hypothesis.note.trim().is_empty() {
        return Some(format!(
            "{id} is marked static_only: say in note why it cannot be observed at run time."
        ));
    }
    None
}

/// What stops the investigation from being concluded.
pub fn conclude_problems(investigation: &Investigation) -> Vec<String> {
    let mut problems = Vec::new();
    if investigation.evidence.is_empty() {
        problems.push("No evidence is recorded yet.".to_string());
    }
    let open: Vec<&str> = investigation
        .hypotheses
        .iter()
        .filter(|h| h.status == HypothesisStatus::Open)
        .map(|h| h.id.as_str())
        .collect();
    if !open.is_empty() {
        problems.push(format!(
            "Hypotheses still open: {}. Confirm, refute or drop each (a drop needs a note).",
            open.join(", ")
        ));
    }
    problems
}

/// What is worth knowing before concluding, without blocking it.
pub fn conclude_warnings(investigation: &Investigation) -> Vec<String> {
    let mut warnings = Vec::new();
    if investigation.model.is_empty() {
        warnings.push("No behaviour model section was written (op \"model\").".to_string());
    }
    let confirmed = investigation
        .hypotheses
        .iter()
        .any(|h| h.status == HypothesisStatus::Confirmed);
    if confirmed && !visited(investigation, Phase::Refute) {
        warnings.push(
            "No confirmed hypothesis went through the refute phase: nobody tried to break it."
                .to_string(),
        );
    }
    warnings
}

fn visited(investigation: &Investigation, phase: Phase) -> bool {
    investigation.phase == phase
        || investigation
            .log
            .iter()
            .any(|entry| entry.text.starts_with(&format!("phase {}", phase.as_str())))
}

/// The completion gate: a run may end while no investigation is open in it.
/// `Err` carries the feedback sent back to the model.
pub fn gate(active: Option<&Investigation>) -> Result<(), String> {
    let Some(investigation) = active else {
        return Ok(());
    };
    if investigation.status != Status::Open {
        return Ok(());
    }
    Err(format!(
        "Investigation {} is still open (phase {}). Before you answer: keep working it, or call \
         investigation with op \"conclude\" and a summary once every hypothesis is settled, or \
         op \"pause\" with the reason if you need the user (a question, access, a decision).",
        investigation.id,
        investigation.phase.as_str()
    ))
}
