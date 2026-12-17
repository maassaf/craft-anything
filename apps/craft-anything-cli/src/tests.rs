//! `run` called in-process: what each command line prints, on which stream, and the exit code.

use super::run;

struct Ran {
    code: i32,
    out: String,
    err: String,
}

fn invoke(args: &[&str]) -> Ran {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = run(std::iter::once("craft-anything-cli").chain(args.iter().copied()), &mut out, &mut err);
    Ran { code, out: String::from_utf8_lossy(&out).into_owned(), err: String::from_utf8_lossy(&err).into_owned() }
}

#[test]
fn help_and_version_go_to_stdout_and_succeed_everywhere() {
    for args in [&["--help"][..], &["-h"], &["help", "setup"], &["setup", "--help"], &["ai", "model", "--help"], &["rebuild", "-h"]] {
        let r = invoke(args);
        assert_eq!((r.code, r.err.as_str()), (0, ""), "{args:?}");
        assert!(r.out.contains("Usage"), "{args:?}: {}", r.out);
    }
    // `--version` and `-V` work on the top level and on every built-in subcommand.
    for args in [
        &["--version"][..],
        &["-V"],
        &["setup", "--version"],
        &["doctor", "-V"],
        &["ai", "-V"],
        &["ai", "list", "--version"],
        &["rebuild", "-V"],
        &["chat", "--version"],
    ] {
        let r = invoke(args);
        assert_eq!((r.code, r.err.as_str()), (0, ""), "{args:?}");
        assert!(r.out.contains(env!("CARGO_PKG_VERSION")), "{args:?}: {}", r.out);
    }
}

#[test]
fn usage_errors_exit_2_with_the_message_on_stderr_and_nothing_on_stdout() {
    for args in [
        &["--bogus-flag", "commands"][..],
        &["setup", "--bogus"],
        &["doctor", "--client"],
        &["report", "--html", "--html"],
        &["--deep", "--clean-room", "commands"],
        &["ai", "add"],
        &[],
    ] {
        let r = invoke(args);
        assert_eq!(r.code, 2, "{args:?}: {}", r.err);
        assert_eq!(r.out, "", "{args:?}");
        assert!(r.err.contains("error:") || r.err.contains("Usage"), "{args:?}: {}", r.err);
    }
}

#[test]
fn a_documented_repeatable_flag_is_accepted_twice() {
    // `--client` is repeatable: both values reach the command.
    let matches = super::command().try_get_matches_from(["craft-anything-cli", "doctor", "--client", "claude_code", "--client", "codex"]).unwrap();
    let cli = <super::Cli as clap::FromArgMatches>::from_arg_matches(&matches).unwrap();
    let super::Command::Doctor(args) = cli.command else { panic!("not the doctor command") };
    assert_eq!(args.clients, ["claude_code", "codex"]);
}

#[test]
fn a_bad_log_level_is_refused_before_any_work() {
    let r = invoke(&["--log", "loud", "commands"]);
    assert_eq!((r.code, r.out.as_str()), (2, ""));
    assert!(r.err.contains("loud"), "{}", r.err);
}

#[test]
fn the_command_is_what_the_completions_and_man_pages_are_made_of() {
    let command = super::command();
    let names: Vec<_> = command.get_subcommands().map(|s| s.get_name().to_string()).collect();
    assert!(names.iter().any(|n| n == "setup") && names.iter().any(|n| n == "mcp"), "{names:?}");
    // The log variable is declared on its flag, so `--help` lists it.
    assert!(command.get_arguments().any(|a| a.get_id() == "log" && a.get_env().is_some()));
}

// The commands below start the engine (settings are only read, nothing is written) and print what
// they found on the run's own streams.

#[test]
fn commands_list_every_tool_as_json_or_text() {
    let r = invoke(&["commands", "--format", "json"]);
    assert_eq!((r.code, r.err.as_str()), (0, ""));
    let v: serde_json::Value = serde_json::from_str(&r.out).unwrap();
    assert!(v.as_array().is_some_and(|a| a.iter().any(|c| c["command"] == "core-session-show")));
    let t = invoke(&["commands", "--format", "text"]);
    assert_eq!(t.code, 0);
    assert!(t.out.contains("core-session-show"), "{}", t.out);
}

#[test]
fn capabilities_say_which_version_and_how_many_tools() {
    let r = invoke(&["--compact", "capabilities"]);
    assert_eq!((r.code, r.err.as_str()), (0, ""));
    let v: serde_json::Value = serde_json::from_str(&r.out).unwrap();
    assert_eq!(v["version"], env!("CARGO_PKG_VERSION"));
    assert!(v["tools"].as_u64().unwrap_or(0) > 0);
    assert_eq!(r.out.lines().count(), 1, "--compact is one line");
    assert!(invoke(&["capabilities"]).out.lines().count() > 1, "indented by default");
}

#[test]
fn a_tool_prints_its_result_and_its_help() {
    let r = invoke(&["core-session-show"]);
    assert_eq!((r.code, r.err.as_str()), (0, ""), "{}", r.out);
    serde_json::from_str::<serde_json::Value>(&r.out).unwrap();
    let h = invoke(&["core-session-show", "--help"]);
    assert_eq!(h.code, 0);
    assert!(h.out.contains("Usage: craft-anything-cli core-session-show"), "{}", h.out);
}

