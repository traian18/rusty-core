//! Tools that share another tool's grant without being the same tool.
//!
//! Two relationships, kept apart on purpose:
//!
//! * An **alias** follows another tool *everywhere*. `edit_file` changes part
//!   of a file where `write_file` replaces all of it, but both change files,
//!   so every rule, allow-list and permission written for `write_file` -- a
//!   read-only profile's deny rule, a "check again after writing" gate -- must
//!   cover `edit_file` too, or a model could get past it just by choosing the
//!   other tool. The reverse does not hold: a rule naming the alias matches
//!   only the alias.
//! * A **granted-with** tool is merely *admitted* wherever another tool is:
//!   by an allow-list, and by that tool's permission override. It keeps its
//!   own name for rules and history. `project_info` only reads manifests, so a
//!   profile that may `read_file` may use it; but it must not count as a
//!   `read_file` call, or a gate asking for evidence of reading would be
//!   satisfied by it.

/// `(alias, the tool it follows)`. `run_check` runs a project's own checks
/// (typecheck, test, build, ...) and `install_dependencies` installs its
/// dependencies, where `run_command` runs anything, but all of them execute
/// commands: a profile that denies `run_command` ("documentation work does not
/// run commands") must deny them too, and a gate that wants evidence of a
/// command having run is met by any of them. A rule that needs *a check* in
/// particular names `run_check`, which matches only that tool.
const ALIASES: &[(&str, &str)] = &[
    ("edit_file", "write_file"),
    // Edits, then checks: it follows `write_file`, so a rule denying writes
    // binds it too. The check it ran is recorded as a `run_check` call of its
    // own (see `BehaviorState::note_executed_hinted`).
    ("apply_changes", "write_file"),
    ("run_check", "run_command"),
    ("install_dependencies", "run_command"),
];

/// `(tool, the tool whose grant admits it)`. `request_research` sends a
/// question to a read-only research step inside a workflow: a step that may
/// read may ask for it. `repo_context` answers questions about how files
/// connect from the repository index and never changes anything, so any step
/// that may read may use it; `repo_wiki` reads the documentation pages rendered from the same index; `spec_context` reads the spec files.
/// `job_output` reads a background job a command or check started, so it comes
/// with the grant that may start one.
const GRANTED_WITH: &[(&str, &str)] = &[
    ("project_info", "read_file"),
    ("request_research", "read_file"),
    ("repo_context", "read_file"),
    ("repo_wiki", "read_file"),
    ("spec_context", "read_file"),
    ("repo_overview", "read_file"),
    ("repo_health", "read_file"),
    ("repo_risk", "read_file"),
    ("repo_symbol", "read_file"),
    ("code_guidelines", "read_file"),
    ("approach_load", "read_file"),
    ("approach_find", "read_file"),
    ("skill_load", "read_file"),
    ("skill_read", "read_file"),
    ("job_output", "run_command"),
];

/// The read-only repository tools every model that may use tools at all gets,
/// whatever its step or profile lists: what a repository is, what is risky to
/// touch, whether an edit made the code better or worse, one symbol's body, and the project's
/// own code guidelines, the approach guides (`approach_load`, `approach_find`) and the
/// skills (`skill_load`, `skill_read`), which only read guide and skill files and which
/// the catalogs in the prompt tell every model to call.
/// They are granted with `read_file` too, so its permission override binds them;
/// a scope with no tools at all (a step that only replies) stays without them.
/// `agent_wait` waits for something outside the session (a CI run, a deploy): it
/// changes nothing, and the command its check runs needs the command grant anyway.
pub const ALWAYS_ADMITTED: &[&str] = &[
    "repo_overview",
    "repo_health",
    "repo_risk",
    "repo_symbol",
    "code_guidelines",
    "approach_load",
    "approach_find",
    "skill_load",
    "skill_read",
    "agent_wait",
];

/// The tool `name` follows in rules, history, allow-lists and permissions,
/// when `name` is an alias.
pub fn followed_tool(name: &str) -> Option<&'static str> {
    ALIASES
        .iter()
        .find(|(alias, _)| *alias == name)
        .map(|(_, followed)| *followed)
}

/// The tool whose grant also admits `name`: what it follows, or what it is
/// granted with. For allow-lists and permission overrides, not for rules.
pub fn granted_by(name: &str) -> Option<&'static str> {
    followed_tool(name).or_else(|| {
        GRANTED_WITH
            .iter()
            .find(|(tool, _)| *tool == name)
            .map(|(_, granting)| *granting)
    })
}

