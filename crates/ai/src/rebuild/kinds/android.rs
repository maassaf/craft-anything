//! Android apps: recognised from an Android package target (an APK, a split set or a bundle), an
//! Android stack, or a request that asks for one. Built with Gradle (or the stack's own build) into
//! a debug APK, and checked by building.

use super::*;
use crate::rebuild::output::{apk_package, find_debug_apk};
use craft_anything_engine::workspace::Claim;
use craft_anything_platform::sync::Mutex;
use std::sync::{Arc, PoisonError};

pub struct AndroidKind;

impl AndroidKind {
    pub const ID: &'static str = "android";
    /// The stack used when the request names none.
    pub const DEFAULT_STACK: &'static str = "Kotlin + Jetpack Compose";
    /// The stacks that build Android apps (named in `stacks.toml`).
    pub const STACKS: &'static [&'static str] =
        &["Kotlin + Jetpack Compose", "Kotlin + Android Views", "Flutter", "React Native", ".NET MAUI", "Kotlin Multiplatform"];
}

/// Endings of files that are an Android app.
const PACKAGE_ENDINGS: &[&str] = &[".apk", ".apks", ".xapk", ".aab"];

/// What the brief says a build must be, for every Android stack.
pub const ANDROID_BRIEF: &str = "The result is an Android app: build a debug APK with the stack's own build and keep it where that build puts it. Give it a package name (applicationId) of your own, never the original's, so both can be installed side by side. Ask only for the permissions the features you rebuild need. It must start on an emulator or phone without a development server, a network login or anything only you have.";

/// What the brief adds when the target is an Android package and Deep mode lets the builder read it.
pub const STUDY_PACKAGE: &str = "The original is an Android package. Before writing code, study it with Craft Anything's tools: android_bundle_show (for a split set or bundle: which part is which), android_package_show (package, SDK levels, permissions, components), android_frameworks_find (what it was made with), android_components_list (its screens and what other apps can start) and android_resources_read (its strings, per language). Rebuild what it does in your own code; don't copy its code, resources or name.";

pub(super) fn is_package(path: &str) -> bool {
    let p = path.to_ascii_lowercase();
    PACKAGE_ENDINGS.iter().any(|e| p.ends_with(e))
}

impl TargetKind for AndroidKind {
    fn id(&self) -> &'static str {
        Self::ID
    }

    fn words(&self) -> KindWords {
        KindWords {
            button: "Run on Android",
            icon: "smartphone",
            ready: "Your Android app is ready",
            change_hint: "Ask for a change, e.g. \"a bigger search bar\" or \"add a settings screen\"",
        }
    }

    fn detect(&self, cx: &DetectCx) -> Option<u32> {
        if Self::STACKS.contains(&cx.stack) {
            // Picked as the stack: an Android app, unless a game engine said otherwise first.
            Some(150)
        } else if matches!(cx.target, TargetRef::Local { path } if is_package(&path.to_string_lossy())) {
            Some(150)
        } else if cx.says(&[
            " android app",
            " android application",
            " apk ",
            " app android",
            " aplicativo android",
            " aplicativo para android",
            " app para android",
            " android-app",
            " application android",
            " android 应用",
            " 安卓应用",
            " 安卓",
        ]) {
            // Below a game (60): "an Android game" is a game.
            Some(50)
        } else {
            None
        }
    }

    fn default_stack(&self, _cx: &DetectCx) -> &'static str {
        Self::DEFAULT_STACK
    }

    fn goal(&self) -> &'static str {
        "an Android app with the same core features"
    }

    fn brief_sections(&self, cx: &BriefCx) -> Vec<String> {
        let mut s = Vec::new();
        if cx.ws.manifest.own_project() {
            return s;
        }
        s.push(ANDROID_BRIEF.to_string());
        if cx.ws.capture_dir().join(ORIGINAL_WALK).join("walkthrough.json").is_file() {
            s.push(format!("A walk through the original was recorded in capture/{ORIGINAL_WALK}/: walkthrough.json lists its steps (taps, typing, keys), and step-NN.png and step-NN.json are each screen and its controls. After each build Craft Anything goes through the same steps on yours, from its first screen, and compares each screen's controls (by kind and label) with the original's, and where they sit on the screen, so lay your screens out so the same taps reach the same places."));
        }
        if cx.deep && matches!(&cx.ws.manifest.target, TargetRef::Local { path } if is_package(&path.to_string_lossy())) {
            s.push(STUDY_PACKAGE.to_string());
        }
        s
    }

    /// Its screens are on a device, not on this computer, so the builder doesn't photograph them.
    fn self_screenshots(&self) -> bool {
        false
    }

    fn checks(&self, _ws: &Workspace) -> Vec<Box<dyn Check>> {
        let installed = Arc::new(Mutex::new(None));
        vec![Box::new(BuildCheck), Box::new(InstallCheck { installed: Arc::clone(&installed) }), Box::new(ScreenCheck { installed })]
    }

    /// Install the original APK on a device, walk through its first screen and keep the walk in
    /// capture/android-walkthrough/ for the screen check (see `android_study`).
    fn study_running(&self, cx: &mut StudyCx) -> Result<Option<String>, ToolError> {
        super::android_study::study_running(cx)
    }
}

/// How long the app is given after it starts before the screen is read.
const SETTLE: Duration = Duration::from_secs(6);