#[test]
fn an_unknown_tool_or_a_bad_tool_option_is_a_usage_error() {
    for args in [
        &["no-such-tool"][..],
        &["core-session-show", "--bogus"],
        &["core-session-show", "--deep", "--clean-room"],
        &["core-session-show", "--output-format", "xml"],
    ] {
        let r = invoke(args);
        assert_eq!((r.code, r.out.as_str()), (2, ""), "{args:?}: {}", r.err);
        assert!(r.err.starts_with("error: "), "{args:?}: {}", r.err);
    }
}

#[test]
fn a_command_that_fails_exits_1_with_the_error_on_both_streams() {
    let gone = std::env::temp_dir().join("craft-anything-cli-no-such-file.bin");
    let r = invoke(&["triage", gone.to_str().unwrap()]);
    assert_eq!(r.code, 1, "{}", r.err);
    assert!(r.out.contains("\"error\""), "{}", r.out);
    assert!(r.err.starts_with("error: "), "{}", r.err);
}

#[test]
fn a_tool_answers_its_version_and_refuses_repeated_and_conflicting_options_in_process() {
    for flag in ["--version", "-V"] {
        let r = invoke(&["core-session-show", flag]);
        assert_eq!((r.code, r.err.as_str()), (0, ""));
        assert!(r.out.contains(env!("CARGO_PKG_VERSION")), "{}", r.out);
    }
    for args in [
        &["core-session-show", "--allow-run", "--allow-run"][..],
        &["core-session-show", "--compact", "--compact"],
        &["core-session-show", "--project"],
        &["core-session-show", "--project=", "--compact"],
        &["--json", "--format", "text", "commands"],
    ] {
        let r = invoke(args);
        assert_eq!((r.code, r.out.as_str()), (2, ""), "{args:?}: {}", r.err);
    }
    // `--` ends the global options: what follows is the tool's.
    let r = invoke(&["core-session-show", "--", "--compact"]);
    assert_eq!(r.code, 2, "--compact after -- is the tool's argument, which it doesn't take: {}", r.err);
}

// ---- commands that save settings, keys and client configuration, over a folder of their own ----

fn sandbox() -> (tempfile::TempDir, crate::Context) {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let host = craft_anything_setup::Host { home, env: Default::default(), os: craft_anything_setup::Os::Linux };
    let context = crate::Context {
        config_dir: Some(dir.path().join("config")),
        host: Some(host),
        // Inside the folder of the test and never created, so the program is missing on every computer.
        mcp_command: Some(vec![dir.path().join("absent/craft-anything-cli").display().to_string(), "mcp".into()]),
        stdin: None,
        // Nothing installed here, whatever this computer has.
        detected: Some(Default::default()),
        interrupt: crate::Interrupt::new(),
        host_owns_logging: true,
        process_stdio: false,
    };
    (dir, context)
}

fn invoke_in(context: &crate::Context, args: &[&str]) -> Ran {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = crate::run_in(std::iter::once("craft-anything-cli").chain(args.iter().copied()), &mut out, &mut err, context.clone());
    Ran { code, out: String::from_utf8_lossy(&out).into_owned(), err: String::from_utf8_lossy(&err).into_owned() }
}

fn json(r: &Ran) -> serde_json::Value {
    serde_json::from_str(&r.out).unwrap_or_else(|e| panic!("not JSON ({e}): {}", r.out))
}

const SERVER: [&str; 8] = ["ai", "add", "srv", "--kind", "openai_compatible", "--model", "m1", "--base-url"];

fn add_server(cx: &crate::Context) {
    let mut args = SERVER.to_vec();
    args.push("http://127.0.0.1:9/v1");
    let r = invoke_in(cx, &args);
    assert_eq!((r.code, r.err.as_str()), (0, ""), "{}", r.out);
    assert_eq!(json(&r)["added"]["name"], "srv");
}

