//! What a check can see of a game in play (ROADMAP R2.5). A self-test report is the build's own
//! word; [`BehaviourCheck`] starts the build normally, plays it with scripted input
//! (`native_window_capture`'s `input`) and reads the pictures itself: the game must answer keys
//! and a click more than it changes on its own, and each value in `app/mechanics.json` with a
//! `probe` is measured from the pictures (speed, jump height, fire rate) and compared with it.

use super::screenshot::{NO_PROGRAM, capture_request};
use super::*;
use craft_anything_engine::mechanics::{self, Measure, Mechanic, MechanicValue, Probe};
use craft_anything_engine::motion::{self, Axis, Frame};
use craft_anything_engine::tools::web_common::decode_png;
use craft_anything_engine::workspace::Claim;

/// What every game brief asks for, so its numbers can be measured in play.
pub const PROBE_CONTRACT: &str = "For each number in app/mechanics.json that shows on screen (movement speed, jump height, fire rate), add a \"probe\" saying how to see it: {\"name\": \"walk speed\", \"value\": 4.5, \"unit\": \"m/s\", \"probe\": {\"measure\": \"speed_across\", \"key\": \"right\", \"hold_ms\": 1500, \"before\": [\"enter\"], \"pixels_per_unit\": 32}}. measure is speed_across, speed_down, rise (a jump's height) or rate (flashes a second while the key is held, such as shots); key is held while the window is pictured every 100 ms; before are keys tapped first to get into play; pixels_per_unit is how many pixels one unit covers at the window's starting size. Craft Anything plays the build that way after each build (at most six probes a round), and a measured value more than 25% off the sheet doesn't pass. Keep the view still while the player moves when you can: a camera that scrolls with the player can't be measured.";

/// At most this many probes are played in one round; each starts the build once.
const MAX_PROBES: usize = 6;
/// How long the build gets to start and draw before the script plays.
const SETTLE_SECS: u64 = 6;
/// The time between pictures while a key is held.
const EVERY_MS: u64 = 100;
/// How long a probe's key is held by default, and at most.
const HOLD_MS: (u64, u64) = (1500, 5000);
/// How much more than idle the picture must change for input to count as answered.
const ANSWERED: f64 = 2.0;
/// Below this share of its pixels, a change is nothing at all.
const NOTHING: f64 = 0.002;

pub struct BehaviourCheck;

impl BehaviourCheck {
    pub const ID: &'static str = "game-behaviour";
}

