//! `rebuild`: the whole study → build → check workflow, headless. Questions and approvals are
//! answered on the terminal, or automatically with `--unattended` (first choice; approvals are
//! refused, so nothing outside the project happens without a person).

use crate::{Cli, INTERRUPTED, make_engine};
use clap::Args;
use craft_anything_ai::rebuild::{self, RebuildRun, RunEvent, RunOptions};
use craft_anything_ai::{AgentEvent, AiHub, BackendKind};
use craft_anything_engine::inbox::{Answer, Request, RequestKind};
use craft_anything_engine::workspace::Workspace;
use craft_anything_evidence::ToolError;
use std::io::{BufRead as _, Write as _};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::Duration;

#[derive(Debug, Args)]
pub struct RebuildArgs {
    /// A web address, `adb:<serial>/<package>` for an app on a phone or TV, an absolute path to
    /// an app, game or file, or `-` for none. A folder that already holds a project keeps its
    /// saved target.
    pub target: String,
    /// What to make, in your words; a folder that already holds a project gets it as a follow-up.
    pub request: String,
    /// Where the new project folder goes (default: the projects folder from settings).
    #[arg(long, conflicts_with = "project_folder")]
    pub projects_dir: Option<PathBuf>,
    /// Start the new project in this folder itself (it's added to the project list). If it
    /// already has files, --existing says what they are; if it already holds a project, its saved
    /// target, settings and stack are kept and the request becomes a follow-up.
    #[arg(long, conflicts_with = "continue_in")]
    pub project_folder: Option<PathBuf>,
    /// With --project-folder that has files and isn't a project yet: `edit` (they're the app,
    /// edited in place) or `start-from` (material to start from; the app is built in app/ beside
    /// them).
    #[arg(long, requires = "project_folder", value_parser = ["edit", "start-from"])]
    pub existing: Option<String>,
    /// Continue an existing project folder; the request becomes a follow-up message.
    #[arg(long)]
    pub continue_in: Option<PathBuf>,
    /// With --continue-in: carry on where the project's last run stopped (paused, or the app or
    /// the computer stopped); the request is ignored.
    #[arg(long, requires = "continue_in")]
    pub resume: bool,
    /// The coding agent to use (an enabled backend name from `ai list`, or an installed agent
    /// such as `Claude Code`).
    #[arg(long)]
    pub backend: Option<String>,
    /// Refinement rounds after the first build.
    #[arg(long, default_value_t = 2)]
    pub rounds: u32,
    /// Answer questions with the first choice and refuse approvals, without asking.
    #[arg(long)]
    pub unattended: bool,
    /// What to build with: an engine (unity, unreal, godot, rust) or a stack's full name.
    /// New projects only; otherwise it's chosen from the request and target.
    #[arg(long)]
    pub build_with: Option<String>,
    /// Let the builder generate pictures and 3D models for a new game (needs a fal.ai key; paid
    /// within the project's asset budget). Change it later with `project-assets-allow`.
    #[arg(long)]
    pub generate_assets: bool,
}

pub fn rebuild(cli: &Cli, a: &RebuildArgs) -> u8 {
    match run(cli, a) {
        Ok(true) => 0,
        Ok(false) => 1,
        Err(e) => {
            eprintln!("rebuild: {}", e.message);
            if let Some(r) = e.remediation {
                eprintln!("  {r}");
            }
            1
        }
    }
}

/// Add the agent app this run asks for, or the first one found when no enabled AI can build.
fn ensure_agent(hub: &AiHub, requested: Option<&str>) -> Result<(), ToolError> {
    let configured = hub.backends();
    // An enabled backend can build, so a run that names none needs no agent app.
    if requested.is_none() && configured.iter().any(|b| b.enabled) {
        return Ok(());
    }
    // A name that is configured is left alone (including a backend that is off): don't add a
    // second one under the same name; the run itself refuses a backend that is off.
    if requested.is_some_and(|name| configured.iter().any(|b| b.name == name)) {
        return Ok(());
    }
    // An explicit name may be an installed agent that isn't added yet: add only that one. With no
    // name, add the first agent found.
    let report = hub.detect_report();
    if let Some(d) = report.found.into_iter().find(|d| d.suggestion.kind == BackendKind::AgentCli && requested.is_none_or(|name| d.suggestion.name == name)) {
        eprintln!("Using {} ({}).", d.suggestion.name, d.reason);
        hub.add_backend(d.suggestion, None)?;
    } else {
        // The agent may be there: say that a search for it gave no answer.
        for left_out in report.left_out.iter().filter(|l| l.part.finds_agents()) {
            eprintln!("note: {}", left_out.message());
        }
    }
    Ok(())
}