#[test]
fn a_backend_is_added_changed_listed_and_removed_in_the_given_folder() {
    let (dir, cx) = sandbox();
    assert_eq!(json(&invoke_in(&cx, &["ai", "list"])), serde_json::json!([]));
    add_server(&cx);
    // Saved in the folder the context names, not in the person's.
    assert!(dir.path().join("config/config.toml").is_file());
    let listed = json(&invoke_in(&cx, &["ai", "list"]));
    assert_eq!((listed[0]["name"].clone(), listed[0]["model"].clone()), ("srv".into(), "m1".into()));
    assert_eq!(json(&invoke_in(&cx, &["ai", "model", "srv", "m2"]))["model"], "m2");
    assert_eq!(json(&invoke_in(&cx, &["ai", "effort", "srv", "high"]))["effort"], "high");
    assert!(json(&invoke_in(&cx, &["ai", "effort", "srv"]))["levels"].is_array());
    assert_eq!(json(&invoke_in(&cx, &["ai", "request-rate", "srv", "30"]))["name"], "srv");
    assert!(json(&invoke_in(&cx, &["ai", "request-rate", "srv"]))["requests_per_minute"].is_u64());
    assert_eq!(json(&invoke_in(&cx, &["ai", "tools", "srv", "lean"]))["name"], "srv");
    assert_eq!(invoke_in(&cx, &["ai", "tools", "srv"]).code, 0);
    assert_eq!(invoke_in(&cx, &["ai", "off", "srv"]).code, 0);
    assert_eq!(json(&invoke_in(&cx, &["ai", "list"]))[0]["enabled"], false);
    assert_eq!(invoke_in(&cx, &["ai", "on", "srv"]).code, 0);
    assert_eq!(json(&invoke_in(&cx, &["ai", "builder", "srv"]))["builder"], "srv");
    assert_eq!(invoke_in(&cx, &["ai", "builder"]).code, 0);
    assert_eq!(invoke_in(&cx, &["ai", "extractor", "srv"]).code, 0);
    assert_eq!(json(&invoke_in(&cx, &["ai", "extractor"]))["extractor"], serde_json::Value::Null);
    assert_eq!(json(&invoke_in(&cx, &["ai", "key", "srv"]))["name"], "srv");
    assert_eq!(json(&invoke_in(&cx, &["ai", "key", "srv", "--forget"]))["changed"], "forgotten");
    assert_eq!(json(&invoke_in(&cx, &["ai", "program", "srv"]))["found"], true);
    assert_eq!(json(&invoke_in(&cx, &["ai", "folder", "srv"]))["found"], true);
    let text = invoke_in(&cx, &["--format", "text", "ai", "list"]);
    assert!(text.out.contains("name: srv"), "{}", text.out);
    // Nothing is listening at that address, so the model list and a test request fail with exit 1.
    for args in [&["ai", "model", "srv"][..], &["ai", "test", "srv"]] {
        let r = invoke_in(&cx, args);
        assert_eq!(r.code, 1, "{args:?}: {}", r.err);
        assert!(r.err.contains("Couldn't reach srv"), "{}", r.err);
    }
    assert_eq!(json(&invoke_in(&cx, &["ai", "remove", "srv"]))["removed"], true);
    let again = invoke_in(&cx, &["ai", "remove", "srv"]);
    assert_eq!((again.code, json(&again)["removed"].clone()), (1, false.into()));
    let detect = invoke_in(&cx, &["ai", "detect"]);
    assert_eq!(detect.code, 0);
    assert_eq!(json(&detect), serde_json::json!([]), "the context says nothing is installed");
}

#[test]
fn ai_commands_refuse_what_they_cannot_do() {
    let (_dir, cx) = sandbox();
    add_server(&cx);
    // Usage errors (exit 2) before anything is saved.
    for (args, needle) in [
        (&["ai", "add", "x", "--kind", "bogus"][..], "--kind must be one of"),
        (&["ai", "add", "x", "--kind", "openai_compatible", "--key-env", "CA_NO_SUCH_VARIABLE_X"], "CA_NO_SUCH_VARIABLE_X"),
    ] {
        let r = invoke_in(&cx, args);
        assert_eq!((r.code, r.out.as_str()), (2, ""), "{args:?}");
        assert!(r.err.contains(needle), "{args:?}: {}", r.err);
    }
    // Failures (exit 1) that name the backend or the value.
    for (args, needle) in [
        (&["ai", "add", "x", "--kind", "openai_compatible", "--base-url", "http://127.0.0.1:9/v1"][..], "Couldn't reach x"),
        (&["ai", "key", "nope"], "No AI backend named"),
        (&["ai", "effort", "srv", "bogus"], "isn't an effort level"),
        (&["ai", "tools", "srv", "bogus"], "isn't a tool list"),
        (&["ai", "builder", "nope"], "No AI backend named"),
        (&["ai", "folder", "srv", "relative/path"], "doesn't keep a folder"),
    ] {
        let r = invoke_in(&cx, args);
        assert_eq!(r.code, 1, "{args:?}: {}", r.err);
        assert!(r.err.contains(needle), "{args:?}: {}", r.err);
    }
    for args in [&["ai", "model", "nope", "m"][..], &["ai", "on", "nope"], &["ai", "off", "nope"]] {
        assert_eq!(invoke_in(&cx, args).code, 1, "{args:?}");
    }
    // The saved backend is untouched by all of that.
    assert_eq!(json(&invoke_in(&cx, &["ai", "list"])).as_array().map(Vec::len), Some(1));
}

#[test]
fn chat_and_rebuild_say_what_is_missing() {
    let (_dir, cx) = sandbox();
    let chat = invoke_in(&cx, &["chat", "hello"]);
    assert_eq!(chat.code, 1, "{}", chat.err);
    assert!(chat.err.contains("No AI is set up yet"), "{}", chat.err);
    // No AI and no agent app found (the context says none is installed): nothing can build.
    let rebuild = invoke_in(&cx, &["rebuild", "-", "make a thing", "--unattended"]);
    assert_eq!(rebuild.code, 1, "{}", rebuild.err);
    assert!(rebuild.err.contains("Building needs a coding agent"), "{}", rebuild.err);
    // The project of that attempt is in the folder of the context.
    assert!(rebuild.out.contains(&_dir.path().join("config/projects").display().to_string()), "{}", rebuild.out);
    add_server(&cx);
    let chat = invoke_in(&cx, &["chat", "hello"]);
    assert_eq!(chat.code, 1, "{}", chat.err);
    assert!(chat.err.contains("Couldn't reach srv"), "{}", chat.err);
    assert!(chat.err.contains(&_dir.path().join("config/logs").display().to_string()), "{}", chat.err);
    let rebuild = invoke_in(&cx, &["rebuild", "-", "make a thing", "--backend", "nope"]);
    assert_eq!(rebuild.code, 1);
    assert!(rebuild.err.contains("No AI backend named"), "{}", rebuild.err);
}

