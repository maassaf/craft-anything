//! `craft-anything-cli`: every tool as a subcommand, the MCP server, setup, doctor and headless chat.
//!
//! Exit codes: 0 success, 1 the operation failed (a structured error is printed), 2 usage error,
//! 130 interrupted.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

#[macro_use]
mod io;

mod ai_cmd;
mod error;
mod output;
mod rebuild_cmd;
mod setup_cmd;
mod tool_args;

use clap::{Parser, Subcommand};
use craft_anything_engine::project::{Project, Purpose};
use craft_anything_engine::{CallOptions, Caller, CancelToken, Consent, Engine, Requires, Session, Settings, ToolOutput};
use craft_anything_evidence::ToolError;
use error::UsageError;
pub use io::Io;
use output::Format;
use serde_json::{Value, json};
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Whether Ctrl-C was pressed during a run. Each run reads the one in its [`Context`], so an
/// interrupt belongs to the invocation it was sent to. The default is the process's own, which
/// the binary's Ctrl-C handler sets; a host or a test that wants its own gives a fresh one.
#[derive(Debug, Clone)]
pub struct Interrupt(Arc<AtomicBool>);

impl Interrupt {
    /// A flag of its own, not set.
    pub fn new() -> Self {
        Self(Arc::new(AtomicBool::new(false)))
    }

    /// The process's flag: what the binary's Ctrl-C handler sets and a default [`Context`] reads.
    pub fn process() -> Self {
        static PROCESS: std::sync::LazyLock<Interrupt> = std::sync::LazyLock::new(Interrupt::new);
        PROCESS.clone()
    }

    /// Mark the run as interrupted; true when it already was.
    pub fn signal(&self) -> bool {
        self.0.swap(true, Ordering::SeqCst)
    }

    pub fn is_set(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

impl Default for Interrupt {
    fn default() -> Self {
        Self::process()
    }
}

#[derive(Debug, Parser)]
#[command(
    name = "craft-anything-cli",
    version,
    propagate_version = true,
    about = "Craft Anything on the command line: every tool, the MCP server, setup and doctor."
)]
#[command(after_help = "Every tool is also a subcommand: `craft-anything-cli commands` lists them, `craft-anything-cli <tool> --help` shows its options.\n\
When a tool has its own --format option (core-target-open, ...), --format after the tool name goes to the tool; pick the output with --output-format (or --format before the tool name). `report` has no format option of its own: use `report --html` for HTML.\n\
`--json` before a tool name, or bare after it, means `--format json`; `--json '{..}'`, `--json=@file.json` or `--json -` after a tool name gives the tool's parameters. Each option may be given once (list options repeat), a value that starts with - is written `--option=-value`, and `--` ends the options.")]
pub struct Cli {
    /// Where state lives and whose home `setup` configures: this computer's, unless a test gives another.
    #[arg(skip)]
    pub context: Context,
    /// Output format. `--output-format` always means this, even after a tool that has its own `--format`.
    #[arg(long, global = true, value_enum, default_value_t = Format::Json, alias = "output-format")]
    pub format: Format,
    /// Shorthand for --format json.
    #[arg(long, global = true, conflicts_with = "format")]
    pub json: bool,
    /// A project folder (`*.cany`): evidence, memory and the journal are kept there. Created if missing.
    #[arg(long, global = true)]
    pub project: Option<PathBuf>,
    /// Allow tools that run code or change a device without asking.
    #[arg(long, global = true)]
    pub allow_run: bool,
    /// Deep mode for this run only: tools may read a target's code, files and page source.
    #[arg(long, global = true, conflicts_with = "clean_room")]
    pub deep: bool,
    /// Clean room for this run only, whatever Settings say: nothing inside a target is read.
    #[arg(long, global = true)]
    pub clean_room: bool,
    /// Print JSON on one line instead of indented.
    #[arg(long, global = true)]
    pub compact: bool,
    /// Print the log on stderr at this level and above. Written before the command name. A value
    /// is checked after parsing (`mcp` and the builder hook only warn about a bad variable).
    #[arg(long, value_parser = LogValue, env = "CRAFT_ANYTHING_LOG", value_name = "LEVEL")]
    pub log: Option<String>,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Run the MCP server on stdin/stdout.
    Mcp {
        /// List every tool instead of the Essentials plus enabled toolsets.
        #[arg(long)]
        all_tools: bool,
        /// Run in restricted mode for shared hosts: turn off machine-acting tools,
        /// and turn off web and capture tools by default.
        #[arg(long)]
        restricted: bool,
        /// Turn on web tools (web_site_open) in restricted mode.
        #[arg(long)]
        allow_web: bool,
        /// Turn on capture tools (web_site_capture, web_page_states_capture) in restricted mode.
        #[arg(long)]
        allow_capture: bool,
        /// A folder where questions and approvals for the person are posted (`core_person_ask`,
        /// `core_action_approve`); the Craft Anything app answers them.
        #[arg(long)]
        inbox: Option<PathBuf>,
        /// Target metadata from the desktop (JSON); repeat for each target, active target last.
        #[arg(long = "target")]
        targets: Vec<String>,
    },
    /// Connect Craft Anything to your coding-agent apps.
    Setup(setup_cmd::SetupArgs),
    /// Check the install, registrations, engines, AI backends and the MCP server.
    Doctor(setup_cmd::DoctorArgs),
    /// Remove Craft Anything's registrations and skill from agent apps.
    Uninstall(setup_cmd::UninstallArgs),
    /// List every tool.
    Commands,
    /// What this install can do: toolsets, tool availability, engines.
    Capabilities,
    /// Open a file and run a first look at it.
    Triage { path: String },
    /// Write a readable investigation report (Markdown or HTML) from findings and evidence.
    Report {
        /// Optional target to open first (its sha256 ties evidence to a file). Omit to report on
        /// the open project's memory and ledger.
        path: Option<String>,
        /// Write a self-contained HTML page instead of Markdown.
        #[arg(long)]
        html: bool,
        /// Write to this file instead of printing to stdout.
        #[arg(long)]
        out: Option<PathBuf>,
        /// Leave out the evidence-ledger appendix.
        #[arg(long)]
        no_evidence: bool,
    },
    /// Ask the AI agent a question about a target (streams to stdout).
    Chat(ai_cmd::ChatArgs),
    /// Study a website, app or game and have a coding agent rebuild it in a new project folder.
    Rebuild(rebuild_cmd::RebuildArgs),
    /// Manage AI backends.
    Ai {
        #[command(subcommand)]
        command: ai_cmd::AiCommand,
    },
    /// For a coding agent's hook, run after each of its tool calls: hand over the notes the person
    /// added while it works (printed as the hook's JSON; nothing when none wait).
    #[command(hide = true)]
    BuilderNotes { dir: PathBuf },
    /// Run a tool by name: `craft-anything-cli <tool> [path] [--key value] [--json '{..}' | @file.json | -]`.
    #[command(external_subcommand)]
    Tool(Vec<String>),
}

