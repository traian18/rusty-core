//! Each op applied to a case, as plain functions: they change the
//! investigation in memory and say what the model should be told. Saving
//! and choosing the active case is the tool's job.

use crate::input::{text, Input};
use crate::model::{
    Evidence, Hypothesis, HypothesisStatus, Investigation, LogEntry, ModelSection, Phase, Stance,
    Status, Target, TargetKind,
};
use crate::rules;

/// What an op produced: refusals leave the case unchanged.
pub enum Applied {
    Done { warnings: Vec<String> },
    Refused(String),
}

fn done() -> Applied {
    Applied::Done {
        warnings: Vec::new(),
    }
}

fn refused(reason: impl Into<String>) -> Applied {
    Applied::Refused(reason.into())
}

/// A new investigation from a `start` call, or why it cannot be made.
pub fn start(input: &Input, id: String, now: &str) -> Result<Investigation, String> {
    let title = text(&input.title).ok_or("start needs a title")?;
    let question = text(&input.question).ok_or("start needs the question to answer")?;
    let target = text(&input.target)
        .ok_or("start needs the target: the app, binary, service or command line")?;
    Ok(Investigation {
        id,
        title: title.to_string(),
        question: question.to_string(),
        target: Target {
            kind: input.target_kind.unwrap_or(TargetKind::Source),
            description: target.to_string(),
        },
        answer_criteria: text(&input.answer_criteria).unwrap_or_default().to_string(),
        phase: Phase::Frame,
        status: Status::Open,
        created_at: now.to_string(),
        updated_at: now.to_string(),
        hypotheses: Vec::new(),
        evidence: Vec::new(),
        model: Vec::new(),
        conclusion: None,
        pause_reason: None,
        log: vec![LogEntry {
            at: now.to_string(),
            text: "started".to_string(),
        }],
    })
}

/// Resume a paused or concluded case.
pub fn reopen(case: &mut Investigation, now: &str) {
    if case.status != Status::Open {
        log(case, now, format!("resumed (was {})", case.status.as_str()));
        case.status = Status::Open;
        case.pause_reason = None;
    }
}

pub fn phase(case: &mut Investigation, input: &Input, now: &str) -> Applied {
    let Some(phase) = input.phase else {
        return refused("phase needs phase: frame | map | hypothesize | trace | refute | model");
    };
    let mut warnings = Vec::new();
    let open = |h: &&Hypothesis| h.status == HypothesisStatus::Open;
    match phase {
        Phase::Trace | Phase::Refute if case.hypotheses.is_empty() => warnings.push(
            "There are no hypotheses yet: tracing without one tends to wander. Write what you \
             expect to see first."
                .to_string(),
        ),
        Phase::Model if case.hypotheses.iter().filter(open).count() > 0 => warnings.push(
            "Some hypotheses are still open; the model should rest on settled ones.".to_string(),
        ),
        _ => {}
    }
    case.phase = phase;
    let note = text(&input.note)
        .map(|n| format!(": {n}"))
        .unwrap_or_default();
    log(case, now, format!("phase {}{note}", phase.as_str()));
    Applied::Done { warnings }
}

pub fn hypothesis(case: &mut Investigation, input: &Input, now: &str) -> Applied {
    match text(&input.id) {
        Some(id) => update_hypothesis(case, id, input, now),
        None => add_hypothesis(case, input, now),
    }
}

fn add_hypothesis(case: &mut Investigation, input: &Input, now: &str) -> Applied {
    let Some(statement) = text(&input.statement) else {
        return refused("A new hypothesis needs a statement (or pass id to update one).");
    };
    if input.status.is_some_and(|s| s != HypothesisStatus::Open) {
        return refused("A new hypothesis starts open: record its evidence, then update it by id.");
    }
    let id = format!("H{}", case.hypotheses.len() + 1);
    case.hypotheses.push(Hypothesis {
        id,
        statement: statement.to_string(),
        kind: input.kind.unwrap_or(crate::model::ClaimKind::Behaviour),
        status: HypothesisStatus::Open,
        note: text(&input.note).unwrap_or_default().to_string(),
        static_only: false,
        updated_at: now.to_string(),
    });
    done()
}

fn update_hypothesis(case: &mut Investigation, id: &str, input: &Input, now: &str) -> Applied {
    let Some(index) = case
        .hypotheses
        .iter()
        .position(|h| h.id.eq_ignore_ascii_case(id))
    else {
        return refused(format!("There is no hypothesis {id}."));
    };
    // Check the transition on the hypothesis as it will be.
    let mut next = case.hypotheses[index].clone();
    if let Some(statement) = text(&input.statement) {
        next.statement = statement.to_string();
    }
    if let Some(kind) = input.kind {
        next.kind = kind;
    }
    if let Some(note) = text(&input.note) {
        next.note = note.to_string();
    }
    if let Some(static_only) = input.static_only {
        next.static_only = static_only;
    }
    if let Some(status) = input.status {
        if let Some(problem) = rules::transition_problem(case, &next, status) {
            return refused(problem);
        }
        next.status = status;
    }
    next.updated_at = now.to_string();
    case.hypotheses[index] = next;
    done()
}

