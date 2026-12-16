//! Recording a walkthrough of an Android app (`adb_walkthrough_record`): a list of steps sent to
//! the device, with a picture of the screen and its controls saved before the first step and after
//! each one, and a `walkthrough.json` that says what was done and what came of it, so the same
//! walk can be compared later (against a rebuild, or another device).
//!
//! The folder holds, for capture `NN`: `step-NN.png` (the screen) and `step-NN.json` (its controls,
//! as `adb_ui_show` reads them, typed text left out). `walkthrough.json` is versioned
//! ([`FORMAT`], [`VERSION`]).
//!
//! Typed text is kept in the file so the walk can be repeated, except a step marked `secret` and
//! any text typed while the focused field looked like a password (marked as one, or named or hinted
//! as a password, PIN or code) or while the screen couldn't be read: those are kept out, with only
//! their length.
//!
//! A walk can be recorded a few steps at a time (`append`): the caller looks at the last capture,
//! chooses the next steps and adds them. The file that comes of it is the one a single recording
//! of all the steps writes, so the replay reads both alike.

use super::adb_tools::{adb_for, dev_ev, ensure_online, screencap, serial_of};
use super::adb_ui_tools::{DUMP_TIMEOUT, read_screen};
use super::artifact_tools::{UnlessWritten, create_absent_dir};
use super::native_common::spec;
use crate::tool::{Ctx, Effects, Requires, ToolOutput, ToolSpec, Toolset, parse_params, schema_of};
use craft_anything_engines::adb::Adb;
use craft_anything_engines::android_input::{self, Command, Step};
use craft_anything_engines::android_ui::{UiNode, UiTree};
use craft_anything_evidence::{Coverage, CoverageStatus, ErrorCode, Limitation, Location, ToolError};
use craft_anything_platform::fs::{open_lock_file, read_file_capped, write_atomic};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;
use std::time::Duration;

pub const WALKTHROUGH_TOOL: &str = "adb_walkthrough_record";
pub const REPLAY_TOOL: &str = "adb_walkthrough_replay";
/// What `walkthrough.json` says it is.
pub const FORMAT: &str = "craft-anything-android-walkthrough";
/// Its version; a change to its shape bumps this and adds a migration step.
pub const VERSION: u32 = 1;

/// How long the screen is given to settle after a step unless told otherwise.
const DEFAULT_SETTLE_MS: u32 = 1000;
/// How long one step may take on the device.
const STEP_TIMEOUT: Duration = Duration::from_secs(30);
/// Longest walkthrough name.
const MAX_NAME: usize = 120;
/// Words that mark a field as one for a secret, in its id, hint or description.
use craft_anything_engines::android_walk::SECRET_WORDS;
/// Longest `by` (who recorded a walk).
const MAX_BY: usize = 40;
/// Marker written when an append dispatched input to the device but failed to save `walkthrough.json`.
const APPEND_INTERRUPTED_MARKER: &str = ".append-interrupted";

pub fn specs() -> Vec<ToolSpec> {
    vec![
        spec(
            WALKTHROUGH_TOOL,
            "Record a walkthrough",
            "Send a list of steps to a device (the same steps as adb_input_send: tap, long_press, swipe, text, key, wait) and save, before the first step and after each one but a wait, a picture of the screen (step-NN.png) and its controls (step-NN.json, as adb_ui_show reads them), with walkthrough.json saying each step and what came of it. output_directory must be absolute and must not exist yet. With `append`, output_directory is instead a walk this tool recorded on the same device and finished: the new steps are added to it (no capture before the first, since the last one saved is that screen), its file comes out as one recording of all the steps would, and a walk may hold at most 50 steps. `by` says who recorded it (a short word, kept in the file; set on the first recording only). settle_ms (default 1000, at most 10000) is how long the screen is given after each step. Typed text is kept in walkthrough.json so the walk can be repeated, except a text step marked secret and any text typed into a field that looks like a password or while the screen couldn't be read. A step the device refuses ends the walk there; what was recorded so far is kept and says where it stopped. Changes the device.",
            "Go through an app step by step and save a picture of every screen on the way.",
            Toolset::Adb,
            Effects::MUTATES_SESSION
                | Effects::LAUNCHES_PROCESS
                | Effects::ACCESSES_NETWORK
                | Effects::MUTATES_DEVICE
                | Effects::WRITES_FILESYSTEM
                | Effects::CARRIES_TARGET_CONTENT,
            Requires::Engine("adb"),
            schema_of::<WalkParams>,
            adb_walkthrough_record,
        ),
        spec(
            REPLAY_TOOL,
            "Replay a walkthrough",
            "Run a walkthrough saved by adb_walkthrough_record again, on the same app, a rebuild of it or another device, saving new captures the same way, and say for each capture what changed from the recording: the app on screen, the controls a person can act on that were added or removed (by class, id and label; at most 20 named each way), the controls both have that sit somewhere else (`moved`, each with its edges as shares of the screen in the recording and the replay; a screen of another size compares, one of another shape doesn't), and whether the picture is byte for byte the same. walkthrough is the saved walkthrough.json (or its folder); texts it kept out are given in secrets, in the order they're typed, and are kept out of the new file too. Incomplete recordings are refused unless allow_incomplete is true, in which case only the steps completed before it stopped are replayed. other_app replays it on another app (a rebuild of the recorded one): the app's name is not compared and controls are matched by kind and label only. output_directory must be absolute and must not exist yet. Changes the device.",
            "Do a recorded walk through an app again and see which screens came out different.",
            Toolset::Adb,
            Effects::MUTATES_SESSION
                | Effects::LAUNCHES_PROCESS
                | Effects::ACCESSES_NETWORK
                | Effects::MUTATES_DEVICE
                | Effects::WRITES_FILESYSTEM
                | Effects::CARRIES_TARGET_CONTENT,
            Requires::Engine("adb"),
            schema_of::<ReplayParams>,
            adb_walkthrough_replay,
        ),
    ]
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct WalkParams {
    /// Device serial from adb_devices_find (e.g. emulator-5554).
    serial: String,
    /// Absolute host folder that must not exist yet; it is created fresh.
    output_directory: String,
    /// The steps, in order.
    steps: Vec<Step>,
    /// A name for the walk ("sign in", "add to cart").
    #[serde(default)]
    name: Option<String>,
    /// How long the screen is given to settle after each step, in milliseconds (default 1000).
    #[serde(default)]
    settle_ms: Option<u32>,
    /// Add the steps to the finished walk in output_directory instead of starting a new one.
    #[serde(default)]
    append: bool,
    /// Who records it (letters, digits, `-`, `_`; e.g. `study`). Kept in the file.
    #[serde(default)]
    by: Option<String>,
}

/// Whether a field looks like one for a secret: marked as a password, or named, hinted or
/// described as one. Errs towards yes.
fn looks_secret(n: &UiNode) -> bool {
    n.password
        || n.looks_secret
        || [&n.resource_id, &n.hint, &n.content_desc].iter().any(|v| {
            let v = v.to_lowercase();
            SECRET_WORDS.iter().any(|w| v.contains(w))
        })
}

/// The field that has the keyboard on a screen, if one does.
fn focused(tree: &UiTree) -> Option<&UiNode> {
    tree.nodes.iter().find(|n| n.focused)
}

/// A step as the file keeps it. `secret` is whether its text is kept out.
fn recorded(step: &Step, secret: bool) -> Value {
    match step {
        Step::Text { text, .. } => json!({
            "action": "text",
            "text": if secret { None } else { Some(text) },
            "secret": secret,
            "characters": text.chars().count(),
        }),
        other => serde_json::to_value(other).unwrap_or(Value::Null),
    }
}

/// What one capture saved, and anything it couldn't. When `suppress_picture` is true (after a
/// secret text step), the screenshot is intentionally omitted so typed secrets are never saved in
/// an unredacted PNG.
fn capture(adb: &Adb, serial: &str, dir: &Path, index: usize, step: Value, suppress_picture: bool, tree_out: &mut Option<UiTree>) -> Result<Value, ToolError> {
    let stem = format!("step-{index:02}");
    let mut problems = Vec::new();
    let picture = if suppress_picture {
        None
    } else {
        match screencap(adb, serial) {
            Ok(png) => {
                let file = format!("{stem}.png");
                write_atomic(&dir.join(&file), &png)?;
                Some(file)
            }
            Err(e) => {
                problems.push(format!("picture: {}", e.message));
                None
            }
        }
    };
    let (controls, package, summary) = match read_screen(adb, serial) {
        Ok(tree) => {
            let file = format!("{stem}.json");
            let text = serde_json::to_vec_pretty(&tree).map_err(|e| ToolError::new(ErrorCode::Internal, e.to_string()))?;
            write_atomic(&dir.join(&file), &text)?;
            let package = tree.nodes.iter().map(|n| n.package.clone()).find(|p| !p.is_empty());
            let summary = json!({
                "controls": tree.nodes.len(),
                "interactive": tree.nodes.iter().filter(|n| n.interactive()).count(),
                "focused": focused(&tree).map(|n| if n.label.is_empty() { n.resource_id.clone() } else { n.label.clone() }),
            });
            *tree_out = Some(tree);
            (Some(file), package, summary)
        }
        Err(e) => {
            problems.push(format!("controls: {}", e.message));
            *tree_out = None;
            (None, None, Value::Null)
        }
    };
    Ok(json!({
        "index": index,
        "step": step,
        "screenshot": picture,
        "controls": controls,
        "package": package,
        "screen": summary,
        "problems": problems,
    }))
}

fn manifest(name: Option<&str>, by: Option<&str>, serial: &str, settle_ms: u32, walk: &Walk) -> Value {
    let mut doc = json!({
        "format": FORMAT,
        "version": VERSION,
        "name": name,
        "serial": serial,
        "settle_ms": settle_ms,
        "steps": walk.steps,
        "captures": walk.captures,
        "complete": walk.stopped.is_none(),
        "stopped": walk.stopped,
    });
    // Who recorded it, when the caller said: an additive field older files don't have.
    if let (Some(by), Value::Object(m)) = (by, &mut doc) {
        m.insert("by".into(), json!(by));
    }
    if walk.secret_active
        && let Value::Object(m) = &mut doc
    {
        m.insert("secret_active".into(), json!(true));
    }
    doc
}

/// Whether the walk saved in `doc` can take `more` steps on `serial`: one this tool wrote, in this
/// version, on the same device, finished, and within the step limit with them.
fn appendable(doc: &Value, serial: &str, more: usize) -> Result<(), ToolError> {
    if doc.get("format").and_then(Value::as_str) != Some(FORMAT) {
        return Err(ToolError::invalid("output_directory holds no walkthrough adb_walkthrough_record wrote, so nothing can be added to it."));
    }
    match doc.get("version").and_then(Value::as_u64) {
        Some(v) if v == u64::from(VERSION) => {}
        v => return Err(ToolError::invalid(format!("This adds to walkthrough version {VERSION}; the file says {v:?}."))),
    }
    if doc.get("replay_of").is_some() {
        return Err(ToolError::invalid("That folder is a replay; steps are added to a recording."));
    }
    if doc.get("serial").and_then(Value::as_str) != Some(serial) {
        return Err(ToolError::invalid(format!(
            "That walk was recorded on another device ({}); add to it on the same one.",
            doc.get("serial").and_then(Value::as_str).unwrap_or("unknown")
        )));
    }
    if doc.get("complete").and_then(Value::as_bool) != Some(true) {
        return Err(ToolError::invalid("That walk ended early, so the screen it stopped on isn't known; record a new one."));
    }
    let (Some(steps), Some(captures)) = (doc.get("steps").and_then(Value::as_array), doc.get("captures").and_then(Value::as_array)) else {
        return Err(ToolError::invalid("That walk lists no steps or captures to add to."));
    };
    if captures.is_empty() {
        return Err(ToolError::invalid("That walk has no capture of its first screen; record a new one."));
    }
    let total = steps.len().saturating_add(more);
    if total > android_input::MAX_STEPS {
        return Err(ToolError::invalid(format!(
            "A walk holds at most {} steps (it is replayed in one go); this one has {} and {more} more were given.",
            android_input::MAX_STEPS,
            steps.len()
        )));
    }
    Ok(())
}

/// The walk in `old` with what `more` did after it: the file one recording of all the steps writes.
fn extend_manifest(old: &Value, settle_ms: u32, more: &Walk) -> Value {
    let list = |k: &str| old.get(k).and_then(Value::as_array).cloned().unwrap_or_default();
    let all = Walk {
        steps: list("steps").into_iter().chain(more.steps.iter().cloned()).collect(),
        captures: list("captures").into_iter().chain(more.captures.iter().cloned()).collect(),
        stopped: more.stopped.clone(),
        secrets: more.secrets,
        secret_active: more.secret_active,
    };
    manifest(
        old.get("name").and_then(Value::as_str),
        old.get("by").and_then(Value::as_str),
        old.get("serial").and_then(Value::as_str).unwrap_or_default(),
        settle_ms,
        &all,
    )
}

/// What a walk on the device came to.
struct Walk {
    /// Every step sent (waits too), as the file keeps them.
    steps: Vec<Value>,
    captures: Vec<Value>,
    stopped: Option<Value>,
    secrets: usize,
    /// True while a secret typed during this walk (or an earlier appended part) may still be
    /// visible on screen, so screenshots stay suppressed until verified clear.
    secret_active: bool,
}

/// Continuity fingerprint for one actionable control on a screen.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct ControlSig {
    name: String,
    enabled: bool,
    checked: Option<bool>,
    bounds: Option<[i32; 4]>,
}