impl Cli {
    pub fn format(&self) -> Format {
        if self.json { Format::Json } else { self.format }
    }

    /// The mode `--deep` or `--clean-room` asks for, if either.
    pub fn deep_for_run(&self) -> Option<bool> {
        (self.deep || self.clean_room).then_some(self.deep)
    }
}

/// How much of the log goes to stderr.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum LogLevel {
    Off,
    Error,
    Warn,
    Info,
    Debug,
    Trace,
}

impl LogLevel {
    fn filter(self) -> log::LevelFilter {
        match self {
            Self::Off => log::LevelFilter::Off,
            Self::Error => log::LevelFilter::Error,
            Self::Warn => log::LevelFilter::Warn,
            Self::Info => log::LevelFilter::Info,
            Self::Debug => log::LevelFilter::Debug,
            Self::Trace => log::LevelFilter::Trace,
        }
    }
}

/// The levels `--log` lists in `--help` and the completions. Any text is accepted at parse time: the
/// value is checked afterwards, where it is known whether it came from the flag or from the
/// variable, and which command it is for.
#[derive(Debug, Clone, Copy)]
struct LogValue;

impl clap::builder::TypedValueParser for LogValue {
    type Value = String;

    fn parse_ref(&self, _: &clap::Command, _: Option<&clap::Arg>, value: &std::ffi::OsStr) -> Result<String, clap::Error> {
        Ok(value.to_string_lossy().into_owned())
    }

    fn possible_values(&self) -> Option<Box<dyn Iterator<Item = clap::builder::PossibleValue> + '_>> {
        Some(Box::new(<LogLevel as clap::ValueEnum>::value_variants().iter().filter_map(clap::ValueEnum::to_possible_value)))
    }
}

