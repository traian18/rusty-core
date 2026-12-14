use super::*;

#[test]
fn mcp_requires_exact_server_grants_and_network_and_limits_non_writing_sessions_to_read_only() {
    let mut policy = ExecutionPolicy {
        mode: ExecutionMode::Execute,
        enabled_tools: vec!["write_file".into(), "web_search".into()],
        allowed_mcp_servers: vec!["docs".into()],
    };
    assert_eq!(mcp_server_access(&policy, "docs"), McpServerAccess::Full);
    for name in ["docs-other", "docs.child", "other"] {
        assert_eq!(mcp_server_access(&policy, name), McpServerAccess::Denied);
    }
    policy.mode = ExecutionMode::Plan;
    assert_eq!(
        mcp_server_access(&policy, "docs"),
        McpServerAccess::ReadOnly
    );
    policy.mode = ExecutionMode::Virtual;
    assert_eq!(
        mcp_server_access(&policy, "docs"),
        McpServerAccess::ReadOnly
    );
    policy.mode = ExecutionMode::Execute;
    policy.enabled_tools.retain(|name| name != "write_file");
    assert_eq!(
        mcp_server_access(&policy, "docs"),
        McpServerAccess::ReadOnly
    );
    policy.enabled_tools.retain(|name| name != "web_search");
    assert_eq!(mcp_server_access(&policy, "docs"), McpServerAccess::Denied);
}

#[test]
fn unrestricted_commands_cannot_bypass_file_or_network_restrictions() {
    let mut policy = ExecutionPolicy {
        mode: ExecutionMode::Execute,
        enabled_tools: vec!["run_command".into()],
        allowed_mcp_servers: vec![],
    };
    assert!(!allows_tool(&policy, "run_command"));
    policy.enabled_tools.push("write_file".into());
    assert!(!allows_tool(&policy, "run_command"));
    policy.enabled_tools.push("web_search".into());
    assert!(allows_tool(&policy, "run_command"));
    policy.mode = ExecutionMode::Plan;
    assert!(!allows_tool(&policy, "run_command"));
}

#[test]
fn web_extract_needs_the_same_network_grant_as_web_fetch() {
    let mut policy = ExecutionPolicy {
        mode: ExecutionMode::Plan,
        enabled_tools: vec!["web_search".into()],
        allowed_mcp_servers: vec![],
    };
    assert!(allows_tool(&policy, "web_extract"));
    policy.enabled_tools.clear();
    assert!(!allows_tool(&policy, "web_extract"));
    assert!(!allows_tool(&policy, "web_fetch"));
}

#[test]
fn edit_file_follows_the_write_file_grant_and_never_runs_in_plan_mode() {
    let mut policy = ExecutionPolicy {
        mode: ExecutionMode::Execute,
        enabled_tools: vec!["write_file".into()],
        allowed_mcp_servers: vec![],
    };
    assert!(allows_tool(&policy, "edit_file"));
    policy.mode = ExecutionMode::Virtual;
    assert!(allows_tool(&policy, "edit_file"));
    policy.mode = ExecutionMode::Plan;
    assert!(!allows_tool(&policy, "edit_file"));
    policy.mode = ExecutionMode::Execute;
    policy.enabled_tools = vec!["read_file".into()];
    assert!(
        !allows_tool(&policy, "edit_file"),
        "no write grant, no edit_file"
    );
}

#[test]
fn apply_changes_is_a_write_and_follows_the_write_file_grant() {
    let mut policy = ExecutionPolicy {
        mode: ExecutionMode::Execute,
        enabled_tools: vec!["write_file".into()],
        allowed_mcp_servers: vec![],
    };
    assert!(allows_tool(&policy, "apply_changes"));
    policy.mode = ExecutionMode::Plan;
    assert!(!allows_tool(&policy, "apply_changes"));
    policy.mode = ExecutionMode::Execute;
    policy.enabled_tools = vec!["read_file".into(), "run_command".into()];
    assert!(
        !allows_tool(&policy, "apply_changes"),
        "a command grant alone does not let it write"
    );
}