impl Check for BehaviourCheck {
    fn id(&self) -> &'static str {
        Self::ID
    }

    /// A console program draws no window to play.
    fn applies(&self, cx: &CheckCx) -> bool {
        super::runs::captured(cx.ws).is_empty()
    }

    fn run(&self, cx: &mut CheckCx) -> Result<CheckResult, ToolError> {
        let round = cx.round;
        let app = cx.ws.app_dir();
        let godot = cx.godot();
        let Some((program, args)) = craft_anything_engine::outputs::launch_now(&app, godot.as_deref()) else {
            return Ok(CheckResult::new(self.id(), round, false, NO_PROGRAM));
        };
        let program = craft_anything_engine::outputs::absolute_program(&program);
        // Where play can't be watched (no X display, no permission), say so; the build isn't held up.
        if let Err(why) = craft_anything_platform::window::check_can_see_windows().and_then(|()| craft_anything_platform::input::Input::open().map(drop)) {
            return Ok(CheckResult {
                unknowns: vec![format!("The game wasn't played with scripted input here: {}", why.message)],
                ..CheckResult::new(self.id(), round, true, format!("The game wasn't played with scripted input: {}", why.message))
            });
        }
        let dir = cx.ws.checks_dir().join(format!("round-{round}")).join("behaviour");
        let play = |name: &str, script: Value| -> Result<(Vec<Frame>, bool), String> {
            let frames_dir = dir.join(name);
            std::fs::create_dir_all(&frames_dir).map_err(|e| e.to_string())?;
            let request = capture_request(&app, &program, &args, &frames_dir, false, craft_anything_platform::which::which)
                .ok_or_else(|| "its project paths or interpreter couldn't be resolved".to_string())?;
            let mut params = request.params;
            params["wait_secs"] = json!(SETTLE_SECS);
            params["input"] = script;
            params["frames_dir"] = json!(craft_anything_engine::workspace::absolute(&frames_dir));
            let out = cx.call("native_window_capture", params).map_err(|e| e.message)?;
            frames(&out.to_json())
        };
        let mut claims = Vec::new();
        let mut notes = Vec::new();
        let mut unknowns = Vec::new();
        // Only pictures of a focused window that show too little change fail the claim: a capture
        // that failed, or input that may not have reached the window, says nothing about the build.
        let answered = match play("answers", answers_script()) {
            Ok((_, false)) => {
                unknowns.push("The game's window wasn't confirmed to have the focus, so the input may not have reached it.".into());
                None
            }
            Ok((frames, true)) => Some(answers(&frames)),
            Err(why) => {
                unknowns.push(format!("The game couldn't be pictured in play, so whether it answers input isn't known: {why}"));
                None
            }
        };
        if let Some(a) = &answered {
            claims.push(match a {
                Ok(detail) => Claim::new("In play, the picture changes more after keys and a click than on its own", true, detail.clone()),
                Err(why) => Claim::new("In play, the picture changes more after keys and a click than on its own", false, why.clone()),
            });
        }
        let sheet = mechanics::read(&cx.ws.mechanics_path()).ok();
        let mut probed: Vec<(&Mechanic, f64, &Probe)> = sheet
            .iter()
            .flat_map(|s| &s.values)
            .filter_map(|m| match (&m.value, &m.probe) {
                (MechanicValue::Number(v), Some(p)) => Some((m, *v, p)),
                _ => None,
            })
            .collect();
        for (m, _, _) in probed.iter().skip(MAX_PROBES) {
            unknowns.push(format!("{} wasn't measured in play: at most {MAX_PROBES} probes are played a round.", m.name));
        }
        probed.truncate(MAX_PROBES);
        let mut measured_ok = true;
        for (i, (m, value, probe)) in probed.iter().enumerate() {
            let title = format!("In play, {} is {} as app/mechanics.json says", m.name, with_unit(*value, &m.unit));
            let measured = probe_script(probe).and_then(|script| play(&format!("probe-{}", i + 1), script)).and_then(|(f, focused)| {
                if focused { measure(&f, probe) } else { Err("the window didn't take the focus, so the key may not have reached it".into()) }
            });
            match measured {
                Ok((got, pictures)) => {
                    let ok = within(got, *value, probe.tolerance.unwrap_or(0.25));
                    measured_ok &= ok;
                    claims.push(Claim::new(title, ok, format!("measured {} from {pictures} pictures", with_unit(got, &m.unit))));
                }
                Err(why) => {
                    unknowns.push(format!("{} couldn't be measured in play: {why}", m.name));
                    claims.push(Claim::new(title, false, format!("couldn't be measured: {why}")));
                }
            }
        }
        let passed = answered.as_ref().is_none_or(Result::is_ok) && measured_ok;
        match &answered {
            Some(Ok(detail)) => notes.push(format!(
                "Played with scripted input to its focused window, the picture changed more after keys and a click than on its own ({detail}). That shows something answered; which key or the click did isn't measured."
            )),
            Some(Err(why)) => notes.push(format!("Played with scripted input to its focused window, the picture barely changed: {why}. Make the player respond to the arrow keys, space, enter and the mouse.")),
            None => notes.push("Whether the picture changes after keys and a click couldn't be seen (see unknowns).".into()),
        }
        let off: Vec<String> = claims
            .iter()
            .skip(usize::from(answered.is_some()))
            .filter(|c| !c.passed && !c.detail.starts_with("couldn't"))
            .map(|c| format!("{} ({})", c.title, c.detail))
            .collect();
        if !off.is_empty() {
            notes.push(format!("Measured in play, these values don't match app/mechanics.json: {}.", off.join("; ")));
        }
        if probed.is_empty() {
            notes.push(format!("No value in app/mechanics.json has a probe, so none was measured in play. {PROBE_CONTRACT}"));
            unknowns.push("No mechanics value was measured in play.".into());
        }
        let unmeasured = claims.iter().filter(|c| c.detail.starts_with("couldn't")).count();
        if unmeasured > 0 {
            notes.push(format!("{unmeasured} of {} probes couldn't be measured.", probed.len()));
        }
        let artifacts = dir.strip_prefix(&cx.ws.root).ok().map(Path::to_path_buf).filter(|_| dir.is_dir()).into_iter().collect();
        Ok(CheckResult { artifacts, claims, unknowns, ..CheckResult::new(self.id(), round, passed, notes.join(" ")) })
    }
}

/// "4.5 m/s", or "4.5" without a unit.
fn with_unit(v: f64, unit: &str) -> String {
    let n = format!("{:.2}", v).trim_end_matches('0').trim_end_matches('.').to_string();
    if unit.trim().is_empty() { n } else { format!("{n} {}", unit.trim()) }
}

