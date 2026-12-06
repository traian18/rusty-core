//! The case file as text: `case.md` for people, and the compact board the
//! tool returns to the model.

use std::fmt::Write;

use crate::model::{Hypothesis, Investigation, Stance};

/// A few lines the model can keep in view: the question, each hypothesis
/// with its evidence, and what has been written.
pub fn board(investigation: &Investigation) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "Investigation {} ({}, phase {}): {}",
        investigation.id,
        investigation.status.as_str(),
        investigation.phase.as_str(),
        investigation.title
    );
    let _ = writeln!(out, "Q: {}", investigation.question);
    if !investigation.answer_criteria.is_empty() {
        let _ = writeln!(out, "Answered when: {}", investigation.answer_criteria);
    }
    for hypothesis in &investigation.hypotheses {
        let _ = writeln!(out, "{}", hypothesis_line(investigation, hypothesis));
    }
    let runtime = investigation
        .evidence
        .iter()
        .filter(|e| e.kind.is_runtime())
        .count();
    let _ = write!(
        out,
        "Evidence: {} ({} runtime). Model sections: {}.",
        investigation.evidence.len(),
        runtime,
        if investigation.model.is_empty() {
            "none".to_string()
        } else {
            investigation
                .model
                .iter()
                .map(|s| s.title.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        }
    );
    out
}

fn hypothesis_line(investigation: &Investigation, hypothesis: &Hypothesis) -> String {
    let ids = |stance| {
        investigation
            .evidence_for(&hypothesis.id, stance)
            .map(|e| {
                if e.kind.is_runtime() {
                    format!("{}*", e.id)
                } else {
                    e.id.clone()
                }
            })
            .collect::<Vec<_>>()
    };
    let supports = ids(Stance::Supports);
    let refutes = ids(Stance::Refutes);
    let mut line = format!(
        "{} [{}{}] ({}) {}",
        hypothesis.id,
        hypothesis.status.as_str(),
        if hypothesis.static_only {
            ", static only"
        } else {
            ""
        },
        match hypothesis.kind {
            crate::model::ClaimKind::Structure => "structure",
            crate::model::ClaimKind::Behaviour => "behaviour",
        },
        hypothesis.statement
    );
    if !supports.is_empty() {
        let _ = write!(line, " | for: {}", supports.join(","));
    }
    if !refutes.is_empty() {
        let _ = write!(line, " | against: {}", refutes.join(","));
    }
    line
}

/// The whole case, for people. `*` marks runtime evidence.
pub fn case_markdown(investigation: &Investigation) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# {}\n", investigation.title);
    let _ = writeln!(
        out,
        "- **Status:** {} (phase {})\n- **Target:** {} ({:?})\n- **Question:** {}",
        investigation.status.as_str(),
        investigation.phase.as_str(),
        investigation.target.description,
        investigation.target.kind,
        investigation.question
    );
    if !investigation.answer_criteria.is_empty() {
        let _ = writeln!(
            out,
            "- **Answered when:** {}",
            investigation.answer_criteria
        );
    }
    if let Some(reason) = &investigation.pause_reason {
        let _ = writeln!(out, "- **Paused:** {reason}");
    }
    if let Some(conclusion) = &investigation.conclusion {
        let _ = writeln!(out, "\n## Conclusion\n\n{conclusion}");
    }
    let _ = writeln!(out, "\n## Hypotheses\n");
    if investigation.hypotheses.is_empty() {
        let _ = writeln!(out, "None yet.");
    }
    for hypothesis in &investigation.hypotheses {
        let _ = writeln!(out, "- {}", hypothesis_line(investigation, hypothesis));
        if !hypothesis.note.is_empty() {
            let _ = writeln!(out, "  - Note: {}", hypothesis.note);
        }
    }
    if !investigation.model.is_empty() {
        let _ = writeln!(out, "\n## Behaviour model");
        for section in &investigation.model {
            let _ = writeln!(out, "\n### {}\n\n{}", section.title, section.body);
        }
    }
    let _ = writeln!(out, "\n## Evidence\n");
    if investigation.evidence.is_empty() {
        let _ = writeln!(out, "None yet.");
    }
    for evidence in &investigation.evidence {
        let _ = write!(
            out,
            "- **{}{}** {} ({}, {:?}",
            evidence.id,
            if evidence.kind.is_runtime() { "*" } else { "" },
            evidence.summary,
            evidence.kind.as_str(),
            evidence.stance
        );
        if !evidence.hypotheses.is_empty() {
            let _ = write!(out, " {}", evidence.hypotheses.join(","));
        }
        let _ = writeln!(out, "; by {})", evidence.by);
        if !evidence.location.is_empty() {
            let _ = writeln!(out, "  - At: `{}`", evidence.location);
        }
        if !evidence.source.is_empty() {
            let _ = writeln!(out, "  - From: `{}`", evidence.source);
        }
        if let Some(file) = &evidence.detail_file {
            let _ = writeln!(out, "  - Output: [{file}]({file})");
        }
    }
    if !investigation.log.is_empty() {
        let _ = writeln!(out, "\n## Log\n");
        for entry in &investigation.log {
            let _ = writeln!(out, "- {} {}", entry.at, entry.text);
        }
    }
    out
}