/// `--log`'s level, from the flag or from `CRAFT_ANYTHING_LOG`. An empty variable is unset
/// (RFC-0018 rule 1.7). `Err` is the message to print: a bad variable is named by the variable,
/// since the person never typed the flag.
fn resolve_log(matches: &clap::ArgMatches) -> Result<Option<LogLevel>, String> {
    let Some(value) = matches.get_one::<String>("log") else { return Ok(None) };
    let from_env = matches.value_source("log") == Some(clap::parser::ValueSource::EnvVariable);
    if from_env && value.trim().is_empty() {
        return Ok(None);
    }
    let valid = || {
        <LogLevel as clap::ValueEnum>::value_variants()
            .iter()
            .filter_map(clap::ValueEnum::to_possible_value)
            .map(|v| v.get_name().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    };
    match <LogLevel as clap::ValueEnum>::from_str(value, true) {
        Ok(level) => Ok(Some(level)),
        Err(_) if from_env => Err(format!("CRAFT_ANYTHING_LOG: invalid value '{value}' (expected one of {})", valid())),
        Err(_) => Err(format!("invalid value '{value}' for '--log <LEVEL>' (expected one of {})", valid())),
    }
}

/// The log sink of the binary: standard error of the process, at a level that can change.
struct ProcessLog(std::sync::atomic::AtomicUsize);

impl ProcessLog {
    const fn new() -> Self {
        Self(std::sync::atomic::AtomicUsize::new(0))
    }

    fn set(&self, level: log::LevelFilter) {
        self.0.store(level as usize, Ordering::SeqCst);
    }

    fn level(&self) -> usize {
        self.0.load(Ordering::SeqCst)
    }
}

impl log::Log for ProcessLog {
    fn enabled(&self, m: &log::Metadata<'_>) -> bool {
        (m.level() as usize) <= self.level()
    }

    fn log(&self, r: &log::Record<'_>) {
        if self.enabled(r.metadata()) {
            eprintln!("[{}] {}: {}", r.level(), r.target(), r.args());
        }
    }

    fn flush(&self) {}
}

static PROCESS_LOG: ProcessLog = ProcessLog::new();
/// Installs [`PROCESS_LOG`] once. A call that finds the install under way waits for it, so each
/// call then sets its level on the logger that is there.
static PROCESS_LOG_INSTALL: std::sync::Once = std::sync::Once::new();
/// Whether this process's logger is [`PROCESS_LOG`] (not one a host installed first).
static PROCESS_LOG_INSTALLED: AtomicBool = AtomicBool::new(false);

/// Send the log to the process's standard error at `level` (the log is process-wide, so this is
/// the binary's job: an embedding host sets [`Context::host_owns_logging`] and keeps its own). A
/// later call changes the level, `Off` included. If another logger was installed first, the log
/// stays with it and its level is left alone.
fn init_logging(level: Option<LogLevel>) {
    let filter = level.unwrap_or(LogLevel::Off).filter();
    PROCESS_LOG.set(filter);
    if filter != log::LevelFilter::Off {
        PROCESS_LOG_INSTALL.call_once(|| {
            if log::set_logger(&PROCESS_LOG).is_ok() {
                PROCESS_LOG_INSTALLED.store(true, Ordering::SeqCst);
            }
        });
    }
    if PROCESS_LOG_INSTALLED.load(Ordering::SeqCst) {
        log::set_max_level(filter);
    }
}

/// Print an error: the structured error on stdout, so a script can parse it, and `error: <message>`
/// on stderr. Exit code 1.
pub fn fail(io: &mut Io<'_>, e: &ToolError, f: Format) -> i32 {
    io.emit(&json!({"error": e}), f);
    io.error(&e.message);
    1
}

/// A usage error: `error: <message>` on stderr, exit code 2.
pub fn usage(io: &mut Io<'_>, e: impl Into<UsageError>) -> i32 {
    io.error(e.into());
    2
}

/// Where the CLI keeps its state and whose home `setup` configures. The default is this computer's
/// (`settings::config_dir()`, the real home, the system key store): a run behaves as it always did.
/// Tests give a folder of their own, so the commands that save settings, keys and client
/// configuration can run in-process without touching the person's setup.
#[derive(Debug, Clone, Default)]
pub struct Context {
    /// The settings folder (config.toml, ai-keys.toml, logs); `None`: `settings::config_dir()`.
    pub config_dir: Option<std::path::PathBuf>,
    /// The machine `setup`, `doctor` and `uninstall` configure; `None`: [`Host::current`].
    pub host: Option<craft_anything_setup::Host>,
    /// The program and arguments `setup` registers with each client; `None`: this computer's
    /// `craft-anything-cli mcp` ([`craft_anything_setup::default_command`]).
    pub mcp_command: Option<Vec<String>>,
    /// What standard input holds, for the commands that read answers or a key from it; `None`:
    /// the real standard input.
    pub stdin: Option<Stdin>,
    /// What a search of this computer for AIs (keys, local servers, coding-agent apps) finds; `None`:
    /// search. A test gives a fixed answer, so what it checks does not depend on what is installed.
    pub detected: Option<craft_anything_ai::detect::Detection>,
    /// Ctrl-C for this run: the process's own by default, which the binary signals. A host that
    /// runs several commands gives each its own, so one's interrupt does not end the next.
    pub interrupt: Interrupt,
    /// Leave the log to the host. By default `--log` / `CRAFT_ANYTHING_LOG` install a logger that
    /// writes to the process's standard error, the way the binary always did; an embedding host
    /// that has its own logger (or wants its diagnostics elsewhere) sets this, and the value is
    /// still checked but no logger is installed or changed.
    pub host_owns_logging: bool,
    /// Whether this run is the binary's, so `mcp` may serve the process's own standard input and
    /// output. The binary sets it; a host that calls [`run`] gets its writers, not the process's
    /// stdio, so `mcp` is refused there.
    pub process_stdio: bool,
}

/// A fixed standard input, read once from the front.
#[derive(Debug, Clone, Default)]
pub struct Stdin(Arc<craft_anything_platform::sync::Mutex<std::io::Cursor<Vec<u8>>>>);

impl Stdin {
    pub fn new(text: &str) -> Self {
        Self(Arc::new(craft_anything_platform::sync::Mutex::new(std::io::Cursor::new(text.as_bytes().to_vec()))))
    }
}

impl Context {
    /// Whether answers can be asked for: a fixed input always can; the real one only on a terminal.
    pub fn can_ask(&self) -> bool {
        use std::io::IsTerminal as _;
        self.stdin.is_some() || (std::io::stdin().is_terminal() && std::io::stderr().is_terminal())
    }

    /// One line of input (without its end), empty at the end of the input.
    pub fn read_line(&self) -> String {
        use std::io::BufRead as _;
        let mut s = String::new();
        let _ = match &self.stdin {
            Some(fixed) => fixed.0.lock().map_or(Ok(0), |mut c| c.read_line(&mut s)),
            None => std::io::stdin().lock().read_line(&mut s),
        };
        s.trim_end_matches(['\r', '\n']).to_string()
    }

    /// Up to `limit` bytes of input, to its end.
    pub fn read_to_string(&self, limit: u64) -> std::io::Result<String> {
        use std::io::Read as _;
        let mut s = String::new();
        match &self.stdin {
            Some(fixed) => match fixed.0.lock() {
                Ok(mut c) => (&mut *c).take(limit).read_to_string(&mut s)?,
                Err(_) => 0,
            },
            None => std::io::stdin().take(limit).read_to_string(&mut s)?,
        };
        Ok(s)
    }

    /// The settings folder this run uses.
    pub fn config_dir(&self) -> std::path::PathBuf {
        self.config_dir.clone().unwrap_or_else(craft_anything_engine::settings::config_dir)
    }

    /// The machine setup works on.
    pub fn host(&self) -> craft_anything_setup::Host {
        self.host.clone().unwrap_or_else(craft_anything_setup::Host::current)
    }

    /// What `setup` registers.
    pub fn mcp_command(&self) -> Result<Vec<String>, ToolError> {
        match &self.mcp_command {
            Some(command) => Ok(command.clone()),
            None => craft_anything_setup::default_command(),
        }
    }

    /// The API keys: the system store, or a file in the settings folder when one was given.
    pub fn key_store(&self) -> craft_anything_ai::KeyStore {
        match &self.config_dir {
            Some(dir) => craft_anything_ai::KeyStore::file_only(dir.join("ai-keys.toml")),
            None => craft_anything_ai::KeyStore::system(),
        }
    }

    /// What there is to add, and what a search could not answer: the fixed answer if one was
    /// given, else a search of this computer; either way without what `hub` already has set up.
    pub fn detect_report(&self, hub: &craft_anything_ai::AiHub) -> craft_anything_ai::detect::Detection {
        match &self.detected {
            Some(fixed) => {
                let mut report = fixed.clone();
                report.found = craft_anything_ai::leave_out_set_up(report.found, &hub.backends());
                report
            }
            None => hub.detect_report(),
        }
    }

    /// An AI hub over `engine`, with this run's settings file and keys.
    pub fn hub(&self, engine: Arc<Engine>) -> craft_anything_ai::AiHub {
        match &self.config_dir {
            Some(dir) => craft_anything_ai::AiHub::with_stores(engine, dir.join("config.toml"), self.key_store()),
            None => craft_anything_ai::AiHub::new(engine),
        }
    }
}

/// The engine with settings loaded, the run's mode, and the project (if any) opened.
pub fn make_engine(project: Option<&Path>, deep_for_run: Option<bool>) -> Result<Arc<Engine>, ToolError> {
    make_engine_in(&Context::default(), project, deep_for_run)
}

/// [`make_engine`] over `context`'s settings folder.
pub fn make_engine_in(context: &Context, project: Option<&Path>, deep_for_run: Option<bool>) -> Result<Arc<Engine>, ToolError> {
    craft_anything_platform::sync::start_watchdog(context.config_dir().join("logs"));
    let mut session = match &context.config_dir {
        // Folders the settings don't name stay inside it too, like `Session::isolated`: nothing a
        // run makes lands in the person's own projects or engine folders.
        Some(dir) => {
            let mut settings = Settings::load_from(&dir.join("config.toml"));
            settings.projects_dir.get_or_insert_with(|| dir.join("projects"));
            settings.engines.store_dir.get_or_insert_with(|| dir.join("engines"));
            Session::for_a_run_from(settings, Some(dir.clone()), None)
        }
        None => Session::new(Settings::load()),
    };
    // A coding agent the app started runs in the mode its run was started in (see `deep_refusal_notice`).
    let agent_env = std::env::var_os(craft_anything_engine::AGENT_ENV);
    session.deep_for_run = craft_anything_engine::cli_run_mode(agent_env.as_deref(), deep_for_run).deep_for_run;
    if let Some(dir) = project {
        session.open_project(open_or_create_project(dir)?)?;
    }
    let plugins = craft_anything_engine::plugins::install(&mut session);
    let mut layer_tools = craft_anything_ai::tools();
    layer_tools.extend(craft_anything_setup::tools::specs());
    Ok(Engine::shared_with(session, layer_tools, plugins))
}

fn open_or_create_project(dir: &Path) -> Result<Project, ToolError> {
    let dir = std::path::absolute(dir).map_err(|e| ToolError::io(dir.display(), e))?;
    if dir.join("project.toml").is_file() {
        return Project::open(&dir);
    }
    let name = dir.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "project".into());
    Project::create(&dir, &name, Purpose::default())
}