/// Expected screen state at the end of a saved walkthrough before appending new steps.
struct AppendCheck {
    package: Option<String>,
    /// Sorted continuity signatures for every actionable control on the saved screen.
    controls: Vec<ControlSig>,
}

/// Sorted list of continuity signatures for every actionable control in `tree`, so append
/// continuity detects control changes, enabled/checked-state changes, and moved or swapped
/// controls before sending input.
fn control_layout_signature(tree: &Value) -> Vec<ControlSig> {
    let mut out: Vec<ControlSig> = acted_on(tree, true)
        .map(|(name, n)| {
            let enabled = n.get("enabled").and_then(Value::as_bool).unwrap_or(false);
            let checkable = n.get("checkable").and_then(Value::as_bool).unwrap_or(false);
            let checked = checkable.then(|| n.get("checked").and_then(Value::as_bool).unwrap_or(false));
            let bounds = n.get("bounds").and_then(|b| {
                let edge = |k: &str| b.get(k).and_then(Value::as_i64).and_then(|v| i32::try_from(v).ok());
                Some([edge("left")?, edge("top")?, edge("right")?, edge("bottom")?])
            });
            ControlSig { name, enabled, checked, bounds }
        })
        .collect();
    out.sort();
    out
}

/// Load the last saved capture's package and actionable controls (with enabled state and bounds)
/// so append mode can verify the device is still on the exact saved screen before dispatching input.
fn load_append_check(dir: &Path, doc: &Value) -> Result<AppendCheck, ToolError> {
    let last = doc
        .get("captures")
        .and_then(Value::as_array)
        .and_then(|a| a.last())
        .ok_or_else(|| ToolError::invalid("Cannot append: the saved walkthrough has no last capture to verify screen continuity."))?;
    let controls_path = saved_file(dir, last, "controls")
        .ok_or_else(|| ToolError::invalid("Cannot append: the last saved capture has no readable controls file to verify screen continuity."))?;
    let saved_tree: Value = serde_json::from_slice(&read_capped(&controls_path, MAX_SAVED)?)
        .map_err(|e| ToolError::invalid(format!("Cannot append: the last saved capture's controls file is not readable JSON: {e}")))?;
    if saved_tree.get("incomplete").and_then(Value::as_bool) == Some(true) || saved_tree.get("dropped").and_then(Value::as_u64).unwrap_or(0) > 0 {
        return Err(ToolError::invalid("Cannot append: the last saved capture's UI tree is incomplete, so screen continuity cannot be verified.")
            .with_remediation("Start a new recording."));
    }
    let package = last
        .get("package")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| craft_anything_engines::android_walk::package(&saved_tree).map(str::to_string));
    let controls = control_layout_signature(&saved_tree);
    Ok(AppendCheck { package, controls })
}

/// Verify that `live` matches the saved screen's package, actionable controls, and control positions.
fn verify_append_screen(expected: &AppendCheck, live: &UiTree) -> Result<(), ToolError> {
    if live.incomplete || live.dropped > 0 {
        return Err(ToolError::invalid("Cannot append: the device's current UI tree is incomplete, so screen continuity cannot be verified.")
            .with_remediation("Wait for the screen to settle or start a new recording."));
    }
    let live_pkg = live.nodes.iter().map(|n| n.package.as_str()).find(|s| !s.is_empty());
    if let Some(pkg) = expected.package.as_deref()
        && live_pkg != Some(pkg)
    {
        return Err(ToolError::invalid(format!(
            "Cannot append: the walkthrough ended on {pkg}, but the device is now showing {}.",
            live_pkg.unwrap_or("another screen")
        ))
        .with_remediation("Return the device to the saved screen or start a new recording."));
    }
    let live_val = serde_json::to_value(live).unwrap_or(Value::Null);
    let live_controls = control_layout_signature(&live_val);
    if live_controls != expected.controls {
        return Err(ToolError::invalid("Cannot append: the device screen's controls or positions no longer match the last saved capture.")
            .with_remediation("Restore the saved screen on the device or start a new recording."));
    }
    Ok(())
}

/// Whether `tree` proves that no secret or hidden-text field remains visible on screen.
/// Requires a complete dump with no dropped nodes and at least one usable screen node.
fn screen_clear_of_secrets(tree: Option<&UiTree>) -> bool {
    let Some(t) = tree else { return false };
    let has_usable = t.nodes.iter().any(|n| !n.class.is_empty() || !n.package.is_empty() || n.bounds.is_some());
    !t.incomplete && t.dropped == 0 && has_usable && !t.nodes.iter().any(|n| looks_secret(n) || n.text_hidden)
}

/// Sleep up to `dur`, returning `false` promptly when `cancel` is triggered before it elapses.
fn sleep_cancellable(dur: Duration, cancel: &craft_anything_platform::cancel::CancelToken) -> bool {
    let deadline = std::time::Instant::now() + dur;
    loop {
        if cancel.is_cancelled() {
            return false;
        }
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return true;
        }
        std::thread::sleep(left.min(Duration::from_millis(50)));
    }
}

/// Record that an append dispatched input to the device before failing to persist `walkthrough.json`.
fn mark_append_interrupted(dir: &Path, reason: &str) -> Result<(), ToolError> {
    let payload = serde_json::to_vec_pretty(&json!({"interrupted": true, "reason": reason})).unwrap_or_default();
    write_atomic(&dir.join(APPEND_INTERRUPTED_MARKER), &payload)
}

/// Persist the extended manifest after an append walk; if input already ran on the device and
/// writing `walkthrough.json` fails, leave `.append-interrupted` so a retry cannot replay against
/// the stale baseline.
fn commit_append_manifest<F>(dir: &Path, doc: &Value, settle_ms: u32, w: &Walk, dispatched: bool, write: F) -> Result<std::path::PathBuf, ToolError>
where
    F: FnOnce(&Path, &Value) -> Result<std::path::PathBuf, ToolError>,
{
    let extended = extend_manifest(doc, settle_ms, w);
    match write(dir, &extended) {
        Ok(file) => Ok(file),
        Err(err) => {
            if dispatched {
                let _ = mark_append_interrupted(dir, &err.message);
            }
            Err(err)
        }
    }
}

/// Send `steps` one by one, capturing the screen before the first and after each but a wait.
/// A text step whose `keep_out` is true is kept out of the record whatever the screen shows.
/// `after` is how many captures the walk already has when steps are added to it: the screen is
/// then read but not saved before the first step (the last capture is that screen), and the new
/// captures carry on its numbering. `dispatched` is set to `true` as soon as a shell input command
/// is sent to the device.
#[allow(clippy::too_many_arguments)]
fn walk(
    ctx: &mut Ctx<'_>,
    adb: &Adb,
    serial: &str,
    dir: &Path,
    steps: &[Step],
    commands: &[Command],
    settle: Duration,
    keep_out: &[bool],
    after: usize,
    initial_secret_active: bool,
    append_check: Option<&AppendCheck>,
    dispatched: &mut bool,
) -> Result<Walk, ToolError> {
    let mut tree: Option<UiTree> = None;
    let mut captures = Vec::new();
    let mut secret_active = initial_secret_active;
    if after == 0 {
        captures.push(capture(adb, serial, dir, 0, Value::Null, secret_active, &mut tree)?);
    } else {
        tree = read_screen(adb, serial).ok();
    }
    let mut stopped: Option<Value> = None;
    let mut secrets = 0usize;
    let mut kept = Vec::new();
    let mut checked_first_shell = append_check.is_none();
    let total = commands.len();
    for (i, (step, command)) in steps.iter().zip(commands).enumerate() {
        if ctx.cancel.is_cancelled() {
            stopped = Some(json!({"before_step": i.saturating_add(1), "reason": "stopped by the person"}));
            break;
        }
        ctx.report(Some(i as f32 / total as f32), format!("Step {} of {total}", i.saturating_add(1)));
        // Text typed into a field that looks like a password is kept out, marked or not.
        // Refresh focus right before typing so a preceding wait or navigation cannot leave stale focus.
        let secret = if matches!(step, Step::Text { .. }) {
            let explicit = matches!(step, Step::Text { secret: true, .. }) || keep_out.get(i).copied().unwrap_or(false);
            if explicit {
                true
            } else {
                tree = read_screen(adb, serial).ok();
                // If the fresh tree could not be read, is partial, or has no known focused control,
                // keep the text out rather than risking recording a secret in plaintext.
                tree.as_ref().is_none_or(|t| t.incomplete || t.dropped > 0 || focused(t).is_none_or(looks_secret))
            }
        } else {
            false
        };
        if secret {
            secret_active = true;
        }
        let step_record = recorded(step, secret);
        match command {
            Command::Pause(ms) => {
                if !sleep_cancellable(Duration::from_millis(u64::from(*ms)), &ctx.cancel) {
                    stopped = Some(json!({"at_step": i.saturating_add(1), "reason": "stopped by the person"}));
                    break;
                }
                kept.push(step_record);
                continue;
            }
            Command::Shell(line) => {
                // Re-verify append continuity right before the first shell dispatch so a leading
                // pause or asynchronous navigation cannot send input to the wrong screen.
                if !checked_first_shell && let Some(expected) = append_check {
                    checked_first_shell = true;
                    match read_screen(adb, serial).and_then(|live| {
                        verify_append_screen(expected, &live)?;
                        Ok(live)
                    }) {
                        Ok(live) => tree = Some(live),
                        Err(e) => {
                            // No shell command has run yet, so return the continuity error directly
                            // and leave the original complete manifest untouched.
                            return Err(e);
                        }
                    }
                }
                *dispatched = true;
                let refused = match adb.shell(serial, line) {
                    Ok(out) => {
                        let said = format!("{}{}", out.stdout_text(), out.stderr_text());
                        let line = said.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default();
                        let bad = ["Error", "Exception", "error:", "Usage:", "Unknown"].iter().any(|w| line.contains(w));
                        (bad || !out.success).then(|| if line.is_empty() { format!("exit code {:?}", out.code) } else { line.chars().take(300).collect() })
                    }
                    Err(e) => Some(e.message),
                };
                if let Some(why) = refused {
                    stopped = Some(json!({"at_step": i.saturating_add(1), "reason": why}));
                    break;
                }
            }
        }
        if !sleep_cancellable(settle, &ctx.cancel) {
            stopped = Some(json!({"at_step": i.saturating_add(1), "reason": "stopped by the person"}));
            break;
        }
        secrets = secrets.saturating_add(usize::from(secret));
        kept.push(step_record.clone());
        // Keep screenshots suppressed after a secret step until a fresh complete control tree
        // verifies no secret/hidden-text field remains visible on screen.
        let suppress_now = if secret_active && !secret {
            let fresh = read_screen(adb, serial).ok();
            if screen_clear_of_secrets(fresh.as_ref()) {
                secret_active = false;
                false
            } else {
                true
            }
        } else {
            secret_active
        };
        captures.push(capture(adb, serial, dir, after.saturating_add(captures.len()), step_record, suppress_now, &mut tree)?);
    }
    Ok(Walk { steps: kept, captures, stopped, secrets, secret_active })
}

