//! The `binary` tool on programs compiled here: Mach-O (thin, universal,
//! stripped) on macOS, an ELF object wherever clang can target Linux. Each
//! test returns early, saying so, when it cannot build its fixture.

use std::path::Path;
use std::process::Command;

use rusty_tool_api::{CancellationToken, ToolExecutor, ToolInput, ToolResult};
use rusty_tool_binary::BinaryTool;
use serde_json::{json, Value};

const C: &str = r#"
int printf(const char *, ...);
int strcmp(const char *, const char *);
static const char *greeting = "hello-rusty";
int add(int a, int b) { return a + b; }
int check(const char *k) { return strcmp(k, "secret-key-123") == 0; }
int main(int argc, char **argv) { printf("%s %d\n", greeting, add(1, 2)); return argc > 1 && check(argv[1]); }
"#;

fn run(dir: &Path, program: &str, args: &[&str]) -> bool {
    Command::new(program)
        .args(args)
        .current_dir(dir)
        .output()
        .is_ok_and(|o| o.status.success())
}

/// `prog` (arm64 or this Mac's arch), `prog_x86`, `prog_fat`, `prog_stripped`.
fn mach_o(dir: &Path) -> bool {
    if !cfg!(target_os = "macos") {
        eprintln!("skipped: Mach-O fixtures are built on macOS");
        return false;
    }
    std::fs::write(dir.join("prog.c"), C).unwrap();
    let built = run(
        dir,
        "cc",
        &["-O1", "-arch", "arm64", "-o", "prog", "prog.c"],
    ) && run(
        dir,
        "cc",
        &["-O1", "-arch", "x86_64", "-o", "prog_x86", "prog.c"],
    ) && run(
        dir,
        "lipo",
        &["-create", "prog", "prog_x86", "-output", "prog_fat"],
    ) && run(dir, "cp", &["prog", "prog_stripped"])
        && run(dir, "strip", &["prog_stripped"]);
    if !built {
        eprintln!("skipped: cc, lipo or strip failed");
    }
    built
}

async fn call(tool: &BinaryTool, arguments: Value) -> ToolResult {
    tool.execute(ToolInput { arguments }, CancellationToken::new())
        .await
        .unwrap()
}

async fn ok(tool: &BinaryTool, arguments: Value) -> Value {
    let result = call(tool, arguments.clone()).await;
    assert!(
        !result.is_error,
        "{arguments} was refused: {}",
        result.output
    );
    result.output
}