/// The device a check uses, from `adb_devices_find`'s `check_pick` (asked with `for_check`): the
/// engine's rule for checks, which never stops a build to ask.
#[derive(Debug, PartialEq, Eq)]
enum Pick {
    /// This device is online.
    Use(String),
    /// Nothing is online: this virtual device can be started.
    Start(String),
    /// No device can be used, and why.
    None(String),
}

fn check_pick(devices: &Value) -> Pick {
    let pick = devices.get("check_pick").unwrap_or(&Value::Null);
    let text = |k: &str| pick.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
    if let Some(serial) = text("serial") {
        Pick::Use(serial)
    } else if let Some(avd) = text("start") {
        Pick::Start(avd)
    } else {
        Pick::None(text("message").unwrap_or_else(|| "no phone or emulator is connected and ready.".to_string()))
    }
}

/// What a failed Play says about the build, from the error's typed `step`: the claims it settles,
/// or `None` when the device (not the build) is why nothing ran.
fn play_failure(e: &ToolError) -> Option<Vec<Claim>> {
    match e.details.as_ref().and_then(|d| d.get("step")).and_then(Value::as_str) {
        Some("install") => Some(vec![Claim::new("The APK installs", false, e.message.clone())]),
        Some("launch") => Some(vec![Claim::new("The APK installs", true, ""), Claim::new("The app starts", false, e.message.clone())]),
        _ => None,
    }
}

/// Whether a logcat `Process: <name>, PID: ...` line belongs to `package` (exact match or
/// `package:<suffix>` subprocess, never `package.other`).
fn line_matches_package(line: &str, package: &str) -> bool {
    let Some(after) = line.split("Process: ").nth(1) else { return false };
    let proc = after.split(',').next().unwrap_or(after).trim();
    proc == package || proc.strip_prefix(package).is_some_and(|rest| rest.starts_with(':'))
}

/// Extract text and optional `threadtime` timestamp from one `adb_log_read` line entry.
fn log_entry_text_and_ts(x: &Value) -> Option<(&str, Option<&str>)> {
    if let Some(s) = x.as_str() {
        return Some((s, None));
    }
    let text = x.get("raw").and_then(Value::as_str).or_else(|| x.get("text").and_then(Value::as_str)).or_else(|| x.get("message").and_then(Value::as_str))?;
    let ts = x.get("timestamp").and_then(Value::as_str);
    Some((text, ts))
}

/// The lines of a crash log that are about `package`'s crash, at most 40. When `after_timestamp`
/// is given, ignores entries at or before that timestamp so stale crashes from earlier runs are
/// not attributed to this launch.
fn crash_lines_since(log: &Value, package: &str, after_timestamp: Option<&str>) -> Vec<String> {
    let lines: Vec<&str> = log
        .get("lines")
        .and_then(Value::as_array)
        .map(|l| {
            l.iter()
                .filter_map(log_entry_text_and_ts)
                .filter(|(_, ts)| match (after_timestamp, *ts) {
                    (Some(cut), Some(t)) => t > cut,
                    _ => true,
                })
                .map(|(text, _)| text)
                .collect()
        })
        .unwrap_or_default();
    // The last crash of this package: its "FATAL EXCEPTION" line, else the line naming its process.
    let process = lines.iter().rposition(|l| line_matches_package(l, package));
    let start = process.map(|p| lines.iter().take(p + 1).rposition(|l| l.contains("FATAL EXCEPTION")).unwrap_or(p));
    start.map(|s| lines.iter().skip(s).take(40).map(|l| l.to_string()).collect()).unwrap_or_default()
}

#[cfg(test)]
fn crash_lines(log: &Value, package: &str) -> Vec<String> {
    crash_lines_since(log, package, None)
}

/// Where a walkthrough recorded on the original is kept for the screen check (capture/).
pub const ORIGINAL_WALK: &str = "android-walkthrough";

/// How the screens of a replay compared with the original's, counted from its typed fields.
#[derive(Debug, Default, PartialEq, Eq)]
struct Tally {
    /// Screens the original's walk also has.
    compared: usize,
    /// Of those, with complete, readable controls that matched (`changed == false` and both
    /// `controls_compared` and `controls_complete` are `true`).
    same_controls: usize,
    /// Of those, with the same controls in the same places (`layout_changed != true`).
    alike: usize,
    /// Screens with the same controls whose layout couldn't be compared (`layout_compared == false`).
    layout_unknown: usize,
    /// Screens whose controls couldn't be read or were incomplete on at least one side
    /// (`controls_compared != Some(true)` or `controls_complete != Some(true)`).
    controls_unknown: usize,
}

fn tally(changes: &[Value]) -> Tally {
    let mut t = Tally::default();
    for c in changes.iter().filter(|c| c.get("original").and_then(Value::as_bool) == Some(true)) {
        t.compared = t.compared.saturating_add(1);
        let controls_ok =
            c.get("controls_compared").and_then(Value::as_bool) == Some(true) && c.get("controls_complete").and_then(Value::as_bool) == Some(true);
        if !controls_ok {
            t.controls_unknown = t.controls_unknown.saturating_add(1);
            continue;
        }
        if c.get("changed").and_then(Value::as_bool) != Some(false) {
            continue;
        }
        t.same_controls = t.same_controls.saturating_add(1);
        if c.get("layout_changed").and_then(Value::as_bool) != Some(true) {
            t.alike = t.alike.saturating_add(1);
        }
        if c.get("layout_compared").and_then(Value::as_bool) == Some(false) {
            t.layout_unknown = t.layout_unknown.saturating_add(1);
        }
    }
    t
}