#[test]
fn setup_doctor_and_uninstall_work_on_the_given_home() {
    let (dir, cx) = sandbox();
    let claude = dir.path().join("home/.claude.json");
    let program = dir.path().join("absent/craft-anything-cli").display().to_string();
    let planned = invoke_in(&cx, &["setup", "--dry-run", "--client", "claude_code"]);
    assert_eq!(planned.code, 0, "{}", planned.err);
    assert_eq!(json(&planned)["status"], "planned");
    assert!(!claude.exists(), "a dry run writes nothing");
    let text = invoke_in(&cx, &["--format", "text", "setup", "--dry-run", "--client", "claude_code"]);
    assert!(text.out.contains(&format!("Register: {program} mcp")), "{}", text.out);
    let done = invoke_in(&cx, &["setup", "--yes", "--client", "claude_code"]);
    assert_eq!(done.code, 0, "{}", done.err);
    assert_eq!(json(&done)["status"], "configured");
    assert!(std::fs::read_to_string(&claude).unwrap_or_default().contains(&program));
    assert_eq!(json(&invoke_in(&cx, &["setup", "--yes", "--client", "claude_code"]))["status"], "unchanged");
    let text = invoke_in(&cx, &["--format", "text", "setup", "--client", "claude_code"]);
    assert!(text.out.contains("status: unchanged"), "{}", text.out);
    let unknown = invoke_in(&cx, &["setup", "--client", "nope"]);
    assert_eq!(unknown.code, 1);
    assert!(unknown.err.contains("Unknown client nope"), "{}", unknown.err);
    // The registered program is not there (whether or not this computer has its own), so the doctor reports a problem.
    let doctor = invoke_in(&cx, &["doctor", "--client", "claude_code"]);
    assert_eq!(doctor.code, 1, "{}", doctor.err);
    assert!(json(&doctor)["checks"].as_array().is_some_and(|c| c.iter().any(|c| c["name"] == "registration:claude_code" && c["status"] == "fail")));
    let text = invoke_in(&cx, &["--format", "text", "doctor"]);
    assert!(text.out.contains("[FAIL] registration:claude_code") && text.out.contains("problems found"), "{}", text.out);
    let removed = invoke_in(&cx, &["--format", "text", "uninstall"]);
    assert_eq!(removed.code, 0, "{}", removed.err);
    assert!(removed.out.contains("removed claude_code"), "{}", removed.out);
    assert_eq!(json(&invoke_in(&cx, &["uninstall"]))["status"], "nothing_to_remove");
}

#[test]
fn the_default_context_is_this_computers() {
    let cx = crate::Context::default();
    assert_eq!(cx.config_dir(), craft_anything_engine::settings::config_dir());
    assert_eq!(cx.host().home, craft_anything_setup::Host::current().home);
    assert!(cx.config_dir.is_none() && cx.host.is_none() && cx.mcp_command.is_none());
}

#[test]
fn mcp_refuses_a_bad_shared_target_before_serving() {
    let (dir, cx) = sandbox();
    let inbox = dir.path().join("inbox").display().to_string();
    for (args, needle) in [
        (vec!["mcp", "--inbox", inbox.as_str(), "--target", "{"], "Invalid shared target: EOF while parsing"),
        (vec!["mcp", "--target", "{\"x\":1}"], "unknown field `x`"),
    ] {
        let r = invoke_in(&cx, &args);
        assert_eq!((r.code, r.out.as_str()), (1, ""), "{args:?}");
        assert!(r.err.contains(needle), "{args:?}: {}", r.err);
    }
}

#[test]
fn triage_and_report_open_a_target_only_when_deep() {
    let (dir, cx) = sandbox();
    let file = dir.path().join("sample.txt");
    std::fs::write(&file, b"hello world").unwrap();
    let file = file.display().to_string();
    // Clean room never looks inside the original.
    for args in [&["triage", file.as_str()][..], &["report", file.as_str()]] {
        let r = invoke_in(&cx, args);
        assert_eq!(r.code, 1, "{args:?}");
        assert!(r.err.contains("Clean room never does"), "{}", r.err);
    }
    let triage = invoke_in(&cx, &["--deep", "triage", &file]);
    assert_eq!(triage.code, 0, "{}", triage.err);
    assert_eq!(json(&triage)["environment"]["clean_room"], false);
    let report = invoke_in(&cx, &["--deep", "report", &file]);
    assert_eq!(report.code, 0, "{}", report.err);
    assert!(report.out.starts_with("# Investigation report") && report.out.contains("sample.txt"), "{}", report.out);
    // Without a target it reports on the (empty) project, as text or as a file.
    let bare = invoke_in(&cx, &["report"]);
    assert!(bare.out.contains("No targets recorded"), "{}", bare.out);
    let page = dir.path().join("report.html");
    let wrote = invoke_in(&cx, &["report", "--html", "--out", &page.display().to_string()]);
    assert_eq!(wrote.code, 0, "{}", wrote.err);
    assert_eq!(json(&wrote)["result"]["format"], "html");
    assert!(std::fs::read_to_string(&page).unwrap().contains("<html"));
    let missing = invoke_in(&cx, &["--deep", "triage", &dir.path().join("nope").display().to_string()]);
    assert_eq!(missing.code, 1, "{}", missing.out);
}

