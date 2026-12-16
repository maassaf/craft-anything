//! Rebuild control as tools, registered from this layer next to the engine's own
//! ([`craft_anything_engine::Engine::shared`]): start a build (new or a follow-up), see whether
//! it's running, add a note while it works, and stop it. The conversation, questions and result
//! are the project tools' (`project_show`, `project_inbox_answer`, `project_play`…).

use super::*;
use craft_anything_engine::EngineRef;
use craft_anything_engine::questions::{self, AskedQuestion};
use craft_anything_engine::tool::{Ctx, Effects, Requires, ToolOutput, ToolSpec, Toolset, parse_params, schema_of};
use craft_anything_engine::workspace::{ProjectIdentity, ProjectUsage};
use schemars::JsonSchema;
use serde::Deserialize;

/// The AI layer's tools, for [`craft_anything_engine::Engine::shared`].
pub fn specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            id: "rebuild_start",
            title: "Start a rebuild",
            summary: "Start building: a new project from a request and a target (a web address, an absolute path, or - for none), or a follow-up on an existing project. A coding agent studies, builds, checks and refines in the background; follow it with rebuild_status and project_show, answer its questions with project_inbox_answer. Up to `build.parallel` projects build at once (2 by default); more are queued and start on their own as others finish. It runs a coding agent that writes and builds code, so it needs consent.",
            beginner: "Starts making something.",
            toolset: Toolset::Projects,
            effects: Effects::LAUNCHES_PROCESS.union(Effects::EXECUTES_FOREIGN_CODE).union(Effects::WRITES_FILESYSTEM).union(Effects::ACCESSES_NETWORK),
            requires: Requires::Nothing,
            input_schema: schema_of::<StartParams>,
            run: rebuild_start,
        },
        ToolSpec {
            id: "rebuild_status",
            title: "Rebuild status",
            summary: "Whether a project's build is running in this session (or queued, and where), its status and note, the latest check, and how many questions are waiting.",
            beginner: "Shows how a build is going.",
            toolset: Toolset::Projects,
            effects: Effects::READ_ONLY,
            requires: Requires::Nothing,
            input_schema: schema_of::<ProjectParams>,
            run: rebuild_status,
        },
        ToolSpec {
            id: "project_builder_set",
            title: "Choose what builds a project",
            summary: "Choose the coding agent that builds a project's later changes, by an enabled AI backend's name; with `default`, the app's own choice builds it again. With no name, says which one is chosen and which one builds now (`builds` is null when no AI can build). Takes effect from the next build, also from the CLI and over MCP.",
            beginner: "Chooses which AI makes the changes in this project.",
            toolset: Toolset::Projects,
            effects: Effects::WRITES_FILESYSTEM,
            requires: Requires::Nothing,
            input_schema: schema_of::<BuilderParams>,
            run: project_builder_set,
        },
        ToolSpec {
            id: "rebuild_activity_show",
            title: "Show a build's activity",
            summary: "What a project's builds did, line by line, newest last: each stage, every command and file the builder touched and how it ended, what it said, and what programs printed outside the conversation. Secrets are hidden. Works while a build runs and after. `limit` lines (200 by default, at most 2000), `offset` lines back from the newest.",
            beginner: "Shows the details of what a build has been doing.",
            toolset: Toolset::Projects,
            effects: Effects::READ_ONLY.union(Effects::CARRIES_TARGET_CONTENT),
            requires: Requires::Nothing,
            input_schema: schema_of::<ActivityParams>,
            run: rebuild_activity_show,
        },
        ToolSpec {
            id: "rebuild_note",
            title: "Add to a running build",
            summary: "Tell a running build something more; the agent reads it at its next step. With no build running, start a follow-up with rebuild_start instead.",
            beginner: "Adds information while it builds.",
            toolset: Toolset::Projects,
            effects: Effects::CHANGES_UI_STATE.union(Effects::WRITES_FILESYSTEM),
            requires: Requires::Nothing,
            input_schema: schema_of::<NoteParams>,
            run: rebuild_note,
        },
        ToolSpec {
            id: "rebuild_note_withdraw",
            title: "Take back a note",
            summary: "Take back a note given with rebuild_note (by the id it returned) while the agent hasn't read it yet; it returns the note's text. Once the agent has read it, it can't be taken back.",
            beginner: "Takes back something you added before the builder reads it.",
            toolset: Toolset::Projects,
            effects: Effects::CHANGES_UI_STATE.union(Effects::WRITES_FILESYSTEM),
            requires: Requires::Nothing,
            input_schema: schema_of::<WithdrawParams>,
            run: rebuild_note_withdraw,
        },
        ToolSpec {
            id: "rebuild_stop",
            title: "Stop a rebuild",
            summary: "Pause a project's running build. Its work so far is kept; a follow-up continues it.",
            beginner: "Pauses a build.",
            toolset: Toolset::Projects,
            effects: Effects::CHANGES_UI_STATE,
            requires: Requires::Nothing,
            input_schema: schema_of::<ProjectParams>,
            run: rebuild_stop,
        },
        ToolSpec {
            id: QUESTION_TOOL,
            title: "Ask about a build",
            summary: "Ask a question about a project's build (\"where are the latest files?\", \"why this engine?\") without starting a build or a round, and without changing anything. Claude Code answers from a copy of the builder's own session, which isn't kept, reading files only (none in Clean room); an AI with an API key answers with the tools that change nothing. Other coding agents are refused. Safe while a build runs: it doesn't interrupt it. Returns the answer, how it was answered and its cost, and keeps it in the project (`rebuild_questions_list`); `usage_not_kept` says why when the cost couldn't be added to the project's usage.",
            beginner: "Asks about what was made, without changing it.",
            toolset: Toolset::Projects,
            effects: Effects::LAUNCHES_PROCESS.union(Effects::ACCESSES_NETWORK),
            requires: Requires::Nothing,
            input_schema: schema_of::<QuestionParams>,
            run: rebuild_question_ask,
        },
        ToolSpec {
            id: "rebuild_questions_list",
            title: "List questions about a build",
            summary: "The questions asked about a project's build and their answers, oldest first (the newest 200).",
            beginner: "Shows what you've asked about this project.",
            toolset: Toolset::Projects,
            effects: Effects::READ_ONLY,
            requires: Requires::Nothing,
            input_schema: schema_of::<ProjectParams>,
            run: rebuild_questions_list,
        },
        ToolSpec {
            id: "rebuild_check",
            title: "Check my build",
            summary: "For the builder: test the project's current build against the original now, with the same checks Craft Anything runs after each turn (a website's likeness at each width with the padding, colour, font and layout differences; an app's or game's picture against the original's; whether it builds; the mechanics sheet; credits). The project's running build answers it, so the builder can fix what it lists and check again before replying. Not counted as a round. project defaults to the project this tool server works for.",
            beginner: "Lets the builder test its work against the original while it builds.",
            toolset: Toolset::Core,
            effects: Effects::WRITES_FILESYSTEM,
            requires: Requires::Nothing,
            input_schema: schema_of::<CheckParams>,
            run: rebuild_check,
        },
    ]
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StartParams {
    /// What to make (a new project), or the follow-up message (with `project`, or a
    /// `project_folder` that already holds one).
    pub request: String,
    /// For a new project: a web address, an absolute path to an app, game or file, or `-` for none.
    /// A `project_folder` that already holds one keeps its saved target.
    #[serde(default)]
    pub target: Option<String>,
    /// Continue this project folder instead of starting a new one.
    #[serde(default)]
    pub project: Option<PathBuf>,
    /// With `project`: carry on where its last run stopped (paused, or the app or the computer
    /// stopped) instead of sending `request` as a follow-up.
    #[serde(default)]
    pub resume: bool,
    /// Where a new project's folder goes (default: the projects folder from settings).
    #[serde(default)]
    pub projects_dir: Option<PathBuf>,
    /// Start the new project in this folder itself instead (it's added to the project list). If
    /// it already has files, `existing` says what they are; if it already holds a project, its
    /// saved target, settings and stack are kept and `request` becomes its follow-up.
    #[serde(default)]
    pub project_folder: Option<PathBuf>,
    /// With `project_folder` that has files and isn't a project yet: `edit` (they're the app,
    /// edited in place) or `start_from` (material to start from; the app is built in app/ beside
    /// them).
    #[serde(default)]
    pub existing: Option<craft_anything_engine::workspace::ExistingFiles>,
    /// What to build with: an engine (unity, unreal, godot, rust) or a stack's full name.
    #[serde(default)]
    pub build_with: Option<String>,
    /// For a new game: the builder may generate pictures and 3D models (paid from the person's
    /// asset provider key, within the project's budget). Default false; change it later with
    /// project_assets_allow. Only the person turns it on: from an MCP client or a coding agent it
    /// is ignored, and the result says so.
    #[serde(default)]
    pub generate_assets: bool,
    /// The coding agent to use (an enabled backend name), kept with a new project for its later
    /// changes; default: the one set up for building.
    #[serde(default)]
    pub backend: Option<String>,
    /// Refinement rounds after the first build (default 2).
    #[serde(default)]
    pub rounds: Option<u32>,
    /// Pictures of the original (absolute paths): the look the person expects. They're copied
    /// into the project's reference/ folder for the builder.
    #[serde(default)]
    pub pictures: Vec<PathBuf>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CheckParams {
    /// The project's folder; default: the project this tool server was started for.
    #[serde(default)]
    pub project: Option<PathBuf>,
    /// Longest wait for the result, in minutes (1..=60, default 35): a website with several pages
    /// or a game's engine build takes a few minutes, and the run stops a check at 30.
    #[serde(default = "d_wait_minutes")]
    pub wait_minutes: u64,
}

/// Longer than the run's own limit on the check ([`self_check::SELF_CHECK_LIMIT`]), so a check
/// that hangs is stopped and reported by the run before the builder stops waiting for it.
fn d_wait_minutes() -> u64 {
    self_check::SELF_CHECK_LIMIT.as_secs() / 60 + 5
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BuilderParams {
    /// The project's folder.
    pub project: PathBuf,
    /// An enabled AI backend's name; `default` gives the project back to the app's choice. None
    /// just reads what applies.
    #[serde(default)]
    pub builder: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectParams {
    /// The project's folder.
    pub project: PathBuf,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ActivityParams {
    /// The project's folder.
    pub project: PathBuf,
    /// How many lines to return (200 by default, at most 2000).
    #[serde(default)]
    pub limit: Option<usize>,
    /// How many lines back from the newest to end at (0 by default).
    #[serde(default)]
    pub offset: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NoteParams {
    /// The project's folder.
    pub project: PathBuf,
    /// What to tell the builder.
    pub text: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WithdrawParams {
    /// The project's folder.
    pub project: PathBuf,
    /// The note's id, as rebuild_note returned it.
    pub id: u64,
}

/// Builds started by tools in this session, by project folder.
struct Runs(Arc<Mutex<RunSet>>);

/// How often queued builds are checked for a free place between tool calls.
const QUEUE_TICK: Duration = Duration::from_secs(2);

fn runs(ctx: &mut Ctx<'_>) -> Arc<Runs> {
    match ctx.session.ext.get::<Runs>() {
        Some(r) => r,
        None => {
            let r = Arc::new(Runs(Arc::new(Mutex::new(RunSet::new(ctx.session.settings.build.parallel)))));
            ctx.session.ext.insert(r.clone());
            r
        }
    }
}

/// The engine the rebuild tools were registered on.
fn engine(ctx: &Ctx<'_>) -> Option<Arc<Engine>> {
    ctx.session.ext.get::<EngineRef>().and_then(|r| r.0.upgrade())
}

/// Bring every run up to date and start queued ones in free places. Events are kept in each
/// project's feed by the run itself, so they're dropped here.
fn refresh(ctx: &Ctx<'_>, set: &mut RunSet) {
    set.set_limit(ctx.session.settings.build.parallel);
    if let Some(engine) = engine(ctx) {
        let hub = AiHub::with_stores(engine, ctx.session.config_dir().join("config.toml"), crate::KeyStore::system());
        let _ = set.poll(&hub);
    }
}

fn open(project: &Path) -> Result<Workspace, ToolError> {
    Workspace::open(project).map_err(|e| {
        ToolError::new(ErrorCode::NotFound, format!("{} isn't a project folder: {}", project.display(), e.message))
            .with_remediation("Pass a folder from project_list (it holds craft.json).")
    })
}

/// The question tool's id.
pub const QUESTION_TOOL: &str = "rebuild_question_ask";

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct QuestionParams {
    /// The project's folder.
    pub project: PathBuf,
    /// The question, in plain words.
    pub question: String,
}

fn rebuild_question_ask(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: QuestionParams = parse_params(params)?;
    let engine = engine(ctx).ok_or_else(|| {
        ToolError::new(ErrorCode::FeatureMissing, "Questions about a build aren't available in this engine.")
            .with_remediation("Use the app or `craft-anything-cli`.")
    })?;
    let ws = open(&p.project)?;
    let after = craft_anything_engine::feed::load(&ws).len();
    ctx.report(None, "Asking…");
    // The session is this call's while it runs: the question gets its settings from here.
    let mut settings = ctx.session.settings.clone();
    settings.deep_mode = !ctx.session.clean_room();
    let answered =
        super::question::ask(&AiHub::new(engine), &settings, Some(crate::failure_log::dir_in(&ctx.session.config_dir())), &ws, &p.question, &ctx.cancel)?;
    let question = p.question.trim();
    // The replacement notice is for this caller; the saved question keeps the AI that answered.
    // An answer that couldn't be kept is still the answer.
    Ok(ToolOutput::Value(keep_answer(&ws, question, &answered, after, settings.deep_mode)))
}

/// Keep the answer and its cost, and say what couldn't be kept. The answer is returned even when
/// its cost or its saved copy isn't, because the AI already answered it.
fn keep_answer(ws: &Workspace, question: &str, answered: &super::question::Answered, after: usize, deep: bool) -> Value {
    let asked = AskedQuestion {
        deep,
        ..AskedQuestion::new(
            question.to_string(),
            answered.answer.clone(),
            answered.from == super::question::AnsweredFrom::BuildersSession,
            answered.backend.clone(),
            answered.cost_usd,
            after,
        )
    };
    // The answer goes first: a busy usage record must not keep it out of the project.
    let not_kept = questions::add(ws, asked).err().map(|e| e.message);
    let usage_not_kept = record_question_usage(ws, answered).err().map(|e| e.message);
    json!({"project": ws.root, "question": question, "answered": answered, "not_kept": not_kept, "usage_not_kept": usage_not_kept})
}

/// How many times a question's cost is saved while another writer holds the usage lock. Each try
/// waits the lock's two seconds, so a run saving beside the question never makes it drop the cost.
const QUESTION_USAGE_TRIES: u32 = 3;

/// Add a question's reported cost to its captured project's usage. A busy usage lock is retried;
/// a busy project reservation defers the charge so the paid answer can return while copying.
/// Until the save succeeds, the caller reports that the project's total is still short.
fn record_question_usage(ws: &Workspace, answered: &super::question::Answered) -> Result<(), ToolError> {
    record_question_usage_or_defer(ws, answered, |identity, cost, estimate| {
        let deferred = std::thread::Builder::new().name("question-usage".into()).spawn(move || {
            record_deferred_question_usage(&identity, cost, estimate);
        });
        if let Err(error) = deferred {
            log::warn!("Couldn't defer the question's cost in {}: {error}", ws.root.display());
        }
    })
}

fn record_question_usage_or_defer(
    ws: &Workspace,
    answered: &super::question::Answered,
    defer: impl FnOnce(ProjectIdentity, f64, bool),
) -> Result<(), ToolError> {
    let Some(cost) = answered.cost_usd.filter(|cost| cost.is_finite() && *cost > 0.0) else { return Ok(()) };
    let identity = ws.identity()?;
    let project = match identity.reserve_exclusive() {
        Ok(project) => project,
        Err(error) => {
            if error.code == ErrorCode::TimedOut {
                // No usage write has begun. Only the original owner and its incurred charge
                // move to the deferred writer; a replacement at this path cannot inherit it.
                defer(identity.clone(), cost, answered.cost_is_estimate);
            }
            return Err(error);
        }
    };
    let mut attempt = 1;
    loop {
        match ProjectUsage::update(identity.root(), |u| u.add_turn(0, 0, Some(cost), answered.cost_is_estimate)) {
            Ok(_) => return Ok(()),
            Err(error) if error.code == ErrorCode::TimedOut && attempt < QUESTION_USAGE_TRIES => attempt += 1,
            Err(error) => {
                drop(project);
                if error.code == ErrorCode::TimedOut {
                    defer(identity.clone(), cost, answered.cost_is_estimate);
                }
                log::warn!("Couldn't record the question's cost in {}: {}", identity.root().display(), error.message);
                return Err(error);
            }
        }
    }
}

fn record_deferred_question_usage(identity: &ProjectIdentity, cost: f64, estimate: bool) {
    loop {
        match ProjectUsage::update_project(identity, |u| u.add_turn(0, 0, Some(cost), estimate)) {
            Err(error) if error.code == ErrorCode::TimedOut => continue,
            Err(error) => {
                log::warn!("Couldn't record the deferred question's cost in {}: {}", identity.root().display(), error.message);
                break;
            }
            Ok(_) => break,
        }
    }
}

/// What builds a project's later changes. A name is checked first, so a refused choice leaves
/// the project's own choice as it was.
fn project_builder_set(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: BuilderParams = parse_params(params)?;
    let cfg = crate::AiConfig::from_settings(&ctx.session.settings);
    let mut ws = open(&p.project)?;
    if let Some(name) = p.builder.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
        if name.eq_ignore_ascii_case("default") {
            ws.set_person(|m| m.builder = None)?;
        } else {
            let entry = builder_backend(&cfg, Some(name))?;
            ws.set_person(|m| m.builder = Some(entry.config.name.clone()))?;
        }
    }
    // With no AI able to build, the choice is still read (and `default` still clears it): the
    // answer says so with `builds: null` instead of failing after the project changed.
    let builds = builder_backend(&cfg, project_builder(&cfg, &ws)).ok().map(|b| b.config.name);
    Ok(ToolOutput::Value(json!({
        "project": ws.root,
        "builder": ws.manifest.builder,
        "builds": builds,
    })))
}

fn rebuild_questions_list(_ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: ProjectParams = parse_params(params)?;
    let questions = questions::load(&open(&p.project)?);
    Ok(ToolOutput::Value(json!({"count": questions.len(), "questions": questions})))
}

/// Start a build: a new project, or a follow-up on an existing one, through the run queue.
fn rebuild_start(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: StartParams = parse_params(params)?;
    let engine = engine(ctx).ok_or_else(|| {
        ToolError::new(ErrorCode::FeatureMissing, "Building isn't available in this engine.").with_remediation("Use the app or `craft-anything-cli rebuild`.")
    })?;
    let runs = runs(ctx);
    let cfg = crate::AiConfig::from_settings(&ctx.session.settings);
    // Refuse an unknown or switched-off name before opening or making a project or adding pictures:
    // a refused start must not leave anything behind.
    if let Some(name) = p.backend.as_deref() {
        builder_backend(&cfg, Some(name))?;
    }
    let mut assets_ignored = false;
    let (ws, message) = match &p.project {
        Some(dir) => {
            if p.build_with.is_some() {
                return Err(ToolError::invalid("build_with is for new projects; a project keeps the stack it was built with."));
            }
            if p.generate_assets {
                return Err(ToolError::invalid("generate_assets is for new projects.").with_remediation("Use project_assets_allow for an existing project."));
            }
            let ws = open(dir)?;
            ctx.session.remember_project(&ws.root)?;
            (ws, (!p.resume).then(|| p.request.clone()))
        }
        None if p.resume => return Err(ToolError::invalid("resume is for an existing project.").with_remediation("Pass its folder as `project`.")),
        None => {
            let attached = p.project_folder.as_deref().is_some_and(project::has_project);
            if attached {
                if p.existing.is_some() {
                    return Err(ToolError::invalid("This folder already holds a project; pass it as `project` to continue it."));
                }
                if p.build_with.is_some() {
                    return Err(ToolError::invalid("build_with is for new projects; a project keeps the stack it was built with."));
                }
                if p.generate_assets {
                    return Err(
                        ToolError::invalid("generate_assets is for new projects.").with_remediation("Use project_assets_allow for an existing project.")
                    );
                }
            }
            let target = p.target.as_deref().unwrap_or("-");
            let place = match (&p.project_folder, &p.projects_dir) {
                (Some(_), Some(_)) => return Err(ToolError::invalid("Pass projects_dir or project_folder, not both.")),
                (Some(f), None) => project::Place::At(f, p.existing),
                (None, Some(d)) => project::Place::In(d),
                (None, None) => project::Place::Projects,
            };
            // Generated assets are paid from the person's keys: an MCP client or a coding agent
            // can't turn them on for a new project (the person does, in the app or the CLI).
            let generate_assets = p.generate_assets && !matches!(ctx.caller, craft_anything_engine::Caller::Mcp | craft_anything_engine::Caller::Agent);
            assets_ignored = p.generate_assets && !generate_assets;
            let ws = project::new_project(&ctx.session.settings, target, &p.request, place, p.build_with.as_deref(), generate_assets, p.backend.as_deref())?;
            if p.project_folder.is_some() || matches!(place, project::Place::At(..)) {
                ctx.session.remember_project(&ws.root)?;
            }
            (ws, project::attached_request(attached, &p.request))
        }
    };
    if !p.pictures.is_empty() {
        ws.add_references(&p.pictures)?;
    }
    // A headless start can't show the app's toast: say which AI builds when the saved one is gone.
    let builder_notice =
        p.project.as_ref().and_then(|_| super::builder_replacement(&cfg, &ws, p.backend.as_deref()).map(|r| super::replaced_builder_notice(&r.saved, &r.used)));
    let mut set = runs.0.lock().unwrap_or_else(PoisonError::into_inner);
    refresh(ctx, &mut set);
    if set.is_busy(&ws.root) {
        return Err(ToolError::new(ErrorCode::BadInput, "This project is already building.")
            .with_remediation("Add to it with rebuild_note, or stop it with rebuild_stop."));
    }
    let root = ws.root.clone();
    let opts = RunOptions {
        backend: p.backend,
        shown: message.clone(),
        message,
        continuing: p.resume,
        max_rounds: p.rounds.unwrap_or(2),
        beginner: false,
        clean_room: Some(ctx.session.clean_room()),
        ..RunOptions::default()
    };
    // A tool runs with the session locked, so the hub reads the saved file: use this session's
    // config file (the person's own in the app), not the machine's default one.
    let hub = AiHub::with_stores(engine, ctx.session.config_dir().join("config.toml"), crate::KeyStore::system());
    let mut out = match set.start(&hub, ws, opts)? {
        Started::Running => json!({"project": root.display().to_string(), "started": true}),
        Started::Queued { position } => {
            // It starts when a place comes free, whether or not another tool is called.
            drop(set);
            runs::keep_queue_moving(&runs.0, &hub.engine, ctx.session.config_dir().join("config.toml"), QUEUE_TICK);
            json!({"project": root.display().to_string(), "started": false, "queued": position})
        }
    };
    if let Some(notice) = builder_notice {
        out["builder_notice"] = json!(notice);
    }
    if assets_ignored {
        out["generate_assets"] = json!(false);
        out["generate_assets_note"] =
            json!("generate_assets was ignored: only the person can turn on generated assets. Ask them to turn it on in the app or with project_assets_allow.");
    }
    Ok(ToolOutput::Value(out))
}

fn rebuild_status(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: ProjectParams = parse_params(params)?;
    let ws = open(&p.project)?;
    let runs = runs(ctx);
    let mut set = runs.0.lock().unwrap_or_else(PoisonError::into_inner);
    refresh(ctx, &mut set);
    let m = &ws.manifest;
    Ok(ToolOutput::Value(json!({
        "project": ws.root.display().to_string(),
        "running": set.is_running(&ws.root),
        "queued": set.position(&ws.root),
        "status": m.status,
        "status_label": m.status.label(),
        "note": m.note,
        "last_check": m.checks.last(),
        "waiting": Inbox::new(ws.inbox_dir()).pending().len(),
    })))
}

fn rebuild_activity_show(_ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: ActivityParams = parse_params(params)?;
    let ws = open(&p.project)?;
    let limit = p.limit.unwrap_or(200).min(2000);
    let (lines, total) = super::activity::read_log(&ws.root, p.offset.unwrap_or(0), limit)?;
    Ok(ToolOutput::Value(json!({
        "project": ws.root.display().to_string(),
        "log": ws.root.join(craft_anything_engine::workspace::ACTIVITY_LOG).display().to_string(),
        "lines": lines,
        "total_lines_read": total,
    })))
}

fn rebuild_note(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: NoteParams = parse_params(params)?;
    if p.text.trim().is_empty() {
        return Err(ToolError::invalid("Write a note before sending it to the builder."));
    }
    let ws = open(&p.project)?;
    let runs = runs(ctx);
    let mut set = runs.0.lock().unwrap_or_else(PoisonError::into_inner);
    refresh(ctx, &mut set);
    match set.get(&ws.root).filter(|r| r.is_running()) {
        Some(run) => {
            let id = run.add_note(p.text.clone(), p.text, Vec::new());
            Ok(ToolOutput::Value(json!({"id": id, "queued": run.queued()})))
        }
        None => Err(ToolError::new(ErrorCode::BadInput, "No build is running for this project in this session.")
            .with_remediation("Start a follow-up with rebuild_start (pass project and your message).")),
    }
}

fn rebuild_note_withdraw(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: WithdrawParams = parse_params(params)?;
    let ws = open(&p.project)?;
    let runs = runs(ctx);
    let mut set = runs.0.lock().unwrap_or_else(PoisonError::into_inner);
    refresh(ctx, &mut set);
    match set.get(&ws.root).map(|run| run.try_unsend(p.id)).transpose()?.flatten() {
        Some(note) => Ok(ToolOutput::Value(json!({"withdrawn": note.text}))),
        None => Err(ToolError::new(ErrorCode::BadInput, format!("Note {} isn't waiting: the agent has read it, or it isn't from this session.", p.id))),
    }
}

fn rebuild_stop(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: ProjectParams = parse_params(params)?;
    let ws = open(&p.project)?;
    let runs = runs(ctx);
    let mut set = runs.0.lock().unwrap_or_else(PoisonError::into_inner);
    refresh(ctx, &mut set);
    match set.stop_for_project(ws.identity()?) {
        Stopped::Stopping => Ok(ToolOutput::Value(json!({"stopping": ws.root.display().to_string()}))),
        Stopped::Unqueued => Ok(ToolOutput::Value(json!({"unqueued": ws.root.display().to_string()}))),
        Stopped::Nothing => Err(ToolError::new(ErrorCode::BadInput, "No build is running for this project in this session.")),
    }
}

/// Ask the project's running build to check the current build (see [`super::self_check`]) and
/// wait for what it found.
fn rebuild_check(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: CheckParams = parse_params(params)?;
    if !(1..=60).contains(&p.wait_minutes) {
        return Err(ToolError::invalid("wait_minutes must be 1..=60"));
    }
    // A tool server retains the project that started it, including when the caller gives the
    // same path explicitly. Reopening that path must not adopt a replacement project.
    let bound = ctx.session.ext.get::<InboxDir>();
    let ws = if let Some(project) = p.project {
        let ws = open(&project)?;
        // An explicitly different project does not depend on the default project's current
        // manifest. Compare the retained root even when capturing its identity failed.
        let root = ws.identity()?.root();
        match bound.as_ref().filter(|dir| dir.inbox.project_root() == Some(root)).map(|dir| dir.inbox.project_identity()).transpose()?.flatten() {
            Some(identity) => identity.workspace()?,
            _ => ws,
        }
    } else {
        bound
            .map(|dir| dir.inbox.workspace())
            .transpose()?
            .flatten()
            .ok_or_else(|| ToolError::invalid("No project given.").with_remediation("Pass project: the project's folder (it holds craft.json)."))?
    };
    if self_check::building_here(&ws.root) {
        return Err(ToolError::new(ErrorCode::FeatureMissing, "This builder can't check its own work while it builds.")
            .with_remediation("Finish the turn: Craft Anything checks the build after it."));
    }
    let asks = Inbox::for_project(&ws, self_check::asks_dir(&ws.root));
    let id = asks.post(craft_anything_engine::inbox::RequestKind::Question, "Check the build", "", Vec::new(), false, None)?;
    ctx.report(None, "Checking the build against the original…");
    let cancel = ctx.cancel.clone();
    let answer = asks.try_wait(&id, Duration::from_secs(p.wait_minutes.saturating_mul(60)), &|| cancel.is_cancelled())?;
    finish_check(&ws, &id, answer, p.wait_minutes, &|| cancel.is_cancelled())
}

fn finish_check(ws: &Workspace, id: &str, answer: Option<Answer>, minutes: u64, cancelled: &dyn Fn() -> bool) -> Result<ToolOutput, ToolError> {
    // The run marks a request it has taken: without the mark, no run took it.
    let taken = ws.reserve().map(|_project| {
        let mark = self_check::taken_mark(&ws.root, id);
        let taken = mark.as_ref().is_some_and(|m| m.is_file());
        if let Some(mark) = &mark {
            let _ = std::fs::remove_file(mark);
        }
        taken
    });
    match answer {
        Some(answer) => {
            // try_wait already consumed this report under its original identity. A busy or
            // replaced project can defer marker cleanup, but cannot take that report away.
            if let Err(error) = taken {
                log::warn!("Couldn't clear the completed check's marker in {}: {}", ws.root.display(), error.message);
            }
            Ok(ToolOutput::Value(json!({"project": ws.root.display().to_string(), "report": answer.text.unwrap_or_default()})))
        }
        None => {
            let taken = taken?;
            if cancelled() { Err(ToolError::new(ErrorCode::Cancelled, "Stopped.")) } else { Err(unanswered(taken, minutes)) }
        }
    }
}

/// Why `rebuild_check` got no report: a run took the check and it is still going (a step may be
/// stuck), or no run took it at all.
fn unanswered(taken: bool, minutes: u64) -> ToolError {
    if taken {
        ToolError::new(ErrorCode::TimedOut, format!("The running build took the check, but it hadn't finished after {minutes} minutes."))
            .with_remediation("A step of the check may be stuck (the project's feed says which step it's on). Don't ask again: finish the turn, and the build is checked after it, with a time limit.")
    } else {
        ToolError::new(ErrorCode::NotFound, format!("No build is running for this project: nothing took the check in {minutes} minutes."))
            .with_remediation("Use this while Craft Anything is building the project; otherwise build it and finish the turn, and it is checked after.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_anything_engine::{CallOptions, Caller, Consent, Engine};

    fn answered(cost_usd: Option<f64>, cost_is_estimate: bool) -> crate::rebuild::question::Answered {
        crate::rebuild::question::Answered {
            answer: "It is a notes app.".into(),
            from: crate::rebuild::question::AnsweredFrom::BuildersSession,
            backend: "Claude".into(),
            cost_usd,
            cost_is_estimate,
            builder_notice: None,
            builder_replacement: None,
        }
    }

    #[test]
    fn a_questions_cost_is_counted_in_the_projects_usage() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "Notes", "A notes app", TargetRef::None).unwrap();
        let response = serde_json::to_value(answered(None, false)).unwrap();
        assert!(response.get("builder_notice").is_none() && response.get("builder_replacement").is_none());
        record_question_usage(&ws, &answered(Some(0.02), true)).unwrap();
        let u = ws.usage().known().unwrap();
        assert!((u.cost_usd - 0.02).abs() < 1e-9 && u.api_billed_usd == 0.0 && u.priced, "an agent's estimate: {u:?}");
        record_question_usage(&ws, &answered(Some(0.03), false)).unwrap();
        let u = ws.usage().known().unwrap();
        assert!((u.cost_usd - 0.05).abs() < 1e-9 && (u.api_billed_usd - 0.03).abs() < 1e-9, "a key's charge: {u:?}");
        record_question_usage(&ws, &answered(None, true)).unwrap();
        record_question_usage(&ws, &answered(Some(0.0), true)).unwrap();
        assert!((ws.usage().known().unwrap().cost_usd - 0.05).abs() < 1e-9, "no cost is no change");
    }

    // Exercise the real two-second reservation timeout; the caller returns while the copy
    // still owns its guard. Execute the captured deferred charge only after that boundary.
    #[test]
    fn a_questions_cost_waits_for_a_copy_without_charging_a_replacement() {
        for replaced in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let ws = Workspace::create(directory.path(), "Original", "Keep the paid answer's cost", TargetRef::None).unwrap();
            let answered = super::super::question::Answered {
                answer: "The answer has already been paid for.".into(),
                from: super::super::question::AnsweredFrom::BuildersSession,
                backend: "Claude".into(),
                cost_usd: Some(0.03),
                cost_is_estimate: false,
                builder_notice: None,
                builder_replacement: None,
            };
            let copy = ws.identity().unwrap().reserve_exclusive().unwrap();
            let waiting = ws.clone();
            let (sent, received) = std::sync::mpsc::channel();
            let caller = std::thread::spawn(move || {
                let mut deferred = None;
                let recorded = record_question_usage_or_defer(&waiting, &answered, |identity, cost, estimate| {
                    assert!(deferred.is_none(), "one paid answer must queue only one charge");
                    deferred = Some((identity, cost, estimate));
                });
                assert_eq!(recorded.unwrap_err().code, ErrorCode::TimedOut, "the returned answer still says its cost is not saved yet");
                sent.send((deferred, answered)).unwrap();
            });
            let returned = received.recv_timeout(Duration::from_secs(15));
            assert_eq!(ProjectUsage::read(&ws.root).known().unwrap().cost_usd, 0.0, "the busy reservation has not recorded the sample");
            drop(copy);
            caller.join().unwrap();
            let (deferred, answered) = returned.expect("the paid answer must return while the copy still holds its reservation");
            let (identity, cost, estimate) = deferred.expect("a timed-out reservation keeps the incurred charge for later");
            assert_eq!(&identity, ws.identity().unwrap(), "deferred work retains the original identity, not just its path");
            let replacement = if replaced {
                ws.clone().delete().unwrap();
                Some(Workspace::create_at(&ws.root, "Replacement", "Do not inherit another project's charge", TargetRef::None, None).unwrap())
            } else {
                None
            };
            record_deferred_question_usage(&identity, cost, estimate);
            if let Some(replacement) = replacement {
                assert_eq!(replacement.usage().known().unwrap().cost_usd, 0.0, "the captured original owner cannot charge its replacement");
            } else {
                let usage = ws.usage().known().unwrap();
                assert!((usage.cost_usd - 0.03).abs() < 1e-9 && (usage.api_billed_usd - 0.03).abs() < 1e-9, "the charge is recorded exactly once: {usage:?}");
            }
            assert_eq!(answered.answer, "The answer has already been paid for.");
            assert_eq!(answered.cost_usd, Some(0.03));
        }
    }

    /// A run saving usage beside a question must not make the question drop its cost: the first
    /// try times out after the lock's two seconds, so the save tries again once it is free.
    #[test]
    fn a_question_cost_waits_out_a_busy_usage_lock() {
        use std::time::Duration;
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "Notes", "A notes app", TargetRef::None).unwrap();
        let held = craft_anything_platform::fs::open_lock_file(&ws.root.join(craft_anything_engine::workspace::USAGE_LOCK), true).unwrap();
        held.try_lock().unwrap();
        let releasing = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(2_100));
            drop(held);
        });
        record_question_usage(&ws, &answered(Some(0.02), false)).expect("the cost is saved once the lock is free");
        releasing.join().unwrap();
        let u = ws.usage().known().unwrap();
        assert!((u.cost_usd - 0.02).abs() < 1e-9, "{u:?}");
    }

    /// The answer stays kept when its cost can't be saved, and the result says the total is short
    /// instead of reporting a plain success.
    #[test]
    fn an_answer_is_kept_and_a_cost_that_cant_be_saved_is_said() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "Notes", "A notes app", TargetRef::None).unwrap();
        let broken = b"{ not a usage record";
        std::fs::write(ws.root.join(craft_anything_engine::workspace::USAGE_FILE), broken).unwrap();
        let v = keep_answer(&ws, "why?", &answered(Some(0.02), false), 0, false);
        assert_eq!(v["not_kept"], Value::Null, "the answer is kept: {v}");
        assert!(v["usage_not_kept"].as_str().is_some_and(|why| why.contains("usage.json")), "{v}");
        assert_eq!(std::fs::read(ws.root.join(craft_anything_engine::workspace::USAGE_FILE)).unwrap(), broken, "the unreadable record is left alone");
        assert_eq!(questions::load(&ws).len(), 1, "the answer is in the project");
    }

    #[test]
    fn a_question_through_the_engine_comes_back_instead_of_waiting_for_the_session() {
        // The tool runs while the call holds the session; reading it again would wait forever.
        let mut s = craft_anything_engine::testing::session();
        s.settings.ai =
            toml::from_str("[[backends]]\nname = \"Agent\"\nkind = \"agent_cli\"\nmodel = \"claude-code\"\ncommand = \"craft-anything-no-such-agent\"\n")
                .unwrap();
        let e = std::sync::Arc::new(Engine::shared(s, specs()));
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "Snake", "A snake game", TargetRef::None).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let e2 = e.clone();
        std::thread::spawn(move || {
            let r = e2.call(QUESTION_TOOL, json!({"project": ws.root, "question": "where are the files?"}), CallOptions::new(Caller::Cli));
            let _ = tx.send(r.map(|o| o.to_json()));
        });
        let r = rx.recv_timeout(std::time::Duration::from_secs(60)).expect("the question came back");
        // No such agent here: an error that says so, not a hang.
        assert!(r.is_err(), "{r:?}");
    }

    #[test]
    fn rebuild_tools_are_registered_from_the_ai_layer_and_check_their_input() {
        let d = tempfile::tempdir().unwrap();
        let e = Engine::shared(craft_anything_engine::testing::session(), specs());
        let ok = || CallOptions::new(Caller::Cli).with_consent(Consent::Granted);
        for id in ["rebuild_start", "rebuild_status", "rebuild_note", "rebuild_note_withdraw", "rebuild_stop", "rebuild_check"] {
            assert!(e.registry().get(id).is_some(), "{id}");
        }
        // Starting runs a coding agent: refused without consent, before anything is created.
        let p = json!({"request": "A page", "target": "-", "projects_dir": d.path()});
        assert!(e.call("rebuild_start", p, CallOptions::new(Caller::Mcp)).is_err());
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 0, "nothing created without consent");
        // A bad target or stack is refused before a project is made.
        assert!(e.call("rebuild_start", json!({"request": "x", "target": "not a path", "projects_dir": d.path()}), ok()).is_err());
        assert!(e.call("rebuild_start", json!({"request": "x", "build_with": "cobol", "projects_dir": d.path()}), ok()).is_err());
        // Status, notes and stop on a project with nothing running.
        let ws = Workspace::create(d.path(), "Snake", "A snake game", TargetRef::None).unwrap();
        // A project's activity reads through the tool, none yet being no lines, not an error.
        let shown = e.call("rebuild_activity_show", json!({"project": ws.root}), ok()).unwrap().to_json();
        assert_eq!(shown["result"]["lines"], json!([]), "{shown}");
        std::fs::write(ws.root.join(craft_anything_engine::workspace::ACTIVITY_LOG), "one\ntwo\nthree\n").unwrap();
        let shown = e.call("rebuild_activity_show", json!({"project": ws.root, "limit": 1, "offset": 1}), ok()).unwrap().to_json();
        assert_eq!(shown["result"]["lines"], json!(["two"]), "{shown}");
        let st = e.call("rebuild_status", json!({"project": ws.root}), ok()).unwrap().to_json();
        assert_eq!(st["result"]["running"], false);
        assert_eq!(st["result"]["queued"], Value::Null);
        assert!(e.call("rebuild_note", json!({"project": ws.root, "text": "blue"}), ok()).is_err());
        assert!(e.call("rebuild_note_withdraw", json!({"project": ws.root, "id": 1}), ok()).is_err());
        assert!(e.call("rebuild_stop", json!({"project": ws.root}), ok()).is_err());
    }

    /// An existing project is attached, not treated as new: its saved settings stay,
    /// new-project-only options are refused, and the request becomes a follow-up.
    #[test]
    fn starting_at_a_folder_that_already_holds_a_project_attaches() {
        let d = tempfile::tempdir().unwrap();
        let e = Engine::shared(craft_anything_engine::testing::session(), specs());
        let ok = || CallOptions::new(Caller::Cli).with_consent(Consent::Granted);
        let mut ws = Workspace::create(d.path(), "Notes", "A notes app", TargetRef::None).unwrap();
        ws.set_person(|m| {
            m.builder = Some("Claude".into());
            m.asset_budget_usd = 42.0;
            m.generate_assets = true;
        })
        .unwrap();
        for (p, said) in [
            (json!({"project_folder": ws.root, "request": "change it", "build_with": "unity"}), "build_with is for new projects"),
            (json!({"project_folder": ws.root, "request": "change it", "generate_assets": true}), "generate_assets is for new projects"),
            (json!({"project_folder": ws.root, "request": "change it", "existing": "edit"}), "already holds a project"),
        ] {
            let err = e.call("rebuild_start", p, ok()).unwrap_err();
            assert!(err.message.contains(said), "{err:?}");
        }
        let saved = Workspace::open(&ws.root).unwrap().manifest;
        assert_eq!(saved.builder.as_deref(), Some("Claude"));
        assert_eq!(saved.asset_budget_usd, 42.0);
        assert!(saved.generate_assets);
    }

    /// The success path: an attached folder keeps its manifest settings, and its typed request
    /// lands in the run's feed as the follow-up.
    #[test]
    fn starting_at_an_existing_project_sends_its_request_as_a_follow_up() {
        let d = tempfile::tempdir().unwrap();
        let mut s = craft_anything_engine::testing::session();
        let mut ai = crate::AiConfig::default();
        ai.upsert(crate::BackendEntry {
            config: crate::BackendConfig {
                name: "Local".into(),
                kind: crate::BackendKind::OpenaiCompatible,
                model: "qwen3:8b".into(),
                // Nothing listens there: the run only has to start and write its feed.
                base_url: Some("http://127.0.0.1:0/v1".into()),
                ssh_host: None,
                enabled: true,
            },
            options: Default::default(),
        });
        s.settings.ai = ai.to_table().unwrap();
        s.settings.save_to(&s.config_dir().join("config.toml")).unwrap();
        let e = Engine::shared(s, specs());
        let mut ws = Workspace::create(d.path(), "Notes", "A notes app", TargetRef::None).unwrap();
        ws.set_person(|m| {
            m.builder = Some("Claude".into());
            m.asset_budget_usd = 42.0;
            m.generate_assets = true;
        })
        .unwrap();
        ws.manifest.stack = "Godot".into();
        ws.save().unwrap();
        let ok = || CallOptions::new(Caller::Mcp).with_consent(Consent::Granted);
        let out =
            e.call("rebuild_start", json!({"project_folder": ws.root, "request": "add a jump", "rounds": 0, "backend": "Local"}), ok()).unwrap().to_json();
        assert_eq!(out["result"]["started"].as_bool(), Some(true), "{out}");
        let saved = Workspace::open(&ws.root).unwrap().manifest;
        assert_eq!(saved.builder.as_deref(), Some("Claude"), "the saved builder is kept");
        assert_eq!(saved.asset_budget_usd, 42.0, "the saved budget is kept");
        assert!(saved.generate_assets, "the saved asset setting is kept");
        assert_eq!(saved.stack, "Godot", "the saved stack is kept");
        let feed = craft_anything_engine::feed::load(&ws);
        assert!(
            feed.iter().any(|i| matches!(i, craft_anything_engine::feed::FeedItem::User(u) if u.text() == "add a jump")),
            "the request is the run's follow-up: {feed:?}"
        );
        let _ = e.call("rebuild_stop", json!({"project": ws.root}), ok());
    }

    /// Generated assets are paid from the person's keys: an MCP client or a coding agent starts a
    /// new project with them off (and is told), and can't turn them on for an existing one; the
    /// person still can.
    #[test]
    fn only_the_person_starts_a_project_with_generated_assets() {
        let d = tempfile::tempdir().unwrap();
        let mut s = craft_anything_engine::testing::session();
        let mut ai = crate::AiConfig::default();
        ai.upsert(crate::BackendEntry {
            config: crate::BackendConfig {
                name: "Local".into(),
                kind: crate::BackendKind::OpenaiCompatible,
                model: "qwen3:8b".into(),
                // Nothing listens there: the run only has to start.
                base_url: Some("http://127.0.0.1:0/v1".into()),
                ssh_host: None,
                enabled: true,
            },
            options: Default::default(),
        });
        s.settings.ai = ai.to_table().unwrap();
        s.settings.save_to(&s.config_dir().join("config.toml")).unwrap();
        let e = Engine::shared(s, specs());
        let start = |caller, n: usize| {
            let dir = d.path().join(n.to_string());
            std::fs::create_dir_all(&dir).unwrap();
            let p = json!({"request": "A snake game", "target": "-", "projects_dir": dir, "generate_assets": true, "rounds": 0, "backend": "Local"});
            let out = e.call("rebuild_start", p, CallOptions::new(caller).with_consent(Consent::Granted)).unwrap().to_json();
            let root = PathBuf::from(out["result"]["project"].as_str().unwrap());
            let _ = e.call("rebuild_stop", json!({"project": root}), CallOptions::new(Caller::Cli));
            (out, Workspace::open(&root).unwrap().manifest.generate_assets, root)
        };
        for (n, caller) in [Caller::Mcp, Caller::Agent].into_iter().enumerate() {
            let (out, saved, root) = start(caller, n);
            assert!(!saved, "{caller:?} can't turn generated assets on");
            assert!(out["result"]["generate_assets_note"].as_str().is_some_and(|n| n.contains("ignored")), "{out}");
            let again = json!({"project": root, "request": "add enemies", "generate_assets": true});
            assert!(e.call("rebuild_start", again, CallOptions::new(caller).with_consent(Consent::Granted)).is_err(), "nor on a follow-up");
            assert!(!Workspace::open(&root).unwrap().manifest.generate_assets);
        }
        let (out, saved, _) = start(Caller::Cli, 2);
        assert!(saved, "the person's choice is kept: {out}");
        assert!(out["result"].get("generate_assets_note").is_none());
    }

    #[test]
    fn a_disabled_or_unknown_backend_is_refused_before_the_tool_makes_a_project() {
        let d = tempfile::tempdir().unwrap();
        let mut s = craft_anything_engine::testing::session();
        s.settings.ai = toml::from_str("[[backends]]\nname = \"Off\"\nkind = \"anthropic\"\nmodel = \"claude-test\"\nenabled = false\n").unwrap();
        let e = Engine::shared(s, specs());
        let ok = || CallOptions::new(Caller::Cli).with_consent(Consent::Granted);
        for (backend, expected) in [("Off", "turned off"), ("No Such AI", "No AI backend named")] {
            let p = json!({"request": "A page", "target": "-", "projects_dir": d.path(), "backend": backend});
            let err = e.call("rebuild_start", p, ok()).unwrap_err();
            assert!(err.message.contains(expected), "{backend}: {err:?}");
            assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 0, "{backend}: a refused start must not make a project");
        }
    }

    /// A project's builder is chosen by name, a name it can't use is refused before anything is
    /// saved, and `default` gives it back to the app's own choice.
    #[test]
    fn a_project_keeps_the_builder_it_is_given() {
        let d = tempfile::tempdir().unwrap();
        let mut s = craft_anything_engine::testing::session();
        s.settings.ai = toml::from_str(
            "[[backends]]\nname = \"Claude\"\nkind = \"anthropic\"\nmodel = \"claude-test\"\n\
             [[backends]]\nname = \"Off\"\nkind = \"anthropic\"\nmodel = \"claude-test\"\nenabled = false\n",
        )
        .unwrap();
        let e = Engine::shared(s, specs());
        let ws = Workspace::create(d.path(), "Notes", "A notes app", TargetRef::None).unwrap();
        let call = |p: Value| e.call("project_builder_set", p, CallOptions::new(Caller::Cli)).map(|o| o.to_json()["result"].clone());

        // Nothing chosen yet: the app's own choice builds.
        let read = call(json!({"project": ws.root})).unwrap();
        assert_eq!((read["builder"].as_str(), read["builds"].as_str()), (None, Some("Claude")));

        // A name that can't build is refused, and the project keeps what it had.
        for (name, expected) in [("Off", "turned off"), ("No Such AI", "No AI backend named")] {
            let err = call(json!({"project": ws.root, "builder": name})).unwrap_err();
            assert!(err.message.contains(expected), "{name}: {err:?}");
            assert_eq!(Workspace::open(&ws.root).unwrap().manifest.builder, None, "{name}: nothing saved");
        }

        // A builder it can use is kept in the project.
        let set = call(json!({"project": ws.root, "builder": "Claude"})).unwrap();
        assert_eq!((set["builder"].as_str(), set["builds"].as_str()), (Some("Claude"), Some("Claude")));
        assert_eq!(Workspace::open(&ws.root).unwrap().manifest.builder.as_deref(), Some("Claude"));

        // `default` gives it back to the app's choice.
        let back = call(json!({"project": ws.root, "builder": "default"})).unwrap();
        assert_eq!((back["builder"].as_str(), back["builds"].as_str()), (None, Some("Claude")));
        assert_eq!(Workspace::open(&ws.root).unwrap().manifest.builder, None);
    }

    /// Clean room is the default mode, and this tool reads and writes only the project's own
    /// choice, so it runs there: the chosen builder is part of the project, not the target.
    #[test]
    fn a_builder_is_chosen_in_clean_room() {
        let d = tempfile::tempdir().unwrap();
        let mut s = craft_anything_engine::testing::session();
        s.settings.deep_mode = false;
        assert!(s.clean_room());
        s.settings.ai = toml::from_str("[[backends]]\nname = \"Claude\"\nkind = \"anthropic\"\nmodel = \"claude-test\"\n").unwrap();
        let e = Engine::shared(s, specs());
        let ws = Workspace::create(d.path(), "Notes", "A notes app", TargetRef::None).unwrap();
        let set = e
            .call("project_builder_set", json!({"project": ws.root, "builder": "Claude"}), CallOptions::new(Caller::Cli))
            .map(|o| o.to_json()["result"].clone())
            .unwrap();
        assert_eq!(set["builder"], "Claude");
        assert_eq!(Workspace::open(&ws.root).unwrap().manifest.builder.as_deref(), Some("Claude"));
    }

    /// With nothing able to build, the tool still reads the choice and still accepts `default`:
    /// the answer says no AI builds instead of failing after the project changed.
    #[test]
    fn a_project_with_no_builder_says_nothing_builds_and_still_resets() {
        let d = tempfile::tempdir().unwrap();
        let e = Engine::shared(craft_anything_engine::testing::session(), specs());
        let mut ws = Workspace::create(d.path(), "Notes", "A notes app", TargetRef::None).unwrap();
        ws.set_person(|m| m.builder = Some("Gone".into())).unwrap();
        let call = |p: Value| e.call("project_builder_set", p, CallOptions::new(Caller::Cli)).map(|o| o.to_json()["result"].clone());
        let read = call(json!({"project": ws.root})).unwrap();
        assert_eq!((read["builder"].as_str(), read["builds"].is_null()), (Some("Gone"), true), "{read}");
        let reset = call(json!({"project": ws.root, "builder": "default"})).unwrap();
        assert_eq!((reset["builder"].is_null(), reset["builds"].is_null()), (true, true), "{reset}");
        assert_eq!(Workspace::open(&ws.root).unwrap().manifest.builder, None);
    }

    /// #1102: a tool holds the session while it runs, so starting a build on an API backend must not
    /// ask for it again; over MCP the call waited on itself until the deadlock was broken.
    #[test]
    fn rebuild_start_on_an_api_backend_does_not_wait_on_its_own_session() {
        let d = tempfile::tempdir().unwrap();
        let mut s = craft_anything_engine::testing::session();
        let mut ai = crate::AiConfig::default();
        ai.upsert(crate::BackendEntry {
            config: crate::BackendConfig {
                name: "Local".into(),
                kind: crate::BackendKind::OpenaiCompatible,
                model: "qwen3:8b".into(),
                // Nothing listens there: the run only has to start, not to get an answer.
                base_url: Some("http://127.0.0.1:9/v1".into()),
                ssh_host: None,
                enabled: true,
            },
            options: Default::default(),
        });
        s.settings.ai = ai.to_table().unwrap();
        s.settings.save_to(&s.config_dir().join("config.toml")).unwrap();
        let e = Engine::shared(s, specs());
        let ws = Workspace::create(d.path(), "Notes", "A notes app", TargetRef::None).unwrap();
        let ok = || CallOptions::new(Caller::Mcp).with_consent(Consent::Granted);
        let (tx, rx) = std::sync::mpsc::channel();
        let (call, root) = (e.clone(), ws.root.clone());
        std::thread::spawn(move || {
            let _ = tx.send(call.call("rebuild_start", json!({"project": root, "request": "make it blue", "rounds": 0, "backend": "Local"}), ok()));
        });
        let started = rx.recv_timeout(std::time::Duration::from_secs(60)).expect("rebuild_start returned instead of waiting on its own session");
        assert!(started.is_ok(), "{:?}", started.err());
        let _ = e.call("rebuild_stop", json!({"project": ws.root}), ok());
    }

    /// A saved builder that is off is named in the start result, so MCP callers see the
    /// replacement too.
    #[cfg(unix)]
    #[test]
    fn rebuild_start_names_a_replaced_saved_builder() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let script = d.path().join("claude");
        std::fs::write(
            &script,
            "#!/bin/sh\ncat >/dev/null\nprintf '%s\\n' '{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"Made it blue.\"}]}}'\nprintf '%s\\n' '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"num_turns\":1}'\n",
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut s = craft_anything_engine::testing::session();
        let mut ai = crate::AiConfig::default();
        ai.upsert(crate::BackendEntry {
            config: crate::BackendConfig {
                name: "Off".into(),
                kind: crate::BackendKind::Anthropic,
                model: "claude-test".into(),
                base_url: None,
                ssh_host: None,
                enabled: false,
            },
            options: Default::default(),
        });
        ai.upsert(crate::BackendEntry {
            config: crate::BackendConfig {
                name: "Claude".into(),
                kind: crate::BackendKind::AgentCli,
                model: "claude-code".into(),
                base_url: None,
                ssh_host: None,
                enabled: true,
            },
            options: crate::BackendOptions { command: Some(script.display().to_string()), ..Default::default() },
        });
        s.settings.ai = ai.to_table().unwrap();
        // The tool runs with the session locked; save the same settings where its hub reads them.
        s.settings.save_to(&s.config_dir().join("config.toml")).unwrap();
        let e = Engine::shared(s, specs());
        let mut ws = Workspace::create(d.path(), "Notes", "A notes app", TargetRef::None).unwrap();
        ws.set_person(|m| m.builder = Some("Off".into())).unwrap();
        let ok = || CallOptions::new(Caller::Cli).with_consent(Consent::Granted);
        let out = e.call("rebuild_start", json!({"project": ws.root, "request": "make it blue", "rounds": 0}), ok()).unwrap().to_json();
        let notice = out["result"]["builder_notice"].as_str().unwrap_or_default();
        assert!(notice.contains("Off") && notice.contains("Claude"), "{out}");
        let _ = e.call("rebuild_stop", json!({"project": ws.root}), ok());
    }

    #[test]
    fn the_builder_asks_the_running_build_for_a_check_and_gets_its_report() {
        let d = tempfile::tempdir().unwrap();
        let e = Engine::shared(craft_anything_engine::testing::session(), specs());
        let ok = || CallOptions::new(Caller::Mcp);
        let ws = Workspace::create(d.path(), "Snake", "A snake game", TargetRef::None).unwrap();
        assert!(e.call("rebuild_check", json!({"project": ws.root, "wait_minutes": 0}), ok()).is_err(), "wait is checked");
        assert!(e.call("rebuild_check", json!({"project": d.path().join("nope")}), ok()).is_err(), "not a project");
        assert!(e.call("rebuild_check", json!({"wait_minutes": 1}), ok()).is_err(), "no project and no inbox to infer it from");
        // A stand-in for the run: answer the first check request with a report.
        let asks = Inbox::for_project(&ws, self_check::asks_dir(&ws.root));
        let answerer = std::thread::spawn(move || {
            for _ in 0..200 {
                if let Some(r) = asks.pending().first() {
                    asks.answer(&r.id, &Answer { text: Some("build: passed — Build succeeded.".into()), ..Default::default() }).unwrap();
                    return true;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            false
        });
        // The project comes from the tool server's inbox (<project>/inbox) when not given.
        e.session().ext.insert(Arc::new(InboxDir::new(ws.inbox_dir())));
        let v = e.call("rebuild_check", json!({"wait_minutes": 1}), ok()).unwrap().to_json();
        assert!(answerer.join().unwrap(), "the request reached checks/asks/");
        assert_eq!(v["result"]["report"], "build: passed — Build succeeded.");
        // A build running in this process can't answer a check asked from inside it.
        let _here = self_check::BuildingHere::new(&ws.root);
        let err = e.call("rebuild_check", json!({"project": ws.root}), ok()).err().unwrap();
        assert_eq!(err.code, ErrorCode::FeatureMissing);
    }

    #[test]
    fn a_consumed_check_report_survives_busy_or_replaced_marker_cleanup() {
        for cleanup in ["ready", "busy", "replaced"] {
            let directory = tempfile::tempdir().unwrap();
            let ws = Workspace::create_at(directory.path(), "Original", "Keep the completed report", TargetRef::None, None).unwrap();
            let asks = Inbox::for_project(&ws, self_check::asks_dir(&ws.root));
            let id = asks.post(craft_anything_engine::inbox::RequestKind::Question, "Check", "", Vec::new(), false, None).unwrap();
            asks.answer(&id, &Answer { text: Some("The completed check report.".into()), ..Default::default() }).unwrap();
            let answer = asks.try_wait(&id, Duration::from_secs(1), &|| false).unwrap();
            assert!(answer.is_some() && asks.pending().is_empty(), "the real wait has already consumed its saved report");
            assert!(!asks.dir().join(format!("{id}.answer.json")).exists());

            let replacement = if cleanup == "replaced" {
                ws.clone().delete().unwrap();
                Some(Workspace::create_at(&ws.root, "Replacement", "Keep this marker", TargetRef::None, None).unwrap())
            } else {
                None
            };
            let current = replacement.as_ref().unwrap_or(&ws);
            let mark = self_check::taken_mark(&current.root, &id).unwrap();
            std::fs::create_dir_all(mark.parent().unwrap()).unwrap();
            std::fs::write(&mark, b"keep unless reserved").unwrap();
            let manifest = std::fs::read(current.root.join(craft_anything_engine::workspace::MANIFEST)).unwrap();
            let copy = if cleanup == "busy" { Some(ws.identity().unwrap().reserve_exclusive().unwrap()) } else { None };
            let ToolOutput::Value(output) = finish_check(&ws, &id, answer, 1, &|| true).unwrap() else { panic!("a report is a value") };
            assert_eq!(output["report"], "The completed check report.", "{cleanup}: even cancellation cannot discard a consumed answer");
            if cleanup == "ready" {
                assert!(!mark.exists(), "ordinary cleanup removes the original marker");
            } else {
                assert_eq!(std::fs::read(&mark).unwrap(), b"keep unless reserved", "failed reservations cannot access the marker");
                let error = finish_check(&ws, &id, None, 1, &|| false).unwrap_err();
                assert_eq!(error.code, if cleanup == "busy" { ErrorCode::TimedOut } else { ErrorCode::FileChanged });
            }
            assert_eq!(std::fs::read(current.root.join(craft_anything_engine::workspace::MANIFEST)).unwrap(), manifest);
            drop(copy);
        }
    }

    #[test]
    fn a_check_reports_its_wait_error_before_marker_cleanup() {
        let directory = tempfile::tempdir().unwrap();
        let e = Engine::shared(craft_anything_engine::testing::session(), specs());
        let ws = Workspace::create(directory.path(), "Check", "Preserve the actual wait failure", TargetRef::None).unwrap();
        e.session().ext.insert(Arc::new(InboxDir::for_project(&ws)));
        let retained = Arc::new(Mutex::new(None));
        let retained_by_progress = retained.clone();
        let progress = move |_: craft_anything_engine::tool::Progress| {
            let asks = Inbox::for_project(&ws, self_check::asks_dir(&ws.root));
            let pending = asks.pending();
            assert_eq!(pending.len(), 1);
            let id = &pending[0].id;
            let published = Answer { text: Some("The published report.".into()), ..Default::default() };
            asks.answer_with(id, &published, "The published report.", |_, _, _| Ok(())).unwrap();
            let changed = serde_json::to_vec(&Answer { text: Some("A different report.".into()), ..Default::default() }).unwrap();
            let answer = asks.dir().join(format!("{id}.answer.json"));
            std::fs::write(&answer, &changed).unwrap();
            let mark = self_check::taken_mark(&ws.root, id).unwrap();
            std::fs::create_dir_all(mark.parent().unwrap()).unwrap();
            std::fs::write(&mark, b"cleanup has not run").unwrap();
            *retained_by_progress.lock().unwrap() = Some((mark, answer, changed));
        };
        let error = e.call("rebuild_check", json!({"wait_minutes": 1}), CallOptions::new(Caller::Mcp).with_progress(&progress)).unwrap_err();
        assert_eq!(error.code, ErrorCode::GarbledOutput, "the wait's receipt mismatch cannot become an unanswered check");
        assert!(error.message.contains("saved delivery record"), "{}", error.message);
        let retained = retained.lock().unwrap();
        let (mark, answer, changed) = retained.as_ref().unwrap();
        assert_eq!(std::fs::read(mark).unwrap(), b"cleanup has not run", "a wait failure must return before marker cleanup");
        assert_eq!(&std::fs::read(answer).unwrap(), changed, "the conflicting saved answer remains available for recovery");
    }

    #[test]
    fn a_delayed_check_cannot_adopt_the_replacement_of_its_bound_project() {
        let directory = tempfile::tempdir().unwrap();
        let e = Engine::shared(craft_anything_engine::testing::session(), specs());
        let old = Workspace::create_at(directory.path(), "Old", "Old project", TargetRef::None, None).unwrap();
        e.session().ext.insert(Arc::new(InboxDir::for_project(&old)));
        old.clone().delete().unwrap();
        let current = Workspace::create_at(directory.path(), "Current", "New project", TargetRef::None, None).unwrap();
        let manifest = std::fs::read(current.root.join(craft_anything_engine::workspace::MANIFEST)).unwrap();
        for params in [json!({"wait_minutes": 1}), json!({"project": current.root, "wait_minutes": 1})] {
            let cancel = CancelToken::default();
            // Bound the failing version too: a check that was incorrectly posted must not wait.
            let stop_token = cancel.clone();
            let stop = move |_: craft_anything_engine::tool::Progress| stop_token.cancel();
            let error = e.call("rebuild_check", params, CallOptions::new(Caller::Mcp).with_cancel(cancel.clone()).with_progress(&stop)).unwrap_err();
            assert_eq!(error.code, ErrorCode::FileChanged);
            assert!(error.message.contains("deleted, replaced"), "{}", error.message);
            assert!(!self_check::asks_dir(&current.root).exists(), "the stale server must not post a check to the new project");
        }
        assert_eq!(std::fs::read(current.root.join(craft_anything_engine::workspace::MANIFEST)).unwrap(), manifest);
    }

    #[test]
    fn a_check_reports_replacement_during_its_wait_without_removing_the_new_marker() {
        let directory = tempfile::tempdir().unwrap();
        let e = Engine::shared(craft_anything_engine::testing::session(), specs());
        let old = Workspace::create_at(directory.path(), "Original", "Original project", TargetRef::None, None).unwrap();
        e.session().ext.insert(Arc::new(InboxDir::for_project(&old)));
        let retained = Arc::new(Mutex::new(None));
        let retained_by_progress = retained.clone();
        let progress = move |_: craft_anything_engine::tool::Progress| {
            let asks = Inbox::for_project(&old, self_check::asks_dir(&old.root));
            let pending = asks.pending();
            assert_eq!(pending.len(), 1, "the check was posted before the lifecycle change");
            let id = &pending[0].id;
            old.clone().delete().unwrap();
            let current = Workspace::create_at(&old.root, "Replacement", "New project", TargetRef::None, None).unwrap();
            let mark = self_check::taken_mark(&current.root, id).unwrap();
            std::fs::create_dir_all(mark.parent().unwrap()).unwrap();
            std::fs::write(&mark, b"belongs to the replacement").unwrap();
            let manifest = std::fs::read(current.root.join(craft_anything_engine::workspace::MANIFEST)).unwrap();
            *retained_by_progress.lock().unwrap() = Some((current, mark, manifest));
        };
        let error = e.call("rebuild_check", json!({"wait_minutes": 1}), CallOptions::new(Caller::Mcp).with_progress(&progress)).unwrap_err();
        assert_eq!(error.code, ErrorCode::FileChanged, "a lifecycle failure is not an unanswered check: {}", error.message);
        let retained = retained.lock().unwrap();
        let (current, mark, manifest) = retained.as_ref().unwrap();
        assert_eq!(std::fs::read(mark).unwrap(), b"belongs to the replacement", "cleanup cannot remove another generation's marker");
        assert_eq!(&std::fs::read(current.root.join(craft_anything_engine::workspace::MANIFEST)).unwrap(), manifest);
    }

    #[test]
    fn a_stale_default_does_not_block_a_check_for_an_explicit_different_project() {
        for replaced in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let e = Engine::shared(craft_anything_engine::testing::session(), specs());
            let old = Workspace::create_at(&directory.path().join("old"), "Old", "Old project", TargetRef::None, None).unwrap();
            let other = Workspace::create_at(&directory.path().join("other"), "Other", "Other project", TargetRef::None, None).unwrap();
            e.session().ext.insert(Arc::new(InboxDir::for_project(&old)));
            old.clone().delete().unwrap();
            if replaced {
                Workspace::create_at(&old.root, "Replacement", "Replacement project", TargetRef::None, None).unwrap();
            }
            let asks = Inbox::for_project(&other, self_check::asks_dir(&other.root));
            let answerer = std::thread::spawn(move || {
                for _ in 0..200 {
                    if let Some(request) = asks.pending().first() {
                        asks.answer(&request.id, &Answer { text: Some("other project checked".into()), ..Default::default() }).unwrap();
                        return true;
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                false
            });
            let result = e.call("rebuild_check", json!({"project": other.root, "wait_minutes": 1}), CallOptions::new(Caller::Mcp));
            assert!(answerer.join().unwrap(), "the explicit destination receives its check despite the stale default");
            let output = result.unwrap().to_json();
            assert_eq!(output["result"]["report"], "other project checked");
            assert!(!self_check::asks_dir(&old.root).exists(), "the original or replacement default receives nothing");
        }
    }

    #[test]
    fn a_broken_default_identity_does_not_block_a_different_explicit_check() {
        let directory = tempfile::tempdir().unwrap();
        let e = Engine::shared(craft_anything_engine::testing::session(), specs());
        let bound = Workspace::create(directory.path(), "Bound", "Default project", TargetRef::None).unwrap();
        let other = Workspace::create(directory.path(), "Other", "Explicit project", TargetRef::None).unwrap();
        let manifest_path = bound.root.join(craft_anything_engine::workspace::MANIFEST);
        let manifest = std::fs::read(&manifest_path).unwrap();
        std::fs::write(&manifest_path, b"{incomplete").unwrap();
        let inbox = InboxDir::new(bound.inbox_dir());
        let error = inbox.inbox.project_identity().unwrap_err().code;
        e.session().ext.insert(Arc::new(inbox));
        std::fs::write(&manifest_path, &manifest).unwrap();

        // Repairing that pathname cannot make a server with an unproven binding adopt it.
        for params in [json!({"wait_minutes": 1}), json!({"project": bound.root, "wait_minutes": 1})] {
            let cancel = CancelToken::default();
            let stop_token = cancel.clone();
            let stop = move |_: craft_anything_engine::tool::Progress| stop_token.cancel();
            let result = e.call("rebuild_check", params, CallOptions::new(Caller::Mcp).with_cancel(cancel).with_progress(&stop));
            assert_eq!(result.unwrap_err().code, error);
            assert!(!self_check::asks_dir(&bound.root).exists());
        }

        let asks = Inbox::for_project(&other, self_check::asks_dir(&other.root));
        let answerer = std::thread::spawn(move || {
            for _ in 0..200 {
                if let Some(request) = asks.pending().first() {
                    asks.answer(&request.id, &Answer { text: Some("explicit project checked".into()), ..Default::default() }).unwrap();
                    return true;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            false
        });
        let result = e.call("rebuild_check", json!({"project": other.root, "wait_minutes": 1}), CallOptions::new(Caller::Mcp));
        assert!(answerer.join().unwrap(), "the explicit destination receives its check despite the broken default binding");
        assert_eq!(result.unwrap().to_json()["result"]["report"], "explicit project checked");
        assert_eq!(std::fs::read(&manifest_path).unwrap(), manifest);
        assert!(!self_check::asks_dir(&bound.root).exists(), "the broken default receives nothing");
    }

    /// A check the run took but didn't finish isn't reported as "no build is running", and the
    /// builder waits longer than the run's own limit on a check, so the run reports a stuck one.
    #[test]
    fn a_check_still_going_is_told_apart_from_no_build() {
        assert!(Duration::from_secs(d_wait_minutes() * 60) > self_check::SELF_CHECK_LIMIT);
        let root = Path::new("project");
        assert!(self_check::taken_mark(root, "1762700000000-42-1").is_some_and(|m| m.starts_with(self_check::asks_dir(root))));
        for bad in ["", "../../x", "..\\x", "c:x", "a/b"] {
            assert!(self_check::taken_mark(root, bad).is_none(), "{bad:?} would put the mark outside checks/asks/");
        }
        let going = unanswered(true, 35);
        assert_eq!(going.code, ErrorCode::TimedOut);
        assert!(going.message.contains("took the check") && !going.message.contains("No build is running"), "{}", going.message);
        let none = unanswered(false, 35);
        assert_eq!(none.code, ErrorCode::NotFound);
        assert!(none.message.contains("No build is running") && none.message.contains("35 minutes"), "{}", none.message);
    }
}