fn text(value: &Value) -> String {
    value.to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn info_names_imports_symbols_and_the_entry() {
    let dir = tempfile::tempdir().unwrap();
    if !mach_o(dir.path()) {
        return;
    }
    let tool = BinaryTool::new(dir.path());
    let info = ok(&tool, json!({"op": "info", "path": "prog"})).await;
    assert_eq!(info["format"], "mach-o");
    assert_eq!(info["arch"], "arm64");
    assert_eq!(info["kind"], "executable");
    assert!(
        info["entry"].as_str().unwrap().ends_with("(_main)"),
        "{info}"
    );
    assert_eq!(info["facts"]["stripped"], false);
    assert_eq!(info["libraries"][0], "/usr/lib/libSystem.B.dylib");

    // The path carries over to the next call.
    let imports = ok(&tool, json!({"op": "imports"})).await;
    let names: Vec<&str> = imports["imports"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["_printf", "_strcmp"]);
    assert_eq!(
        imports["imports"][0]["library"],
        "/usr/lib/libSystem.B.dylib"
    );
    let symbols = ok(&tool, json!({"op": "symbols", "filter": "check"})).await;
    assert_eq!(symbols["symbols"][0]["name"], "_check");
    assert_eq!(symbols["total"], 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn disassembly_names_calls_and_the_strings_code_loads() {
    let dir = tempfile::tempdir().unwrap();
    if !mach_o(dir.path()) {
        return;
    }
    let tool = BinaryTool::new(dir.path());
    let listing = ok(
        &tool,
        json!({"op": "disassemble", "path": "prog", "name": "main"}),
    )
    .await;
    assert_eq!(listing["function"], "_main");
    let lines = text(&listing["lines"]);
    // objdump alone calls these `<_strcmp+0x100003f5c>`; the stubs are named here.
    assert!(
        lines.contains("; _printf") && lines.contains("; _strcmp"),
        "{lines}"
    );
    assert!(
        lines.contains(r#"\"hello-rusty\""#) && lines.contains(r#"\"secret-key-123\""#),
        "{lines}"
    );
    assert!(
        !lines.contains('<'),
        "objdump's own guesses are dropped: {lines}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn xrefs_find_the_code_using_a_string_or_an_import() {
    let dir = tempfile::tempdir().unwrap();
    if !mach_o(dir.path()) {
        return;
    }
    let tool = BinaryTool::new(dir.path());
    let strings = ok(
        &tool,
        json!({"op": "strings", "path": "prog", "filter": "secret"}),
    )
    .await;
    assert_eq!(strings["strings"][0]["text"], "secret-key-123");
    assert_eq!(strings["strings"][0]["section"], "__TEXT,__cstring");

    let by_string = ok(&tool, json!({"op": "xrefs", "string": "secret-key"})).await;
    let functions: Vec<&str> = by_string["xrefs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["function"].as_str().unwrap())
        .collect();
    assert_eq!(functions.len(), 2, "{by_string}");
    assert!(
        functions[0].starts_with("_check+") && functions[1].starts_with("_main+"),
        "{functions:?}"
    );

    let by_import = ok(&tool, json!({"op": "xrefs", "name": "strcmp"})).await;
    let calls = by_import["xrefs"].as_array().unwrap();
    assert!(
        calls.len() == 2
            && calls
                .iter()
                .all(|c| c["instruction"].as_str().unwrap().starts_with("bl ")),
        "{by_import}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_universal_binary_reads_the_asked_slice() {
    let dir = tempfile::tempdir().unwrap();
    if !mach_o(dir.path()) {
        return;
    }
    let tool = BinaryTool::new(dir.path());
    let info = ok(
        &tool,
        json!({"op": "info", "path": "prog_fat", "arch": "x86_64"}),
    )
    .await;
    assert_eq!(info["arch"], "x86_64");
    assert_eq!(info["arches"], json!(["x86_64", "arm64"]));
    let listing = ok(
        &tool,
        json!({"op": "disassemble", "name": "check", "arch": "x86_64"}),
    )
    .await;
    let lines = text(&listing["lines"]);
    assert!(
        lines.contains("call ") && lines.contains("; _strcmp") && lines.contains("secret-key-123"),
        "{lines}"
    );
    let missing = call(&tool, json!({"op": "info", "arch": "ppc"})).await;
    assert!(missing.is_error && text(&missing.output).contains("x86_64, arm64"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stripped_binary_still_has_its_functions() {
    let dir = tempfile::tempdir().unwrap();
    if !mach_o(dir.path()) {
        return;
    }
    let tool = BinaryTool::new(dir.path());
    let info = ok(&tool, json!({"op": "info", "path": "prog_stripped"})).await;
    assert_eq!(info["facts"]["stripped"], true);
    assert_eq!(info["counts"]["function_starts"], 3);
    assert!(text(&info["hints"]["notes"]).contains("sub_<address>"));
    let xrefs = ok(&tool, json!({"op": "xrefs", "string": "hello-rusty"})).await;
    assert!(
        xrefs["xrefs"][0]["function"]
            .as_str()
            .unwrap()
            .starts_with("sub_"),
        "{xrefs}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn only_executables_are_read() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("notes.txt"), "a password=hunter2 file").unwrap();
    let tool = BinaryTool::new(dir.path());
    let first = call(&tool, json!({"op": "info"})).await;
    assert!(first.is_error && text(&first.output).contains("needs path"));
    let text_file = call(&tool, json!({"op": "strings", "path": "notes.txt"})).await;
    assert!(text_file.is_error, "{}", text_file.output);
    assert!(!text(&text_file.output).contains("hunter2"));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_elf_object_shows_its_relocations() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("prog.c"), C).unwrap();
    if !run(
        dir.path(),
        "cc",
        &[
            "-target",
            "x86_64-unknown-linux-gnu",
            "-O1",
            "-c",
            "-o",
            "prog.o",
            "prog.c",
        ],
    ) {
        eprintln!("skipped: cc cannot target x86_64 Linux here");
        return;
    }
    let tool = BinaryTool::new(dir.path());
    let info = ok(&tool, json!({"op": "info", "path": "prog.o"})).await;
    assert_eq!(info["format"], "elf");
    assert_eq!(info["kind"], "object");
    let imports = ok(&tool, json!({"op": "imports"})).await;
    assert_eq!(imports["total"], 2);
    let listing = ok(&tool, json!({"op": "disassemble", "name": "main"})).await;
    let lines = text(&listing["lines"]);
    assert!(
        lines.contains("reloc printf") && lines.contains("reloc strcmp"),
        "{lines}"
    );
    let xrefs = call(&tool, json!({"op": "xrefs", "name": "strcmp"})).await;
    assert!(xrefs.is_error && text(&xrefs.output).contains("not linked"));
}

#[tokio::test(flavor = "multi_thread")]
async fn decompiling_without_ghidra_says_how_to_get_it() {
    if rusty_tool_binary::decompile::locate().is_ok() {
        eprintln!("skipped: Ghidra is installed here");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    if !mach_o(dir.path()) {
        return;
    }
    let tool = BinaryTool::new(dir.path());
    let refused = call(
        &tool,
        json!({"op": "decompile", "path": "prog", "name": "check"}),
    )
    .await;
    assert!(refused.is_error && text(&refused.output).contains("Ghidra is not installed"));
}

#[tokio::test(flavor = "multi_thread")]
async fn system_binaries_are_read_too() {
    let ls = Path::new("/bin/ls");
    if !cfg!(target_os = "macos") || !ls.is_file() {
        eprintln!("skipped: no macOS /bin/ls");
        return;
    }
    let tool = BinaryTool::new("/");
    let info = ok(&tool, json!({"op": "info", "path": "/bin/ls"})).await;
    assert_eq!(info["facts"]["stripped"], true);
    let xrefs = ok(&tool, json!({"op": "xrefs", "name": "getenv", "limit": 3})).await;
    assert_eq!(xrefs["xrefs"].as_array().unwrap().len(), 3, "{xrefs}");
    let signature = ok(&tool, json!({"op": "signature"})).await;
    assert_eq!(signature["signed"], true);
}