#[test]
fn tool_flags_after_the_name_are_the_global_ones() {
    let (dir, cx) = sandbox();
    let project = dir.path().join("proj").display().to_string();
    let r = invoke_in(&cx, &["capabilities", "--project", &project, "--allow-run", "--deep", "--format", "text"]);
    assert_eq!(r.code, 0, "{}", r.err);
    assert!(r.out.starts_with("analysis_mode: deep"), "{}", r.out);
    assert!(dir.path().join("proj/project.toml").is_file(), "the project was opened where --project said");
    let clean = invoke_in(&cx, &["capabilities", "--clean-room", "--json"]);
    assert_eq!(json(&clean)["analysis_mode"], "clean-room");
    let bad = invoke_in(&cx, &["capabilities", "--format", "bogus"]);
    assert_eq!((bad.code, bad.out.as_str()), (2, ""));
    let none = invoke_in(&cx, &["capabilities", "--project"]);
    assert_eq!((none.code, none.out.as_str()), (2, ""));
    assert_eq!(invoke_in(&cx, &["--deep", "--clean-room", "capabilities"]).code, 2);
}

#[test]
fn every_log_level_is_accepted() {
    let (_dir, cx) = sandbox();
    for level in ["off", "error", "warn", "info", "debug", "trace"] {
        let r = invoke_in(&cx, &["--log", level, "capabilities"]);
        assert_eq!(r.code, 0, "{level}: {}", r.err);
    }
}

#[test]
fn setup_asks_before_it_changes_anything() {
    let (dir, cx) = sandbox();
    // An input that answers nothing declines, whether or not this process has a terminal.
    let cx = with_input(&cx, "");
    let text = invoke_in(&cx, &["--format", "text", "setup", "--client", "claude_code"]);
    assert_eq!(text.code, 1, "{}", text.err);
    assert!(text.out.contains("[create] Claude Code"), "{}", text.out);
    assert!(!dir.path().join("home/.claude.json").exists());
    let json_plan = invoke_in(&cx, &["setup", "--client", "claude_code"]);
    assert_eq!(json(&json_plan)["status"], "needs_confirmation");
    let all = invoke_in(&cx, &["setup", "--dry-run", "--all-detected"]);
    assert_eq!(json(&all)["status"], "planned");
}

#[test]
fn a_backend_that_cannot_be_saved_is_reported() {
    let (dir, cx) = sandbox();
    let config = dir.path().join("config");
    std::fs::create_dir_all(&config).unwrap();
    // The settings file's place is taken by a folder, so reading finds nothing and saving fails.
    std::fs::create_dir(config.join("config.toml")).unwrap();
    let mut args = SERVER.to_vec();
    args.push("http://127.0.0.1:9/v1");
    let r = invoke_in(&cx, &args);
    assert_eq!(r.code, 1, "{}", r.out);
    assert!(r.err.starts_with("error:"), "{}", r.err);
}