/// Acquire an exclusive advisory lock protecting creation, replacement, and appending of a
/// walkthrough folder at `dir` (via a sibling `.<name>.lock` file). Shared with Android study
/// promotion so a concurrent study cannot overwrite a person-recorded walk.
pub fn lock_walkthrough_path(dir: &Path) -> Result<std::fs::File, ToolError> {
    let parent = dir.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent).map_err(|e| ToolError::io(parent.display(), e))?;
    let name = dir.file_name().and_then(|n| n.to_str()).filter(|n| !n.is_empty()).unwrap_or("walkthrough");
    let lock_path = parent.join(format!(".{name}.lock"));
    let file = open_lock_file(&lock_path, true)?;
    file.lock().map_err(|e| ToolError::io(lock_path.display(), e))?;
    Ok(file)
}

fn check_settle(settle_ms: u32) -> Result<Duration, ToolError> {
    if settle_ms > android_input::MAX_WAIT_MS {
        return Err(ToolError::invalid(format!("settle_ms can be at most {}.", android_input::MAX_WAIT_MS)));
    }
    Ok(Duration::from_millis(u64::from(settle_ms)))
}

fn write_manifest(dir: &Path, doc: &Value) -> Result<std::path::PathBuf, ToolError> {
    let file = dir.join("walkthrough.json");
    let text = serde_json::to_vec_pretty(doc).map_err(|e| ToolError::new(ErrorCode::Internal, e.to_string()))?;
    write_atomic(&file, &text)?;
    Ok(file)
}