/// Whether `got` is within `tolerance` (a share) of `want`; a zero value must measure zero.
fn within(got: f64, want: f64, tolerance: f64) -> bool {
    (got - want).abs() <= tolerance.clamp(0.0, 1.0) * want.abs().max(f64::EPSILON)
}

/// A click to give the window the focus (on Windows nothing else does), two still pictures at
/// least as far apart as the input then takes (how much it changes by itself), then keys and a
/// click and a picture after them.
fn answers_script() -> Value {
    json!([
        {"click": [-1, -1]}, {"wait_ms": 300}, {"picture": true},
        {"wait_ms": 1500}, {"picture": true},
        {"key": "enter"}, {"key": "right", "hold_ms": 400}, {"key": "left", "hold_ms": 400}, {"key": "up"}, {"key": "space"},
        {"click": [-1, -1]}, {"wait_ms": 300}, {"picture": true}
    ])
}

/// Whether the picture changed more after input than by itself: frames are the picture before
/// the script, the one after the first click, the idle one and the one after input.
fn answers(frames: &[Frame]) -> Result<String, String> {
    let [_, first, idle, .., after] = frames else { return Err("the pictures weren't taken".into()) };
    let (Some(on_its_own), Some(input)) = (motion::change(&first.image, &idle.image), motion::change(&idle.image, &after.image)) else {
        return Err("the window changed size during play".into());
    };
    let pct = |f: f64| format!("{:.1}%", f * 100.0);
    if input.fraction > NOTHING && input.fraction > on_its_own.fraction * ANSWERED {
        Ok(format!("{} of the picture changed after the input, {} on its own", pct(input.fraction), pct(on_its_own.fraction)))
    } else {
        Err(format!("only {} of the picture changed after the input, against {} on its own", pct(input.fraction), pct(on_its_own.fraction)))
    }
}

/// The script for one probe: taps to get into play, a still picture, then the key held while
/// pictures are taken every 100 ms, and for a jump the fall after it.
fn probe_script(p: &Probe) -> Result<Value, String> {
    let hold = p.hold_ms.unwrap_or(HOLD_MS.0).clamp(EVERY_MS * 3, HOLD_MS.1);
    if !craft_anything_platform::input::key_known(&p.key) || p.before.iter().any(|k| !craft_anything_platform::input::key_known(k)) {
        return Err(format!("the probe names a key scripted input doesn't know ({})", p.key));
    }
    // A click first gives the window the focus (on Windows nothing else does).
    let mut steps = vec![json!({"click": [-1, -1]}), json!({"wait_ms": 300})];
    steps.extend(p.before.iter().take(10).flat_map(|k| [json!({"key": k}), json!({"wait_ms": 300})]));
    steps.push(json!({"picture": true}));
    steps.push(json!({"down": p.key}));
    for _ in 0..hold / EVERY_MS {
        steps.push(json!({"wait_ms": EVERY_MS}));
        steps.push(json!({"picture": true}));
    }
    steps.push(json!({"up": p.key}));
    if p.measure == Measure::Rise {
        for _ in 0..8 {
            steps.push(json!({"wait_ms": EVERY_MS}));
            steps.push(json!({"picture": true}));
        }
    }
    Ok(Value::Array(steps))
}

/// The value a probe reads from its pictures, in the sheet's units, and how many pictures it read.
/// The first picture is the program before the script; the probe's own start after the taps is
/// the second, and a picture the tool adds after the script isn't read.
fn measure(frames: &[Frame], p: &Probe) -> Result<(f64, usize), String> {
    let count = 1 + (p.hold_ms.unwrap_or(HOLD_MS.0).clamp(EVERY_MS * 3, HOLD_MS.1) / EVERY_MS) as usize + if p.measure == Measure::Rise { 8 } else { 0 };
    let played = frames.get(1..).unwrap_or_default();
    let played = &played[..count.min(played.len())];
    let per_unit = p.pixels_per_unit.filter(|n| n.is_finite() && *n > 0.0).unwrap_or(1.0);
    let read = match p.measure {
        Measure::SpeedAcross => motion::speed(played, Axis::Across).map(|v| v / per_unit),
        Measure::SpeedDown => motion::speed(played, Axis::Down).map(|v| v / per_unit),
        Measure::Rise => motion::rise(played).map(|v| v / per_unit),
        Measure::Rate => motion::rate(played),
    };
    read.map(|v| (v, played.len())).ok_or_else(|| "nothing moved on its own over a still view in the pictures".into())
}

