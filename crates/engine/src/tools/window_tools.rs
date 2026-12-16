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
use std::path::PathBuf;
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
/// Most input steps in one script.
const MAX_STEPS: usize = 200;
/// Most pictures one script takes.
const MAX_PICTURES: usize = 80;
/// Longest one script may wait and hold keys, all together.
const MAX_SCRIPT: Duration = Duration::from_secs(60);
/// Longest text one step types.
const MAX_TEXT: usize = 200;

pub fn specs() -> Vec<ToolSpec> {
    vec![ToolSpec {
        id: "native_window_capture",
        title: "Picture a program's window",
        summary: "Start a program (an app or a game), wait for its window, take a picture of it and close the program (Windows, macOS, and Linux with an X display). Optionally save the PNG to `output`, and the UI tree of its windows (as runtime_ui_read reads it; Windows and macOS) to `ui_tree` as JSON. With `input`, it then plays a short script on the window (keys tapped, held, pressed and released, text typed, the mouse moved and clicked, waits) and takes a picture at each `picture` step and at the end, saved to `frames_dir`; each picture says how much it differs from the first. Scripted input goes to the focused window, so the program's window is brought to the front first, and input is sent only while it's confirmed to have the focus (X11 and XWayland on Linux, and macOS; elsewhere none is sent, and the result says so). It runs the program, so it needs consent.",
        beginner: "Opens a program for a few seconds and takes a picture of its window.",
        toolset: Toolset::Runtime,
        effects: Effects::LAUNCHES_PROCESS
            .union(Effects::EXECUTES_FOREIGN_CODE)
            .union(Effects::WRITES_FILESYSTEM)
            .union(Effects::MUTATES_SESSION)
            .union(Effects::CHANGES_UI_STATE),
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
    /// A short script to play on the window after the first picture, in order (at most 200 steps,
    /// 60 s of waits and held keys).
    #[serde(default)]
    pub input: Vec<InputStep>,
    /// Save the first picture and each picture the script takes here, as input-00.png, input-01.png…
    /// (an absolute directory that exists).
    #[serde(default)]
    pub frames_dir: Option<PathBuf>,
}

/// One step of an input script: exactly one of `key`, `down`, `up`, `text`, `click`, `move_to`,
/// `wait_ms` or `picture`. Keys are one character or a name: left, right, up, down, space,
/// enter, escape, tab, backspace, delete, shift, control, alt, home, end, pageup, pagedown, f1-f12.
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InputStep {
    /// Tap this key, or hold it for `hold_ms`.
    #[serde(default)]
    pub key: Option<String>,
    /// How long to hold `key` down (at most 10000 ms).
    #[serde(default)]
    pub hold_ms: Option<u64>,
    /// Press this key and keep it down (until an `up` step or the end of the script).
    #[serde(default)]
    pub down: Option<String>,
    /// Release this key.
    #[serde(default)]
    pub up: Option<String>,
    /// Type this text (at most 200 characters).
    #[serde(default)]
    pub text: Option<String>,
    /// Click at this point, in pixels from the window's top left; `[-1, -1]` is the window's centre.
    #[serde(default)]
    pub click: Option<[i32; 2]>,
    /// Which button `click` uses: left (the default), right or middle.
    #[serde(default)]
    pub button: Option<String>,
    /// Move the mouse to this point, in pixels from the window's top left.
    #[serde(default)]
    pub move_to: Option<[i32; 2]>,
    /// Wait this long (at most 10000 ms).
    #[serde(default)]
    pub wait_ms: Option<u64>,
    /// Take a picture of the window now.
    #[serde(default)]
    pub picture: Option<bool>,
}

/// A checked input step.
#[derive(Debug, Clone, PartialEq)]
enum Planned {
    Send(Do),
    Wait(Duration),
    Picture,
}

/// Something to send, with points still relative to the window.
#[derive(Debug, Clone, PartialEq)]
enum Do {
    Press(String),
    Release(String),
    Tap(String),
    Hold(String, Duration),
    Type(String),
    Move([i32; 2]),
    Click([i32; 2], craft_anything_platform::input::Button),
}

/// Check a script before anything starts: each step does one thing, keys are known, and the
/// whole script stays inside its limits.
fn plan(steps: &[InputStep]) -> Result<Vec<Planned>, ToolError> {
    use craft_anything_platform::input::{Button, key_known};
    if steps.len() > MAX_STEPS {
        return Err(ToolError::invalid(format!("input has {} steps; at most {MAX_STEPS}", steps.len())));
    }
    let key = |k: &String| {
        if key_known(k) {
            Ok(k.clone())
        } else {
            Err(ToolError::invalid(format!("\"{k}\" isn't a key input knows (one character, or left, right, up, down, space, enter…)")))
        }
    };
    let ms = |n: u64, what: &str| if n <= 10_000 { Ok(Duration::from_millis(n)) } else { Err(ToolError::invalid(format!("{what} is at most 10000 ms"))) };
    let mut out = Vec::with_capacity(steps.len());
    let (mut timed, mut pictures) = (Duration::ZERO, 0usize);
    for (i, s) in steps.iter().enumerate() {
        let n = i + 1;
        let actions = [
            s.key.is_some(),
            s.down.is_some(),
            s.up.is_some(),
            s.text.is_some(),
            s.click.is_some(),
            s.move_to.is_some(),
            s.wait_ms.is_some(),
            s.picture == Some(true),
        ];
        if actions.iter().filter(|a| **a).count() != 1 {
            return Err(ToolError::invalid(format!("input step {n} must do exactly one thing (key, down, up, text, click, move_to, wait_ms or picture)")));
        }
        if s.hold_ms.is_some() && s.key.is_none() {
            return Err(ToolError::invalid(format!("input step {n}: hold_ms goes with key")));
        }
        if s.button.is_some() && s.click.is_none() {
            return Err(ToolError::invalid(format!("input step {n}: button goes with click")));
        }
        let step = if let Some(k) = &s.key {
            match s.hold_ms {
                Some(h) => {
                    let d = ms(h, "hold_ms")?;
                    timed += d;
                    Planned::Send(Do::Hold(key(k)?, d))
                }
                None => Planned::Send(Do::Tap(key(k)?)),
            }
        } else if let Some(k) = &s.down {
            Planned::Send(Do::Press(key(k)?))
        } else if let Some(k) = &s.up {
            Planned::Send(Do::Release(key(k)?))
        } else if let Some(text) = &s.text {
            if text.chars().count() > MAX_TEXT {
                return Err(ToolError::invalid(format!("input step {n}: text is at most {MAX_TEXT} characters")));
            }
            Planned::Send(Do::Type(text.clone()))
        } else if let Some(at) = s.click {
            let button = match &s.button {
                Some(b) => Button::named(b).ok_or_else(|| ToolError::invalid(format!("input step {n}: button is left, right or middle")))?,
                None => Button::Left,
            };
            Planned::Send(Do::Click(at, button))
        } else if let Some(at) = s.move_to {
            Planned::Send(Do::Move(at))
        } else if let Some(w) = s.wait_ms {
            let d = ms(w, "wait_ms")?;
            timed += d;
            Planned::Wait(d)
        } else {
            pictures += 1;
            Planned::Picture
        };
        out.push(step);
    }
    if timed > MAX_SCRIPT {
        return Err(ToolError::invalid(format!("input waits and holds keys for {} s; at most {} s", timed.as_secs(), MAX_SCRIPT.as_secs())));
    }
    if pictures >= MAX_PICTURES {
        return Err(ToolError::invalid(format!("input takes {pictures} pictures; at most {}", MAX_PICTURES - 1)));
    }
    Ok(out)
}

/// A point relative to the window, on the screen; `[-1, -1]` is the window's centre.
fn on_screen(at: [i32; 2], shot: &craft_anything_platform::window::WindowShot) -> (i32, i32) {
    let half = |len: u32| i32::try_from(len / 2).unwrap_or(0);
    match at {
        [-1, -1] => (shot.x + half(shot.width), shot.y + half(shot.height)),
        [x, y] => (shot.x + x, shot.y + y),
    }
}

/// One picture the script took: when, and the picture.
struct Taken {
    at_ms: u64,
    shot: craft_anything_platform::window::WindowShot,
}

/// Play a checked script on the window `(owner, name)` shows (pictured first as `first`), and take
/// its pictures, the first one included as taken at 0 ms. Keys still held at the end, or when it
/// fails or is cancelled, are released.
fn play(
    ctx: &Ctx<'_>,
    input: &mut craft_anything_platform::input::Input,
    script: &[Planned],
    (owner, name): (u32, Option<&str>),
    first: &craft_anything_platform::window::WindowShot,
    mut still_running: impl FnMut() -> bool,
    mut still_focused: impl FnMut() -> bool,
) -> Result<Vec<Taken>, ToolError> {
    use craft_anything_platform::input::Action;
    use craft_anything_platform::window::capture_window;
    let started = Instant::now();
    let since = || u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let picture = || capture_window(owner, None).or_else(|e| if e.code == ErrorCode::NotFound { capture_window(owner, name) } else { Err(e) });
    let mut taken = vec![Taken { at_ms: 0, shot: first.clone() }];
    let pause = |d: Duration| -> Result<(), ToolError> {
        let until = Instant::now() + d;
        while Instant::now() < until {
            if ctx.cancel.is_cancelled() {
                return Err(ToolError::cancelled());
            }
            std::thread::sleep(until.saturating_duration_since(Instant::now()).min(Duration::from_millis(20)));
        }
        Ok(())
    };
    for (n, step) in script.iter().enumerate() {
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::cancelled());
        }
        if !still_running() {
            return Err(ToolError::new(ErrorCode::ProgramFailed, "The program closed during the input script."));
        }
        // Each input is sent only while the window still has the focus.
        if matches!(step, Planned::Send(_)) && !still_focused() {
            return Err(ToolError::new(
                ErrorCode::ProgramFailed,
                format!("The program's window lost the focus, so the input script stopped before step {} of {}.", n + 1, script.len()),
            )
            .with_remediation("Keep other windows from taking the focus while the script plays."));
        }
        // Points are relative to where the window is now; the latest picture says where.
        let window = taken.last().map_or(first, |t| &t.shot);
        match step {
            Planned::Send(Do::Press(k)) => input.send(&Action::Press(k.clone()))?,
            Planned::Send(Do::Release(k)) => input.send(&Action::Release(k.clone()))?,
            Planned::Send(Do::Tap(k)) => input.send(&Action::Tap(k.clone()))?,
            Planned::Send(Do::Hold(k, d)) => {
                input.send(&Action::Press(k.clone()))?;
                pause(*d)?;
                input.send(&Action::Release(k.clone()))?;
            }
            Planned::Send(Do::Type(text)) => input.send(&Action::Type(text.clone()))?,
            Planned::Send(Do::Move(at)) => {
                let (x, y) = on_screen(*at, window);
                input.send(&Action::Move { x, y })?;
            }
            Planned::Send(Do::Click(at, button)) => {
                let (x, y) = on_screen(*at, window);
                input.send(&Action::Click { x, y, button: *button })?;
            }
            Planned::Wait(d) => pause(*d)?,
            Planned::Picture => taken.push(Taken { at_ms: since(), shot: picture()? }),
        }
    }
    input.release_all();
    if !matches!(script.last(), Some(Planned::Picture)) {
        taken.push(Taken { at_ms: since(), shot: picture()? });
    }
    Ok(taken)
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
    if p.frames_dir.as_ref().is_some_and(|d| !d.is_absolute() || !d.is_dir()) {
        return Err(ToolError::invalid("frames_dir must be an existing absolute directory"));
    }
    let script = plan(&p.input)?;
    // Refused before the program starts where no picture can be taken.
    if !craft_anything_platform::window::SUPPORTED {
        return Err(craft_anything_platform::window::unsupported());
    }
    craft_anything_platform::window::check_can_see_windows()?;
    // And where the script can't be sent.
    let mut input = if script.is_empty() { None } else { Some(craft_anything_platform::input::Input::open()?) };
    let scripted: Duration = script
        .iter()
        .map(|s| match s {
            Planned::Wait(d) | Planned::Send(Do::Hold(_, d)) => *d,
            _ => Duration::from_millis(200),
        })
        .sum();
    let wait = Duration::from_secs(p.wait_secs.unwrap_or(8).clamp(1, 120));
    let dir = p.working_directory.unwrap_or_else(|| p.program.parent().map(PathBuf::from).unwrap_or_default());
    let cancel = ctx.cancel.clone();
    ctx.report(None, format!("Starting {} for {} s…", p.program.display(), wait.as_secs()));
    let mut running = Process::new(&p.program)
        .args(&p.args)
        .cwd(&dir)
        .timeout(wait + scripted + Duration::from_secs(60))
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
    let after = started.elapsed().as_secs();
    // Read while it still runs; a tree that can't be read is only left out.
    let tree = shot.as_ref().ok().and_then(|(pid, _)| p.ui_tree.as_ref().map(|_| super::apple_runtime::ui_tree(ctx, *pid, UI_TREE_NODES)));
    // The script plays while it still runs, on the window that was pictured.
    let taken = match (&shot, input.as_mut()) {
        (Ok((owner, first)), Some(input)) => {
            use craft_anything_platform::window::{focus, has_focus};
            // Input goes to the focused window, so it's sent only while this one is confirmed to
            // have the focus; where that can't be told, none is sent.
            let asked = focus(*owner, name.as_deref());
            let focused = || has_focus(*owner, name.as_deref()) == Some(true);
            Some(if asked && focused() {
                play(ctx, input, &script, (*owner, name.as_deref()), first, || !running.is_finished(), focused).map(|t| (true, t))
            } else {
                Err(ToolError::new(ErrorCode::FeatureMissing, "The program's window couldn't be confirmed to have the focus, so no input was sent.")
                    .with_remediation("Scripted input needs a window whose focus can be checked: X11 or XWayland on Linux, or macOS. Keep other windows from taking the focus while it plays."))
            })
        }
        _ => None,
    };
    drop(input);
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
    let taken = taken.transpose()?;
    let png = encode_png(&Image { width: shot.width, height: shot.height, rgba: shot.rgba.clone() })?;
    if let Some(out) = &p.output {
        if !out.is_absolute() {
            return Err(ToolError::invalid("output must be an absolute path"));
        }
        crate::project::write_atomic(out, &png)?;
    }
    let mut result = json!({"title": shot.title, "app": shot.app, "width": shot.width, "height": shot.height, "after_secs": after});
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
        if let Some((focused, taken)) = &taken {
            o.insert("input".into(), frames(&shot, taken, *focused, p.input.len(), p.frames_dir.as_deref())?);
        }
    }
    let mut b =
        EvidenceBuilder::new("native_window_capture", Subject { kind: "program".into(), sha256: None, name: name.clone() }, super::artifact_tools::env(ctx))
            .params(json!({"program": p.program.display().to_string(), "args": p.args, "working_directory": dir, "wait_secs": wait.as_secs()}))
            .result(result)
            .summary(match &taken {
                Some((_, t)) => format!(
                    "Pictured \"{}\" ({}×{}) after {} s, then played {} input step(s) and took {} more picture(s).",
                    shot.title,
                    shot.width,
                    shot.height,
                    after,
                    p.input.len(),
                    t.len().saturating_sub(1)
                ),
                None => format!("Pictured \"{}\" ({}×{}) after {} s.", shot.title, shot.width, shot.height, after),
            })
            .confidence(Confidence::Observed)
            .coverage(Coverage::complete(1));
    if let Some(out) = &p.output {
        b = b.location(Location::new("path", out.to_string_lossy()));
    }
    let ev = b.build().map_err(|e| ToolError::new(ErrorCode::Internal, e.message))?;
    Ok(ToolOutput::evidence(ev))
}