/// The share of captures that came out like the original's, in percent: the same controls, and
/// none of them somewhere else.
fn likeness(changes: &[Value]) -> f64 {
    let t = tally(changes);
    if t.compared == 0 {
        return 0.0;
    }
    (t.alike as f64) * 100.0 / (t.compared as f64)
}

/// A share of the screen, in whole percent.
fn pct(v: f64) -> i64 {
    (v * 100.0).round().clamp(-1000.0, 1000.0) as i64
}

/// Where one control sits in the rebuild compared with the original, from a replay's `moved`
/// entry (edges as shares of the screen): "Button "Save" is lower (from 80-90% of the height in
/// the original to 10-20% in yours)".
fn placement(m: &Value) -> Option<String> {
    let edges = |k: &str| -> Option<[f64; 4]> {
        let a = m.get(k)?.as_array()?;
        let v: Vec<f64> = a.iter().filter_map(Value::as_f64).collect();
        <[f64; 4]>::try_from(v).ok()
    };
    let control = m.get("control")?.as_str()?;
    let ([l, t, r, b], [l2, t2, r2, b2]) = (edges("recorded")?, edges("replayed")?);
    let tol = craft_anything_engine::tools::adb_walkthrough_tools::LAYOUT_TOLERANCE;
    let beyond = |d: f64| d.abs() > tol;
    let mut words = Vec::new();
    let (dy, dx) = ((t2 + b2 - t - b) / 2.0, (l2 + r2 - l - r) / 2.0);
    let (dh, dw) = ((b2 - t2) - (b - t), (r2 - l2) - (r - l));
    if beyond(dy) {
        words.push(if dy > 0.0 { "lower" } else { "higher" });
    }
    if beyond(dx) {
        words.push(if dx > 0.0 { "further right" } else { "further left" });
    }
    if beyond(dh) {
        words.push(if dh > 0.0 { "taller" } else { "shorter" });
    }
    if beyond(dw) {
        words.push(if dw > 0.0 { "wider" } else { "narrower" });
    }
    if words.is_empty() {
        words.push("in another place");
    }
    let mut at = Vec::new();
    if [t - t2, b - b2].into_iter().any(beyond) || beyond(dy) || beyond(dh) {
        at.push(format!("from {}-{}% of the height in the original to {}-{}% in yours", pct(t), pct(b), pct(t2), pct(b2)));
    }
    if [l - l2, r - r2].into_iter().any(beyond) || beyond(dx) || beyond(dw) {
        at.push(format!("{}-{}% of the width in the original, {}-{}% in yours", pct(l), pct(r), pct(l2), pct(r2)));
    }
    let how = match words.as_slice() {
        [one] => (*one).to_string(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
        [] => String::new(),
    };
    Some(format!("{control} is {how} ({})", at.join("; ")))
}

/// One sentence per capture that differs: what to fix.
fn differences(changes: &[Value]) -> Vec<String> {
    changes
        .iter()
        .filter(|c| c.get("changed").and_then(Value::as_bool) == Some(true) || c.get("layout_changed").and_then(Value::as_bool) == Some(true))
        .take(20)
        .map(|c| {
            let i = c.get("index").and_then(Value::as_u64).unwrap_or(0);
            let list = |k: &str| {
                c.get(k).and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).take(8).collect::<Vec<_>>().join(", ")).unwrap_or_default()
            };
            if c.get("original").and_then(Value::as_bool) != Some(true) {
                format!("Screen {i}: the original's walk has no screen here (the rebuild went further or elsewhere).")
            } else if c.get("controls_compared").and_then(Value::as_bool) != Some(true) {
                format!("Screen {i}: its controls couldn't be read on one side.")
            } else {
                let (missing, extra) = (list("removed"), list("added"));
                let mut s = format!("Screen {i}:");
                if !missing.is_empty() {
                    s.push_str(&format!(" missing {missing}."));
                }
                if !extra.is_empty() {
                    s.push_str(&format!(" not in the original: {extra}."));
                }
                let moved: Vec<String> = c.get("moved").and_then(Value::as_array).into_iter().flatten().filter_map(placement).take(5).collect();
                for m in &moved {
                    s.push_str(&format!(" {m}."));
                }
                let more = c.get("controls_moved").and_then(Value::as_u64).and_then(|n| usize::try_from(n).ok()).unwrap_or(0).saturating_sub(moved.len());
                if more > 0 && !moved.is_empty() {
                    s.push_str(&format!(" {more} more control(s) sit elsewhere."));
                }
                s
            }
        })
        .collect()
}

/// The exact `(serial, package)` that [`InstallCheck`] installed and verified on screen, passed
/// directly to [`ScreenCheck`] so it never resets or replays on a different device.
#[derive(Clone, Debug, PartialEq, Eq)]
struct InstalledTarget {
    serial: String,
    package: String,
}