fn adb_walkthrough_record(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: WalkParams = parse_params(params)?;
    let serial = serial_of(&p.serial)?;
    let commands = android_input::commands(&p.steps)?;
    let settle_ms = p.settle_ms.unwrap_or(DEFAULT_SETTLE_MS);
    check_settle(settle_ms)?;
    if p.name.as_ref().is_some_and(|n| n.len() > MAX_NAME || n.chars().any(char::is_control)) {
        return Err(ToolError::invalid(format!("name must be one line of at most {MAX_NAME} bytes.")));
    }
    if p.by.as_ref().is_some_and(|b| b.is_empty() || b.len() > MAX_BY || !b.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')) {
        return Err(ToolError::invalid(format!("by must be 1 to {MAX_BY} letters, digits, - or _.")));
    }
    // The walk being added to, read and checked before the device is touched.
    let earlier = if p.append {
        if p.name.is_some() || p.by.is_some() {
            return Err(ToolError::invalid("name and by are set when a walk is first recorded; leave them out when adding to it."));
        }
        let given = Path::new(&p.output_directory);
        if !given.is_absolute() {
            return Err(ToolError::invalid("output_directory must be an absolute path."));
        }
        if given.join(APPEND_INTERRUPTED_MARKER).exists() {
            return Err(ToolError::invalid(
                "Cannot append: an earlier append sent input to the device before failing to save walkthrough.json, so the saved baseline may no longer match the device.",
            )
            .with_remediation("Start a new recording, or inspect the folder and remove .append-interrupted only after restoring the device to the last saved capture."));
        }
        let file = given.join("walkthrough.json");
        if !file.is_file() {
            return Err(ToolError::new(ErrorCode::NotFound, format!("{} has no walkthrough.json to append to.", given.display())));
        }
        let doc: Value =
            serde_json::from_slice(&read_capped(&file, MAX_SAVED)?).map_err(|e| ToolError::invalid(format!("{} isn't JSON: {e}", file.display())))?;
        appendable(&doc, serial, p.steps.len())?;
        Some(doc)
    } else {
        None
    };
    let settle_ms = match (&earlier, p.settle_ms) {
        (Some(doc), None) => doc.get("settle_ms").and_then(Value::as_u64).and_then(|v| u32::try_from(v).ok()).unwrap_or(settle_ms),
        (Some(doc), Some(requested)) => {
            if let Some(existing) = doc.get("settle_ms").and_then(Value::as_u64).and_then(|v| u32::try_from(v).ok())
                && existing != requested
            {
                return Err(ToolError::invalid(format!(
                    "Cannot append with settle_ms {requested}: this walkthrough was recorded with settle_ms {existing}, and changing it would alter earlier steps' replay timing."
                ))
                .with_remediation(format!("Omit settle_ms (or pass settle_ms: {existing}) to match the recording, or start a new recording.")));
            }
            requested
        }
        (None, _) => settle_ms,
    };
    let settle = check_settle(settle_ms)?;
    let adb = adb_for(ctx)?.timeout(STEP_TIMEOUT.max(DUMP_TIMEOUT)).idle_timeout(STEP_TIMEOUT.max(DUMP_TIMEOUT));
    ensure_online(&adb, serial)?;
    let (dir, file, w) = match &earlier {
        Some(_) => {
            let dir = Path::new(&p.output_directory).to_path_buf();
            let _walk_lock = lock_walkthrough_path(&dir)?;
            if dir.join(APPEND_INTERRUPTED_MARKER).exists() {
                return Err(ToolError::invalid(
                    "Cannot append: an earlier append sent input to the device before failing to save walkthrough.json, so the saved baseline may no longer match the device.",
                )
                .with_remediation("Start a new recording, or inspect the folder and remove .append-interrupted only after restoring the device to the last saved capture."));
            }
            let manifest_file = dir.join("walkthrough.json");
            let doc: Value = serde_json::from_slice(&read_capped(&manifest_file, MAX_SAVED)?)
                .map_err(|e| ToolError::invalid(format!("{} isn't JSON: {e}", manifest_file.display())))?;
            appendable(&doc, serial, p.steps.len())?;
            // Require a readable last saved capture and verify the device's actionable screen
            // matches it before dispatching any appended steps.
            let expected = load_append_check(&dir, &doc)?;
            let live = read_screen(&adb, serial).map_err(|e| {
                ToolError::new(
                    ErrorCode::ProgramFailed,
                    format!("Could not verify that the device is still on the last saved screen before appending: {}", e.message),
                )
                .with_remediation("Restore the saved screen on the device or start a new recording.")
            })?;
            verify_append_screen(&expected, &live)?;
            let prior_secret = doc.get("secret_active").and_then(Value::as_bool).unwrap_or(false)
                || doc.get("steps").and_then(Value::as_array).is_some_and(|s| s.iter().any(|x| x.get("secret").and_then(Value::as_bool) == Some(true)));
            let after = doc.get("captures").and_then(Value::as_array).map_or(0, Vec::len);
            let mut dispatched = false;
            let w = match walk(ctx, &adb, serial, &dir, &p.steps, &commands, settle, &[], after, prior_secret, Some(&expected), &mut dispatched) {
                Ok(w) => w,
                Err(e) => {
                    if dispatched {
                        let _ = mark_append_interrupted(&dir, &e.message);
                    }
                    return Err(e);
                }
            };
            let file = commit_append_manifest(&dir, &doc, settle_ms, &w, dispatched, write_manifest)?;
            (dir, file, w)
        }
        None => {
            let target = Path::new(&p.output_directory);
            if !target.is_absolute() {
                return Err(ToolError::invalid("output_directory must be an absolute path."));
            }
            let _walk_lock = lock_walkthrough_path(target)?;
            let dir = create_absent_dir(&p.output_directory)?;
            let made = UnlessWritten::new(&dir);
            let mut dispatched = false;
            let w = walk(ctx, &adb, serial, &dir, &p.steps, &commands, settle, &[], 0, false, None, &mut dispatched)?;
            let file = write_manifest(&dir, &manifest(p.name.as_deref(), p.by.as_deref(), serial, settle_ms, &w))?;
            made.keep();
            (dir, file, w)
        }
    };
    let Walk { captures, stopped, secrets, .. } = w;

    let problems: usize = captures.iter().map(|c| c["problems"].as_array().map_or(0, Vec::len)).sum();
    let mut lims = vec![Limitation::new("device_changed", "This acted on the device's screen.")];
    if let Some(s) = &stopped {
        lims.push(Limitation::new("stopped_early", format!("The walk ended early: {}", s["reason"].as_str().unwrap_or("unknown"))));
    }
    if problems > 0 {
        lims.push(Limitation::new("captures_missing", format!("{problems} picture(s) or control list(s) could not be taken; each capture says which.")));
    }
    if secrets > 0 {
        lims.push(Limitation::new(
            "secret_text_not_kept",
            format!("{secrets} typed text(s) looked secret and were not saved; repeating the walk needs them again."),
        ));
    }
    let summary = match &stopped {
        None => format!("Recorded {} capture(s) over {} step(s) to {}.", captures.len(), p.steps.len(), dir.display()),
        Some(_) => format!("Recorded {} capture(s) before the walk ended early; saved to {}.", captures.len(), dir.display()),
    };
    let mut coverage = Coverage::complete(captures.len() as u64);
    if stopped.is_some() {
        coverage.status = CoverageStatus::Partial;
    }
    let steps_for_record: Vec<Value> = captures.iter().map(|c| c["step"].clone()).collect();
    let e = dev_ev(
        ctx,
        WALKTHROUGH_TOOL,
        serial,
        json!({"serial": serial, "output_directory": dir, "name": p.name, "by": p.by, "append": p.append, "settle_ms": settle_ms, "steps": p.steps.len()}),
    )
    .result(json!({
        "file": file,
        "appended": p.append,
        "captures": captures.len(),
        "last_capture": captures.last(),
        "complete": stopped.is_none(),
        "stopped": stopped,
        "steps": steps_for_record,
    }))
    .summary(summary)
    .limitations(lims)
    .location(Location::new("path", file.to_string_lossy()))
    .coverage(coverage)
    .build()?;
    Ok(ToolOutput::evidence(e))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ReplayParams {
    /// Device serial from adb_devices_find (e.g. emulator-5554).
    serial: String,
    /// Absolute path of a walkthrough.json written by adb_walkthrough_record (or its folder).
    walkthrough: String,
    /// Absolute host folder that must not exist yet; the new captures go there.
    output_directory: String,
    /// The texts the walk kept out (secret ones), in the order they're typed.
    #[serde(default)]
    secrets: Vec<String>,
    /// How long the screen is given after each step, in milliseconds (default: the recording's).
    #[serde(default)]
    settle_ms: Option<u32>,
    /// The replay runs on another app (a rebuild of the recorded one): the app's name isn't
    /// compared, and controls are matched by kind and label, not by their ids.
    #[serde(default)]
    other_app: bool,
    /// Replay the completed prefix of an incomplete recording instead of refusing it.
    #[serde(default)]
    allow_incomplete: bool,
}

/// Largest walkthrough.json or controls file read back.
const MAX_SAVED: u64 = 8 * 1024 * 1024;
/// Largest saved picture read back to compare.
const MAX_PICTURE: u64 = 64 * 1024 * 1024;
/// Controls named per capture as added or removed.
const MAX_LISTED: usize = 20;

fn read_capped(path: &Path, cap: u64) -> Result<Vec<u8>, ToolError> {
    read_file_capped(path, cap)
}

/// The steps of a saved walk, with the kept-out texts filled from `secrets` in order, and for each
/// whether its text was kept out. Also returns whether waits are known (files that list every step)
/// and whether the source recording was complete. Refuses incomplete recordings unless
/// `allow_incomplete` is true, and strips any failed tail step recorded at `stopped.at_step`.
fn saved_steps(doc: &Value, secrets: &[String], allow_incomplete: bool) -> Result<(Vec<Step>, Vec<bool>, bool, bool), ToolError> {
    let source_complete = doc.get("complete").and_then(Value::as_bool) != Some(false) && doc.get("stopped").is_none_or(Value::is_null);
    if !source_complete && !allow_incomplete {
        return Err(ToolError::invalid("This walkthrough ended early and is incomplete.")
            .with_remediation("Record a complete walkthrough, or pass allow_incomplete: true to replay only the steps completed before it stopped."));
    }
    let listed = doc.get("steps").and_then(Value::as_array).filter(|s| !s.is_empty());
    let mut source: Vec<&Value> = match listed {
        Some(s) => s.iter().collect(),
        None => {
            doc.get("captures").and_then(Value::as_array).map(|c| c.iter().filter_map(|c| c.get("step")).filter(|s| !s.is_null()).collect()).unwrap_or_default()
        }
    };
    if !source_complete {
        let cut = doc
            .pointer("/stopped/at_step")
            .or_else(|| doc.pointer("/stopped/before_step"))
            .and_then(Value::as_u64)
            .and_then(|v| usize::try_from(v).ok())
            .map(|one_based| one_based.saturating_sub(1));
        if let Some(limit) = cut
            && source.len() > limit
        {
            source.truncate(limit);
        }
    }
    let needed = source.iter().filter(|s| s.get("action").and_then(Value::as_str) == Some("text") && !s.get("text").is_some_and(Value::is_string)).count();
    if needed != secrets.len() {
        return Err(ToolError::invalid(format!(
            "The walk kept out {needed} text(s); give exactly that many in secrets, in the order they're typed ({} given).",
            secrets.len()
        )));
    }
    let mut left = secrets.iter();
    let mut steps = Vec::with_capacity(source.len());
    let mut kept_out = Vec::with_capacity(source.len());
    for (i, s) in source.iter().enumerate() {
        if s.get("action").and_then(Value::as_str) == Some("text") {
            let (text, out) = match s.get("text").and_then(Value::as_str) {
                Some(t) => (t.to_string(), s.get("secret").and_then(Value::as_bool).unwrap_or(false)),
                None => (left.next().cloned().unwrap_or_default(), true),
            };
            steps.push(Step::Text { text, secret: out });
            kept_out.push(out);
        } else {
            let step: Step =
                serde_json::from_value((*s).clone()).map_err(|e| ToolError::invalid(format!("Saved step {} can't be read: {e}", i.saturating_add(1))))?;
            steps.push(step);
            kept_out.push(false);
        }
    }
    Ok((steps, kept_out, listed.is_some(), source_complete))
}

/// The controls a person can act on in a saved controls file, each with its name (class, id and
/// label; class and label without `with_ids`).
fn acted_on(tree: &Value, with_ids: bool) -> impl Iterator<Item = (String, &Value)> {
    let flag = |n: &Value, k: &str| n.get(k).and_then(Value::as_bool).unwrap_or(false);
    let text = |n: &Value, k: &str| n.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
    tree.get("nodes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(move |n| ["clickable", "long_clickable", "checkable", "scrollable", "focusable"].iter().any(|k| flag(n, k)))
        .map(move |n| {
            let class = text(n, "class");
            let short = class.rsplit('.').next().unwrap_or_default().to_string();
            let id = text(n, "resource_id");
            let name = if with_ids && !id.is_empty() { format!("{short} {id} \"{}\"", text(n, "label")) } else { format!("{short} \"{}\"", text(n, "label")) };
            (name, n)
        })
}

/// Multiplicity of actionable controls per identity (`class [id] "label"`).
fn control_counts(tree: &Value, with_ids: bool) -> std::collections::BTreeMap<String, usize> {
    let mut counts = std::collections::BTreeMap::new();
    for (name, _) in acted_on(tree, with_ids) {
        *counts.entry(name).or_insert(0) += 1;
    }
    counts
}

/// How far an edge of a control may sit from where the recording has it, as a share of the
/// screen's width or height, and still count as the same place.
pub const LAYOUT_TOLERANCE: f64 = 0.04;
/// How far two screens' width-to-height ratios may differ for their layouts to be compared.
const ASPECT_TOLERANCE: f64 = 0.02;

/// A PNG's width and height, from its header.
fn png_size(png: &[u8]) -> Option<(f64, f64)> {
    if !png.starts_with(b"\x89PNG\r\n\x1a\n") || png.get(12..16) != Some(b"IHDR".as_slice()) {
        return None;
    }
    let number = |at: usize| png.get(at..at.checked_add(4)?).and_then(|b| <[u8; 4]>::try_from(b).ok()).map(u32::from_be_bytes);
    let (w, h) = (number(16)?, number(20)?);
    (w > 0 && h > 0).then(|| (f64::from(w), f64::from(h)))
}

/// A control's edges in pixels: left, top, right, bottom.
fn edges(n: &Value) -> Option<[f64; 4]> {
    let b = n.get("bounds")?;
    let edge = |k: &str| b.get(k).and_then(Value::as_i64).and_then(|v| i32::try_from(v).ok()).map(f64::from);
    Some([edge("left")?, edge("top")?, edge("right")?, edge("bottom")?])
}

/// The screen's size when there is no picture to say: the furthest right and bottom edge of any
/// control (the root spans the screen).
fn tree_size(tree: &Value) -> Option<(f64, f64)> {
    let all = tree.get("nodes").and_then(Value::as_array)?;
    let (w, h) = all.iter().filter_map(edges).fold((0.0f64, 0.0f64), |(w, h), e| (w.max(e[2]), h.max(e[3])));
    (w > 0.0 && h > 0.0).then_some((w, h))
}

/// Where each control a person can act on sits, as shares of the screen (left, top, right,
/// bottom), by name; several with one name (list rows) are in reading order.
fn control_places(tree: &Value, with_ids: bool, (w, h): (f64, f64)) -> std::collections::BTreeMap<String, Vec<[f64; 4]>> {
    let mut places: std::collections::BTreeMap<String, Vec<[f64; 4]>> = std::collections::BTreeMap::new();
    for (name, n) in acted_on(tree, with_ids) {
        if let Some(e) = edges(n) {
            places.entry(name).or_default().push([e[0] / w, e[1] / h, e[2] / w, e[3] / h]);
        }
    }
    for list in places.values_mut() {
        list.sort_by(|a, b| a[1].total_cmp(&b[1]).then(a[0].total_cmp(&b[0])));
    }
    places
}

/// The controls both captures have that sit somewhere else in the replay, or `None` when the two
/// layouts can't be compared: a screen's size isn't known, or the screens have different shapes.
fn compare_layout(old: &Value, new: &Value, with_ids: bool, old_size: Option<(f64, f64)>, new_size: Option<(f64, f64)>) -> Option<Vec<Value>> {
    let (old_size, new_size) = (old_size?, new_size?);
    let (a, b) = (old_size.0 / old_size.1, new_size.0 / new_size.1);
    if ((a - b).abs() / a.max(b)) > ASPECT_TOLERANCE {
        return None;
    }
    let (was, is) = (control_places(old, with_ids, old_size), control_places(new, with_ids, new_size));
    let round = |e: &[f64; 4]| e.iter().map(|v| (v * 100.0).round() / 100.0).collect::<Vec<f64>>();
    let mut moved = Vec::new();
    for (name, before) in &was {
        // Controls with one name pair up in reading order; ones without a pair are added or removed.
        for (x, y) in before.iter().zip(is.get(name).into_iter().flatten()) {
            if x.iter().zip(y).any(|(p, q)| (p - q).abs() > LAYOUT_TOLERANCE) {
                moved.push(json!({"control": name, "recorded": round(x), "replayed": round(y)}));
            }
        }
    }
    Some(moved)
}

/// A file a saved capture names, only if it is a plain name in the walk's own folder.
fn saved_file(dir: &Path, capture: &Value, key: &str) -> Option<std::path::PathBuf> {
    let name = capture.get(key)?.as_str()?;
    let plain =
        !name.is_empty() && name.len() <= 64 && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.') && !name.starts_with('.');
    plain.then(|| dir.join(name))
}

/// What changed between a saved capture and the new one.
fn compare_capture(old_dir: &Path, old: Option<&Value>, new_dir: &Path, new: &Value, other_app: bool) -> Value {
    let index = new.get("index").cloned().unwrap_or(Value::Null);
    let Some(old) = old else {
        return json!({"index": index, "original": false, "changed": true});
    };
    let tree = |dir: &Path, c: &Value| {
        saved_file(dir, c, "controls").and_then(|p| read_capped(&p, MAX_SAVED).ok()).and_then(|b| serde_json::from_slice::<Value>(&b).ok())
    };
    let picture = |dir: &Path, c: &Value| saved_file(dir, c, "screenshot").and_then(|p| read_capped(&p, MAX_PICTURE).ok());
    let same_app = match (old.get("package").and_then(Value::as_str), new.get("package").and_then(Value::as_str)) {
        (Some(a), Some(b)) => Some(a == b),
        _ => None,
    };
    let (old_tree, new_tree) = (tree(old_dir, old), tree(new_dir, new));
    let tree_lim = |t: &Value| -> Option<String> {
        let incomplete = t.get("incomplete").and_then(Value::as_bool) == Some(true);
        let dropped = t.get("dropped").and_then(Value::as_u64).unwrap_or(0);
        match (incomplete, dropped > 0) {
            (true, true) => Some(format!("incomplete UI dump and {dropped} node(s) dropped")),
            (true, false) => Some("incomplete UI dump".into()),
            (false, true) => Some(format!("{dropped} node(s) dropped")),
            (false, false) => None,
        }
    };
    let left_lim = old_tree.as_ref().map_or_else(|| Some("missing control tree".into()), tree_lim);
    let right_lim = new_tree.as_ref().map_or_else(|| Some("missing control tree".into()), tree_lim);
    let (old_complete, new_complete) = (left_lim.is_none(), right_lim.is_none());
    // Gate additions on the original (left) tree being complete and removals on the replay (right)
    // tree being complete so a partial tree cannot imply a control was absent.
    let (added, removed, controls_known, controls_complete) = match (&old_tree, &new_tree) {
        (Some(a), Some(b)) => {
            let (a, b) = (control_counts(a, !other_app), control_counts(b, !other_app));
            let mut added = Vec::new();
            if old_complete {
                for (name, &b_count) in &b {
                    let a_count = a.get(name).copied().unwrap_or(0);
                    for _ in a_count..b_count {
                        added.push(name.clone());
                    }
                }
            }
            let mut removed = Vec::new();
            if new_complete {
                for (name, &a_count) in &a {
                    let b_count = b.get(name).copied().unwrap_or(0);
                    for _ in b_count..a_count {
                        removed.push(name.clone());
                    }
                }
            }
            (added, removed, true, old_complete && new_complete)
        }
        _ => (vec![], vec![], false, false),
    };
    let (old_png, new_png) = (picture(old_dir, old), picture(new_dir, new));
    // Where the controls both have sit, as shares of each screen, so densities compare.
    let size = |png: &Option<Vec<u8>>, tree: &Option<Value>| png.as_deref().and_then(png_size).or_else(|| tree.as_ref().and_then(tree_size));
    // Skip layout matching when either tree is partial so omitted duplicate controls cannot pair
    // with the wrong sibling and create false movement reports.
    let moved = match (&old_tree, &new_tree) {
        (Some(a), Some(b)) if old_complete && new_complete => compare_layout(a, b, !other_app, size(&old_png, &old_tree), size(&new_png, &new_tree)),
        _ => None,
    };
    let picture_bytes_identical = match (&old_png, &new_png) {
        (Some(a), Some(b)) => Some(a == b),
        _ => None,
    };
    let picture = match (&old_png, &new_png) {
        (Some(a), Some(b)) => compare_pictures(a, b),
        _ => Value::Null,
    };
    let picture_changed = picture.get("difference_fraction").and_then(Value::as_f64).map(|f| f > PICTURE_CHANGE);
    // Unmeasured controls are reported via `controls_compared: false` / `controls_complete: false`
    // and per-side `limitations` rather than counted as an observed screen difference.
    let changed = (same_app == Some(false) && !other_app) || !added.is_empty() || !removed.is_empty();
    let mut side_lims = serde_json::Map::new();
    if let Some(l) = left_lim {
        side_lims.insert("left".into(), json!(l));
    }
    if let Some(r) = right_lim {
        side_lims.insert("right".into(), json!(r));
    }
    json!({
        "index": index,
        "original": true,
        "changed": changed,
        "same_app": same_app,
        "controls_compared": controls_known,
        "controls_complete": controls_complete,
        "controls_added": added.len(),
        "controls_removed": removed.len(),
        "added": added.iter().take(MAX_LISTED).collect::<Vec<_>>(),
        "removed": removed.iter().take(MAX_LISTED).collect::<Vec<_>>(),
        "limitations": side_lims,
        "layout_compared": moved.is_some(),
        "layout_changed": moved.as_ref().map(|m| !m.is_empty()),
        "controls_moved": moved.as_ref().map(Vec::len),
        "moved": moved.iter().flatten().take(MAX_LISTED).collect::<Vec<_>>(),
        "picture_bytes_identical": picture_bytes_identical,
        "picture_changed": picture_changed,
        "picture": picture,
    })
}

/// How far two channel values may differ and still count as the same pixel.
const PIXEL_TOLERANCE: u8 = 24;
/// The share of pixels that must differ for a picture to count as changed.
const PICTURE_CHANGE: f64 = 0.01;
/// The share of a picture's height at the top left out (the status bar, with its clock).
const STATUS_BAR_SHARE: u32 = 6;

/// The two pictures compared pixel by pixel, the top `STATUS_BAR_SHARE` percent left out.
fn compare_pictures(a: &[u8], b: &[u8]) -> Value {
    use super::web_common::{Image, decode_png, pixel_diff};
    let below_bar = |img: Image| {
        let skip = img.height.saturating_mul(STATUS_BAR_SHARE) / 100;
        let start = (skip as usize).saturating_mul(img.width as usize).saturating_mul(4);
        Image { width: img.width, height: img.height.saturating_sub(skip), rgba: img.rgba.get(start..).unwrap_or_default().to_vec() }
    };
    match (decode_png(a), decode_png(b)) {
        (Ok(a), Ok(b)) => {
            let mut v = pixel_diff(&below_bar(a), &below_bar(b), PIXEL_TOLERANCE);
            if let Value::Object(m) = &mut v {
                m.insert("top_left_out_percent".into(), json!(STATUS_BAR_SHARE));
            }
            v
        }
        (Err(e), _) | (_, Err(e)) => json!({"comparable": false, "reason": e.message}),
    }
}

fn adb_walkthrough_replay(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: ReplayParams = parse_params(params)?;
    let serial = serial_of(&p.serial)?;
    let given = Path::new(&p.walkthrough);
    if !given.is_absolute() {
        return Err(ToolError::invalid("walkthrough must be an absolute path."));
    }
    let file = if given.is_dir() { given.join("walkthrough.json") } else { given.to_path_buf() };
    let doc: Value = serde_json::from_slice(&read_capped(&file, MAX_SAVED)?).map_err(|e| ToolError::invalid(format!("{} isn't JSON: {e}", file.display())))?;
    if doc.get("format").and_then(Value::as_str) != Some(FORMAT) {
        return Err(ToolError::invalid(format!("{} isn't a walkthrough adb_walkthrough_record wrote.", file.display())));
    }
    match doc.get("version").and_then(Value::as_u64) {
        Some(v) if v == u64::from(VERSION) => {}
        v => return Err(ToolError::invalid(format!("This reads walkthrough version {VERSION}; the file says {v:?}."))),
    }
    let (steps, kept_out, waits_known, source_complete) = saved_steps(&doc, &p.secrets, p.allow_incomplete)?;
    let commands = android_input::commands(&steps)?;
    let settle_ms = p.settle_ms.or_else(|| doc.get("settle_ms").and_then(Value::as_u64).and_then(|v| u32::try_from(v).ok())).unwrap_or(DEFAULT_SETTLE_MS);
    let settle = check_settle(settle_ms)?;
    let old_dir = file.parent().map(Path::to_path_buf).unwrap_or_default();
    let adb = adb_for(ctx)?.timeout(STEP_TIMEOUT.max(DUMP_TIMEOUT)).idle_timeout(STEP_TIMEOUT.max(DUMP_TIMEOUT));
    ensure_online(&adb, serial)?;
    let dir = create_absent_dir(&p.output_directory)?;
    let made = UnlessWritten::new(&dir);

    let mut dispatched = false;
    let w = walk(ctx, &adb, serial, &dir, &steps, &commands, settle, &kept_out, 0, false, None, &mut dispatched)?;
    let old_captures = doc.get("captures").and_then(Value::as_array).cloned().unwrap_or_default();
    let changes: Vec<Value> = w.captures.iter().enumerate().map(|(k, c)| compare_capture(&old_dir, old_captures.get(k), &dir, c, p.other_app)).collect();
    let mut out = manifest(doc.get("name").and_then(Value::as_str), None, serial, settle_ms, &w);
    if let Value::Object(m) = &mut out {
        m.insert("replay_of".into(), json!(file));
        m.insert("source_complete".into(), json!(source_complete));
        m.insert("changes".into(), json!(changes));
    }
    let new_file = write_manifest(&dir, &out)?;
    made.keep();

    let changed = changes.iter().filter(|c| c["changed"].as_bool() == Some(true)).count();
    let mut lims = vec![Limitation::new("device_changed", "This acted on the device's screen.")];
    if !source_complete {
        lims.push(Limitation::new("source_incomplete", "The original walkthrough ended early; only the steps completed before it stopped were replayed."));
    }
    for c in &changes {
        let idx = c.get("index").and_then(Value::as_u64).unwrap_or(0);
        if let Some(m) = c.get("limitations").and_then(Value::as_object) {
            if let Some(left) = m.get("left").and_then(Value::as_str) {
                lims.push(Limitation::new("left_controls_incomplete", format!("Capture {idx} (left/original): {left}.")));
            }
            if let Some(right) = m.get("right").and_then(Value::as_str) {
                lims.push(Limitation::new("right_controls_incomplete", format!("Capture {idx} (right/replay): {right}.")));
            }
        }
    }
    if !waits_known {
        lims.push(Limitation::new("waits_not_known", "The recording doesn't list its waits (an older file), so they were left out of the replay."));
    }
    if let Some(s) = &w.stopped {
        lims.push(Limitation::new("stopped_early", format!("The replay ended early: {}", s["reason"].as_str().unwrap_or("unknown"))));
    }
    if old_captures.len() != w.captures.len() {
        lims.push(Limitation::new("capture_count_differs", format!("The recording has {} capture(s), the replay {}.", old_captures.len(), w.captures.len())));
    }
    lims.push(Limitation::new(
        "how_compared",
        format!("A capture counts as changed when its app or the controls a person can act on differ. Where the controls both have sit is compared apart (layout_changed): each edge as a share of its screen's width or height, moved when it is more than {:.0}% away; not compared (layout_compared false) when a screen's size isn't known or the two screens' shapes differ by more than {:.0}%. Pictures are compared pixel by pixel apart from the top 6% (the status bar): a picture counts as changed when over 1% of its pixels differ by more than 24 in a channel, so animations or a changed clock elsewhere can still count.", LAYOUT_TOLERANCE * 100.0, ASPECT_TOLERANCE * 100.0),
    ));
    let moved = changes.iter().filter(|c| c["layout_changed"].as_bool() == Some(true)).count();
    let pictures = changes.iter().filter(|c| c["picture_changed"].as_bool() == Some(true)).count();
    let summary = format!(
        "Replayed {} step(s): {changed} of {} capture(s) differ from the recording, {moved} have controls in other places, {pictures} picture(s) look different. Saved to {}.",
        steps.len(),
        changes.len(),
        dir.display()
    );
    let mut coverage = Coverage::complete(w.captures.len() as u64);
    if w.stopped.is_some() || !source_complete {
        coverage.status = CoverageStatus::Partial;
    }
    let e = dev_ev(
        ctx,
        REPLAY_TOOL,
        serial,
        json!({"serial": serial, "walkthrough": file, "output_directory": dir, "secrets": p.secrets.len(), "settle_ms": settle_ms}),
    )
    .result(json!({"file": new_file, "replay_of": file, "source_complete": source_complete, "complete": w.stopped.is_none(), "stopped": w.stopped, "changed": changed, "layouts_changed": moved, "pictures_changed": pictures, "changes": changes}))
    .summary(summary)
    .limitations(lims)
    .location(Location::new("path", new_file.to_string_lossy()))
    .coverage(coverage)
    .build()?;
    Ok(ToolOutput::evidence(e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::native_common::test_support::call_err;
    use crate::{CallOptions, Caller, Consent, Engine};
    use craft_anything_engines::android_ui;

    fn screen_with_focus(attrs: &str) -> UiTree {
        android_ui::parse(&format!("<hierarchy><node class=\"android.widget.EditText\" focused=\"true\" focusable=\"true\" {attrs} /></hierarchy>")).unwrap()
    }

    #[test]
    fn a_field_that_looks_secret_is_told_apart() {
        for attrs in [
            "password=\"true\"",
            "resource-id=\"app:id/password\"",
            "hint=\"PIN\"",
            "content-desc=\"Security code\"",
            "resource-id=\"app:id/otp_input\"",
            "hint=\"Senha\"",
        ] {
            let t = screen_with_focus(attrs);
            assert!(focused(&t).is_some_and(looks_secret), "{attrs}");
        }
        for attrs in ["resource-id=\"app:id/email\"", "hint=\"Search\"", ""] {
            let t = screen_with_focus(attrs);
            assert!(!focused(&t).is_some_and(looks_secret), "{attrs}");
        }
    }

    #[test]
    fn secret_text_is_kept_out_of_the_file_and_other_text_kept_in() {
        let kept = recorded(&Step::Text { text: "wi fi".into(), secret: false }, false);
        assert_eq!(kept, json!({"action": "text", "text": "wi fi", "secret": false, "characters": 5}));
        let out = recorded(&Step::Text { text: "Hunter2".into(), secret: false }, true);
        assert_eq!(out, json!({"action": "text", "text": null, "secret": true, "characters": 7}));
        assert_eq!(recorded(&Step::Key { key: "back".into() }, false), json!({"action": "key", "key": "back"}));
    }

    #[test]
    fn the_file_says_what_it_is_and_whether_it_finished() {
        let w = |stopped| Walk { steps: vec![], captures: vec![json!({"index": 0})], stopped, secrets: 0, secret_active: false };
        let done = manifest(Some("sign in"), None, "emulator-5554", 1000, &w(None));
        assert!(done.get("by").is_none(), "a field older files don't have is left out unless said");
        assert_eq!(manifest(None, Some("study"), "emulator-5554", 1000, &w(None))["by"], "study");
        assert_eq!((done["format"].as_str(), done["version"].as_u64(), done["complete"].as_bool()), (Some(FORMAT), Some(1), Some(true)));
        let cut = manifest(None, None, "emulator-5554", 1000, &w(Some(json!({"at_step": 2, "reason": "Error: x"}))));
        assert_eq!((cut["complete"].as_bool(), cut["stopped"]["at_step"].as_u64()), (Some(false), Some(2)));
    }

    fn engine_with_stand_in_adb() -> (Engine, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let adb = dir.path().join("adb.exe");
        std::fs::write(&adb, b"stand-in").unwrap();
        let mut s = crate::testing::session();
        s.settings.engines.tools.adb = Some(adb);
        (Engine::new(s), dir)
    }

    #[test]
    fn it_asks_first_and_refuses_bad_input_before_touching_anything() {
        let (e, d) = engine_with_stand_in_adb();
        let out = d.path().join("walk");
        let base = json!({"serial": "emulator-5554", "output_directory": out, "steps": [{"action": "key", "key": "back"}]});
        assert_eq!(call_err(&e, WALKTHROUGH_TOOL, base.clone()).code, ErrorCode::ConsentRequired);
        let ok = |patch: Value| {
            let mut v = base.clone();
            if let (Value::Object(m), Value::Object(p)) = (&mut v, patch) {
                m.extend(p);
            }
            e.call(WALKTHROUGH_TOOL, v, CallOptions::new(Caller::Mcp).with_consent(Consent::Granted)).unwrap_err().code
        };
        assert_eq!(ok(json!({"steps": []})), ErrorCode::BadInput);
        assert_eq!(ok(json!({"steps": [{"action": "key", "key": "power"}]})), ErrorCode::BadInput);
        assert_eq!(ok(json!({"settle_ms": 999_999})), ErrorCode::BadInput);
        assert_eq!(ok(json!({"name": "two\nlines"})), ErrorCode::BadInput);
        assert_eq!(ok(json!({"serial": "a b"})), ErrorCode::BadInput);
        assert!(!out.exists(), "nothing is created before the call can run");
    }

    #[test]
    fn a_walk_added_to_is_the_file_one_recording_of_all_its_steps_writes() {
        let tap = |x: u32| json!({"action": "tap", "x": x, "y": 2});
        let cap = |i: usize, step: Value| json!({"index": i, "step": step, "screenshot": format!("step-{i:02}.png"), "controls": format!("step-{i:02}.json")});
        let back = json!({"action": "key", "key": "back"});
        let wait = json!({"action": "wait", "ms": 500});
        // Recorded in one go: a wait (no capture), a tap, a back.
        let whole = Walk {
            steps: vec![wait.clone(), tap(1), back.clone()],
            captures: vec![cap(0, Value::Null), cap(1, tap(1)), cap(2, back.clone())],
            stopped: None,
            secrets: 0,
            secret_active: false,
        };
        let one_shot = manifest(Some("first screen"), Some("study"), "emulator-5554", 700, &whole);
        // The same walk in three calls: the wait, then the tap, then the back.
        let first = Walk { steps: vec![wait], captures: vec![cap(0, Value::Null)], stopped: None, secrets: 0, secret_active: false };
        let mut doc = manifest(Some("first screen"), Some("study"), "emulator-5554", 700, &first);
        for (i, step) in [tap(1), back].into_iter().enumerate() {
            appendable(&doc, "emulator-5554", 1).unwrap();
            let more = Walk { steps: vec![step.clone()], captures: vec![cap(i + 1, step)], stopped: None, secrets: 0, secret_active: false };
            doc = extend_manifest(&doc, 700, &more);
        }
        assert_eq!(doc, one_shot);
        // The replay reads it as it reads any recording.
        let (steps, _, waits, complete) = saved_steps(&doc, &[], false).unwrap();
        assert_eq!((steps.len(), waits, complete), (3, true, true));

        // What can't be added to, each refused with BadInput.
        let refused = |doc: &Value, serial: &str, more: usize| appendable(doc, serial, more).unwrap_err().code;
        assert_eq!(refused(&one_shot, "emulator-5556", 1), ErrorCode::BadInput, "another device");
        assert_eq!(refused(&one_shot, "emulator-5554", android_input::MAX_STEPS - 2), ErrorCode::BadInput, "past the step limit");
        assert!(appendable(&one_shot, "emulator-5554", android_input::MAX_STEPS - 3).is_ok(), "exactly the limit");
        let patched = |k: &str, v: Value| {
            let mut d = one_shot.clone();
            d[k] = v;
            d
        };
        for (k, v) in [
            ("format", json!("other")),
            ("version", json!(2)),
            ("complete", json!(false)),
            ("replay_of", json!("x/walkthrough.json")),
            ("captures", json!([])),
            ("steps", json!("none")),
        ] {
            assert_eq!(refused(&patched(k, v), "emulator-5554", 1), ErrorCode::BadInput, "{k}");
        }
        // A walk that stopped early while being added to says so, and can't be added to again.
        let cut = Walk { steps: vec![tap(9)], captures: vec![], stopped: Some(json!({"at_step": 1, "reason": "Error: x"})), secrets: 0, secret_active: false };
        let stopped = extend_manifest(&one_shot, 700, &cut);
        assert_eq!((stopped["complete"].as_bool(), stopped["steps"].as_array().map(Vec::len)), (Some(false), Some(4)));
        assert_eq!(refused(&stopped, "emulator-5554", 1), ErrorCode::BadInput);
    }

    #[test]
    fn adding_to_a_walk_is_refused_before_the_device_is_touched() {
        let (e, d) = engine_with_stand_in_adb();
        let opts = || CallOptions::new(Caller::Mcp).with_consent(Consent::Granted);
        let step = json!([{"action": "key", "key": "back"}]);
        let call = |dir: &Path, extra: Value| {
            let mut v = json!({"serial": "emulator-5554", "output_directory": dir, "steps": step, "append": true});
            if let (Value::Object(m), Value::Object(x)) = (&mut v, extra) {
                m.extend(x);
            }
            e.call(WALKTHROUGH_TOOL, v, opts()).unwrap_err().code
        };
        // No such folder, and a folder with no walk in it.
        assert_eq!(call(&d.path().join("missing"), json!({})), ErrorCode::NotFound);
        let walk = d.path().join("walk");
        std::fs::create_dir(&walk).unwrap();
        assert_eq!(call(&walk, json!({})), ErrorCode::NotFound);
        let write = |doc: &Value| std::fs::write(walk.join("walkthrough.json"), serde_json::to_vec(doc).unwrap()).unwrap();
        write(&json!({"format": "other", "version": 1}));
        assert_eq!(call(&walk, json!({})), ErrorCode::BadInput);
        let good = json!({"format": FORMAT, "version": 1, "serial": "emulator-5554", "complete": true, "steps": [{"action": "wait", "ms": 1}], "captures": [{"index": 0}]});
        write(&good);
        assert_eq!(call(&walk, json!({"serial": "emulator-5556"})), ErrorCode::BadInput, "another device");
        assert_eq!(call(&walk, json!({"name": "again"})), ErrorCode::BadInput, "a name is set on the first recording");
        assert_eq!(call(&walk, json!({"by": "study"})), ErrorCode::BadInput);
        assert_eq!(call(Path::new("relative/walk"), json!({})), ErrorCode::BadInput);
        // `by` is one short word.
        for bad in ["", "two words", "x/y", &"a".repeat(41)] {
            let v = json!({"serial": "emulator-5554", "output_directory": d.path().join("new"), "steps": step, "by": bad});
            assert_eq!(e.call(WALKTHROUGH_TOOL, v, opts()).unwrap_err().code, ErrorCode::BadInput, "{bad:?}");
        }
        assert!(!d.path().join("new").exists());
        // The walk on disk is as it was.
        // Adding to a folder with no walkthrough.json fails with NotFound and a plain message, not a raw OS error.
        let empty = d.path().join("no-walk");
        std::fs::create_dir_all(&empty).unwrap();
        let err = e
            .call(
                WALKTHROUGH_TOOL,
                json!({"serial": "emulator-5554", "output_directory": empty.display().to_string(), "steps": [{"action": "wait", "ms": 100}], "append": true}),
                opts(),
            )
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::NotFound);
        assert!(err.message.contains("walkthrough.json"), "{}", err.message);

        assert_eq!(serde_json::from_slice::<Value>(&std::fs::read(walk.join("walkthrough.json")).unwrap()).unwrap(), good);
    }

    #[test]
    fn saved_steps_come_back_with_kept_out_texts_filled_in_order() {
        let doc = json!({"steps": [
            {"action": "tap", "x": 1, "y": 2},
            {"action": "text", "text": null, "secret": true, "characters": 4},
            {"action": "wait", "ms": 10},
            {"action": "text", "text": "hi", "secret": false, "characters": 2},
            {"action": "text", "text": null, "secret": true, "characters": 1},
        ]});
        let (steps, out, waits, complete) = saved_steps(&doc, &["abcd".into(), "z".into()], false).unwrap();
        assert!(waits && complete);
        assert_eq!(out, vec![false, true, false, false, true]);
        assert_eq!(steps[1], Step::Text { text: "abcd".into(), secret: true });
        assert_eq!(steps[4], Step::Text { text: "z".into(), secret: true });
        assert_eq!(steps[3], Step::Text { text: "hi".into(), secret: false });
        for wrong in [vec![], vec!["a".to_string()], vec!["a".into(), "b".into(), "c".into()]] {
            assert_eq!(saved_steps(&doc, &wrong, false).unwrap_err().code, ErrorCode::BadInput);
        }
        // An older file without the step list: steps from the captures, waits unknown.
        let old = json!({"captures": [{"step": null}, {"step": {"action": "key", "key": "back"}}]});
        let (steps, _, waits, complete) = saved_steps(&old, &[], false).unwrap();
        assert_eq!((steps, waits, complete), (vec![Step::Key { key: "back".into() }], false, true));
        assert!(saved_steps(&json!({"steps": [{"action": "reboot"}]}), &[], false).is_err());

        // Incomplete recordings are refused by default; with allow_incomplete, the failed tail
        // step at stopped.at_step is stripped and source_complete is false.
        let incomplete = json!({
            "complete": false,
            "stopped": {"at_step": 2, "reason": "Error: refused"},
            "steps": [
                {"action": "tap", "x": 10, "y": 20},
                {"action": "key", "key": "back"},
            ],
        });
        assert_eq!(saved_steps(&incomplete, &[], false).unwrap_err().code, ErrorCode::BadInput);
        let (prefix, _, _, src_complete) = saved_steps(&incomplete, &[], true).unwrap();
        assert!(!src_complete);
        assert_eq!(prefix, vec![Step::Tap { x: 10, y: 20 }]);
    }

    #[test]
    fn a_capture_is_compared_by_app_and_controls() {
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let tree = |labels: &[&str]| json!({"nodes": labels.iter().map(|l| json!({"class": "android.widget.Button", "resource_id": "", "label": l, "clickable": true})).chain([json!({"class": "android.widget.TextView", "label": "", "text": "x"})]).collect::<Vec<_>>()});
        std::fs::write(a.path().join("step-01.json"), serde_json::to_vec(&tree(&["OK", "Cancel"])).unwrap()).unwrap();
        std::fs::write(b.path().join("step-01.json"), serde_json::to_vec(&tree(&["OK", "Help"])).unwrap()).unwrap();
        std::fs::write(a.path().join("step-01.png"), b"png").unwrap();
        std::fs::write(b.path().join("step-01.png"), b"png").unwrap();
        let cap = |pkg: &str| json!({"index": 1, "controls": "step-01.json", "screenshot": "step-01.png", "package": pkg});
        let c = compare_capture(a.path(), Some(&cap("app")), b.path(), &cap("app"), false);
        assert_eq!((c["changed"].as_bool(), c["same_app"].as_bool(), c["picture_bytes_identical"].as_bool()), (Some(true), Some(true), Some(true)));
        assert_eq!(c["added"], json!(["Button \"Help\""]));
        assert_eq!(c["removed"], json!(["Button \"Cancel\""]));
        let same = compare_capture(a.path(), Some(&cap("app")), a.path(), &cap("app"), false);
        assert_eq!(same["changed"].as_bool(), Some(false));
        assert_eq!(compare_capture(a.path(), Some(&cap("app")), a.path(), &cap("other"), false)["changed"].as_bool(), Some(true));
        // On a rebuild the app differs by design: only the controls count.
        assert_eq!(compare_capture(a.path(), Some(&cap("app")), a.path(), &cap("rebuild"), true)["changed"].as_bool(), Some(false));
        assert_eq!(compare_capture(a.path(), Some(&cap("app")), b.path(), &cap("rebuild"), true)["added"], json!(["Button \"Help\""]));
        assert_eq!(compare_capture(a.path(), None, b.path(), &cap("app"), false)["original"].as_bool(), Some(false));
        // A name pointing outside the walk's folder is not followed.
        let outside = json!({"index": 1, "controls": "../step-01.json", "package": "app"});
        assert_eq!(compare_capture(a.path(), Some(&outside), a.path(), &outside, false)["controls_compared"].as_bool(), Some(false));
    }

    /// A capture folder with one controls file and a picture header that says the screen's size.
    fn layout_capture(dir: &Path, size: Option<(u32, u32)>, controls: &[(&str, [i64; 4])]) -> Value {
        let nodes: Vec<Value> = controls
            .iter()
            .map(|(label, b)| json!({"class": "android.widget.Button", "resource_id": "", "label": label, "clickable": true, "bounds": {"left": b[0], "top": b[1], "right": b[2], "bottom": b[3]}}))
            .collect();
        std::fs::write(dir.join("step-01.json"), serde_json::to_vec(&json!({"nodes": nodes})).unwrap()).unwrap();
        if let Some((w, h)) = size {
            let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
            png.extend(w.to_be_bytes());
            png.extend(h.to_be_bytes());
            std::fs::write(dir.join("step-01.png"), png).unwrap();
        }
        json!({"index": 1, "controls": "step-01.json", "screenshot": size.map(|_| "step-01.png"), "package": "app"})
    }

    #[test]
    fn controls_both_have_are_compared_by_where_they_sit_on_the_screen() {
        let dir = || tempfile::tempdir().unwrap();
        // The recording: 1080 x 2400, Save near the bottom, two rows with one label.
        let (a, b) = (dir(), dir());
        let recorded =
            layout_capture(a.path(), Some((1080, 2400)), &[("Save", [108, 1920, 972, 2160]), ("Row", [0, 240, 1080, 480]), ("Row", [0, 480, 1080, 720])]);
        // The same layout on a 720 x 1600 screen (the same shape): nothing moved.
        let scaled = layout_capture(b.path(), Some((720, 1600)), &[("Save", [72, 1280, 648, 1440]), ("Row", [0, 320, 720, 480]), ("Row", [0, 160, 720, 320])]);
        let c = compare_capture(a.path(), Some(&recorded), b.path(), &scaled, true);
        assert_eq!(
            (c["layout_compared"].as_bool(), c["layout_changed"].as_bool(), c["controls_moved"].as_u64(), c["changed"].as_bool()),
            (Some(true), Some(false), Some(0), Some(false)),
            "{c}"
        );

        // Within the tolerance (3% lower) is the same place; beyond it (Save at the top) is moved.
        let b = dir();
        let near =
            layout_capture(b.path(), Some((1080, 2400)), &[("Save", [108, 1992, 972, 2232]), ("Row", [0, 240, 1080, 480]), ("Row", [0, 480, 1080, 720])]);
        assert_eq!(compare_capture(a.path(), Some(&recorded), b.path(), &near, true)["controls_moved"].as_u64(), Some(0));
        let b = dir();
        let far = layout_capture(b.path(), Some((1080, 2400)), &[("Save", [108, 240, 972, 480]), ("Row", [0, 480, 1080, 720]), ("Row", [0, 720, 1080, 960])]);
        let c = compare_capture(a.path(), Some(&recorded), b.path(), &far, true);
        // The same controls, so `changed` keeps its meaning; the layout says what moved.
        assert_eq!((c["changed"].as_bool(), c["layout_changed"].as_bool(), c["controls_moved"].as_u64()), (Some(false), Some(true), Some(3)), "{c}");
        let save = c["moved"].as_array().unwrap().iter().find(|m| m["control"] == "Button \"Save\"").unwrap();
        assert_eq!((save["recorded"].clone(), save["replayed"].clone()), (json!([0.1, 0.8, 0.9, 0.9]), json!([0.1, 0.1, 0.9, 0.2])));

        // A screen of another shape isn't compared, and neither is one whose size isn't known.
        let b = dir();
        let wide = layout_capture(b.path(), Some((1600, 1200)), &[("Save", [108, 1920, 972, 2160])]);
        let c = compare_capture(a.path(), Some(&recorded), b.path(), &wide, true);
        assert_eq!((c["layout_compared"].as_bool(), c["layout_changed"].is_null(), c["controls_moved"].is_null()), (Some(false), true, true), "{c}");
        let b = dir();
        std::fs::write(b.path().join("step-01.json"), b"{\"nodes\": [{\"class\": \"android.widget.Button\", \"label\": \"Save\", \"clickable\": true}]}")
            .unwrap();
        let no_size = json!({"index": 1, "controls": "step-01.json", "package": "app"});
        assert_eq!(compare_capture(a.path(), Some(&recorded), b.path(), &no_size, true)["layout_compared"].as_bool(), Some(false));

        // Without a picture the furthest edges say the size: the same answer as with one.
        let (a2, b2) = (dir(), dir());
        let full = [("Root", [0, 0, 1080, 2400]), ("Save", [108, 1920, 972, 2160])];
        let old = layout_capture(a2.path(), None, &full);
        let new = layout_capture(b2.path(), None, &[("Root", [0, 0, 1080, 2400]), ("Save", [108, 240, 972, 480])]);
        let c = compare_capture(a2.path(), Some(&old), b2.path(), &new, true);
        assert_eq!((c["layout_compared"].as_bool(), c["controls_moved"].as_u64()), (Some(true), Some(1)), "{c}");

        // Hostile numbers and headers are no size, never a panic.
        assert_eq!(png_size(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0"), None);
        assert_eq!(png_size(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\0\0\0\0\x01"), None);
        assert_eq!(tree_size(&json!({"nodes": [{"bounds": {"left": 0, "top": 0, "right": i64::MAX, "bottom": 5}}]})), None);
    }

    #[test]
    fn pictures_are_compared_by_pixel_leaving_out_the_status_bar() {
        use crate::tools::web_common::{Image, encode_png};
        let png = |paint: &dyn Fn(u32, u32) -> u8| {
            let (w, h) = (20u32, 100u32);
            let mut rgba = Vec::new();
            for y in 0..h {
                for x in 0..w {
                    let v = paint(x, y);
                    rgba.extend([v, v, v, 255]);
                }
            }
            encode_png(&Image { width: w, height: h, rgba }).unwrap()
        };
        let base = png(&|_, _| 100);
        // A different clock in the status bar (top rows) and a slight shade change: the same.
        let clock = png(&|x, y| if y < 5 && x < 10 { 255 } else { 110 });
        let same = compare_pictures(&base, &clock);
        assert_eq!((same["comparable"].as_bool(), same["identical"].as_bool()), (Some(true), Some(true)), "{same}");
        // A new panel in the lower half: changed.
        let panel = png(&|_, y| if y > 60 { 0 } else { 100 });
        let diff = compare_pictures(&base, &panel);
        assert!(diff["difference_fraction"].as_f64().unwrap() > PICTURE_CHANGE, "{diff}");
        assert_eq!(compare_pictures(&base, b"not a png")["comparable"].as_bool(), Some(false));
    }

    #[test]
    fn replay_refuses_a_file_that_is_not_a_walkthrough_before_touching_the_device() {
        let (e, d) = engine_with_stand_in_adb();
        let opts = || CallOptions::new(Caller::Mcp).with_consent(Consent::Granted);
        let out = d.path().join("again");
        let file = d.path().join("walkthrough.json");
        let call = |doc: Value, extra: Value| {
            std::fs::write(&file, serde_json::to_vec(&doc).unwrap()).unwrap();
            let mut v = json!({"serial": "emulator-5554", "walkthrough": file, "output_directory": out});
            if let (Value::Object(m), Value::Object(x)) = (&mut v, extra) {
                m.extend(x);
            }
            e.call(REPLAY_TOOL, v, opts()).unwrap_err().code
        };
        let good = json!({"format": FORMAT, "version": 1, "steps": [{"action": "text", "text": null, "secret": true, "characters": 3}]});
        assert_eq!(call(json!({"format": "other", "version": 1}), json!({})), ErrorCode::BadInput);
        assert_eq!(call(json!({"format": FORMAT, "version": 2, "steps": []}), json!({})), ErrorCode::BadInput);
        assert_eq!(call(good.clone(), json!({})), ErrorCode::BadInput, "a kept-out text needs its secret");
        assert_eq!(call(good, json!({"walkthrough": "relative/walkthrough.json", "secrets": ["abc"]})), ErrorCode::BadInput);
        assert!(!out.exists());
        let no_consent = e.call(REPLAY_TOOL, json!({"serial": "emulator-5554", "walkthrough": file, "output_directory": out}), CallOptions::new(Caller::Mcp));
        assert_eq!(no_consent.unwrap_err().code, ErrorCode::ConsentRequired);
    }

    #[test]
    fn it_needs_adb() {
        let e = Engine::new(crate::testing::session());
        let d = tempfile::tempdir().unwrap();
        let err = e
            .call(
                WALKTHROUGH_TOOL,
                json!({"serial": "emulator-5554", "output_directory": d.path().join("w"), "steps": [{"action": "key", "key": "back"}]}),
                CallOptions::new(Caller::Mcp).with_consent(Consent::Granted),
            )
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::EngineMissing);
    }

    #[test]
    fn append_screen_check_rejects_moved_or_swapped_controls() {
        let dir = tempfile::tempdir().unwrap();
        let saved = android_ui::parse(
            "<hierarchy>\
                <node class=\"android.widget.Button\" package=\"com.me.app\" resource-id=\"com.me.app:id/a\" text=\"Item\" clickable=\"true\" bounds=\"[0,100][200,200]\" />\
                <node class=\"android.widget.Button\" package=\"com.me.app\" resource-id=\"com.me.app:id/b\" text=\"Item\" clickable=\"true\" bounds=\"[0,300][200,400]\" />\
            </hierarchy>",
        )
        .unwrap();
        std::fs::write(dir.path().join("step-00.json"), serde_json::to_vec(&saved).unwrap()).unwrap();
        let doc = json!({"captures": [{"index": 0, "package": "com.me.app", "controls": "step-00.json"}]});
        let expected = load_append_check(dir.path(), &doc).unwrap();

        // Identical screen passes.
        assert!(verify_append_screen(&expected, &saved).is_ok());

        // Same kind and label, but moved position: rejected.
        let moved = android_ui::parse(
            "<hierarchy>\
                <node class=\"android.widget.Button\" package=\"com.me.app\" resource-id=\"com.me.app:id/a\" text=\"Item\" clickable=\"true\" bounds=\"[0,150][200,250]\" />\
                <node class=\"android.widget.Button\" package=\"com.me.app\" resource-id=\"com.me.app:id/b\" text=\"Item\" clickable=\"true\" bounds=\"[0,300][200,400]\" />\
            </hierarchy>",
        )
        .unwrap();
        assert_eq!(verify_append_screen(&expected, &moved).unwrap_err().code, ErrorCode::BadInput);

        // Swapped controls with same kind and label: rejected.
        let swapped = android_ui::parse(
            "<hierarchy>\
                <node class=\"android.widget.Button\" package=\"com.me.app\" resource-id=\"com.me.app:id/b\" text=\"Item\" clickable=\"true\" bounds=\"[0,100][200,200]\" />\
                <node class=\"android.widget.Button\" package=\"com.me.app\" resource-id=\"com.me.app:id/a\" text=\"Item\" clickable=\"true\" bounds=\"[0,300][200,400]\" />\
            </hierarchy>",
        )
        .unwrap();
        assert_eq!(verify_append_screen(&expected, &swapped).unwrap_err().code, ErrorCode::BadInput);

        // Changed enabled state on an otherwise identical control: rejected.
        let toggled = android_ui::parse(
            "<hierarchy>\
                <node class=\"android.widget.Button\" package=\"com.me.app\" resource-id=\"com.me.app:id/a\" text=\"Item\" clickable=\"true\" enabled=\"true\" bounds=\"[0,100][200,200]\" />\
                <node class=\"android.widget.Button\" package=\"com.me.app\" resource-id=\"com.me.app:id/b\" text=\"Item\" clickable=\"true\" bounds=\"[0,300][200,400]\" />\
            </hierarchy>",
        )
        .unwrap();
        assert_eq!(verify_append_screen(&expected, &toggled).unwrap_err().code, ErrorCode::BadInput);

        // Changed checked state on an enabled switch: rejected; identical switch state passes.
        let switch_on = android_ui::parse(
            "<hierarchy>\
                <node class=\"android.widget.Switch\" package=\"com.me.app\" resource-id=\"com.me.app:id/dark\" text=\"Dark\" clickable=\"true\" checkable=\"true\" checked=\"true\" enabled=\"true\" bounds=\"[0,100][200,200]\" />\
            </hierarchy>",
        )
        .unwrap();
        let switch_off = android_ui::parse(
            "<hierarchy>\
                <node class=\"android.widget.Switch\" package=\"com.me.app\" resource-id=\"com.me.app:id/dark\" text=\"Dark\" clickable=\"true\" checkable=\"true\" checked=\"false\" enabled=\"true\" bounds=\"[0,100][200,200]\" />\
            </hierarchy>",
        )
        .unwrap();
        std::fs::write(dir.path().join("step-00.json"), serde_json::to_vec(&switch_on).unwrap()).unwrap();
        let expected_switch = load_append_check(dir.path(), &doc).unwrap();
        assert!(verify_append_screen(&expected_switch, &switch_on).is_ok());
        assert_eq!(verify_append_screen(&expected_switch, &switch_off).unwrap_err().code, ErrorCode::BadInput);

        // An incomplete saved tree is refused in load_append_check before comparing controls.
        let mut partial_saved = serde_json::to_value(&saved).unwrap();
        partial_saved["incomplete"] = json!(true);
        std::fs::write(dir.path().join("step-00.json"), serde_json::to_vec(&partial_saved).unwrap()).unwrap();
        assert_eq!(load_append_check(dir.path(), &doc).err().map(|e| e.code), Some(ErrorCode::BadInput));
    }

    #[test]
    fn empty_ui_dump_does_not_clear_secret_suppression() {
        let empty = android_ui::parse("<hierarchy></hierarchy>").unwrap();
        assert!(!empty.incomplete && empty.dropped == 0 && empty.nodes.is_empty());
        assert!(!screen_clear_of_secrets(Some(&empty)), "empty UI dump must not clear screenshot suppression");

        let clean =
            android_ui::parse("<hierarchy><node class=\"android.widget.Button\" package=\"com.me.app\" text=\"Home\" bounds=\"[0,0][100,100]\" /></hierarchy>")
                .unwrap();
        assert!(screen_clear_of_secrets(Some(&clean)), "populated complete non-secret screen clears suppression");
    }

    #[test]
    fn partial_replay_tree_skips_layout_movement_comparison() {
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let recorded = layout_capture(a.path(), Some((1080, 2400)), &[("Row", [0, 240, 1080, 480]), ("Row", [0, 480, 1080, 720])]);
        // Partial replay omits the first Row and keeps the second Row at its original position.
        std::fs::write(
            b.path().join("step-01.json"),
            serde_json::to_vec(&json!({
                "incomplete": true,
                "nodes": [{"class": "android.widget.Button", "resource_id": "", "label": "Row", "clickable": true, "bounds": {"left": 0, "top": 480, "right": 1080, "bottom": 720}}]
            }))
            .unwrap(),
        )
        .unwrap();
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend(1080u32.to_be_bytes());
        png.extend(2400u32.to_be_bytes());
        std::fs::write(b.path().join("step-01.png"), png).unwrap();
        let replayed = json!({"index": 1, "controls": "step-01.json", "screenshot": "step-01.png", "package": "app"});

        let c = compare_capture(a.path(), Some(&recorded), b.path(), &replayed, true);
        assert_eq!(c["layout_compared"].as_bool(), Some(false), "partial tree must skip layout matching: {c}");
        assert!(c["controls_moved"].is_null());
        assert!(c["limitations"].get("right").is_some(), "right limitation must be preserved: {c}");
    }

    #[test]
    fn duplicate_control_count_changes_are_reported_only_when_opposite_tree_is_complete() {
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let two_rows = layout_capture(a.path(), Some((1080, 2400)), &[("Row", [0, 240, 1080, 480]), ("Row", [0, 480, 1080, 720])]);
        let one_row = layout_capture(b.path(), Some((1080, 2400)), &[("Row", [0, 240, 1080, 480])]);
        let c = compare_capture(a.path(), Some(&two_rows), b.path(), &one_row, true);
        assert_eq!(c["changed"].as_bool(), Some(true), "missing duplicate row must count as changed: {c}");
        assert_eq!(c["controls_removed"].as_u64(), Some(1));
        assert_eq!(c["removed"], json!(["Button \"Row\""]));

        // Reverse direction: replay added a second identical Row.
        let c_add = compare_capture(b.path(), Some(&one_row), a.path(), &two_rows, true);
        assert_eq!(c_add["changed"].as_bool(), Some(true));
        assert_eq!(c_add["controls_added"].as_u64(), Some(1));
        assert_eq!(c_add["added"], json!(["Button \"Row\""]));

        // If the replay tree is partial, a missing duplicate row is NOT reported as removed.
        std::fs::write(
            b.path().join("step-01.json"),
            serde_json::to_vec(&json!({
                "incomplete": true,
                "nodes": [{"class": "android.widget.Button", "resource_id": "", "label": "Row", "clickable": true, "bounds": {"left": 0, "top": 240, "right": 1080, "bottom": 480}}]
            }))
            .unwrap(),
        )
        .unwrap();
        let c_partial = compare_capture(a.path(), Some(&two_rows), b.path(), &one_row, true);
        assert_eq!(c_partial["controls_removed"].as_u64(), Some(0));
        assert_eq!(c_partial["controls_complete"].as_bool(), Some(false));
    }

    #[test]
    fn append_rejects_mismatched_settle_ms_and_marks_interrupted_post_dispatch_write_failure() {
        let (e, d) = engine_with_stand_in_adb();
        let opts = || CallOptions::new(Caller::Mcp).with_consent(Consent::Granted);
        let walk_dir = d.path().join("walk");
        std::fs::create_dir_all(&walk_dir).unwrap();
        let good = json!({
            "format": FORMAT,
            "version": VERSION,
            "serial": "emulator-5554",
            "settle_ms": 1000,
            "steps": [{"action": "tap", "x": 10, "y": 20}],
            "captures": [{"index": 0, "step": null}, {"index": 1, "step": {"action": "tap", "x": 10, "y": 20}}],
            "complete": true,
            "stopped": null,
        });
        std::fs::write(walk_dir.join("walkthrough.json"), serde_json::to_vec(&good).unwrap()).unwrap();

        // Mismatched settle_ms is rejected before touching the device.
        let err = e
            .call(
                WALKTHROUGH_TOOL,
                json!({"serial": "emulator-5554", "output_directory": walk_dir, "steps": [{"action": "wait", "ms": 10}], "append": true, "settle_ms": 0}),
                opts(),
            )
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::BadInput);
        assert!(err.message.contains("settle_ms"), "{}", err.message);

        // A pre-dispatch manifest failure leaves no marker, whereas a post-dispatch failure writes
        // `.append-interrupted` and blocks subsequent appends.
        let empty_walk = Walk { steps: vec![], captures: vec![], stopped: None, secrets: 0, secret_active: false };
        let pre = commit_append_manifest(&walk_dir, &good, 1000, &empty_walk, false, |_, _| Err(ToolError::new(ErrorCode::Internal, "disk full")));
        assert!(pre.is_err());
        assert!(!walk_dir.join(APPEND_INTERRUPTED_MARKER).exists());

        let post = commit_append_manifest(&walk_dir, &good, 1000, &empty_walk, true, |_, _| Err(ToolError::new(ErrorCode::Internal, "disk full")));
        assert!(post.is_err());
        assert!(walk_dir.join(APPEND_INTERRUPTED_MARKER).exists());

        let blocked = e
            .call(
                WALKTHROUGH_TOOL,
                json!({"serial": "emulator-5554", "output_directory": walk_dir, "steps": [{"action": "wait", "ms": 10}], "append": true}),
                opts(),
            )
            .unwrap_err();
        assert_eq!(blocked.code, ErrorCode::BadInput);
        assert!(blocked.message.contains("earlier append"), "{}", blocked.message);
    }

    #[test]
    fn sleep_cancellable_stops_when_cancelled() {
        let cancel = craft_anything_platform::cancel::CancelToken::default();
        assert!(sleep_cancellable(Duration::from_millis(0), &cancel));
        cancel.cancel();
        assert!(!sleep_cancellable(Duration::from_secs(5), &cancel));
    }
}