pub fn call_options(cli: &Cli, cancel: &CancelToken) -> CallOptions<'static> {
    let consent = if cli.allow_run { Consent::Granted } else { Consent::NotAsked };
    CallOptions::new(caller()).with_consent(consent).with_cancel(cancel.clone())
}

/// The person, unless a coding agent Craft Anything started is running this CLI (it then calls
/// tools as an agent, which can't loosen a project's approvals).
fn caller() -> Caller {
    if std::env::var_os(craft_anything_engine::AGENT_ENV).is_some() { Caller::Agent } else { Caller::Cli }
}

/// Whether `--allow-run`, when `asked` for, holds for `caller`. It is the person's OK for tools that
/// run code or change this computer, so a coding agent running this CLI can't give it to itself: for
/// an agent the flag does nothing, and the agent is told so on stderr.
fn allow_run_for(io: &mut Io<'_>, caller: Caller, asked: bool) -> bool {
    if asked && caller == Caller::Agent {
        errln!(
            io,
            "craft-anything-cli: --allow-run is ignored: a coding agent started by Craft Anything is running this command, and only the person can allow tools that run code or change this computer. Ask the person to approve it in the app, or to run the command themselves."
        );
        return false;
    }
    asked
}

/// Tells a coding agent Craft Anything started, on stderr, that `--deep` is ignored: its run stays in
/// Clean room. Said once per command by the caller that parsed the `--deep`.
fn deep_refusal_notice(io: &mut Io<'_>, asked: Option<bool>) {
    let agent_env = std::env::var_os(craft_anything_engine::AGENT_ENV);
    if craft_anything_engine::cli_run_mode(agent_env.as_deref(), asked).deep_refused {
        errln!(
            io,
            "craft-anything-cli: --deep is ignored: a coding agent started by Craft Anything is running this command in a Clean room run, so it stays in Clean room. The person can start a Deep run in the app."
        );
    }
}