#[test]
fn an_unattended_rebuild_answers_for_the_person() {
    let ask = |kind: &str, choices: &[&str]| -> craft_anything_engine::inbox::Request {
        serde_json::from_value(serde_json::json!({"id": "r1", "kind": kind, "title": "Pick one", "choices": choices, "created_ms": 0})).unwrap()
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let mut io = crate::Io::new(&mut out, &mut err);
    io.pretty = false;
    let first = crate::rebuild_cmd::auto_answer(&mut io, &ask("question", &["red", "blue"]));
    assert_eq!((first.choice.as_deref(), first.text), (Some("red"), None));
    let open = crate::rebuild_cmd::auto_answer(&mut io, &ask("question", &[]));
    assert!(open.choice.is_none() && open.text.is_some_and(|t| t.contains("best judgement")));
    let approval = crate::rebuild_cmd::auto_answer(&mut io, &ask("approval", &[]));
    assert_eq!(approval.allow, Some(false));
    let said = String::from_utf8(out).unwrap();
    assert!(said.contains("Pick one → red (unattended)") && said.contains("→ no preference (unattended)") && said.contains("→ refused (unattended)"), "{said}");
}

#[test]
fn the_hook_notes_command_prints_nothing_when_no_notes_wait() {
    let (dir, cx) = sandbox();
    let r = invoke_in(&cx, &["builder-notes", &dir.path().join("none").display().to_string()]);
    assert_eq!((r.code, r.out.as_str(), r.err.as_str()), (0, "", ""));
}

#[test]
fn a_project_folder_is_created_then_opened_again() {
    let (dir, cx) = sandbox();
    let project = dir.path().join("again").display().to_string();
    for _ in 0..2 {
        assert_eq!(invoke_in(&cx, &["capabilities", "--project", &project]).code, 0);
    }
    assert!(dir.path().join("again/project.toml").is_file());
}

#[test]
fn the_log_value_is_checked_after_parsing_and_the_flag_is_named_when_typed() {
    let resolve = |args: &[&str]| {
        let matches = super::command().try_get_matches_from(std::iter::once("craft-anything-cli").chain(args.iter().copied())).unwrap();
        super::resolve_log(&matches)
    };
    assert_eq!(resolve(&["commands"]), Ok(None));
    assert_eq!(resolve(&["--log", "DEBUG", "commands"]), Ok(Some(super::LogLevel::Debug)));
    let typed = resolve(&["--log", "bogus", "commands"]).unwrap_err();
    assert!(typed.starts_with("invalid value 'bogus' for '--log <LEVEL>'"), "{typed}");
    // The value comes from the flag even when the tool's own arguments say `--log`.
    let tool = resolve(&["core-target-open", "--path", "--log=off"]).unwrap();
    assert_eq!(tool, None);
}

#[test]
fn the_log_follows_each_run_and_can_be_switched_off_again() {
    use log::Log as _;
    let sink = super::ProcessLog::new();
    let debug = log::Metadata::builder().level(log::Level::Debug).target("t").build();
    let error = log::Metadata::builder().level(log::Level::Error).target("t").build();
    assert!(!sink.enabled(&error), "nothing until a level is set");
    sink.set(super::LogLevel::Debug.filter());
    assert!(sink.enabled(&debug) && sink.enabled(&error));
    sink.set(super::LogLevel::Warn.filter());
    assert!(!sink.enabled(&debug) && sink.enabled(&error));
    sink.set(super::LogLevel::Off.filter());
    assert!(!sink.enabled(&error), "a later --log off turns it off again");
}

#[test]
fn compact_is_accepted_before_and_after_a_tool_name() {
    let (_dir, cx) = sandbox();
    let after = invoke_in(&cx, &["core-session-show", "--compact"]);
    assert_eq!(after.code, 0, "{}", after.err);
    let before = invoke_in(&cx, &["--compact", "core-session-show"]);
    assert_eq!((before.code, before.out.as_str()), (0, after.out.as_str()));
    assert_eq!(after.out.lines().count(), 1, "{}", after.out);
    let pretty = invoke_in(&cx, &["core-session-show"]);
    assert!(pretty.out.lines().count() > 1, "{}", pretty.out);
    assert_eq!(serde_json::from_str::<serde_json::Value>(&pretty.out).unwrap(), serde_json::from_str::<serde_json::Value>(&after.out).unwrap());
}

/// A destination that is full (or otherwise broken), or closed like `| head`.
struct Broken(std::io::ErrorKind);

impl std::io::Write for Broken {
    fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
        Err(self.0.into())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Err(self.0.into())
    }
}

#[test]
fn output_that_cannot_be_written_is_a_failure_except_for_a_closed_pipe() {
    let (_dir, cx) = sandbox();
    let args = ["craft-anything-cli", "ai", "list"];
    let mut err = Vec::new();
    let full = crate::run_in(args, &mut Broken(std::io::ErrorKind::StorageFull), &mut err, cx.clone());
    assert_eq!(full, 1, "the caller got nothing: not a success");
    let mut err = Vec::new();
    let closed = crate::run_in(args, &mut Broken(std::io::ErrorKind::BrokenPipe), &mut err, cx.clone());
    assert_eq!(closed, 0, "`| head` is not worth failing over");
    // The same for what goes to stderr.
    for (kind, failed) in [(std::io::ErrorKind::StorageFull, true), (std::io::ErrorKind::BrokenPipe, false)] {
        let (mut out, mut broken) = (Vec::new(), Broken(kind));
        let mut io = crate::Io::new(&mut out, &mut broken);
        io.error("something");
        io.warning("something else");
        assert_eq!(io.failed(), failed, "{kind:?}");
    }
}

#[test]
fn mcp_is_refused_by_a_run_that_is_not_the_binarys() {
    // `run` writes to the caller's writers; the process's stdin and stdout belong to the binary.
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = run(["craft-anything-cli", "mcp"], &mut out, &mut err);
    assert_eq!(code, 2, "{}", String::from_utf8_lossy(&err));
    assert!(out.is_empty(), "nothing is served on the caller's writers");
    assert!(String::from_utf8_lossy(&err).contains("craft-anything-cli binary"), "{}", String::from_utf8_lossy(&err));
}

