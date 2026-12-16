//! Desktop apps: the fallback kind. Checked by building; in Deep mode the builder must
//! decompile a program target first and keep the mechanics sheet, which is checked too.

use super::*;

pub struct AppKind;

/// What a console program's brief asks for, instead of a picture.
pub const RUNS_BRIEF: &str = "The original is a console program, so it's compared by its runs: capture/runs/ holds, for each input it was run with, what it printed and how it exited. Make the rebuild a console program that prints the same text for each input (its own name may differ) and exits the same way. Craft Anything runs yours with the same inputs after each build and checks each one; rebuild_check shows you the result while you work.";

/// What a console program with no original's runs is told, instead of a picture.
pub const CONSOLE_BRIEF: &str = "This is a console program: it opens no window, so give it none and no option to save a picture of one. Craft Anything checks it by building it after each round; run it yourself with real input to test it.";

impl AppKind {
    pub const ID: &'static str = "app";
}

/// Words in a request that ask for a program with no window (#2920).
const CONSOLE_WORDS: &[&str] =
    &[" console program ", " console app ", " console application ", " command line ", " cli ", " terminal program ", " terminal app "];

impl TargetKind for AppKind {
    fn id(&self) -> &'static str {
        Self::ID
    }

    fn words(&self) -> KindWords {
        KindWords {
            button: "Open the app",
            icon: "app-window",
            ready: "Your app is ready",
            change_hint: "Ask for a change, e.g. \"bigger buttons\" or \"add a dark mode\"",
        }
    }

    fn detect(&self, _cx: &DetectCx) -> Option<u32> {
        // Whatever isn't recognised as something else is an app.
        Some(1)
    }

    /// A console program is rebuilt as one; anything else as a windowed app. The request may say
    /// so; otherwise telling them apart reads the program, so only in Deep mode.
    fn default_stack(&self, cx: &DetectCx) -> &'static str {
        let console = CONSOLE_WORDS.iter().any(|w| cx.words.contains(w))
            || matches!(cx.target, TargetRef::Local { path } if cx.deep && runs::is_console(&locate(path, false).0));
        if console { "Rust (console)" } else { "Rust + egui (eframe)" }
    }

    fn goal(&self) -> &'static str {
        "a desktop app with the same core features"
    }

    /// Describe the checks for a new app: screenshots or recorded console runs, plus Deep-mode
    /// requirements when studying a program. Existing projects keep their own build/test contract.
    fn brief_sections(&self, cx: &BriefCx) -> Vec<String> {
        let mut s = Vec::new();
        if cx.ws.manifest.own_project() {
            return s;
        }
        if cx.deep && matches!(cx.ws.manifest.target, TargetRef::Local { .. }) {
            s.push(decompile_note(false, cx.ghidra, cx.inspection).trim_start().to_string());
            s.push(mechanics::MECHANICS_CONTRACT.to_string());
        }
        // A console program is compared by its runs, not pictured; one with no runs to compare
        // is checked by its build.
        if !runs::captured(cx.ws).is_empty() {
            s.push(RUNS_BRIEF.to_string());
        } else if screenshot::pictured(cx.ws) {
            s.push(screenshot::contract(cx.sees_pictures));
        } else {
            s.push(CONSOLE_BRIEF.to_string());
        }
        s
    }

    fn pictured(&self, ws: &Workspace) -> bool {
        screenshot::pictured(ws)
    }

    fn checks(&self, _ws: &Workspace) -> Vec<Box<dyn Check>> {
        // The sheet is asked for only when Deep mode decompiles a program target.
        vec![Box::new(BuildCheck), Box::new(RunsCheck), Box::new(WindowedApp), Box::new(DeepOnly(MechanicsCheck))]
    }
}

/// The picture check, for an app that opens a window: one on a console stack opens none.
struct WindowedApp;

impl Check for WindowedApp {
    fn id(&self) -> &'static str {
        ScreenshotCheck.id()
    }
    fn applies(&self, cx: &CheckCx) -> bool {
        screenshot::pictured(cx.ws) && ScreenshotCheck.applies(cx)
    }
    fn can_refine(&self, result: &CheckResult) -> bool {
        ScreenshotCheck.can_refine(result)
    }
    fn run(&self, cx: &mut CheckCx) -> Result<CheckResult, ToolError> {
        ScreenshotCheck.run(cx)
    }
}