/// A cancel token that trips on Ctrl-C of this run, and the thread that watches for it. The thread
/// ends when this is dropped (a command returning, by whatever path), so a host that runs many
/// commands does not collect watchers.
pub struct InterruptWatch {
    token: CancelToken,
    stop: Option<std::sync::mpsc::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl std::ops::Deref for InterruptWatch {
    type Target = CancelToken;

    fn deref(&self) -> &CancelToken {
        &self.token
    }
}

impl Drop for InterruptWatch {
    fn drop(&mut self) {
        // Dropping the sender wakes the watcher at once.
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Tell the user Ctrl-C won't cancel because the watcher thread couldn't start. Best effort.
fn report_watcher_failure(io: &mut Io<'_>, e: &std::io::Error) {
    io.warning(format!("couldn't start the Ctrl-C watcher, so Ctrl-C won't cancel: {e}"));
}

pub fn interrupt_token(io: &mut Io<'_>, context: &Context) -> InterruptWatch {
    let token = CancelToken::default();
    let (stop, stopped) = std::sync::mpsc::channel::<()>();
    let (t, interrupt) = (token.clone(), context.interrupt.clone());
    let spawned = std::thread::Builder::new().name("ctrl-c-watch".into()).spawn(move || {
        while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) = stopped.recv_timeout(std::time::Duration::from_millis(50)) {
            if interrupt.is_set() {
                t.cancel();
                break;
            }
        }
    });
    let thread = match spawned {
        Ok(thread) => Some(thread),
        // Without the watcher, Ctrl-C can't cancel this command; say so, and carry on.
        Err(e) => {
            report_watcher_failure(io, &e);
            None
        }
    };
    InterruptWatch { token, stop: Some(stop), thread }
}

/// The clap command: what `--help`, the completions and the man pages are made of.
pub fn command() -> clap::Command {
    <Cli as clap::CommandFactory>::command()
}

/// Run the command line `args` (the program name first), writing results to `out` and errors,
/// warnings and progress to `err`. Returns the exit code: 0, 1 when the command failed, 2 for a
/// usage error, 130 when Ctrl-C ended it.
pub fn run<I, T>(args: I, out: &mut dyn Write, err: &mut dyn Write) -> i32
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    run_in(args, out, err, Context::default())
}

/// [`run`] over `context`: the same command line, with state kept where the context says.
///
/// `mcp` serves the process's own standard input and output, so it is refused unless the context is
/// the binary's ([`Context::process_stdio`]), and also when the context gives a fixed input.
pub fn run_in<I, T>(args: I, out: &mut dyn Write, err: &mut dyn Write, context: Context) -> i32
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let mut io = Io::new(out, err);
    let interrupt = context.interrupt.clone();
    let args: Vec<OsString> = args.into_iter().map(Into::into).collect();
    let code = run_args(&mut io, &args, context);
    // Output the caller was meant to get is missing: not a success, whatever the command thought.
    let code = if code == 0 && io.failed() { 1 } else { code };
    if interrupt.is_set() { 130 } else { code }
}