#[test]
fn the_builder_hook_fails_when_it_cannot_hand_over_its_note() {
    let dir = tempfile::tempdir().unwrap();
    let notes = dir.path().join("notes");
    let notes_arg = notes.display().to_string();
    let (_dir, cx) = sandbox();
    let args = ["craft-anything-cli", "builder-notes", notes_arg.as_str()];
    // Nothing waits: nothing to print, success, even if the writer is broken.
    assert_eq!(crate::run_in(args, &mut Broken(std::io::ErrorKind::StorageFull), &mut Vec::new(), cx.clone()), 0);
    craft_anything_ai::rebuild::notes::hand_over(&notes, 1, "make it blue", None).unwrap();
    let code = crate::run_in(args, &mut Broken(std::io::ErrorKind::StorageFull), &mut Vec::new(), cx.clone());
    assert_eq!(code, 1, "the note was claimed but never delivered");
    // A closed pipe loses the claimed note just the same, so it fails too (unlike other output).
    craft_anything_ai::rebuild::notes::hand_over(&notes, 3, "make it green", None).unwrap();
    let code = crate::run_in(args, &mut Broken(std::io::ErrorKind::BrokenPipe), &mut Vec::new(), cx.clone());
    assert_eq!(code, 1, "a closed pipe must not report success for a claimed note");
    craft_anything_ai::rebuild::notes::hand_over(&notes, 2, "make it red", None).unwrap();
    let mut out = Vec::new();
    assert_eq!(crate::run_in(args, &mut out, &mut Vec::new(), cx), 0);
    assert!(String::from_utf8_lossy(&out).contains("make it red"));
}

#[test]
fn one_runs_interrupt_does_not_end_the_next() {
    let (_dir, cx) = sandbox();
    cx.interrupt.signal();
    let interrupted = invoke_in(&cx, &["commands"]);
    assert_eq!(interrupted.code, 130);
    let (_other_dir, other) = sandbox();
    let next = invoke_in(&other, &["commands"]);
    assert_eq!(next.code, 0, "{}", next.err);
}