/// Choose a fresh, non-existent staging directory under `round_dir` for a replay attempt so
/// repeated round-0 `rebuild_check` invocations never collide with a previous `screens/` folder.
fn fresh_replay_dir(round_dir: &Path) -> Result<std::path::PathBuf, ToolError> {
    std::fs::create_dir_all(round_dir).map_err(|e| ToolError::io(round_dir.display(), e))?;
    for n in 1..=10_000u32 {
        let candidate = round_dir.join(format!(".screens-attempt-{n}"));
        if !candidate.exists() {
            return Ok(candidate);
        }
    }
    Err(ToolError::new(ErrorCode::OverLimit, format!("Too many temporary screen replay folders in {}.", round_dir.display())))
}

/// Replace `final_dir` (`checks/round-N/screens`) with a completed `staged` replay folder,
/// keeping any previous `final_dir` intact if renaming fails.
fn publish_replay_dir(staged: &Path, final_dir: &Path) -> Result<(), ToolError> {
    let backup = final_dir.with_file_name(".screens.prev");
    if backup.exists() {
        let _ = std::fs::remove_dir_all(&backup);
    }
    let had_old = final_dir.exists();
    if had_old {
        std::fs::rename(final_dir, &backup).map_err(|e| ToolError::io(final_dir.display(), e))?;
    }
    if let Err(e) = std::fs::rename(staged, final_dir) {
        if had_old {
            let _ = std::fs::rename(&backup, final_dir);
        }
        return Err(ToolError::io(final_dir.display(), e));
    }
    if had_old {
        let _ = std::fs::remove_dir_all(&backup);
    }
    Ok(())
}

/// Outcome of reading `adb_ui_show` after launching the rebuilt app.
#[derive(Debug, PartialEq, Eq)]
enum InstallScreen {
    /// Positive observation: the package appeared in `packages` (valid even if the dump was partial).
    Up,
    /// Complete dump did not contain the package: the app closed or crashed.
    NotUp(Vec<String>),
    /// The package did not appear, AND the UI dump was incomplete or dropped nodes: absence cannot
    /// be inferred.
    UnknownPartial,
}

fn eval_install_screen(result: &Value, package: &str) -> InstallScreen {
    let on_screen: Vec<String> =
        result.get("packages").and_then(Value::as_array).map(|a| a.iter().filter_map(|p| p.as_str().map(str::to_string)).collect()).unwrap_or_default();
    if on_screen.iter().any(|p| p == package) {
        return InstallScreen::Up;
    }
    let incomplete = result.get("incomplete").and_then(Value::as_bool) == Some(true) || result.get("dropped").and_then(Value::as_u64).unwrap_or(0) > 0;
    if incomplete { InstallScreen::UnknownPartial } else { InstallScreen::NotUp(on_screen) }
}

/// The rebuild goes through the same walk as the original and its screens are compared: the
/// controls a person can act on (by kind and label) on each screen, and the pictures. Runs only
/// when a walk recorded on the original is in capture/android-walkthrough/.
pub struct ScreenCheck {
    installed: Arc<Mutex<Option<InstalledTarget>>>,
}

impl ScreenCheck {
    pub const ID: &'static str = "android-screens";
}

impl Check for ScreenCheck {
    fn id(&self) -> &'static str {
        Self::ID
    }

    fn applies(&self, cx: &CheckCx) -> bool {
        cx.ws.capture_dir().join(ORIGINAL_WALK).join("walkthrough.json").is_file()
    }

    fn can_refine(&self, result: &CheckResult) -> bool {
        result.unknowns.is_empty()
    }

    fn run(&self, cx: &mut CheckCx) -> Result<CheckResult, ToolError> {
        let (id, round) = (self.id(), cx.round);
        let unknown = |note: String| {
            let mut r = CheckResult::new(id, round, false, note.clone());
            r.unknowns.push(note);
            r
        };
        let Some(InstalledTarget { serial, package }) = self.installed.lock().unwrap_or_else(PoisonError::into_inner).clone() else {
            return Ok(unknown("The screens weren't compared: the install check did not record which device and package were installed.".into()));
        };
        // Clear and stop ONLY the exact installation that passed InstallCheck. If that device is
        // no longer reachable, report unknown rather than selecting another device.
        if let Err(e) = cx.call("adb_app_clear_data", json!({"serial": serial, "package": package})) {
            return Ok(unknown(format!("The screens weren't compared: could not reset {package} on {serial} before replay: {}", e.message)));
        }
        if let Err(e) = cx.call("adb_app_launch", json!({"serial": serial, "package": package})) {
            return Ok(CheckResult::new(id, round, false, format!("{package} didn't start on {serial} for the screen check: {}", e.message)));
        }
        let until = Instant::now() + SETTLE;
        while Instant::now() < until {
            cx.stop().check()?;
            std::thread::sleep(Duration::from_millis(250));
        }
        let round_dir = cx.ws.checks_dir().join(format!("round-{round}"));
        let final_out = round_dir.join("screens");
        let staged = fresh_replay_dir(&round_dir)?;
        let walk = cx.ws.capture_dir().join(ORIGINAL_WALK);
        let params = json!({
            "serial": serial,
            "walkthrough": walk.display().to_string(),
            "output_directory": staged.display().to_string(),
            "other_app": true,
            "allow_incomplete": true,
        });
        let replay = match cx.call("adb_walkthrough_replay", params) {
            Ok(o) => o.to_json().get("result").cloned().unwrap_or(Value::Null),
            // A walk that kept typed text out can't be repeated without it.
            Err(e) => {
                let _ = std::fs::remove_dir_all(&staged);
                if matches!(e.code, ErrorCode::Cancelled | ErrorCode::TimedOut) {
                    return Err(e);
                }
                return Ok(unknown(format!("The recorded walk couldn't be replayed on the rebuild: {}", e.message)));
            }
        };
        if let Err(e) = cx.stop().check() {
            let _ = std::fs::remove_dir_all(&staged);
            return Err(e);
        }
        if let Err(e) = publish_replay_dir(&staged, &final_out) {
            let _ = std::fs::remove_dir_all(&staged);
            return Ok(unknown(format!("The screens were replayed, but saving them into checks/round-{round}/screens/ failed: {}", e.message)));
        }
        let changes: Vec<Value> = replay.get("changes").and_then(Value::as_array).cloned().unwrap_or_default();
        let source_incomplete = replay.get("source_complete").and_then(Value::as_bool) == Some(false) || super::android_study::walk_manifest_incomplete(&walk);
        let baseline_incomplete = super::android_study::study_outcome(&walk) == Some(false) || source_incomplete;
        Ok(screen_result(id, round, &changes, replay.get("complete").and_then(Value::as_bool) == Some(false), baseline_incomplete))
    }
}

