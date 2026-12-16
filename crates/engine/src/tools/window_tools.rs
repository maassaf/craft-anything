//! A picture of a program while it runs: start it, wait for its window, picture the window and
//! close the program. For studying how an app or game looks (R2.4) and, later, comparing a rebuild
//! with it. It runs the program, so it needs the person's consent. Ids follow docs/tool-ids.md.

use super::web_common::{Image, encode_png, png_artifact};
use crate::tool::{Ctx, Effects, Requires, ToolOutput, ToolSpec, Toolset, parse_params, schema_of};
use craft_anything_evidence::{Confidence, Coverage, ErrorCode, EvidenceBuilder, Location, Subject, ToolError};
use craft_anything_platform::process::Process;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

mod process_tree;

/// Largest picture kept inline in the evidence (bigger ones are only written to `output`).
const MAX_INLINE: usize = 8 * 1024 * 1024;
/// How much longer to look past `wait_secs` for a window that isn't there yet: a busy computer can
/// make any program late, and one look decides nothing.
const LATE_WINDOW: Duration = Duration::from_secs(10);
/// Pause between those looks.
const LOOK_AGAIN: Duration = Duration::from_millis(250);
/// How long the program gets to quit when asked before it's killed.
const CLOSE_GRACE: Duration = Duration::from_secs(3);
/// Most UI elements saved to `ui_tree`.
const UI_TREE_NODES: usize = 1000;