#[test]
fn run_check_needs_everything_run_command_needs() {
    let mut policy = ExecutionPolicy {
        mode: ExecutionMode::Execute,
        enabled_tools: vec!["run_command".into()],
        allowed_mcp_servers: vec![],
    };
    assert!(
        !allows_tool(&policy, "run_check"),
        "commands also need file and network grants"
    );
    policy.enabled_tools.push("write_file".into());
    assert!(!allows_tool(&policy, "run_check"));
    policy.enabled_tools.push("web_search".into());
    assert!(allows_tool(&policy, "run_check"));
    assert!(allows_tool(&policy, "install_dependencies"));
    policy.mode = ExecutionMode::Plan;
    assert!(!allows_tool(&policy, "run_check"));
    assert!(!allows_tool(&policy, "install_dependencies"));
    policy.mode = ExecutionMode::Virtual;
    assert!(!allows_tool(&policy, "run_check"));
    policy.mode = ExecutionMode::Execute;
    policy.enabled_tools.retain(|name| name != "run_command");
    assert!(
        !allows_tool(&policy, "run_check"),
        "no run_command grant, no run_check"
    );
}

#[test]
fn project_info_follows_the_read_file_grant_in_every_mode() {
    let mut policy = ExecutionPolicy {
        mode: ExecutionMode::Execute,
        enabled_tools: vec!["read_file".into()],
        allowed_mcp_servers: vec![],
    };
    for mode in [
        ExecutionMode::Execute,
        ExecutionMode::Plan,
        ExecutionMode::Virtual,
    ] {
        policy.mode = mode;
        assert!(allows_tool(&policy, "project_info"));
        assert!(allows_tool(&policy, "repo_context"));
        assert!(allows_tool(&policy, "repo_wiki"));
    }
    policy.enabled_tools = vec!["write_file".into()];
    assert!(
        !allows_tool(&policy, "project_info"),
        "writing does not grant reading"
    );
    assert!(!allows_tool(&policy, "repo_context"));
    policy.enabled_tools.clear();
    assert!(!allows_tool(&policy, "project_info"));
    assert!(!allows_tool(&policy, "repo_context"));
}

#[test]
fn the_repository_tools_every_model_gets_survive_any_policy() {
    let mut policy = ExecutionPolicy {
        mode: ExecutionMode::Plan,
        enabled_tools: vec!["write_file".into()],
        allowed_mcp_servers: vec![],
    };
    for tool in [
        "repo_overview",
        "repo_health",
        "repo_risk",
        "repo_symbol",
        "code_guidelines",
    ] {
        assert!(
            allows_tool(&policy, tool),
            "{tool} in plan mode without read_file"
        );
    }
    policy.mode = ExecutionMode::Virtual;
    policy.enabled_tools.clear();
    assert!(allows_tool(&policy, "repo_risk"));
}

#[test]
fn rusty_docs_is_allowed_without_any_grant_in_every_mode() {
    for mode in [
        ExecutionMode::Execute,
        ExecutionMode::Plan,
        ExecutionMode::Virtual,
    ] {
        let policy = ExecutionPolicy {
            mode,
            enabled_tools: vec![],
            allowed_mcp_servers: vec![],
        };
        assert!(allows_tool(&policy, "rusty_docs"), "{mode:?}");
    }
}

#[test]
fn decide_is_allowed_without_any_grant_in_every_mode() {
    for mode in [
        ExecutionMode::Execute,
        ExecutionMode::Plan,
        ExecutionMode::Virtual,
    ] {
        let policy = ExecutionPolicy {
            mode,
            enabled_tools: vec![],
            allowed_mcp_servers: vec![],
        };
        assert!(allows_tool(&policy, "decide"));
    }
}

#[test]
fn agent_spawn_is_allowed_without_any_grant_in_every_mode() {
    for mode in [
        ExecutionMode::Execute,
        ExecutionMode::Plan,
        ExecutionMode::Virtual,
    ] {
        let policy = ExecutionPolicy {
            mode,
            enabled_tools: vec![],
            allowed_mcp_servers: vec![],
        };
        assert!(allows_tool(&policy, "agent_spawn"));
    }
}