pub fn evidence(
    case: &mut Investigation,
    input: &Input,
    now: &str,
    save_detail: impl FnOnce(&str, &str) -> Result<String, String>,
) -> Applied {
    let Some(kind) = input.evidence_kind else {
        return refused(
            "evidence needs evidence_kind: code | binary | doc | command | trace | debugger | \
             capture | observation",
        );
    };
    let Some(summary) = text(&input.summary) else {
        return refused("evidence needs a summary of what was seen.");
    };
    let mut linked = Vec::new();
    for id in input.hypotheses.iter().flatten() {
        match case.hypothesis(id.trim()) {
            Some(h) => linked.push(h.id.clone()),
            None => return refused(format!("There is no hypothesis {id}.")),
        }
    }
    let stance = input.stance.unwrap_or(if linked.is_empty() {
        Stance::Context
    } else {
        Stance::Supports
    });
    let id = format!("E{}", case.evidence.len() + 1);
    let detail_file = match text(&input.detail) {
        Some(detail) => match save_detail(&id, detail) {
            Ok(file) => Some(file),
            Err(error) => return refused(format!("The detail could not be saved: {error}")),
        },
        None => None,
    };
    case.evidence.push(Evidence {
        id,
        kind,
        summary: summary.to_string(),
        location: text(&input.location).unwrap_or_default().to_string(),
        source: text(&input.source).unwrap_or_default().to_string(),
        detail_file,
        hypotheses: linked,
        stance,
        by: text(&input.by).unwrap_or("lead").to_string(),
        at: now.to_string(),
    });
    done()
}

pub fn model(case: &mut Investigation, input: &Input) -> Applied {
    let Some(title) = text(&input.section) else {
        return refused("model needs a section title.");
    };
    let body = text(&input.body);
    let existing = case
        .model
        .iter()
        .position(|s| s.title.eq_ignore_ascii_case(title));
    match (existing, body) {
        (Some(index), Some(body)) => case.model[index].body = body.to_string(),
        (Some(index), None) => {
            case.model.remove(index);
        }
        (None, Some(body)) => case.model.push(ModelSection {
            title: title.to_string(),
            body: body.to_string(),
        }),
        (None, None) => return refused(format!("There is no section {title} to remove.")),
    }
    done()
}

pub fn conclude(case: &mut Investigation, input: &Input, now: &str) -> Applied {
    let Some(summary) = text(&input.summary) else {
        return refused("conclude needs a summary: the answer, resting on confirmed hypotheses.");
    };
    let problems = rules::conclude_problems(case);
    if !problems.is_empty() {
        return refused(problems.join(" "));
    }
    let warnings = rules::conclude_warnings(case);
    case.status = Status::Concluded;
    case.conclusion = Some(summary.to_string());
    log(case, now, "concluded".to_string());
    Applied::Done { warnings }
}

pub fn pause(case: &mut Investigation, input: &Input, now: &str) -> Applied {
    let Some(reason) = text(&input.reason) else {
        return refused("pause needs the reason: what you need from the user.");
    };
    case.status = Status::Paused;
    case.pause_reason = Some(reason.to_string());
    log(case, now, format!("paused: {reason}"));
    done()
}

fn log(case: &mut Investigation, now: &str, text: String) {
    case.log.push(LogEntry {
        at: now.to_string(),
        text,
    });
}

/// The step the process suggests from here.
pub fn next_step(case: &Investigation) -> String {
    if case.status == Status::Concluded {
        return "Concluded. Answer the user from the conclusion and the confirmed hypotheses."
            .to_string();
    }
    if case.status == Status::Paused {
        return "Paused: ask the user for what is needed; op open resumes.".to_string();
    }
    let binary = matches!(case.target.kind, TargetKind::Binary | TargetKind::Mixed);
    match case.phase {
        Phase::Frame if binary => "Load approach guide `binary-triage`, make sure answer_criteria \
             says what counts as an answer, then move to phase map."
            .to_string(),
        Phase::Frame => {
            "Load approach guide `trace-behaviour`, make sure answer_criteria says what \
             counts as an answer, then move to phase map."
                .to_string()
        }
        Phase::Map => "Map entry points, components and data paths (spawn mapper subagents for \
             independent areas, each recording evidence). Then write hypotheses and move on."
            .to_string(),
        Phase::Hypothesize if case.hypotheses.is_empty() => {
            "Write hypotheses: each one sentence a run could prove wrong.".to_string()
        }
        Phase::Hypothesize => "Move to phase trace: observe the open behaviour hypothesis that \
             would change the answer most."
            .to_string(),
        Phase::Trace => {
            let waiting = without_runtime_evidence(case);
            if waiting.is_empty() {
                "Every behaviour hypothesis has runtime evidence: move to phase refute.".to_string()
            } else {
                format!("No runtime evidence yet for {}.", waiting.join(", "))
            }
        }
        Phase::Refute => {
            "Try to break each hypothesis you mean to confirm (a verifier subagent, an \
             input meant to fail it). Then confirm or refute each one."
                .to_string()
        }
        Phase::Model => "Write the behaviour model sections (flows, states, sequences, formats), \
             then conclude."
            .to_string(),
    }
}

fn without_runtime_evidence(case: &Investigation) -> Vec<String> {
    case.hypotheses
        .iter()
        .filter(|h| {
            h.status == HypothesisStatus::Open
                && h.kind == crate::model::ClaimKind::Behaviour
                && !case
                    .evidence_for(&h.id, Stance::Supports)
                    .chain(case.evidence_for(&h.id, Stance::Refutes))
                    .any(|e| e.kind.is_runtime())
        })
        .map(|h| h.id.clone())
        .collect()
}