fn run_args(io: &mut Io<'_>, args: &[OsString], context: Context) -> i32 {
    let matches = match command().try_get_matches_from(args) {
        Ok(m) => m,
        Err(e) if !e.use_stderr() => {
            io.raw(&e.render().to_string());
            return 0;
        }
        Err(e) => {
            io.err_raw(&e.render().to_string());
            return 2;
        }
    };
    let mut cli = match <Cli as clap::FromArgMatches>::from_arg_matches(&matches) {
        Ok(c) => c,
        Err(e) => {
            io.err_raw(&e.render().to_string());
            return 2;
        }
    };
    // A bad `CRAFT_ANYTHING_LOG` must not stop what runs unattended: the MCP server and the hook
    // that runs after every tool call of a builder carry on, with logging off. Everywhere else,
    // and for a bad `--log`, it is a usage error.
    let log = match resolve_log(&matches) {
        Ok(level) => level,
        Err(message)
            if matches!(matches.subcommand_name(), Some("mcp" | "builder-notes"))
                && matches.value_source("log") == Some(clap::parser::ValueSource::EnvVariable) =>
        {
            io.warning(format!("{message}; logging stays off"));
            None
        }
        Err(message) => return usage(io, UsageError::Log(message)),
    };
    cli.context = context;
    io.pretty = !cli.compact;
    cli.allow_run = allow_run_for(io, caller(), cli.allow_run);
    deep_refusal_notice(io, cli.deep_for_run());
    if !cli.context.host_owns_logging {
        init_logging(log);
    }
    dispatch(io, cli)
}

#[cfg(test)]
mod tests;

fn dispatch(io: &mut Io<'_>, cli: Cli) -> i32 {
    let f = cli.format();
    match &cli.command {
        // Runs after every tool call of a builder: no engine, nothing but the hook's JSON on stdout.
        Command::BuilderNotes { dir } => {
            use craft_anything_ai::rebuild::notes;
            // The notes are claimed before this writes: a payload that does not reach the hook is a
            // failed run, a closed pipe included, so the hook never reports success for lost notes.
            match notes::hook_output(&notes::claim(dir)) {
                Some(out) if !io.line_written(&out) => 1,
                _ => 0,
            }
        }
        Command::Mcp { all_tools, restricted, allow_web, allow_capture, inbox, targets } => {
            // The server reads the process's standard input and answers on its standard output
            // (the binary's, protocol only): a given input would be ignored and the real one waited on.
            if !cli.context.process_stdio || cli.context.stdin.is_some() {
                return usage(io, UsageError::McpNeedsProcessStdio);
            }
            let engine = match make_engine_in(&cli.context, cli.project.as_deref(), cli.deep_for_run()) {
                Ok(e) => e,
                Err(e) => {
                    errln!(io, "craft-anything mcp: {}", e.message);
                    return 1;
                }
            };
            if let Some(dir) = inbox {
                engine.session().ext.insert(Arc::new(craft_anything_engine::inbox::InboxDir(dir.clone())));
                // A builder can generate game assets with the person's keys (one per asset
                // provider), read here from the keychain so none appears on a command line or in
                // a log.
                let providers = engine.session().ext.get::<craft_anything_engines::assets::AssetProviders>().map(|p| p.as_ref().clone()).unwrap_or_default();
                let keys = craft_anything_ai::keys::asset_keys(&cli.context.key_store(), &providers);
                engine.session().ext.insert(Arc::new(keys));
            }
            let mut opts = craft_anything_mcp::ServerOptions::from_env();
            // Share target metadata without reading original files in Clean room.
            let targets: Result<Vec<craft_anything_engine::target::TargetContext>, _> = targets.iter().map(|target| serde_json::from_str(target)).collect();
            let restored = targets
                .map_err(|error| ToolError::invalid(format!("Invalid shared target: {error}")))
                .and_then(|targets| engine.session().restore_targets(&targets));
            if let Err(error) = restored {
                errln!(io, "craft-anything mcp: {}", error.message);
                return 1;
            }
            opts.all_tools |= *all_tools;
            opts.restricted |= *restricted;
            opts.allow_web |= *allow_web;
            opts.allow_capture |= *allow_capture;
            opts.allow_run = cli.allow_run;
            match craft_anything_mcp::serve_stdio(engine, opts) {
                Ok(()) => 0,
                Err(e) => {
                    errln!(io, "craft-anything mcp: {e}");
                    1
                }
            }
        }
        Command::Setup(a) => setup_cmd::setup(io, &cli.context, a, f),
        Command::Doctor(a) => setup_cmd::doctor(io, &cli.context, a, f),
        Command::Uninstall(a) => setup_cmd::uninstall(io, &cli.context, a, f),
        Command::Commands => commands(io, &cli.context, f),
        Command::Capabilities => capabilities(io, &cli, f),
        Command::Triage { path } => triage(io, &cli, path, f),
        Command::Report { path, html, out, no_evidence } => {
            report(io, &cli, path.as_deref(), if *html { "html" } else { "markdown" }, out.as_deref(), *no_evidence, f)
        }
        Command::Chat(a) => ai_cmd::chat(io, &cli, a),
        Command::Rebuild(a) => rebuild_cmd::rebuild(io, &cli, a),
        Command::Ai { command } => ai_cmd::ai(io, &cli, command, f),
        Command::Tool(args) => tool(io, &cli, args, f),
    }
}