#[test]
fn update_todos_is_allowed_without_any_grant_in_every_mode() {
    for mode in [
        ExecutionMode::Execute,
        ExecutionMode::Plan,
        ExecutionMode::Virtual,
    ] {
        let policy = ExecutionPolicy {
            mode,
            enabled_tools: vec![],
            allowed_mcp_servers: vec![],
        };
        assert!(allows_tool(&policy, "update_todos"));
    }
}

#[test]
fn save_workflow_needs_its_own_grant_and_an_execute_session() {
    let mut policy = ExecutionPolicy {
        mode: ExecutionMode::Execute,
        enabled_tools: vec!["write_file".into()],
        allowed_mcp_servers: vec![],
    };
    assert!(!allows_tool(&policy, "save_workflow"));
    policy.enabled_tools.push("save_workflow".into());
    assert!(allows_tool(&policy, "save_workflow"));
    policy.mode = ExecutionMode::Plan;
    assert!(!allows_tool(&policy, "save_workflow"));
    policy.mode = ExecutionMode::Virtual;
    assert!(!allows_tool(&policy, "save_workflow"));
}

#[test]
fn workflow_catalog_is_a_read_in_every_mode() {
    let mut policy = ExecutionPolicy {
        mode: ExecutionMode::Plan,
        enabled_tools: vec![],
        allowed_mcp_servers: vec![],
    };
    assert!(!allows_tool(&policy, "workflow_catalog"));
    policy.enabled_tools.push("read_file".into());
    assert!(allows_tool(&policy, "workflow_catalog"));
    policy.mode = ExecutionMode::Execute;
    assert!(allows_tool(&policy, "workflow_catalog"));
}

#[test]
fn investigation_needs_its_own_grant_in_every_mode() {
    let mut policy = ExecutionPolicy {
        mode: ExecutionMode::Plan,
        enabled_tools: vec!["read_file".into(), "write_file".into()],
        allowed_mcp_servers: vec![],
    };
    assert!(!allows_tool(&policy, "investigation"));
    policy.enabled_tools.push("investigation".into());
    assert!(allows_tool(&policy, "investigation"));
    policy.mode = ExecutionMode::Execute;
    assert!(allows_tool(&policy, "investigation"));
}

#[test]
fn the_debugger_needs_its_grant_and_command_execution() {
    let mut policy = ExecutionPolicy {
        mode: ExecutionMode::Execute,
        enabled_tools: vec![
            "read_file".into(),
            "write_file".into(),
            "web_search".into(),
            "run_command".into(),
        ],
        allowed_mcp_servers: vec![],
    };
    assert!(!allows_tool(&policy, "debug_start"));
    policy.enabled_tools.push("debug".into());
    assert!(allows_tool(&policy, "debug_start") && allows_tool(&policy, "debug"));
    policy.mode = ExecutionMode::Plan;
    assert!(!allows_tool(&policy, "debug_start") && !allows_tool(&policy, "debug"));
    policy.mode = ExecutionMode::Execute;
    policy.enabled_tools.retain(|tool| tool != "run_command");
    assert!(!allows_tool(&policy, "debug"));
}

#[test]
fn the_tracer_needs_its_grant_and_command_execution() {
    let mut policy = ExecutionPolicy {
        mode: ExecutionMode::Execute,
        enabled_tools: vec![
            "read_file".into(),
            "write_file".into(),
            "web_search".into(),
            "run_command".into(),
            "debug".into(),
        ],
        allowed_mcp_servers: vec![],
    };
    assert!(
        !allows_tool(&policy, "trace_start"),
        "the debugger's grant is not the tracer's"
    );
    policy.enabled_tools.push("trace".into());
    assert!(allows_tool(&policy, "trace_start") && allows_tool(&policy, "trace"));
    policy.mode = ExecutionMode::Plan;
    assert!(!allows_tool(&policy, "trace_start") && !allows_tool(&policy, "trace"));
}

#[test]
fn binary_analysis_is_a_read_with_its_own_grant() {
    let mut policy = ExecutionPolicy {
        mode: ExecutionMode::Plan,
        enabled_tools: vec!["read_file".into()],
        allowed_mcp_servers: vec![],
    };
    assert!(!allows_tool(&policy, "binary"));
    policy.enabled_tools.push("binary".into());
    assert!(
        allows_tool(&policy, "binary"),
        "it never runs the binary, so Plan mode may use it"
    );
}