#[test]
fn the_interrupt_watcher_trips_the_token_and_ends_with_its_command() {
    let (_dir, cx) = sandbox();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let watch = crate::interrupt_token(&mut crate::Io::new(&mut out, &mut err), &cx);
    assert!(!watch.is_cancelled());
    cx.interrupt.signal();
    let start = std::time::Instant::now();
    while !watch.is_cancelled() && start.elapsed() < std::time::Duration::from_secs(10) {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(watch.is_cancelled());
    // A command that ends first leaves no watcher behind: its thread has finished and let go of the flag.
    let (_dir, quiet) = sandbox();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let watch = crate::interrupt_token(&mut crate::Io::new(&mut out, &mut err), &quiet);
    assert!(std::sync::Arc::strong_count(&quiet.interrupt.0) > 1);
    drop(watch);
    assert_eq!(std::sync::Arc::strong_count(&quiet.interrupt.0), 1, "the watcher is gone once the command returns");
}

#[test]
fn watcher_failure_is_reported_once_on_the_given_writer() {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    crate::report_watcher_failure(&mut crate::Io::new(&mut out, &mut err), &std::io::Error::other("no threads"));
    let text = String::from_utf8(err).unwrap();
    assert_eq!(text.lines().count(), 1, "{text:?}");
    assert!(text.contains("Ctrl-C") && text.contains("no threads"), "{text:?}");
    assert!(out.is_empty(), "stdout stays clean");
}

#[test]
fn mcp_is_refused_over_a_given_input() {
    let (_dir, cx) = sandbox();
    let r = invoke_in(&with_input(&cx, ""), &["mcp"]);
    assert_eq!((r.code, r.out.as_str()), (2, ""));
    assert!(r.err.contains("standard input and output"), "{}", r.err);
}

#[test]
fn setup_and_uninstall_say_what_they_did_and_what_blocks_them() {
    let (dir, cx) = sandbox();
    let claude = dir.path().join("home/.claude.json");
    let done = invoke_in(&cx, &["--format", "text", "setup", "--yes", "--client", "claude_code"]);
    assert_eq!(done.code, 0, "{}", done.err);
    assert!(done.out.contains("status: configured") && done.out.contains("Restart"), "{}", done.out);
    // A config that is not JSON is not touched: the plan says why, and nothing is applied.
    std::fs::write(&claude, "{ not json").unwrap();
    let blocked = invoke_in(&cx, &["--format", "text", "setup", "--yes", "--client", "claude_code"]);
    assert_eq!(blocked.code, 1, "{}", blocked.out);
    assert!(blocked.out.contains("[blocked]") || blocked.out.contains("blocked"), "{}", blocked.out);
    let removed = invoke_in(&cx, &["--format", "text", "uninstall"]);
    assert_eq!(removed.code, 1, "{}", removed.out);
    assert!(removed.out.contains("blocked by Claude Code") && removed.out.contains("status: blocked") && removed.out.contains("Back up"), "{}", removed.out);
    assert_eq!(std::fs::read_to_string(&claude).unwrap(), "{ not json", "the file is left as it was");
}

#[test]
fn an_api_backend_has_no_agent_model_or_thinking() {
    let (dir, cx) = sandbox();
    add_server(&cx);
    // A target is opened before the chat starts, and clean room refuses that.
    let file = dir.path().join("x.txt").display().to_string();
    let chat = invoke_in(&cx, &["chat", "hello", "--target", &file]);
    assert_eq!(chat.code, 1, "{}", chat.err);
    assert!(chat.err.contains("Clean room never does"), "{}", chat.err);
    for args in [&["ai", "model", "srv", "--thinking", "high"][..], &["ai", "model", "srv", "--default"], &["ai", "model", "nope", "--default"]] {
        let r = invoke_in(&cx, args);
        assert_eq!(r.code, 1, "{args:?}: {}", r.out);
        assert!(r.err.contains("does not offer a live model") || r.err.contains("No AI backend named"), "{args:?}: {}", r.err);
    }
}

#[test]
fn a_project_that_cannot_be_made_stops_every_command_that_needs_the_engine() {
    let (dir, cx) = sandbox();
    // A folder below a file can be neither opened nor created.
    let file = dir.path().join("a-file");
    std::fs::write(&file, "x").unwrap();
    let project = file.join("project").display().to_string();
    let target = dir.path().join("t.txt").display().to_string();
    for args in [
        vec!["--project", &project, "mcp"],
        vec!["--project", &project, "triage", &target],
        vec!["--project", &project, "report"],
        vec!["--project", &project, "capabilities"],
        vec!["--project", &project, "chat", "hello"],
        vec!["--project", &project, "ai", "list"],
    ] {
        let r = invoke_in(&cx, &args);
        assert_eq!(r.code, 1, "{args:?}: {}", r.out);
        assert!(r.err.contains("a-file"), "{args:?}: {}", r.err);
    }
}

fn with_input(cx: &crate::Context, text: &str) -> crate::Context {
    crate::Context { stdin: Some(crate::Stdin::new(text)), ..cx.clone() }
}

#[test]
fn a_key_is_read_from_the_given_input() {
    let (_dir, cx) = sandbox();
    add_server(&cx);
    let saved = invoke_in(&with_input(&cx, "sk-test-key\n"), &["ai", "key", "srv", "--key-stdin"]);
    assert_eq!(saved.code, 0, "{}", saved.err);
    assert!(!saved.out.contains("sk-test-key"), "the key is never printed");
    assert_eq!(json(&invoke_in(&cx, &["ai", "list"]))[0]["key_stored"], true);
    let empty = invoke_in(&with_input(&cx, "  \n"), &["ai", "key", "srv", "--key-stdin"]);
    assert_eq!((empty.code, empty.out.as_str()), (2, ""), "{}", empty.err);
    let mut add = SERVER.to_vec();
    add.extend(["http://127.0.0.1:9/v1", "--key-stdin"]);
    let none = invoke_in(&with_input(&cx, ""), &add);
    assert_eq!(none.code, 2, "{}", none.err);
}

#[test]
fn setup_applies_what_the_given_input_confirms() {
    let (dir, cx) = sandbox();
    let claude = dir.path().join("home/.claude.json");
    let no = invoke_in(&with_input(&cx, "n\n"), &["--format", "text", "setup", "--client", "claude_code"]);
    assert_eq!(no.code, 1, "{}", no.out);
    assert!(!claude.exists());
    let yes = invoke_in(&with_input(&cx, "y\n"), &["--format", "text", "setup", "--client", "claude_code"]);
    assert_eq!(yes.code, 0, "{}", yes.err);
    assert!(yes.err.contains("Apply these") && yes.out.contains("status: configured"), "{}{}", yes.err, yes.out);
    assert!(claude.is_file());
}

#[test]
fn a_rebuild_asks_the_person_through_the_given_input() {
    let (_dir, cx) = sandbox();
    // An approval names its action, so "always for this project" is offered.
    let ask = |kind: &str, choices: &[&str]| -> craft_anything_engine::inbox::Request {
        let mut r: craft_anything_engine::inbox::Request = serde_json::from_value(
            serde_json::json!({"id": "r1", "kind": kind, "title": "Pick one", "detail": "some\ncontext", "choices": choices, "created_ms": 0}),
        )
        .unwrap();
        r.action = (kind == "approval").then(|| "run".to_string());
        r
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let mut io = crate::Io::new(&mut out, &mut err);
    io.pretty = false;
    let answer = |text: &str, io: &mut crate::Io<'_>, r| crate::rebuild_cmd::prompt_answer(io, &with_input(&cx, text), &r);
    let by_number = answer("2\n", &mut io, ask("question", &["red", "blue"]));
    assert_eq!(by_number.choice.as_deref(), Some("blue"));
    let by_text = answer("teal\n", &mut io, ask("question", &["red", "blue"]));
    assert_eq!((by_text.choice, by_text.text.as_deref()), (None, Some("teal")));
    let always = answer("a\n", &mut io, ask("approval", &[]));
    assert_eq!((always.allow, always.always), (Some(true), true));
    // With no action named, the approval is only ever allowed once.
    let mut no_action = ask("approval", &[]);
    no_action.action = None;
    let once = answer("Yes\n", &mut io, no_action);
    assert_eq!((once.allow, once.always), (Some(true), false));
    let refused = answer("n\n", &mut io, ask("approval", &[]));
    assert_eq!(refused.allow, Some(false));
    let said = String::from_utf8(out).unwrap();
    assert!(said.contains("? Pick one") && said.contains("  some\n  context") && said.contains("1) red") && said.contains("Allow? [y]es"), "{said}");
}