fn commands(io: &mut Io<'_>, context: &Context, f: Format) -> i32 {
    // The same engine every command gets: settings, the AI layer's tools and plugins.
    let engine = match make_engine_in(context, None, None) {
        Ok(e) => e,
        Err(e) => return fail(io, &e, f),
    };
    if f == Format::Json || f == Format::Jsonl {
        let v: Vec<Value> = engine
            .registry()
            .all()
            .iter()
            .map(|s| json!({"command": s.cli_name(), "tool": s.id, "toolset": s.toolset.id(), "title": s.title, "summary": s.summary, "needs_target": s.requires == Requires::Target}))
            .collect();
        io.emit(&Value::Array(v), f);
    } else {
        for t in engine.registry().toolsets() {
            let specs: Vec<_> = engine.registry().in_toolset(t).collect();
            if specs.is_empty() {
                continue;
            }
            io.line(&format!("{}:", t.title()));
            for s in specs {
                io.line(&format!("  {:<34} {}", s.cli_name(), s.title));
            }
        }
    }
    0
}

fn capabilities(io: &mut Io<'_>, cli: &Cli, f: Format) -> i32 {
    let engine = match make_engine_in(&cli.context, cli.project.as_deref(), cli.deep_for_run()) {
        Ok(e) => e,
        Err(e) => return fail(io, &e, f),
    };
    let session = engine.session();
    let toolsets: Vec<Value> = engine
        .registry()
        .toolsets()
        .iter()
        .map(|t| {
            let tools: Vec<Value> = engine
                .registry()
                .in_toolset(*t)
                .map(|s| {
                    let a = engine.availability(s, &session);
                    // Before anything is open a target tool is still offered (needs_target says what
                    // it waits for), but not one the mode refuses (#249).
                    let refused = session.clean_room() && !craft_anything_engine::clean_room::allows(s.id);
                    let waived = s.requires == Requires::Target && !refused;
                    json!({"tool": s.id, "available": a.available || waived, "needs_target": s.requires == Requires::Target, "reason": if waived { None } else { a.reason }})
                })
                .collect();
            json!({"id": t.id(), "title": t.title(), "tools": tools})
        })
        .collect();
    let engines: Vec<Value> = craft_anything_engines::ENGINES
        .iter()
        .map(|e| {
            let found = session.settings.engine_path(e.id);
            json!({"id": e.id, "name": e.name, "needed_for": e.needed_for, "found": found.is_some(), "path": found, "installable_here": e.host_pin().is_some()})
        })
        .collect();
    io.emit(
        &json!({
            "version": env!("CARGO_PKG_VERSION"),
            "analysis_mode": if session.clean_room() { "clean-room" } else { "deep" },
            "tools": engine.registry().len(),
            "toolsets": toolsets,
            "engines": engines,
            "host": craft_anything_evidence::host_triple(),
        }),
        f,
    );
    0
}

/// open → op → close for one target. `open` carries extra `core_target_open` params (raw-binary
/// architecture and entry point, a forced format, a Deep language pin).
fn with_target(
    engine: &Engine,
    cli: &Cli,
    cancel: &CancelToken,
    path: &str,
    open: &serde_json::Map<String, Value>,
    op: impl FnOnce() -> Result<ToolOutput, ToolError>,
) -> Result<ToolOutput, ToolError> {
    let abs = std::path::absolute(path).map_err(|e| ToolError::io(path, e))?;
    let mut params = open.clone();
    params.insert("path".into(), json!(abs));
    engine.call("core_target_open", Value::Object(params), call_options(cli, cancel))?;
    let out = op();
    let _ = engine.call("core_target_close", json!({}), call_options(cli, cancel));
    out
}

fn triage(io: &mut Io<'_>, cli: &Cli, path: &str, f: Format) -> i32 {
    let engine = match make_engine_in(&cli.context, cli.project.as_deref(), cli.deep_for_run()) {
        Ok(e) => e,
        Err(e) => return fail(io, &e, f),
    };
    let cancel = interrupt_token(io, &cli.context);
    let tool = ["core_target_triage", "core_overview_show"].into_iter().find(|t| engine.registry().get(t).is_some());
    let r = with_target(&engine, cli, &cancel, path, &Default::default(), || match tool {
        Some(t) => engine.call(t, json!({}), call_options(cli, &cancel)),
        None => {
            let mut v = engine.call("core_session_show", json!({}), call_options(cli, &cancel))?.to_json();
            if let Some(m) = v.as_object_mut() {
                m.insert("note".into(), json!("No triage tool is registered in this build yet; showing what was opened."));
            }
            Ok(ToolOutput::Value(v))
        }
    });
    match r {
        Ok(out) => {
            io.emit(&out.to_json(), f);
            0
        }
        Err(e) => fail(io, &e, f),
    }
}

fn report(io: &mut Io<'_>, cli: &Cli, path: Option<&str>, format: &str, out_file: Option<&Path>, no_evidence: bool, f: Format) -> i32 {
    let engine = match make_engine_in(&cli.context, cli.project.as_deref(), cli.deep_for_run()) {
        Ok(e) => e,
        Err(e) => return fail(io, &e, f),
    };
    let cancel = interrupt_token(io, &cli.context);
    // The report tool writes the file itself when given an absolute path; otherwise it returns the
    // text and we print it (raw, so the Markdown/HTML is usable directly).
    let out_abs = match out_file {
        Some(p) => match std::path::absolute(p) {
            Ok(a) => Some(a),
            Err(e) => return fail(io, &ToolError::io(p.display(), e), f),
        },
        None => None,
    };
    let mut params = json!({"format": format, "include_evidence": !no_evidence});
    if let (Some(a), Some(m)) = (&out_abs, params.as_object_mut()) {
        m.insert("path".into(), json!(a));
    }
    let run = || engine.call("core_report_write", params.clone(), call_options(cli, &cancel));
    let result = match path {
        Some(p) => with_target(&engine, cli, &cancel, p, &Default::default(), run),
        None => run(),
    };
    match result {
        Ok(output) => {
            let v = output.to_json();
            match (out_abs, v["result"]["report"].as_str()) {
                // Printed report: emit the raw text so it can be piped to a file or viewer.
                (None, Some(text)) => io.line(text),
                // Wrote a file (or an unexpected shape): show the structured result.
                _ => io.emit(&v, f),
            }
            0
        }
        Err(e) => fail(io, &e, f),
    }
}