/// The `rebuild` command: open or make the project, start the run, and print its events until it ends.
fn run(cli: &Cli, a: &RebuildArgs) -> Result<bool, ToolError> {
    let engine = make_engine(None, cli.deep_for_run())?;
    let hub = AiHub::new(engine.clone());
    // Before the build starts, while no session lock is held (#1225).
    if let Err(e) = hub.ensure_session_id() {
        log::warn!("couldn't save the OpenCode Go session id: {e}");
    }
    if a.build_with.is_some() && a.continue_in.is_some() {
        return Err(ToolError::invalid("--build-with is for new projects; a project keeps the stack it was built with.")
            .with_remediation("Leave out --build-with, or start a new project."));
    }
    if a.generate_assets && a.continue_in.is_some() {
        return Err(ToolError::invalid("--generate-assets is for new projects.").with_remediation("Use project-assets-allow for an existing project."));
    }
    ensure_agent(&hub, a.backend.as_deref())?;
    // Refuse an unknown or switched-off name before opening or making a project: a command that
    // can't build must not leave a new folder behind.
    if let Some(name) = a.backend.as_deref() {
        rebuild::builder_backend(&hub.config(), Some(name))?;
    }
    let (ws, message) = match &a.continue_in {
        Some(dir) => (Workspace::open(&std::path::absolute(dir).map_err(|e| ToolError::io(dir.display(), e))?)?, (!a.resume).then(|| a.request.clone())),
        None => {
            use craft_anything_ai::rebuild::project::Place;
            use craft_anything_engine::workspace::ExistingFiles;
            let settings = engine.session().settings.clone();
            let existing = a.existing.as_deref().map(|e| if e == "edit" { ExistingFiles::Edit } else { ExistingFiles::StartFrom });
            let folder = a.project_folder.as_deref().map(std::path::absolute).transpose().map_err(|e| ToolError::io("--project-folder", e))?;
            let attached = folder.as_ref().is_some_and(|f| rebuild::project::has_project(f));
            if attached {
                if a.existing.is_some() {
                    return Err(ToolError::invalid("This folder already holds a project; use --continue-in to continue it."));
                }
                if a.build_with.is_some() {
                    return Err(ToolError::invalid("--build-with is for new projects; a project keeps the stack it was built with.")
                        .with_remediation("Leave out --build-with, or start a new project."));
                }
                if a.generate_assets {
                    return Err(
                        ToolError::invalid("--generate-assets is for new projects.").with_remediation("Use project-assets-allow for an existing project.")
                    );
                }
            }
            let place = match (&folder, &a.projects_dir) {
                (Some(f), _) => Place::At(f, existing),
                (None, Some(d)) => Place::In(d),
                (None, None) => Place::Projects,
            };
            // Generated assets are paid from the person's keys: only the person turns them on, not
            // a coding agent the app started (it runs this CLI with `AGENT_ENV` set).
            let agent = std::env::var_os(craft_anything_engine::AGENT_ENV).is_some();
            if agent && a.generate_assets {
                eprintln!(
                    "craft-anything-cli: --generate-assets is ignored: a coding agent started by Craft Anything is running this command, and only the person can turn on generated assets. The project starts with them off."
                );
            }
            let generate_assets = a.generate_assets && !agent;
            let ws = rebuild::project::new_project(&settings, &a.target, &a.request, place, a.build_with.as_deref(), generate_assets, a.backend.as_deref())?;
            if folder.is_some() {
                engine.session().remember_project(&ws.root)?;
            }
            (ws, rebuild::project::attached_request(attached, &a.request))
        }
    };
    println!("Project: {}", ws.root.display());
    // The saved builder may be off or gone; say who builds once the run has started, so a failed
    // start doesn't claim an AI that never ran.
    let replacement = rebuild::builder_replacement(&hub.config(), &ws, a.backend.as_deref());
    // A follow-up shows in the project's feed as the person typed it.
    let shown = message.clone();
    let good_enough = engine.session().settings.build.good_enough;
    let opts = RunOptions {
        backend: a.backend.clone(),
        message,
        shown,
        continuing: a.resume,
        max_rounds: a.rounds,
        good_enough,
        beginner: !cli.json,
        clean_room: Some(engine.session().clean_room()),
        ..RunOptions::default()
    };
    let mut run = RebuildRun::start(&hub, ws, opts)?;
    if let Some(replacement) = replacement {
        eprintln!("{}", rebuild::replaced_builder_notice(&replacement.saved, &replacement.used));
    }
    let mut ok = false;
    let mut line_open = false;
    let mut print_failed = false;
    loop {
        if INTERRUPTED.load(Ordering::SeqCst) {
            run.stop();
        }
        for e in run.poll() {
            match e {
                RunEvent::Step { step, text } => {
                    end_line(&mut line_open);
                    println!("[{}] {text}", step.label());
                }
                RunEvent::Agent(e) => {
                    // A closed terminal mustn't stop the build: the project's activity log has it all.
                    if let Err(err) = show_agent(&e, &mut std::io::stdout().lock(), &mut std::io::stderr().lock(), &mut line_open)
                        && !std::mem::replace(&mut print_failed, true)
                    {
                        log::warn!("couldn't print the run's progress: {err}");
                    }
                }
                RunEvent::Note { shown, .. } => {
                    end_line(&mut line_open);
                    println!("  + {shown}");
                }
                RunEvent::Ask(r) => {
                    end_line(&mut line_open);
                    let answer = if a.unattended { auto_answer(&r) } else { prompt_answer(&r) };
                    run.answer(&r.id, &answer)?;
                }
                RunEvent::Checked(c) => {
                    end_line(&mut line_open);
                    match c.similarity {
                        Some(s) => println!("[Check {}] {s:.0}% alike — {}", c.shown_number(), c.note),
                        None => println!("[Check {}] {}", c.shown_number(), c.note),
                    }
                }
                RunEvent::Preview(url) => println!("Preview: {url}"),
                // Usage ordering is the app's business; the console has nothing to show for it.
                RunEvent::UsageSaved { .. } => {}
                RunEvent::TurnUsage { .. } => {}
                RunEvent::Finished { ok: o, message, paused } => {
                    end_line(&mut line_open);
                    println!(
                        "{}",
                        if o {
                            format!("Done. {message}")
                        } else if paused {
                            message
                        } else {
                            format!("Stopped: {message}")
                        }
                    );
                    ok = o;
                }
            }
        }
        if !run.is_running() && run.poll().is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = std::io::stdout().flush();
    Ok(ok)
}

/// Print one of the builder's events: what it says as it comes, each tool it starts, its errors,
/// and the lines the project's activity log records for the rest (statuses and the end of each
/// turn on stdout, the agent's own stderr on stderr), in the log's words. A tool's result and a
/// permission the run answers itself are left to the log.
fn show_agent(e: &AgentEvent, out: &mut impl std::io::Write, err: &mut impl std::io::Write, line_open: &mut bool) -> std::io::Result<()> {
    match e {
        AgentEvent::TextDelta { text } => {
            write!(out, "{text}")?;
            *line_open = !text.ends_with('\n');
        }
        AgentEvent::ToolStarted { tool, input, .. } => {
            end_line_in(out, line_open)?;
            writeln!(out, "  · {}", rebuild::activity::describe(tool, input, &[]).words())?;
        }
        AgentEvent::Error { message, remediation, log } => {
            end_line_in(out, line_open)?;
            writeln!(out, "  ! {message}")?;
            if let Some(r) = remediation {
                writeln!(out, "{r}")?;
            }
            if let Some(l) = log {
                writeln!(out, "  log: {}", l.display())?;
            }
        }
        _ => match rebuild::activity::agent_line(e).map(|(kind, words)| (kind, rebuild::activity::logged(&words))) {
            Some((_, line)) if line.is_empty() => {}
            // A program's own stderr goes on stderr, on a line of its own where both reach one
            // terminal.
            Some((rebuild::activity::LineKind::Output, line)) => {
                end_line_in(out, line_open)?;
                out.flush()?;
                writeln!(err, "{line}")?;
            }
            Some((_, line)) => {
                end_line_in(out, line_open)?;
                writeln!(out, "  - {line}")?;
            }
            None => {}
        },
    }
    out.flush()
}

fn end_line_in(out: &mut impl std::io::Write, open: &mut bool) -> std::io::Result<()> {
    if *open {
        writeln!(out)?;
        *open = false;
    }
    Ok(())
}

fn end_line(open: &mut bool) {
    if *open {
        println!();
        *open = false;
    }
}

fn auto_answer(r: &Request) -> Answer {
    match r.kind {
        RequestKind::Question => {
            println!("? {} → {} (unattended)", r.title, r.choices.first().map(String::as_str).unwrap_or("no preference"));
            Answer {
                choice: r.choices.first().cloned(),
                text: r.choices.is_empty().then(|| "No preference; use your best judgement.".to_string()),
                ..Default::default()
            }
        }
        RequestKind::Approval => {
            println!("? {} → refused (unattended)", r.title);
            Answer { allow: Some(false), text: Some("Unattended run: actions outside the project aren't allowed.".into()), ..Default::default() }
        }
    }
}

fn read_line() -> String {
    let mut s = String::new();
    let _ = std::io::stdin().lock().read_line(&mut s);
    s.trim().to_string()
}

fn prompt_answer(r: &Request) -> Answer {
    println!("\n? {}", r.title);
    if !r.detail.is_empty() {
        println!("  {}", r.detail.lines().take(12).collect::<Vec<_>>().join("\n  "));
    }
    match r.kind {
        RequestKind::Question => {
            for (i, c) in r.choices.iter().enumerate() {
                println!("  {}) {c}", i + 1);
            }
            print!("Your answer (number or text): ");
            let _ = std::io::stdout().flush();
            let line = read_line();
            match line.parse::<usize>().ok().and_then(|n| n.checked_sub(1)).and_then(|i| r.choices.get(i)) {
                Some(c) => Answer { choice: Some(c.clone()), ..Default::default() },
                None => Answer { text: Some(line), ..Default::default() },
            }
        }
        // An approval with no kind of action (going past a spending limit) is only allowed once.
        RequestKind::Approval if r.action.is_none() => {
            print!("Allow? [y]es / [n]o: ");
            let _ = std::io::stdout().flush();
            Answer { allow: Some(read_line().to_lowercase().starts_with('y')), ..Default::default() }
        }
        RequestKind::Approval => {
            print!("Allow? [y]es / [a]lways for this project / [n]o: ");
            let _ = std::io::stdout().flush();
            let line = read_line().to_lowercase();
            Answer { allow: Some(line.starts_with('y') || line.starts_with('a')), always: line.starts_with('a'), ..Default::default() }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(events: &[AgentEvent]) -> (String, String) {
        let (mut out, mut err, mut open) = (Vec::new(), Vec::new(), false);
        for e in events {
            show_agent(e, &mut out, &mut err, &mut open).unwrap();
        }
        (String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
    }

    #[test]
    fn a_status_is_printed_on_its_own_line_in_the_logs_words() {
        let status = AgentEvent::Status { text: "Task T2's check already passes before it's built,\nso a self-test step takes its place.".into() };
        let events = [AgentEvent::TextDelta { text: "Looking at it".into() }, status.clone()];
        let (out, err) = shown(&events);
        let Some((_, words)) = rebuild::activity::agent_line(&status) else { panic!("the log records a status") };
        let line = rebuild::activity::logged(&words);
        assert!(out.lines().any(|l| l.ends_with(&line)), "{out:?}");
        assert!(out.starts_with("Looking at it\n"), "the builder's open line ends first: {out:?}");
        assert!(err.is_empty());
    }

    #[test]
    fn the_builders_words_alone_print_as_they_came() {
        let events = [AgentEvent::TextDelta { text: "Built ".into() }, AgentEvent::TextDelta { text: "it.\nDone".into() }];
        assert_eq!(shown(&events), ("Built it.\nDone".to_string(), String::new()));
    }

    #[test]
    fn only_what_the_log_records_is_added_and_a_programs_stderr_stays_on_stderr() {
        let quiet = [
            AgentEvent::ToolFinished { call_id: "1".into(), tool: "Read".into(), ok: false, summary: "no such file".into(), evidence_id: None },
            AgentEvent::ConsentNeeded { call_id: "2".into(), tool: "Bash".into(), title: "Run it".into(), explanation: String::new() },
            AgentEvent::Raw { kind: craft_anything_ai::raw::RawKind::ToolResult, call_id: None, text: "everything".into() },
            AgentEvent::Status { text: "  ".into() },
        ];
        assert_eq!(shown(&quiet), (String::new(), String::new()), "the CLI prints nothing the log leaves out, and no empty lines");

        let turn =
            AgentEvent::TurnDone { backend: "B".into(), input_tokens: 5, output_tokens: 7, tokens_unknown: false, cost_usd: None, cost_is_estimate: false };
        let (out, err) = shown(&[AgentEvent::TextDelta { text: "Half".into() }, AgentEvent::Output { text: "warning: slow disk".into() }, turn.clone()]);
        assert!(err.contains("warning: slow disk") && !out.contains("warning"), "{out:?} / {err:?}");
        assert!(out.starts_with("Half\n"), "the builder's open line ends before its stderr: {out:?}");
        let Some((_, words)) = rebuild::activity::agent_line(&turn) else { panic!("the log records a turn's end") };
        assert!(out.contains(&rebuild::activity::logged(&words)), "{out:?}");
        assert!(!out.contains("\n\n"), "no blank line after the stderr line: {out:?}");
    }
}