/// `tools` plus every tool a listed tool's grant also admits: scoping a
/// session to `write_file` scopes `edit_file` in as well, and `read_file`
/// brings `project_info`. Any tool at all brings [`ALWAYS_ADMITTED`]. Order is
/// kept and nothing is listed twice.
pub fn with_aliases(tools: &[String]) -> Vec<String> {
    let mut all = tools.to_vec();
    for (admitted, granting) in ALIASES.iter().chain(GRANTED_WITH.iter()) {
        let wanted = tools.iter().any(|tool| tool == granting);
        if wanted && !all.iter().any(|tool| tool == admitted) {
            all.push((*admitted).to_string());
        }
    }
    if !tools.is_empty() {
        for admitted in ALWAYS_ADMITTED {
            if !all.iter().any(|tool| tool == admitted) {
                all.push((*admitted).to_string());
            }
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(tools: &[&str]) -> Vec<String> {
        tools.iter().map(|t| t.to_string()).collect()
    }

    #[test]
    fn an_alias_follows_its_tool_and_nothing_else_does() {
        assert_eq!(followed_tool("edit_file"), Some("write_file"));
        assert_eq!(followed_tool("apply_changes"), Some("write_file"));
        assert_eq!(followed_tool("run_check"), Some("run_command"));
        assert_eq!(followed_tool("install_dependencies"), Some("run_command"));
        assert_eq!(followed_tool("run_command"), None);
        assert_eq!(followed_tool("write_file"), None);
        assert_eq!(followed_tool("read_file"), None);
        assert_eq!(
            followed_tool("project_info"),
            None,
            "a granted-with tool does not follow its grant in rules"
        );
    }

    #[test]
    fn a_grant_admits_both_kinds_of_tool() {
        assert_eq!(granted_by("edit_file"), Some("write_file"));
        assert_eq!(granted_by("run_check"), Some("run_command"));
        assert_eq!(granted_by("project_info"), Some("read_file"));
        assert_eq!(granted_by("request_research"), Some("read_file"));
        assert_eq!(granted_by("repo_context"), Some("read_file"));
        assert_eq!(granted_by("repo_wiki"), Some("read_file"));
        assert_eq!(granted_by("spec_context"), Some("read_file"));
        assert_eq!(granted_by("repo_risk"), Some("read_file"));
        assert_eq!(granted_by("job_output"), Some("run_command"));
        assert_eq!(granted_by("read_file"), None);
        assert_eq!(granted_by("run_command"), None);
    }

    #[test]
    fn a_command_grant_scopes_run_check_in_and_nothing_else_does() {
        assert_eq!(
            with_aliases(&names(&["run_command"])),
            names(&[
                "run_command",
                "run_check",
                "install_dependencies",
                "job_output",
                "repo_overview",
                "repo_health",
                "repo_risk",
                "repo_symbol",
                "code_guidelines",
                "approach_load",
                "approach_find",
                "skill_load",
                "skill_read",
                "agent_wait"
            ])
        );
        assert_eq!(
            with_aliases(&names(&["read_file", "write_file", "run_command"])),
            names(&[
                "read_file",
                "write_file",
                "run_command",
                "edit_file",
                "apply_changes",
                "run_check",
                "install_dependencies",
                "project_info",
                "request_research",
                "repo_context",
                "repo_wiki",
                "spec_context",
                "repo_overview",
                "repo_health",
                "repo_risk",
                "repo_symbol",
                "code_guidelines",
                "approach_load",
                "approach_find",
                "skill_load",
                "skill_read",
                "job_output",
                "agent_wait"
            ])
        );
        assert_eq!(
            with_aliases(&names(&["run_check"])),
            names(&[
                "run_check",
                "repo_overview",
                "repo_health",
                "repo_risk",
                "repo_symbol",
                "code_guidelines",
                "approach_load",
                "approach_find",
                "skill_load",
                "skill_read",
                "agent_wait"
            ]),
            "run_check alone does not grant run_command"
        );
    }

    #[test]
    fn scoping_to_a_tool_scopes_what_it_admits_in_once() {
        assert_eq!(
            with_aliases(&names(&["read_file", "write_file"])),
            names(&[
                "read_file",
                "write_file",
                "edit_file",
                "apply_changes",
                "project_info",
                "request_research",
                "repo_context",
                "repo_wiki",
                "spec_context",
                "repo_overview",
                "repo_health",
                "repo_risk",
                "repo_symbol",
                "code_guidelines",
                "approach_load",
                "approach_find",
                "skill_load",
                "skill_read",
                "agent_wait"
            ])
        );
        assert_eq!(
            with_aliases(&names(&["write_file", "edit_file"])),
            names(&[
                "write_file",
                "edit_file",
                "apply_changes",
                "repo_overview",
                "repo_health",
                "repo_risk",
                "repo_symbol",
                "code_guidelines",
                "approach_load",
                "approach_find",
                "skill_load",
                "skill_read",
                "agent_wait"
            ]),
            "already listed"
        );
        assert_eq!(
            with_aliases(&names(&["web_search"])),
            names(&[
                "web_search",
                "repo_overview",
                "repo_health",
                "repo_risk",
                "repo_symbol",
                "code_guidelines",
                "approach_load",
                "approach_find",
                "skill_load",
                "skill_read",
                "agent_wait"
            ]),
            "no grant: only the repository tools every model gets"
        );
        assert_eq!(
            with_aliases(&names(&["read_file"])),
            names(&[
                "read_file",
                "project_info",
                "request_research",
                "repo_context",
                "repo_wiki",
                "spec_context",
                "repo_overview",
                "repo_health",
                "repo_risk",
                "repo_symbol",
                "code_guidelines",
                "approach_load",
                "approach_find",
                "skill_load",
                "skill_read",
                "agent_wait"
            ]),
            "reading does not admit edit_file"
        );
        assert_eq!(
            with_aliases(&names(&["edit_file", "project_info"])),
            names(&[
                "edit_file",
                "project_info",
                "repo_overview",
                "repo_health",
                "repo_risk",
                "repo_symbol",
                "code_guidelines",
                "approach_load",
                "approach_find",
                "skill_load",
                "skill_read",
                "agent_wait"
            ]),
            "an admitted tool alone does not grant the tool that admits it"
        );
    }

    #[test]
    fn every_scope_with_tools_gets_the_repository_tools_and_one_without_stays_empty() {
        for tools in [
            &["read_file"][..],
            &["write_file"],
            &["run_command"],
            &["web_search"],
        ] {
            let scoped = with_aliases(&names(tools));
            for tool in ALWAYS_ADMITTED {
                assert!(scoped.iter().any(|t| t == tool), "{tools:?} lacks {tool}");
            }
        }
        assert!(
            with_aliases(&[]).is_empty(),
            "a step that only replies gets no tools"
        );
    }
}