/// Runs `craft-anything-cli <tool> [options] [arguments]`. The global flags written after the tool's name are
/// read first, so the engine is built with them; tool_args then checks every word against the tool's schema
/// (and takes `--project`, and a bare `--json`, itself) before anything runs.
fn tool(io: &mut Io<'_>, cli: &Cli, args: &[String], f: Format) -> i32 {
    let Some((name, rest)) = args.split_first() else { return usage(io, UsageError::MissingCommand) };
    let mut f = f;
    let (mut allow_run_after, mut deep, mut clean_room, mut compact_after) = (false, cli.deep, cli.clean_room, false);
    let mut it = rest.iter().peekable();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--" => break,
            "--allow-run" => allow_run_after = true,
            "--deep" => deep = true,
            "--clean-room" => clean_room = true,
            "--compact" => compact_after = true,
            // Bare, `--json` is the shorthand for `--format json`; with parameters after it (`{`, `@file` or
            // `-`) it is the tool's own `--json`, which tool_args reads.
            "--json" if it.peek().is_none_or(|n| !tool_args::is_json_params(n)) => f = Format::Json,
            _ => {}
        }
    }
    // The engine first (tools from higher layers are only known through it), with the project
    // given before the tool name.
    if deep && clean_room {
        return usage(io, UsageError::DeepAndCleanRoom);
    }
    // The flags given before the tool name were settled by `run_args`; these came after it.
    if deep && !cli.deep {
        deep_refusal_notice(io, Some(true));
    }
    let allow_run = cli.allow_run || allow_run_for(io, caller(), allow_run_after);
    // `--compact` after the tool name is the global flag too, unless the tool has an option of that
    // name (settled below). Set now, so that an engine that fails to start prints compact as well.
    io.pretty = !(cli.compact || compact_after);
    let mut cli = Cli {
        format: f,
        json: false,
        project: cli.project.clone(),
        allow_run,
        deep,
        clean_room,
        compact: cli.compact,
        log: cli.log.clone(),
        command: Command::Commands,
        context: cli.context.clone(),
    };
    let project_before = cli.project.clone();
    let mut engine = match make_engine_in(&cli.context, cli.project.as_deref(), cli.deep_for_run()) {
        Ok(e) => e,
        Err(e) => return fail(io, &e, f),
    };
    let Some(spec) = engine.registry().get(name).copied() else {
        return usage(io, UsageError::UnknownCommand(name.clone()));
    };
    let schema = engine.registry().input_schema(&spec);
    let takes_compact = schema.pointer("/properties/compact").is_some();
    io.pretty = !(cli.compact || (compact_after && !takes_compact));
    let inv = match tool_args::parse(&spec, &schema, rest) {
        Ok(i) => i,
        Err(e) => return usage(io, e),
    };
    if inv.version {
        io.line(&format!("craft-anything-cli {} {}", spec.cli_name(), env!("CARGO_PKG_VERSION")));
        return 0;
    }
    if inv.help {
        io.line(&tool_args::help(&spec, &schema));
        return 0;
    }
    if let Some(v) = &inv.output_format {
        match <Format as clap::ValueEnum>::from_str(v, true) {
            Ok(v) => f = v,
            Err(_) => return usage(io, UsageError::OutputFormat),
        }
    }
    // A `--project` after the tool name opens that project, but only now that its options have checked out.
    if let Some(dir) = &inv.project {
        cli.project = Some(PathBuf::from(dir));
    }
    if cli.project.as_deref() != project_before.as_deref() {
        engine = match make_engine_in(&cli.context, cli.project.as_deref(), cli.deep_for_run()) {
            Ok(e) => e,
            Err(e) => return fail(io, &e, f),
        };
    }
    let cli = &cli;
    let cancel = interrupt_token(io, &cli.context);
    let result = match (&inv.open_path, spec.requires) {
        (Some(path), _) => with_target(&engine, cli, &cancel, path, &inv.open_params, || engine.call(spec.id, inv.params.clone(), call_options(cli, &cancel))),
        (None, Requires::Target) => {
            return usage(io, UsageError::NeedsTarget { command: spec.cli_name().to_string() });
        }
        (None, _) => engine.call(spec.id, inv.params.clone(), call_options(cli, &cancel)),
    };
    match result {
        Ok(out) => {
            io.emit(&out.to_json(), f);
            0
        }
        Err(e) => fail(io, &e, f),
    }
}