/// The screen check's result from a replay's changes: the likeness, a note with both counts and
/// what to fix, and what couldn't be compared.
fn screen_result(id: &str, round: u32, changes: &[Value], stopped_early: bool, baseline_incomplete: bool) -> CheckResult {
    let t = tally(changes);
    let diffs = differences(changes);
    let counts = format!("same controls on {} of {} screen(s), same layout on {} of {}", t.same_controls, t.compared, t.alike, t.compared);
    let note = if diffs.is_empty() {
        format!("The rebuild went through the original's walk: {counts}.")
    } else {
        format!(
            "The rebuild went through the original's walk: {counts}. Fix these so each screen has the same controls as the original's, in the same places (pictures are in checks/round-{round}/screens/ and capture/{ORIGINAL_WALK}/):\n{}",
            diffs.join("\n")
        )
    };
    let mut r = CheckResult::new(id, round, true, note);
    r.similarity = Some(likeness(changes));
    if t.controls_unknown > 0 {
        r.unknowns.push(format!(
            "{} screen(s) had missing or incomplete control trees, so their controls and layout couldn't be confirmed identical.",
            t.controls_unknown
        ));
    }
    if t.layout_unknown > 0 {
        r.unknowns.push(format!(
            "{} screen(s) were compared without their layout (a different screen shape, or a screen whose size wasn't known), so they count on their controls alone.",
            t.layout_unknown
        ));
    }
    if stopped_early {
        r.unknowns.push("The walk stopped early on the rebuild, so later screens weren't compared.".into());
    }
    if baseline_incomplete {
        r.unknowns.push("The original's walk ended early, so later screens were not compared.".into());
    }
    r
}

/// The built APK installs on a device, starts, and is still on screen a few seconds later.
pub struct InstallCheck {
    installed: Arc<Mutex<Option<InstalledTarget>>>,
}

impl InstallCheck {
    pub const ID: &'static str = "android-install";
}