pub fn specs() -> Vec<ToolSpec> {
    vec![ToolSpec {
        id: "native_window_capture",
        title: "Picture a program's window",
        summary: "Start a program (an app or a game), wait for its window, take a picture of it and close the program (Windows, macOS, and Linux with an X display; a Windows program on Linux starts through Wine when it is installed, except in Clean room, which never reads the file to tell). Optionally save the PNG to `output`, and the UI tree of its windows (as runtime_ui_read reads it; Windows and macOS) to `ui_tree` as JSON. It runs the program, so it needs consent.",
        beginner: "Opens a program for a few seconds and takes a picture of its window.",
        toolset: Toolset::Runtime,
        effects: Effects::LAUNCHES_PROCESS.union(Effects::EXECUTES_FOREIGN_CODE).union(Effects::WRITES_FILESYSTEM).union(Effects::MUTATES_SESSION),
        requires: Requires::Nothing,
        input_schema: schema_of::<CaptureParams>,
        run: native_window_capture,
    }]
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CaptureParams {
    /// The program to start (an absolute path).
    pub program: PathBuf,
    /// Arguments for it.
    #[serde(default)]
    pub args: Vec<String>,
    /// Working folder for the program (an absolute directory). Defaults to its executable's folder.
    #[serde(default)]
    pub working_directory: Option<PathBuf>,
    /// Seconds to let it start and draw before the picture (default 8, at most 120).
    #[serde(default)]
    pub wait_secs: Option<u64>,
    /// Save the picture here as a PNG (an absolute path; its folder must exist).
    #[serde(default)]
    pub output: Option<PathBuf>,
    /// Also save the UI tree of its windows here as JSON, read just before it's closed (an
    /// absolute path; its folder must exist). Windows and macOS.
    #[serde(default)]
    pub ui_tree: Option<PathBuf>,
}

/// How [`native_window_capture`] starts the program.
#[derive(Debug, PartialEq)]
enum Start {
    Direct,
    /// Through this Wine: a Windows program off Windows.
    Wine(PathBuf),
    /// A Windows program off Windows, with no Wine to start it.
    WineMissing,
}

/// Off Windows, a Windows program starts through Wine. Telling one apart reads the file's PE
/// header, and Clean room reads nothing inside the original, so there the program starts directly,
/// as any other does, and its file is never opened.
fn how_to_start(
    program: &Path,
    clean_room: bool,
    on_windows: bool,
    is_windows_program: impl FnOnce(&Path) -> bool,
    find_wine: impl FnOnce() -> Option<PathBuf>,
) -> Start {
    if clean_room || on_windows || !is_windows_program(program) {
        return Start::Direct;
    }
    find_wine().map_or(Start::WineMissing, Start::Wine)
}

/// Validate paths before starting a program, run it in the requested folder, then return window
/// evidence and optional PNG/UI-tree artifacts. Unsupported hosts never start the program.
fn native_window_capture(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: CaptureParams = parse_params(params)?;
    if !p.program.is_absolute() || !p.program.is_file() {
        return Err(
            ToolError::invalid(format!("{} isn't a program file.", p.program.display())).with_remediation("Pass the full path of the program to start.")
        );
    }
    if p.ui_tree.as_ref().is_some_and(|t| !t.is_absolute()) {
        return Err(ToolError::invalid("ui_tree must be an absolute path"));
    }
    if p.working_directory.as_ref().is_some_and(|d| !d.is_absolute() || !d.is_dir()) {
        return Err(ToolError::invalid("working_directory must be an existing absolute directory"));
    }
    // Refused before the program starts where no picture can be taken.
    if !craft_anything_platform::window::SUPPORTED {
        return Err(craft_anything_platform::window::unsupported());
    }
    craft_anything_platform::window::check_can_see_windows()?;
    let wait = Duration::from_secs(p.wait_secs.unwrap_or(8).clamp(1, 120));
    let dir = p.working_directory.unwrap_or_else(|| p.program.parent().map(PathBuf::from).unwrap_or_default());
    let cancel = ctx.cancel.clone();
    ctx.report(None, format!("Starting {} for {} s…", p.program.display(), wait.as_secs()));
    let wine = match how_to_start(&p.program, ctx.session.clean_room(), cfg!(windows), craft_anything_platform::wine::is_windows_program, || {
        craft_anything_platform::which::which("wine")
    }) {
        Start::Direct => None,
        Start::Wine(wine) => Some(wine),
        Start::WineMissing => {
            return Err(ToolError::new(
                ErrorCode::EngineMissing,
                format!("{} is a Windows program, and Wine isn't installed to start it here.", p.program.display()),
            )
            .with_remediation("Install Wine (the `wine` command), or picture it on Windows."));
        }
    };
    let launch = match &wine {
        Some(wine) => Process::new(wine).arg(&p.program),
        None => Process::new(&p.program),
    };
    let mut running = launch
        .args(&p.args)
        .cwd(&dir)
        .timeout(wait + Duration::from_secs(60))
        .stdout_cap(64 * 1024)
        .cancel_when(move || cancel.is_cancelled())
        .label("the program")
        .behind_other_windows()
        .spawn()?;
    let started = Instant::now();
    while started.elapsed() < wait {
        if ctx.cancel.is_cancelled() {
            running.kill_and_wait(Duration::from_secs(10));
            return Err(ToolError::cancelled());
        }
        if running.is_finished() {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let name = p.program.file_stem().map(|s| s.to_string_lossy().into_owned());
    let pid = running.pid();
    let late_until = Instant::now() + LATE_WINDOW;
    let shot = process_tree::keep_looking(
        || {
            process_tree::capture(
                pid,
                || process_tree::snapshot(&ctx.cancel),
                |pid| {
                    if ctx.cancel.is_cancelled() {
                        return Err(ToolError::cancelled());
                    }
                    craft_anything_platform::window::capture_window(pid, None)
                },
            )
        },
        || Instant::now() < late_until && !ctx.cancel.is_cancelled() && !running.is_finished(),
        LOOK_AGAIN,
    )
    // A launcher hands over to a program that isn't its child: last, its name finds the window.
    .or_else(|e| match e.code {
        ErrorCode::NotFound => craft_anything_platform::window::capture_window(running.pid(), name.as_deref()).map(|shot| (running.pid(), shot)),
        _ => Err(e),
    });
    // Read while it still runs; a tree that can't be read is only left out.
    let tree = shot.as_ref().ok().and_then(|(pid, _)| p.ui_tree.as_ref().map(|_| super::apple_runtime::ui_tree(ctx, *pid, UI_TREE_NODES)));
    // Always closed again, picture or not, and confirmed before we return (a caller such as the
    // CLI may exit right after, before a background kill would happen). Asked first, so it can
    // stop helpers that aren't in its process group and let go of its files. The window's owner
    // is asked: a launcher's child found among its descendants, or the program itself (never a
    // same-named program found outside them, which isn't ours).
    let owner = shot.as_ref().ok().map(|(pid, _)| *pid);
    if !running.close_and_wait(owner, CLOSE_GRACE, Duration::from_secs(10)) {
        log::warn!("{} may still be running", p.program.display());
    }
    let (_, shot) = shot?;
    let png = encode_png(&Image { width: shot.width, height: shot.height, rgba: shot.rgba })?;
    if let Some(out) = &p.output {
        if !out.is_absolute() {
            return Err(ToolError::invalid("output must be an absolute path"));
        }
        crate::project::write_atomic(out, &png)?;
    }
    let mut result = json!({"title": shot.title, "app": shot.app, "width": shot.width, "height": shot.height, "after_secs": started.elapsed().as_secs()});
    if let Some(o) = result.as_object_mut() {
        if let Some(out) = &p.output {
            o.insert("output".into(), json!(out.display().to_string()));
        }
        if png.len() <= MAX_INLINE {
            o.insert("screenshot".into(), png_artifact(&png)?);
        }
        match (&p.ui_tree, tree) {
            (Some(path), Some(Ok(tree))) => {
                let json = serde_json::to_vec_pretty(&tree).map_err(|e| ToolError::internal(e.to_string()))?;
                crate::project::write_atomic(path, &json)?;
                let nodes = tree.get("nodes").and_then(Value::as_array).map_or(0, Vec::len);
                o.insert("ui_tree".into(), json!({"path": path.display().to_string(), "nodes": nodes}));
            }
            (_, Some(Err(e))) => {
                o.insert("ui_tree_error".into(), json!(e.message));
            }
            _ => {}
        }
    }
    if let (Some(wine), Some(o)) = (&wine, result.as_object_mut()) {
        o.insert("started_with".into(), json!(wine.display().to_string()));
    }
    let mut b =
        EvidenceBuilder::new("native_window_capture", Subject { kind: "program".into(), sha256: None, name: name.clone() }, super::artifact_tools::env(ctx))
            .params(json!({"program": p.program.display().to_string(), "args": p.args, "working_directory": dir, "wait_secs": wait.as_secs()}))
            .result(result)
            .summary(format!("Pictured \"{}\" ({}×{}) after {} s.", shot.title, shot.width, shot.height, started.elapsed().as_secs()))
            .confidence(Confidence::Observed)
            .coverage(Coverage::complete(1));
    if let Some(out) = &p.output {
        b = b.location(Location::new("path", out.to_string_lossy()));
    }
    let ev = b.build().map_err(|e| ToolError::new(ErrorCode::Internal, e.message))?;
    Ok(ToolOutput::evidence(ev))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CallOptions, Caller, Consent, Engine};

    /// Reject missing consent, invalid paths and unsupported hosts before launching any program.
    #[test]
    fn it_needs_consent_and_a_real_program() {
        let e = Engine::new(crate::testing::session());
        let p = json!({"program": std::env::temp_dir().join("no-such-program.exe")});
        assert_eq!(e.call("native_window_capture", p.clone(), CallOptions::new(Caller::Mcp)).unwrap_err().code, ErrorCode::ConsentRequired);
        let granted = CallOptions::new(Caller::Mcp).with_consent(Consent::Granted);
        assert!(e.call("native_window_capture", p, granted).unwrap_err().message.contains("isn't a program file"));
        let exe = std::env::current_exe().unwrap();
        let relative = json!({"program": exe, "ui_tree": "tree.json"});
        assert!(
            e.call("native_window_capture", relative, CallOptions::new(Caller::Mcp).with_consent(Consent::Granted)).unwrap_err().message.contains("ui_tree"),
            "checked before anything starts"
        );
        let dir = tempfile::tempdir().unwrap();
        for invalid in [PathBuf::from("relative"), dir.path().join("missing")] {
            let params = json!({"program": exe, "working_directory": invalid});
            assert!(
                e.call("native_window_capture", params, CallOptions::new(Caller::Mcp).with_consent(Consent::Granted))
                    .unwrap_err()
                    .message
                    .contains("working_directory"),
                "checked before anything starts"
            );
        }
        // Where windows can't be pictured (no X display on Linux, say), nothing is started.
        let refused = if craft_anything_platform::window::SUPPORTED {
            craft_anything_platform::window::check_can_see_windows().err().map(|e| e.code)
        } else {
            Some(ErrorCode::FeatureMissing)
        };
        if let Some(code) = refused {
            let err = e.call("native_window_capture", json!({"program": exe}), CallOptions::new(Caller::Mcp).with_consent(Consent::Granted)).unwrap_err();
            assert_eq!(err.code, code);
        }
    }

    /// Clean room never opens the program's file to tell a Windows program apart, so a Windows
    /// game picked there is started as it is, not through Wine. Deep mode reads its header.
    #[test]
    fn clean_room_never_reads_the_program_to_pick_wine() {
        let game = Path::new("/games/Game.exe");
        let never_read = |_: &Path| -> bool { panic!("Clean room read the program's file") };
        let never_looked_for = || -> Option<PathBuf> { panic!("Clean room looked for Wine") };
        for on_windows in [false, true] {
            assert_eq!(how_to_start(game, true, on_windows, never_read, never_looked_for), Start::Direct);
        }
        let wine = PathBuf::from("/usr/bin/wine");
        assert_eq!(how_to_start(game, false, false, |_| true, || Some(wine.clone())), Start::Wine(wine));
        assert_eq!(how_to_start(game, false, false, |_| true, || None), Start::WineMissing);
        assert_eq!(how_to_start(game, false, true, never_read, never_looked_for), Start::Direct, "Windows starts it directly");
        assert_eq!(how_to_start(game, false, false, |_| false, never_looked_for), Start::Direct, "not a Windows program");
    }

    /// A window the probe opens itself (osascript's own NSWindow), pictured as a launched program's.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "needs a desktop session and Screen Recording permission"]
    fn a_started_programs_window_is_pictured() {
        let script = r#"ObjC.import("Cocoa");
var app = $.NSApplication.sharedApplication;
app.setActivationPolicy($.NSApplicationActivationPolicyRegular);
var w = $.NSWindow.alloc.initWithContentRectStyleMaskBackingDefer($.NSMakeRect(200, 200, 400, 300), $.NSWindowStyleMaskTitled, $.NSBackingStoreBuffered, false);
w.title = "Craft window probe";
w.makeKeyAndOrderFront(null);
app.activateIgnoringOtherApps(true);
$.NSRunLoop.currentRunLoop.runUntilDate($.NSDate.dateWithTimeIntervalSinceNow(60));"#;
        let e = Engine::new(crate::testing::session());
        let params = json!({"program": "/usr/bin/osascript", "args": ["-l", "JavaScript", "-e", script], "wait_secs": 3});
        let shot = e.call("native_window_capture", params, CallOptions::new(Caller::Mcp).with_consent(Consent::Granted)).unwrap().to_json()["result"].clone();
        assert!(shot["title"].as_str().is_some_and(|t| t.contains("probe")), "{shot}");
        assert!(shot["width"].as_u64().is_some_and(|w| w >= 400), "at least the window's own width: {shot}");
    }
}