/// The script's pictures as evidence: when each was taken and how much it differs from the first
/// (in percent of its pixels; null when the window changed size), saved to `dir` when given.
fn frames(
    first: &craft_anything_platform::window::WindowShot,
    taken: &[Taken],
    focused: bool,
    steps: usize,
    dir: Option<&std::path::Path>,
) -> Result<Value, ToolError> {
    let base = Image { width: first.width, height: first.height, rgba: first.rgba.clone() };
    let mut list = Vec::with_capacity(taken.len());
    for (i, t) in taken.iter().enumerate() {
        let img = Image { width: t.shot.width, height: t.shot.height, rgba: t.shot.rgba.clone() };
        let changed = crate::motion::change(&base, &img).map(|c| (c.fraction * 10_000.0).round() / 100.0);
        let mut f = json!({"at_ms": t.at_ms, "width": img.width, "height": img.height, "changed_pct": changed});
        if let Some(dir) = dir {
            let path = dir.join(format!("input-{i:02}.png"));
            crate::project::write_atomic(&path, &encode_png(&img)?)?;
            f["path"] = json!(path.display().to_string());
        }
        list.push(f);
    }
    Ok(json!({"steps": steps, "focused": focused, "frames": list}))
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

    /// A script is checked whole before anything starts: one action a step, known keys, its limits.
    #[test]
    fn an_input_script_is_checked_before_the_program_starts() {
        let steps = |v: Value| serde_json::from_value::<Vec<InputStep>>(v).unwrap();
        let ok = plan(&steps(
            json!([{"key": "right", "hold_ms": 500}, {"picture": true}, {"click": [-1, -1], "button": "right"}, {"text": "hi"}, {"wait_ms": 100}]),
        ))
        .unwrap();
        assert_eq!(ok.len(), 5);
        assert!(matches!(ok[0], Planned::Send(Do::Hold(_, d)) if d == Duration::from_millis(500)));
        for (bad, says) in [
            (json!([{"key": "a", "text": "b"}]), "exactly one thing"),
            (json!([{}]), "exactly one thing"),
            (json!([{"key": "jump"}]), "isn't a key"),
            (json!([{"wait_ms": 10_001}]), "10000"),
            (json!([{"down": "a", "hold_ms": 5}]), "hold_ms goes with key"),
            (json!([{"click": [1, 2], "button": "back"}]), "left, right or middle"),
            (json!((0..7).map(|_| json!({"wait_ms": 10_000})).collect::<Vec<_>>()), "at most 60 s"),
        ] {
            let e = plan(&steps(bad.clone())).unwrap_err();
            assert!(e.message.contains(says), "{bad}: {}", e.message);
        }
        // Refused through the tool too, before the program would start.
        let e = Engine::new(crate::testing::session());
        let exe = std::env::current_exe().unwrap();
        let err = e
            .call("native_window_capture", json!({"program": exe, "input": [{"key": "jump"}]}), CallOptions::new(Caller::Mcp).with_consent(Consent::Granted))
            .unwrap_err();
        assert!(err.message.contains("isn't a key"), "{}", err.message);
    }

    /// Points are the window's own: from its top left, and [-1, -1] is its centre.
    #[test]
    fn script_points_are_relative_to_the_window() {
        let shot =
            craft_anything_platform::window::WindowShot { title: String::new(), app: String::new(), x: 100, y: 50, width: 640, height: 480, rgba: Vec::new() };
        assert_eq!(on_screen([10, 20], &shot), (110, 70));
        assert_eq!(on_screen([-1, -1], &shot), (420, 290));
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