/// The pictures a capture saved, with when each was taken (`result.input.frames`), and whether
/// the window took the focus (`result.input.focused`).
fn frames(evidence: &Value) -> Result<(Vec<Frame>, bool), String> {
    let focused = evidence.pointer("/result/input/focused").and_then(Value::as_bool).unwrap_or(true);
    let listed = evidence.pointer("/result/input/frames").and_then(Value::as_array).ok_or("the window was pictured but the script took no pictures")?;
    listed
        .iter()
        .map(|f| {
            let path = f.get("path").and_then(Value::as_str).ok_or("a picture wasn't saved")?;
            let image = std::fs::read(path).ok().and_then(|b| decode_png(&b).ok()).ok_or("a saved picture can't be read")?;
            Ok(Frame { at_ms: f.get("at_ms").and_then(Value::as_u64).unwrap_or(0), image })
        })
        .collect::<Result<Vec<_>, &str>>()
        .map(|f| (f, focused))
        .map_err(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_anything_engine::tools::web_common::Image;

    fn frame(at_ms: u64, light_at: Option<(u32, u32)>) -> Frame {
        let (w, h) = (120u32, 90u32);
        let mut rgba = vec![10u8; (w * h * 4) as usize];
        if let Some((x, y)) = light_at {
            for row in y..(y + 6).min(h) {
                for col in x..(x + 6).min(w) {
                    let i = ((row * w + col) * 4) as usize;
                    rgba[i..i + 3].copy_from_slice(&[240, 240, 240]);
                }
            }
        }
        Frame { at_ms, image: Image { width: w, height: h, rgba } }
    }

    #[test]
    fn input_counts_only_when_it_changes_more_than_idle() {
        let still = [frame(0, None), frame(300, Some((10, 10))), frame(1800, Some((10, 10))), frame(3000, Some((60, 40)))];
        assert!(answers(&still).is_ok(), "a still game that moves on input answers");
        let busy = [frame(0, None), frame(300, Some((10, 10))), frame(1800, Some((60, 40))), frame(3000, Some((10, 10)))];
        assert!(answers(&busy).unwrap_err().contains("on its own"), "a game that changes as much by itself proves nothing");
        let dead = [frame(0, None), frame(300, None), frame(1800, None), frame(3000, None)];
        assert!(answers(&dead).is_err(), "nothing changed");
    }

    #[test]
    fn a_probe_reads_its_value_in_the_sheets_units() {
        let p: Probe = serde_json::from_value(json!({"measure": "speed_across", "key": "right", "hold_ms": 1000, "pixels_per_unit": 2})).unwrap();
        // The program before the script, then the probe's still picture and ten pictures 100 ms
        // apart, moving 5 px each: 50 px/s, 25 units/s.
        let mut frames = vec![frame(0, Some((100, 80)))];
        frames.extend((0..11).map(|i| frame(1000 + i * 100, Some((5 + 5 * i as u32, 40)))));
        let (got, pictures) = measure(&frames, &p).unwrap();
        assert!(within(got, 25.0, 0.1), "{got}");
        assert_eq!(pictures, 11, "the picture before the script isn't read");
        // The tool adds a picture after the script when its last step isn't one; it isn't read.
        frames.push(frame(2200, Some((100, 80))));
        let (again, pictures) = measure(&frames, &p).unwrap();
        assert!(within(again, got, 0.01) && pictures == 11, "the picture after the key is let go isn't read: {again}");
        assert!(!within(got, 40.0, 0.25), "a sheet value far off doesn't match");
        let script = probe_script(&p).unwrap();
        let pictures_taken = script.as_array().unwrap().iter().filter(|s| s.get("picture").is_some()).count();
        assert_eq!(pictures_taken, 11, "one still picture and one each 100 ms while held");
        assert!(script.as_array().unwrap().first().is_some_and(|s| s.get("click").is_some()), "a click first gives the window the focus");
        let bad: Probe = serde_json::from_value(json!({"measure": "rate", "key": "fire"})).unwrap();
        assert!(probe_script(&bad).is_err());
    }

    #[test]
    fn values_read_with_their_unit() {
        assert_eq!(with_unit(4.5, "m/s"), "4.5 m/s");
        assert_eq!(with_unit(3.0, ""), "3");
        assert!(within(0.0, 0.0, 0.25) && !within(0.5, 0.0, 0.25));
    }
}