impl Check for InstallCheck {
    fn id(&self) -> &'static str {
        Self::ID
    }

    /// A device the person doesn't have can't be fixed by another build.
    fn can_refine(&self, result: &CheckResult) -> bool {
        result.unknowns.is_empty()
    }

    fn run(&self, cx: &mut CheckCx) -> Result<CheckResult, ToolError> {
        *self.installed.lock().unwrap_or_else(PoisonError::into_inner) = None;
        let id = self.id();
        let round = cx.round;
        let unknown = |note: String| {
            let mut r = CheckResult::new(id, round, false, note.clone());
            r.unknowns.push(note);
            r
        };
        let scan = find_debug_apk(&cx.ws.app_dir());
        if scan.truncated {
            return Ok(unknown("The build wasn't tried on a device: searching app/ for a debug APK hit the folder entry limit.".into()));
        }
        if scan.read_failed {
            return Ok(unknown("The build wasn't tried on a device: one or more folders under app/ couldn't be read while searching for a debug APK.".into()));
        }
        let Some(apk) = scan.apk else {
            return Ok(CheckResult::new(
                id,
                round,
                false,
                "No debug APK was found in app/ after the build. Build it with the stack's own build so it lands under build/outputs/…/debug/.",
            ));
        };
        let bytes = std::fs::read(&apk).map_err(|e| ToolError::io(apk.display(), e))?;
        let Some(apk_pkg) = apk_package(&bytes) else {
            return Ok(CheckResult::new(id, round, false, format!("{} has no readable AndroidManifest.xml naming a package.", apk.display())));
        };
        let devices = match cx.call("adb_devices_find", json!({"for_check": true})) {
            Ok(out) => out.to_json().get("result").cloned().unwrap_or(Value::Null),
            Err(e) => return Ok(unknown(format!("The build wasn't tried on a device: {}", e.message))),
        };
        // A check never asks which device: the engine's rule for checks names one, or the virtual
        // device to start.
        let (device, pre_launch_serial) = match check_pick(&devices) {
            Pick::Use(serial) => (serial.clone(), Some(serial)),
            Pick::Start(avd) => (avd, None),
            Pick::None(why) => return Ok(unknown(format!("The build wasn't tried on a device: {why}"))),
        };
        // Record the latest crash-buffer timestamp already on the device before launching so
        // pre-existing crashes from earlier runs are never reported as this launch's crash.
        let crash_baseline_ts = pre_launch_serial.as_deref().and_then(|s| {
            let v = cx.call("adb_log_read", json!({"serial": s, "buffer": "crash", "count": 400})).ok()?.to_json();
            v.pointer("/result/lines")?.as_array()?.iter().filter_map(|x| x.get("timestamp").and_then(Value::as_str)).next_back().map(str::to_string)
        });
        // Install and start it as Play does. A virtual device is started without a window and left
        // running, so the person can try the app on it (Play then gives it a window).
        let played = cx.call("project_play", json!({"project": cx.ws.root.display().to_string(), "on": "android", "device": device, "no_window": true}));
        let (serial, package) = match played {
            Ok(out) => {
                let v = out.to_json();
                let Some(s) = v.pointer("/result/serial").and_then(Value::as_str).map(str::to_string) else {
                    return Ok(unknown("project_play succeeded without reporting which device serial it launched on.".into()));
                };
                let Some(p) = v.pointer("/result/package").and_then(Value::as_str).map(str::to_string) else {
                    return Ok(unknown("project_play succeeded without reporting which package it launched.".into()));
                };
                (s, p)
            }
            Err(e) => {
                let Some(claims) = play_failure(&e) else {
                    return Ok(unknown(format!("The build wasn't tried on a device: {}", e.message)));
                };
                let on = e.details.as_ref().and_then(|d| d.get("serial")).and_then(Value::as_str).unwrap_or(&device).to_string();
                let note = if claims.len() > 1 {
                    format!("{apk_pkg} installed on {on} but didn't start: {}", e.message)
                } else {
                    format!("The APK didn't install on {on}: {}", e.message)
                };
                let mut r = CheckResult::new(id, round, false, note);
                r.claims = claims;
                return Ok(r);
            }
        };
        let mut claims = vec![Claim::new("The APK installs", true, "")];
        // Wait in short steps so a pause or the round's limit still stops it.
        let until = Instant::now() + SETTLE;
        while Instant::now() < until {
            cx.stop().check()?;
            std::thread::sleep(Duration::from_millis(250));
        }
        let screen = cx.call("adb_ui_show", json!({"serial": serial, "limit": 1})).map(|o| o.to_json().get("result").cloned().unwrap_or(Value::Null));
        let screen_state = match &screen {
            Ok(v) => eval_install_screen(v, &package),
            Err(e) => return Ok(unknown(format!("{package} started, but the screen couldn't be read to see whether it stayed up: {}", e.message))),
        };
        let (up, on_screen) = match screen_state {
            InstallScreen::Up => (true, Vec::new()),
            InstallScreen::UnknownPartial => {
                return Ok(unknown(format!(
                    "{package} installed on {serial} and started, but the UI dump {} s later was incomplete, so whether it stayed on screen is unknown.",
                    SETTLE.as_secs()
                )));
            }
            InstallScreen::NotUp(pkgs) => (false, pkgs),
        };
        if up {
            *self.installed.lock().unwrap_or_else(PoisonError::into_inner) = Some(InstalledTarget { serial: serial.clone(), package: package.clone() });
        }
        claims.push(Claim::new(
            "The app is still on screen after it starts",
            up,
            format!(
                "After {} s the screen shows {}, not {package}.",
                SETTLE.as_secs(),
                if on_screen.is_empty() { "nothing readable".to_string() } else { on_screen.join(", ") }
            ),
        ));
        let note = if up {
            format!("{package} installed on {serial}, started and stayed on screen.")
        } else {
            // The crash log names why, when this mode may read it.
            let trace = cx
                .call("adb_log_read", json!({"serial": serial, "buffer": "crash", "count": 400}))
                .ok()
                .map(|o| crash_lines_since(&o.to_json().get("result").cloned().unwrap_or(Value::Null), &package, crash_baseline_ts.as_deref()))
                .unwrap_or_default();
            if trace.is_empty() {
                format!(
                    "{package} installed on {serial} and started, but it wasn't on screen {} s later (it crashed or closed). No crash log was read.",
                    SETTLE.as_secs()
                )
            } else {
                format!("{package} crashed after starting on {serial}:\n{}", trace.join("\n"))
            }
        };
        let mut r = CheckResult::new(id, round, up, note);
        r.claims = claims;
        Ok(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn detect(request: &str, target: &TargetRef, stack: &str) -> Option<u32> {
        AndroidKind.detect(&DetectCx::new(request, target, stack))
    }

    #[test]
    fn it_is_recognised_from_the_target_the_stack_and_the_words() {
        let none = TargetRef::None;
        for f in ["notes.apk", "Notes.APKS", "x.xapk", "app.aab"] {
            assert_eq!(detect("rebuild this", &TargetRef::Local { path: PathBuf::from(format!("/tmp/{f}")) }, ""), Some(150), "{f}");
        }
        assert_eq!(detect("rebuild this", &TargetRef::Local { path: PathBuf::from("/tmp/notes.exe") }, ""), None);
        assert_eq!(detect("a notes app", &none, "Flutter"), Some(150));
        assert_eq!(detect("make an android app for notes", &none, ""), Some(50));
        assert_eq!(detect("um aplicativo android de notas", &none, ""), Some(50));
        assert_eq!(detect("a notes app", &none, ""), None);
        assert_eq!(detect("a desktop app in kotlin", &none, ""), None);
    }

    #[test]
    fn the_device_and_crash_are_read_from_results() {
        let pick = |v: Value| check_pick(&json!({"devices": [], "check_pick": v}));
        assert_eq!(pick(json!({"serial": "emulator-5554", "avd": "Medium_Phone", "how": "first_emulator"})), Pick::Use("emulator-5554".into()));
        assert_eq!(pick(json!({"start": "Medium_Phone", "how": "started"})), Pick::Start("Medium_Phone".into()));
        assert_eq!(pick(json!({"none": {"reason": "no_avd"}, "message": "No phone."})), Pick::None("No phone.".into()));
        // A result without the pick is no device, never a guess from the list.
        assert!(matches!(check_pick(&json!({"devices": [{"serial": "x", "state": "device"}]})), Pick::None(_)));
        assert!(matches!(pick(Value::Null), Pick::None(_)));
        // A failed Play settles claims by its typed step; a device that didn't start settles none.
        let failed = |details: Value| play_failure(&ToolError::new(craft_anything_evidence::ErrorCode::ProgramFailed, "adb said no").with_details(details));
        let install = failed(json!({"step": "install", "install_failure": "INSTALL_FAILED_UPDATE_INCOMPATIBLE", "serial": "emulator-5554"})).unwrap();
        assert_eq!(install.len(), 1);
        let launch = failed(json!({"step": "launch", "serial": "emulator-5554"})).unwrap();
        assert_eq!(launch.len(), 2);
        assert!(failed(json!({"reason": "no_avd"})).is_none());
        assert!(play_failure(&ToolError::new(craft_anything_evidence::ErrorCode::TimedOut, "still booting")).is_none());
        let log = json!({"lines": ["noise", "E AndroidRuntime: FATAL EXCEPTION: main", "E AndroidRuntime: Process: com.me.notes, PID: 1", "E AndroidRuntime: java.lang.IllegalStateException: boom"]});
        let t = crash_lines(&log, "com.me.notes");
        assert_eq!(t.len(), 3);
        assert!(t[2].contains("IllegalStateException"));
        assert!(crash_lines(&json!({"lines": ["fine"]}), "com.me.notes").is_empty());
    }

    #[test]
    fn screen_differences_are_said_as_things_to_fix() {
        let changes = vec![
            json!({"index": 0, "original": true, "changed": false, "controls_compared": true, "controls_complete": true}),
            json!({"index": 1, "original": true, "changed": true, "controls_compared": true, "controls_complete": true, "removed": ["Button \"Save\""], "added": ["Button \"OK\""]}),
            json!({"index": 2, "original": false, "changed": true}),
        ];
        assert!((likeness(&changes) - 50.0).abs() < 1e-9);
        let d = differences(&changes);
        assert_eq!(d.len(), 2);
        assert!(d[0].contains("missing Button \"Save\"") && d[0].contains("not in the original: Button \"OK\""), "{}", d[0]);
        assert!(d[1].contains("no screen here"));
        assert_eq!(likeness(&[]), 0.0);
    }

    #[test]
    fn a_control_in_another_place_is_said_from_the_numbers_and_lowers_the_likeness() {
        let save = json!({"control": "Button \"Save\"", "recorded": [0.3, 0.78, 0.7, 0.86], "replayed": [0.1, 0.92, 0.9, 0.99]});
        let changes = vec![
            json!({"index": 0, "original": true, "changed": false, "controls_compared": true, "controls_complete": true, "layout_compared": true, "layout_changed": false, "controls_moved": 0, "moved": []}),
            json!({"index": 1, "original": true, "changed": false, "controls_compared": true, "controls_complete": true, "layout_compared": true, "layout_changed": true, "controls_moved": 3, "moved": [save]}),
            json!({"index": 2, "original": true, "changed": false, "controls_compared": true, "controls_complete": true, "layout_compared": false, "layout_changed": null, "moved": []}),
            json!({"index": 3, "original": true, "changed": true, "controls_compared": true, "controls_complete": true, "removed": ["Button \"Help\""], "layout_compared": true, "layout_changed": false}),
        ];
        assert_eq!(tally(&changes), Tally { compared: 4, same_controls: 3, alike: 2, layout_unknown: 1, controls_unknown: 0 });
        assert!((likeness(&changes) - 50.0).abs() < 1e-9, "a moved control is not alike; an unknown layout counts on controls");
        let d = differences(&changes);
        assert_eq!(d.len(), 2, "{d:?}");
        assert_eq!(
            d[0],
            "Screen 1: Button \"Save\" is lower and wider (from 78-86% of the height in the original to 92-99% in yours; 30-70% of the width in the original, 10-90% in yours). 2 more control(s) sit elsewhere."
        );
        assert!(d[1].contains("missing Button \"Help\""));
        // A move within one direction names only that one.
        let left = json!({"control": "Button \"Back\"", "recorded": [0.5, 0.1, 0.7, 0.2], "replayed": [0.1, 0.1, 0.3, 0.2]});
        assert_eq!(placement(&left).unwrap(), "Button \"Back\" is further left (50-70% of the width in the original, 10-30% in yours)");
        // A malformed entry is left out, never a panic.
        for bad in [json!({}), json!({"control": "x", "recorded": [1, 2], "replayed": [0, 0, 0, 0]}), json!({"control": 3})] {
            assert!(placement(&bad).is_none());
        }

        let r = screen_result("android-screens", 2, &changes, false, false);
        assert!(r.note.contains("same controls on 3 of 4 screen(s), same layout on 2 of 4"), "{}", r.note);
        assert_eq!(r.unknowns.len(), 1, "a screen compared without its layout is said: {:?}", r.unknowns);
        assert!(r.unknowns[0].starts_with("1 screen(s) were compared without their layout"));
        let alike = screen_result("android-screens", 2, &changes[..1], true, false);
        assert!(alike.note.contains("same layout on 1 of 1") && !alike.note.contains("Fix these"), "{}", alike.note);
        assert_eq!(alike.unknowns.len(), 1, "stopped early");
        let partial_baseline = screen_result("android-screens", 2, &changes[..1], false, true);
        assert_eq!(partial_baseline.unknowns.len(), 1, "partial baseline walk");
        assert!(partial_baseline.unknowns[0].contains("original's walk ended early"), "{:?}", partial_baseline.unknowns);

        // Screens whose controls could not be read or were incomplete must not count as identical
        // even when `changed` is false.
        let unreadable = vec![
            json!({"index": 0, "original": true, "changed": false, "controls_compared": true, "controls_complete": true, "layout_compared": true, "layout_changed": false}),
            json!({"index": 1, "original": true, "changed": false, "controls_compared": false, "controls_complete": false, "layout_compared": false, "layout_changed": null}),
            json!({"index": 2, "original": true, "changed": false, "controls_compared": true, "controls_complete": false, "layout_compared": false, "layout_changed": null}),
        ];
        assert_eq!(tally(&unreadable), Tally { compared: 3, same_controls: 1, alike: 1, layout_unknown: 0, controls_unknown: 2 });
        let ur = screen_result("android-screens", 2, &unreadable, false, false);
        assert!(ur.note.contains("same controls on 1 of 3 screen(s), same layout on 1 of 3"), "{}", ur.note);
        assert!((ur.similarity.unwrap() - (100.0 / 3.0)).abs() < 1e-6);
        assert!(ur.unknowns.iter().any(|u| u.starts_with("2 screen(s) had missing or incomplete control trees")), "{:?}", ur.unknowns);
    }

    #[test]
    fn every_android_stack_is_in_the_table() {
        for s in AndroidKind::STACKS {
            assert!(crate::rebuild::stacks::get(s).is_some(), "{s}");
        }
        assert!(AndroidKind::STACKS.contains(&AndroidKind::DEFAULT_STACK));
    }

    #[test]
    fn install_screen_eval_handles_partial_dumps_without_false_closure() {
        // Positive observation on a partial dump still proves the app is up.
        assert_eq!(eval_install_screen(&json!({"packages": ["com.me.rebuild"], "incomplete": true, "dropped": 5}), "com.me.rebuild"), InstallScreen::Up);
        // Absence on a partial or node-dropping dump is unknown, not closed.
        assert_eq!(eval_install_screen(&json!({"packages": [], "incomplete": true, "dropped": 0}), "com.me.rebuild"), InstallScreen::UnknownPartial);
        assert_eq!(
            eval_install_screen(&json!({"packages": ["com.android.launcher"], "incomplete": false, "dropped": 3}), "com.me.rebuild"),
            InstallScreen::UnknownPartial
        );
        // Absence on a complete dump with 0 dropped nodes reports NotUp.
        assert_eq!(
            eval_install_screen(&json!({"packages": ["com.android.launcher"], "incomplete": false, "dropped": 0}), "com.me.rebuild"),
            InstallScreen::NotUp(vec!["com.android.launcher".into()])
        );
    }

    #[test]
    fn repeated_round_zero_replay_replaces_existing_screens_folder_cleanly() {
        let d = tempfile::tempdir().unwrap();
        let round_dir = d.path().join("round-0");
        let final_dir = round_dir.join("screens");
        std::fs::create_dir_all(&final_dir).unwrap();
        std::fs::write(final_dir.join("step-00.png"), b"old").unwrap();

        let staged = fresh_replay_dir(&round_dir).unwrap();
        assert!(!staged.exists());
        std::fs::create_dir_all(&staged).unwrap();
        std::fs::write(staged.join("step-00.png"), b"new").unwrap();
        publish_replay_dir(&staged, &final_dir).unwrap();

        assert_eq!(std::fs::read(final_dir.join("step-00.png")).unwrap(), b"new");
        assert!(!staged.exists());
    }

    #[test]
    fn incomplete_person_walk_manifest_is_detected_without_study_sidecar() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("walkthrough.json"), br#"{"complete": false, "stopped": {"at_step": 2, "reason": "stopped"}}"#).unwrap();
        assert_eq!(super::super::android_study::study_outcome(d.path()), None);
        assert!(super::super::android_study::walk_manifest_incomplete(d.path()));

        std::fs::write(d.path().join("walkthrough.json"), br#"{"complete": true, "stopped": null}"#).unwrap();
        assert!(!super::super::android_study::walk_manifest_incomplete(d.path()));
    }
}
