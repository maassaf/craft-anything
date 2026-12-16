//! The Craft Anything egui interface: Simple mode (make something from a prompt, or ask about a
//! target) and Advanced mode (the full workbench). Both drive the same engine.
//!
//! Threading: the UI thread never waits. Engine tools, AI detection, file dialogs and file writes
//! run on worker threads ([`jobs`]) and come back through a channel that is drained once per
//! frame. The session lock is only ever taken with `Engine::try_session` from here, so a long tool
//! holding it never freezes a frame; the last snapshot ([`SessionView`]) is shown meanwhile.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod activity_box;
pub mod approvals;
pub mod builders;
pub mod chat;
pub mod demo;
pub mod detect_tabs;
pub mod engine_ui;
pub mod evidence_ui;
pub mod first_run;
pub mod folders;
pub mod game_files;
pub mod glossary;
pub mod home;
pub mod i18n;
mod icon_data;
pub mod icons;
pub mod jobs;
pub mod just_ask;
pub mod make;
pub mod manage;
#[cfg(target_os = "macos")]
pub mod menu;
pub mod model_pick;
pub mod palette;
pub mod paste;
pub mod pins;
pub mod project;
pub mod prompt_box;
pub mod raw_view;
pub mod report;
mod requests_ui;
pub mod schema_form;
pub mod settings_ui;
pub mod sidebar;
pub mod slash;
pub mod state;
pub mod theme;
pub mod titlebar;
pub mod usage;
pub mod widgets;
pub mod workbench;

use craft_anything_ai::{AgentEvent, AiHub, BackendConfig, BackendEntry, BackendOptions, Conversation, Detected};
use craft_anything_engine::evidence::{ErrorCode, Evidence, ToolError, Unknown};
use craft_anything_engine::tools::site_sign_in::{self, SIGN_IN_TOOL, SIGN_OUT_TOOL};
use craft_anything_engine::{CallOptions, Caller, Consent, Effects, Engine, Mode, Settings, TargetKind, ToolOutput, clean_room};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use state::{CenterTab, ChatItem, ConsentAnswer, Fill, GameJob, RailKind, Screen, UiState};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use theme::ThemeKind;

pub use i18n::tr;

/// Every icon name the UI uses (checked against the embedded set by a test).
pub const USED_ICONS: &[&str] = &[
    "activity",
    "app-window",
    "binary",
    "book-open",
    "bot",
    "boxes",
    "braces",
    "check",
    "chevron-down",
    "chevron-right",
    "circle-help",
    "circle-stop",
    "clipboard-list",
    "code",
    "copy",
    "cpu",
    "database",
    "download",
    "external-link",
    "file",
    "file-code",
    "fingerprint",
    "flask-conical",
    "folder",
    "folder-open",
    "gauge",
    "globe",
    "graduation-cap",
    "hammer",
    "history",
    "house",
    "info",
    "key-round",
    "layers",
    "link",
    "list-tree",
    "lock",
    "message-square",
    "microscope",
    "network",
    "package",
    "play",
    "plus",
    "puzzle",
    "radar",
    "refresh-cw",
    "rocket",
    "scan-search",
    "search",
    "send",
    "server",
    "settings",
    "shield",
    "shield-check",
    "smartphone",
    "sparkles",
    "terminal",
    "trash-2",
    "triangle-alert",
    "upload",
    "user",
    "wand-sparkles",
    "workflow",
    "wrap-text",
    "wrench",
    "x",
    "zap",
];

/// Where a tool result goes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Route {
    /// Into the conversation as a proof card. `cta` adds an "add a brain" card after it.
    Chat {
        intro: String,
        cta: bool,
    },
    Rail(RailKind),
    View(CenterTab),
    /// From the command palette: the Result tab.
    Palette,
    Silent,
}

/// A complete Settings view, numbered when its worker starts reading the hub.
/// Saves and refreshes share this ordering, so a late result cannot restore older values.
pub struct BackendSnapshot {
    read: u64,
    backends: Vec<BackendConfig>,
    builder: Option<String>,
    extractor: Option<String>,
    options: std::collections::BTreeMap<String, craft_anything_ai::BackendOptions>,
    replaced: std::collections::BTreeMap<String, String>,
    /// Backends that need an API key and have none stored or in the environment.
    missing_key: std::collections::BTreeSet<String>,
}

/// What a worker hands back to the UI thread.
pub enum Done {
    Tool {
        tool: String,
        params: Value,
        route: Route,
        result: Result<ToolOutput, ToolError>,
        detach_workspace: bool,
        /// Detaching a build workspace closed the only open target before a chat overview tool ran.
        detached_no_target: bool,
    },
    Opened {
        path: PathBuf,
        result: Result<Value, ToolError>,
        detach_workspace: bool,
    },
    /// What a scan found and which of its parts gave no answer, and why an expected coding agent
    /// may be missing.
    Detected(craft_anything_ai::detect::Detection, Vec<craft_anything_ai::detect::DetectHint>),
    /// A local agent's check: its status or error, and how it's billed and the account its own
    /// status names, when the check found out (#170).
    AgentConnection(String, Result<String, String>, Option<(craft_anything_ai::Billing, Option<String>)>),
    /// The configured backends, selected roles, options, replaced programs, and the ones that need
    /// a key and have none (see [`backends`]).
    Backends(BackendSnapshot),
    /// The models a service or server lists for the endpoint form or a key card (see
    /// `model_pick`); `seq` says which request it answers.
    ModelsListed {
        slot: model_pick::Slot,
        seq: u64,
        result: Result<Vec<craft_anything_ai::openai::ListedModel>, ToolError>,
    },
    /// The endpoint in the form answered a tiny request (or didn't).
    EndpointTested {
        seq: u64,
        result: Result<craft_anything_ai::TestReport, ToolError>,
    },
    /// The ComfyUI server answered the check in Settings → Builds (or didn't).
    ComfyTested {
        seq: u64,
        result: Result<craft_anything_engines::assets::comfyui::ComfyStatus, ToolError>,
    },
    /// A saved AI answered a tiny request (or didn't).
    BackendTested {
        name: String,
        result: Result<craft_anything_ai::TestReport, ToolError>,
    },
    /// The models an AI can be set to (Settings → AI's model picker).
    ModelChoices {
        name: String,
        result: Result<Vec<String>, ToolError>,
    },
    AgentModelChoices {
        request: u64,
        // Boxed: a model context is far larger than the other variants (clippy::large_enum_variant on Windows).
        context: Box<craft_anything_ai::ModelContext>,
        result: Result<Vec<craft_anything_ai::AgentModel>, ToolError>,
    },
    ModelTuning {
        name: String,
        cli_model: Option<String>,
        result: Result<craft_anything_ai::model_options::ModelTuning, ToolError>,
    },
    ModelChanged {
        name: String,
        result: Result<BackendSnapshot, ToolError>,
    },
    ModelOptionsSaved {
        result: Result<BackendSnapshot, ToolError>,
    },
    Picked {
        pick: Pick,
        path: Option<PathBuf>,
    },
    /// Pictures of the original were chosen (empty when the dialog was cancelled).
    Pictures {
        files: Vec<PathBuf>,
        target: project::PictureTarget,
    },
    /// Pictures for the next message were chosen.
    ToAttach {
        files: Vec<PathBuf>,
        target: project::PictureTarget,
    },
    /// A confirmed deletion keeps its original owner through the delayed UI completion.
    ProjectDeleted {
        project: craft_anything_engine::workspace::ProjectIdentity,
        result: Result<Value, ToolError>,
    },
    /// Pictures were pasted: for the project open then (`Some`), or for Make (`None`).
    Pasted {
        project: Option<craft_anything_engine::workspace::ProjectIdentity>,
        files: Vec<PathBuf>,
        /// The first picture over 20 MB, if any (checked on the worker that read the paste).
        refused: Option<String>,
    },
    /// Picture sizes were checked on a worker, before the UI attaches them.
    PicturesChecked {
        files: Vec<PathBuf>,
        refused: Option<String>,
        target: crate::project::PictureTarget,
    },
    /// The game engines on this computer were listed.
    GameEngines(craft_anything_engines::game::Inventory),
    /// What engine made the game at `path`.
    GameFound {
        path: PathBuf,
        found: Option<craft_anything_engines::game::Found>,
    },
    /// An engine download finished: ready, or its vendor installer was opened.
    EngineGot {
        builder: craft_anything_engines::game::Builder,
        installer: bool,
    },
    /// Ghidra and its Java were downloaded and set up for Deep mode; the launcher the setup ended on.
    GhidraGot(PathBuf),
    /// A tool started by a button finished (see `CraftApp::act`).
    Acted {
        tool: &'static str,
        params: Value,
        result: Result<Value, ToolError>,
    },
    /// Which asset providers have a key set up (provider id → stored).
    AssetKeys(std::collections::BTreeMap<String, bool>),
    /// Which API backends have a key saved in the app (backend name → stored; #1358), and the
    /// check that asked: a result from before a save or another check is stale.
    BackendKeys {
        request: u64,
        keys: std::collections::BTreeMap<String, bool>,
    },
    /// A saved-key mutation finished: the refreshed status, the error to report (if any), and the
    /// key that was saved so a matching draft can be cleared.
    BackendKeyResult {
        request: u64,
        name: String,
        keys: std::collections::BTreeMap<String, bool>,
        error: Option<String>,
        saved_key: Option<String>,
        forgot: bool,
    },
    Wrote {
        what: String,
        path: Option<PathBuf>,
    },
    BackendAdded {
        name: String,
        result: Result<(), ToolError>,
        /// `CraftApp::backend_choices` when the add started: a choice made since then stands.
        choices: u64,
        /// The address that was asked, as sent (trimmed); empty when the AI wasn't added by
        /// address. A list of models to choose from belongs to this address, not to whatever the
        /// form shows when the answer arrives.
        address: String,
        /// The remote command submitted with the add, trimmed; `None` when it carried none. A
        /// draft edited while the SSH check runs is newer than this and must not be cleared.
        submitted_command: Option<String>,
    },
    /// The projects folder was listed, with the active workspace it saw when the read began,
    /// and the read's place in the order they started (`read`).
    Projects {
        projects: Vec<craft_anything_engine::workspace::Workspace>,
        active: Option<Box<craft_anything_engine::workspace::Workspace>>,
        read: u64,
    },
    /// A new project's folder was made (see `CraftApp::start_make`).
    Created {
        ws: Box<craft_anything_engine::workspace::Workspace>,
        request: String,
        backend: String,
        /// Why the pictures couldn't be copied, if they couldn't.
        pictures: Option<String>,
        /// The folder already held a project: the request is its follow-up, not a new project's.
        attached: bool,
        /// Existing conversation and delivery receipts, read on the creation worker.
        feed: Vec<state::FeedItem>,
    },
    /// A conversation's display copy was read or projected on a worker.
    ProjectFeed {
        root: PathBuf,
        items: Vec<state::FeedItem>,
    },
    /// A question's answer was saved and published on a worker.
    ProjectAnswer {
        root: PathBuf,
        id: String,
        shown: String,
        result: Result<String, ToolError>,
        /// It picked "Start, and use these for every new project" on a limits card.
        every_new_project: bool,
    },
    /// A message's pictures were copied into its project (see `CraftApp::deliver`).
    Attached {
        ws: Box<craft_anything_engine::workspace::Workspace>,
        text: String,
        attachments: Vec<PathBuf>,
        files: Result<Vec<PathBuf>, String>,
    },
    /// Pictures of the original were copied into the open project (how many were).
    PicturesAdded(Result<usize, String>),
    /// The open project's files were read for the Project screen.
    Facts(project::Facts),
    /// A screenshot thumbnail was decoded (`None` when it couldn't be).
    Thumb {
        path: PathBuf,
        image: Option<egui::TextureHandle>,
    },
    /// An attachment's picture for its chip in a prompt box.
    Preview {
        path: PathBuf,
        image: Option<egui::TextureHandle>,
    },
    Nothing,
}

/// An AI server added by its address (Settings → AI): another computer's Ollama or LM Studio, or a
/// service that speaks the OpenAI API.
#[derive(Debug, Clone, Default)]
pub struct ServerForm {
    /// Which of `providers::services()` is chosen (0: your own server).
    pub service: usize,
    pub name: String,
    pub address: String,
    pub key: String,
    /// The server being asked for its models (the job, its name, when it started); the form says
    /// it's connecting and for how long (#1429).
    pub connecting: Option<(u64, String, Instant)>,
    /// The address the key was typed or tested with. The models are listed with the key only at
    /// that address, so editing the address never sends the key to a half-typed or other host.
    pub key_address: String,
    /// The models the service lists, and the one picked or typed.
    pub choice: model_pick::ModelChoice,
    /// The last test of what the form holds.
    pub test: Option<model_pick::FormTest>,
}

/// What a file dialog was for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pick {
    OpenFile,
    OpenFolder,
    GhidraDir,
    /// The app, game or file to rebuild.
    TargetFile,
    TargetFolder,
    ProjectsDir,
    /// The folder a new project starts in (it may already have the person's files).
    ProjectFolder,
    /// The folder of a project the person already has ("Work on my project").
    OwnProject,
    /// Another folder whose projects are listed (Settings).
    ExtraProjectsDir,
    /// Pictures of the original to match (several at once).
    Pictures,
    /// Pictures for the next message on a project (several at once).
    Attach,
    /// The game folder for Game files.
    GameFolder,
    /// Where to save a picture from a game.
    SavePicture,
    /// The program an agent app runs ([`CraftApp::picking_program_for`] says which).
    AgentProgram,
}

/// One open target, as the UI shows it.
#[derive(Debug, Clone)]
pub struct TargetInfo {
    pub id: String,
    pub name: String,
    pub kind: TargetKind,
    pub path: PathBuf,
    pub sha256: String,
    pub bytes: Arc<[u8]>,
}

/// Cached choices and editable values for one backend/model. Changes save immediately; controls
/// stay in place while discovery or a save is pending, and failures retain a retryable state.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ModelTuningDraft {
    pub backend: String,
    pub cli_model: Option<String>,
    pub choices: Option<craft_anything_ai::model_options::ModelTuning>,
    pub context: Option<craft_anything_ai::config::CliContext>,
    #[serde(default)]
    pub saving: bool,
    #[serde(default)]
    pub error: Option<String>,
}

impl ModelTuningDraft {
    /// Drop an override the selected model does not advertise before presenting its controls.
    pub fn set_choices(&mut self, choices: craft_anything_ai::model_options::ModelTuning) {
        self.choices = Some(choices);
        self.restore_context(self.context);
    }

    fn restore_context(&mut self, context: Option<craft_anything_ai::config::CliContext>) {
        self.context = context.filter(|value| self.choices.as_ref().is_none_or(|choices| choices.context.iter().any(|choice| choice.value == *value)));
    }

    pub fn params(&self) -> craft_anything_ai::model_options::SetModelOptions {
        craft_anything_ai::model_options::SetModelOptions { backend: self.backend.clone(), expected_cli_model: self.cli_model.clone(), context: self.context }
    }
}

/// The last snapshot of the session, refreshed whenever the lock is free and something changed.
#[derive(Debug, Clone, Default)]
pub struct SessionView {
    pub targets: Vec<TargetInfo>,
    pub active: Option<String>,
    pub clean_room: bool,
    /// Newest first, capped.
    pub ledger: Vec<Evidence>,
    pub ledger_len: usize,
    pub unknowns: Vec<Unknown>,
    /// Recorded answers (`fnd_*`), distinct from the evidence ledger that supports them.
    pub findings: Vec<craft_anything_engine::tools::investigation_tools::Finding>,
    pub project: Option<String>,
    pub project_allows: Vec<String>,
}

impl SessionView {
    pub fn active_target(&self) -> Option<&TargetInfo> {
        self.active.as_ref().and_then(|id| self.targets.iter().find(|t| &t.id == id))
    }
}

/// One line in the Log panel.
#[derive(Debug, Clone)]
pub struct LogLine {
    pub at: Instant,
    pub error: bool,
    pub text: String,
}

/// The durable part of a project's identity, used only to restore its saved prompt.
/// A legacy directory handle cannot prove identity after the process exits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedDraftIdentity {
    root: PathBuf,
    generation: String,
}

impl SavedDraftIdentity {
    fn capture(project: &craft_anything_engine::workspace::ProjectIdentity) -> Option<Self> {
        let generation = project.generation().filter(|generation| !generation.is_empty())?;
        Some(Self { root: project.root().to_path_buf(), generation: generation.to_owned() })
    }

    fn matches(&self, project: &craft_anything_engine::workspace::ProjectIdentity) -> bool {
        !self.generation.is_empty() && self.root.as_path() == project.root() && Some(self.generation.as_str()) == project.generation()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedProjectDraft {
    root: PathBuf,
    text: String,
    identity: Option<SavedDraftIdentity>,
    /// A live directory handle remains stronger than serialized generation metadata.
    #[serde(skip)]
    owner: Option<craft_anything_engine::workspace::ProjectIdentity>,
    /// Project attachments keep their existing same-session lifetime.
    #[serde(skip)]
    pictures: Vec<PathBuf>,
}

impl SavedProjectDraft {
    fn capture(root: PathBuf, owner: Option<&craft_anything_engine::workspace::ProjectIdentity>, text: String, pictures: Vec<PathBuf>) -> Self {
        Self { root, text, identity: owner.and_then(SavedDraftIdentity::capture), owner: owner.cloned(), pictures }
    }

    fn belongs_to(&self, project: &craft_anything_engine::workspace::ProjectIdentity) -> bool {
        self.owner.as_ref().map_or_else(|| self.identity.as_ref().is_some_and(|saved| saved.matches(project)), |owner| owner == project)
    }

    fn retain(drafts: &mut Vec<Self>, draft: Self) {
        let previous = drafts.iter_mut().find(|saved| {
            draft
                .owner
                .as_ref()
                .map_or_else(|| draft.identity.as_ref().is_some_and(|identity| saved.identity.as_ref() == Some(identity)), |owner| saved.belongs_to(owner))
        });
        match previous {
            Some(previous) => *previous = draft,
            None => drafts.push(draft),
        }
    }
}

/// A cache entry belongs to the captured directory and generation, not a display spelling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectKey(craft_anything_engine::workspace::ProjectIdentity);

impl From<&craft_anything_engine::workspace::ProjectIdentity> for ProjectKey {
    fn from(project: &craft_anything_engine::workspace::ProjectIdentity) -> Self {
        Self(project.clone())
    }
}

impl std::hash::Hash for ProjectKey {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        // Generations at one root may share a bucket; full identity equality keeps them apart.
        std::hash::Hash::hash(self.0.root(), state);
    }
}

/// UI preferences remembered between launches (through eframe's storage).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    pub purpose: craft_anything_engine::project::Purpose,
    pub backend: Option<String>,
    pub explain_new: Option<bool>,
    pub rail: Option<RailKind>,
    pub center: Option<CenterTab>,
    pub bottom_open: Option<bool>,
    /// The sidebar was folded to icons.
    #[serde(default)]
    pub sidebar_folded: bool,
    /// The sidebar's Pinned section was folded away.
    #[serde(default)]
    pub pins_collapsed: bool,
    /// The project that was open, reopened on the next start.
    #[serde(default)]
    pub last_project: Option<PathBuf>,
    /// What was typed on Make and not started yet.
    #[serde(default)]
    pub make: Option<state::MakeDraft>,
    /// What was typed in each project's box and not sent yet, by project folder.
    #[serde(default)]
    pub unsent: std::collections::BTreeMap<PathBuf, String>,
    /// Only drafts with a matching durable project identity are restored automatically.
    /// Older unbound drafts remain saved without being assigned to a project by path alone.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub unsent_identities: std::collections::BTreeMap<PathBuf, SavedDraftIdentity>,
    /// Additional owners at a path already used by `unsent`. Old path maps remain readable;
    /// displaced records survive without being reassigned to the latest generation.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub retained_project_drafts: Vec<SavedProjectDraft>,
    /// Failed sends wait separately from newer unsent drafts, with their original owner.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed_project_messages: Vec<SavedProjectDraft>,
}

pub const PREFS_KEY: &str = "craft-anything-ui";
const LEDGER_VIEW_CAP: usize = 300;

/// Frames that must have been shown before [`CraftApp::after_first_frames`] runs its callback.
const FIRST_FRAMES: u32 = 2;

struct FirstFrames {
    drawn: u32,
    done: Box<dyn FnOnce() + Send>,
}

/// Why the renderer chosen in Settings isn't used this start (Windows; the app's start decides).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RendererSetAside {
    /// The start before this one used it and never opened its window.
    JustFailed,
    /// An earlier start with it never opened its window, and it is still the choice.
    Failed,
    /// This start couldn't keep a note of what it drew with, so the choice is set aside.
    NotRecorded,
}

pub struct CraftApp {
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) updates: updates::Updates,
    pub engine: Arc<Engine>,
    pub hub: Arc<AiHub>,
    pub state: UiState,
    /// The UI's copy of the settings; pushed into the session (and saved) when changed.
    pub settings: Settings,
    /// Run once after the first frames have been drawn and shown (see [`CraftApp::after_first_frames`]).
    first_frames: Option<FirstFrames>,
    /// The renderer chosen in Settings that this start set aside, as a start with it never opened
    /// the window (Windows; see [`CraftApp::renderer_choice_set_aside`]).
    pub(crate) renderer_set_aside: Option<(craft_anything_engine::settings::RendererChoice, RendererSetAside)>,
    /// Write settings to disk (off in tests and snapshots).
    pub persist: bool,
    /// Never open native dialogs (tests and snapshots).
    pub headless: bool,
    /// The macOS menu bar, once the window is open ([`CraftApp::install_menu_bar`]).
    #[cfg(target_os = "macos")]
    pub menu_bar: Option<menu::MenuBar>,
    pub view: SessionView,
    /// Root path of the project last snapshotted into `view` (to detect same-name project switches).
    view_project_root: Option<PathBuf>,
    pub jobs: jobs::Jobs<Done>,
    pub conversation: Option<Box<dyn Conversation>>,
    /// Each agent's raw stream (#547), in memory only: the console's AI and every build's.
    pub raw: craft_anything_ai::raw::RawStreams,
    raw_projects: std::collections::HashMap<ProjectKey, String>,
    /// Whether `conversation` was started with workspace detachment (Beginner Ask vs workbench).
    conversation_detaches: bool,
    pub backends: Vec<BackendConfig>,
    /// Each backend's options (an agent app's program and model), by name (Settings → AI).
    pub backend_options: std::collections::BTreeMap<String, craft_anything_ai::BackendOptions>,
    /// Agent apps whose saved program is gone, and the program that runs in its place (#721).
    pub program_replaced: std::collections::BTreeMap<String, String>,
    /// The AI whose model is being chosen in Settings → AI, and the models it offers once they've
    /// come (`None`: still asking).
    pub model_picker: Option<(String, Option<Vec<String>>)>,
    pub agent_model_picker: Option<builders::AgentModelPicker>,
    model_request: u64,
    pub model_tuning: std::collections::BTreeMap<String, ModelTuningDraft>,
    /// The current model/options save for each backend; an older completion cannot settle its controls.
    model_save_jobs: std::collections::BTreeMap<String, u64>,
    /// The agent app whose program the file dialog is choosing.
    pub picking_program_for: Option<String>,
    /// Claude Code folders being typed in Settings → AI, by AI, until they're saved.
    pub folder_inputs: std::collections::BTreeMap<String, String>,
    /// The backend the person chose to build with (Settings → AI), if any.
    pub builder: Option<String>,
    /// The backend chosen to take a game's files out in Deep mode, if any.
    pub extractor: Option<String>,
    /// Backends that need an API key and have none stored or in the environment (read with the
    /// backends, off the UI thread).
    pub missing_key: std::collections::BTreeSet<String>,
    pub detected: Option<Vec<Detected>>,
    /// Why an expected coding agent may be missing, from the last scan.
    pub detect_hints: Vec<craft_anything_ai::detect::DetectHint>,
    /// The parts the last scan left out, so a short list isn't taken for all there is.
    pub detect_left_out: Vec<craft_anything_ai::detect::LeftOut>,
    pub detecting: bool,
    /// Local agent checks: None while the worker runs, then a credential-free status or error.
    pub agent_connections: std::collections::BTreeMap<String, Option<Result<String, String>>>,
    /// What each agent's last check said about its billing and account (#170); gone when a
    /// check fails, so a signed-out agent doesn't keep naming an account.
    pub agent_sign_ins: std::collections::BTreeMap<String, (craft_anything_ai::Billing, Option<String>)>,
    /// Agents whose program or folder changed while their check ran: that check's account is
    /// the old setup's, so it isn't kept.
    pub(crate) stale_agent_checks: std::collections::BTreeSet<String>,
    /// Which agent owns each pending check, including failures before the worker body starts.
    pub(crate) agent_connection_jobs: std::collections::BTreeMap<u64, String>,
    /// Counts AI choices, so an add that finishes later doesn't undo one made meanwhile.
    pub backend_choices: u64,
    pub log: Vec<LogLine>,
    pub key_inputs: std::collections::BTreeMap<String, String>,
    /// The models listed for each key card once its key is pasted, by AI name.
    pub card_models: model_pick::CardModels,
    /// Counts listings and tests, so a late answer never replaces a newer one.
    pub model_seq: u64,
    /// Settings → Builds: ComfyUI's checkpoints and last test.
    pub comfy_form: model_pick::ComfyForm,
    /// The last test of each saved AI, shown under its row.
    pub row_tests: std::collections::BTreeMap<String, model_pick::RowTest>,
    /// Settings → AI's "Custom endpoint" form. Not kept with the UI state: its key goes
    /// only to the keychain.
    pub server_form: ServerForm,
    /// Every project's rebuild in this window: working, waiting their turn, or finished.
    pub runs: craft_anything_ai::rebuild::RunSet,
    /// What was typed for each note still waiting for a builder, by note id, to put back in the
    /// prompt box when the note is taken back.
    pub drafts: std::collections::HashMap<u64, project::Draft>,
    /// A picture still being pasted into the open project's prompt box (`paste_pictures`).
    pub pending_paste: Option<project::PendingPaste>,
    /// Picture-size checks still running for each project's prompt box, and for Make. Send and
    /// Make Start wait only for their own destination.
    pending_attach_checks: std::collections::HashMap<ProjectKey, usize>,
    /// Canonical identities find the UI path under which that project's draft was saved.
    project_draft_roots: std::collections::BTreeMap<PathBuf, (craft_anything_engine::workspace::ProjectIdentity, PathBuf)>,
    /// Preferences loaded from another process stay separate until their generation matches.
    /// Unverified and replaced-project drafts are kept here, never adopted by a later open.
    restored_project_drafts: Vec<SavedProjectDraft>,
    pending_make_checks: usize,
    /// Projects whose Send is waiting for their own picture checks to finish.
    send_after_checks: std::collections::HashSet<ProjectKey>,
    /// Failed sends wait for their original project's empty prompt box, without replacing a
    /// newer draft or being restored into a replacement project at the same path.
    failed_messages: Vec<project::FailedMessage>,
    restored_failed_messages: Vec<SavedProjectDraft>,
    /// Successful deletions in this window, so an outstanding send cannot restore their drafts.
    deleted_projects: std::collections::HashSet<ProjectKey>,
    /// The Make draft Start was pressed for, while its picture checks finish.
    start_after_pictures: Option<state::MakeDraft>,
    /// Each project's building time and AI use, every build together (read from its usage.json).
    pub usage: std::collections::HashMap<ProjectKey, usage::ProjectClock>,
    /// All AI use since the app opened: builds and chat.
    pub session_usage: craft_anything_engine::workspace::ProjectUsage,
    /// What each project's latest run has used so far, shown beside Try again when it fails.
    last_run: std::collections::HashMap<ProjectKey, usage::RunTally>,
    /// The latest saved build attempt a run reported, kept so a late TurnDone carries the
    /// attempt from when the run saved it, not when the UI received the event.
    usage_attempt: std::collections::HashMap<ProjectKey, u64>,
    /// The project shown on the Project screen.
    pub workspace: Option<craft_anything_engine::workspace::Workspace>,
    /// Conversation reads and answer writes never wait for the filesystem while drawing.
    conversation_jobs: project::ConversationJobs,
    /// The newest projects read started. Reads can finish out of order, so one that began
    /// earlier must not put its older list (or active workspace) back over a newer one.
    projects_read: u64,
    /// Project-list writes this app started but hasn't seen finish, by job. A projects read
    /// started while one is in flight could see a project's entry from before it, so no read
    /// starts until the last write finishes (see `refresh_projects` and `handle_done`).
    workspace_writes: std::collections::HashSet<u64>,
    /// Projects whose last local start was refused, so the previous failure's Try again line
    /// isn't shown on the refusal card. A start that begins clears it.
    start_refused: std::collections::HashSet<ProjectKey>,
    /// Every project in the projects folder, newest first.
    pub projects: Vec<craft_anything_engine::workspace::Workspace>,
    /// A preview server for a project opened without a run.
    pub preview: Option<String>,
    /// Questions asked about each project's build this session, and their answers (`just_ask`).
    pub asked: std::collections::HashMap<PathBuf, Vec<just_ask::Asked>>,
    /// Builds whose activity has a window of its own ([`activity_box::windows`]).
    pub activity_windows: Vec<activity_box::PoppedOut>,
    /// Every project's pinned builds, and whether they're running (read by `refresh_pins`).
    pub pins: Vec<pins::PinRow>,
    pub pinned_copy_bytes: Option<u64>,
    pub pins_read_at: Option<Instant>,
    /// An address to open in the browser on the next frame (set from a worker's result).
    open_url: Option<String>,
    /// The open project's screenshot thumbnails (dropped when another project opens).
    pub thumbs: std::collections::HashMap<PathBuf, project::Thumb>,
    /// How tall each item of the open conversation was last drawn.
    feed_heights: project::FeedHeights,
    /// Pictures of the attachments in the prompt boxes (`CraftApp::previews`).
    pub previews: std::collections::HashMap<PathBuf, project::Thumb>,
    /// The kinds of thing this app can make; a fork registers its own here.
    pub kinds: craft_anything_ai::rebuild::KindRegistry,
    /// Game engines on this computer (`None` until the first look finishes).
    pub game_engines: Option<craft_anything_engines::game::Inventory>,
    /// Where Cargo builds, read from the session once, for finding the project's build by its
    /// files ([`project::Facts`]).
    pub cargo_env: craft_anything_engine::outputs::CargoEnv,
    /// Which asset providers have a key set up, by provider id (`None` until checked; the keys
    /// themselves never come into the app).
    pub asset_keys: Option<std::collections::BTreeMap<String, bool>>,
    /// Which API backends have a key saved in the app, by backend name (`None` until checked; the
    /// keys themselves never come into the app). `backend_keys_request` drops a result from before
    /// a save or a newer check.
    pub backend_keys: Option<std::collections::BTreeMap<String, bool>>,
    backend_keys_request: u64,
    /// The newest backends snapshot shown (`Done::Backends`): one read before it, from a job that
    /// finished later, is dropped, so a slow refresh can't put back what a save just changed.
    backends_read: u64,
    /// What has been typed in each API backend's key field, kept across frames and after a failed
    /// save.
    pub backend_key_inputs: std::collections::BTreeMap<String, String>,
    /// Backends whose key save or forget is still running: their key controls stay disabled so a
    /// later action can't be overtaken by an earlier worker. Other backends keep working.
    pub backend_key_pending: std::collections::BTreeSet<String>,
    /// What the open project's files say (built result, pictures, assets, open questions), read
    /// on a worker.
    pub facts: project::Facts,
    facts_reader: project::FactsReader,
    /// Getting a game engine: downloads, installers opened, a project waiting to start.
    pub engine_flow: engine_ui::Flow,
    /// Getting Ghidra for Deep mode.
    pub ghidra: engine_ui::GhidraFlow,
    /// When each toast appeared, in the same order (confirmations hide after a few seconds).
    toast_at: Vec<Instant>,
    /// Whether a text field had keyboard focus as the last frame ended. egui lets go of focus on
    /// Esc as a frame begins, before [`Self::shortcuts`] runs, so that frame can't ask (#2434).
    text_was_focused: bool,
    /// Distinguish repeated error occurrences without changing the persisted toast representation.
    pub(crate) toast_error_revision: u64,
    settings_dirty: bool,
    /// When to write the settings to disk: a moment after the last change, so typing a path
    /// saves once, not once per letter.
    save_due: Option<Instant>,
    /// The save being written (one at a time; a change meanwhile saves again after it).
    saving: Option<u64>,
    /// A new project being made (Start waits for it).
    pub creating: Option<u64>,
    /// Role choices (who builds, who extracts) not saved yet, the latest per role. They're saved
    /// one job at a time, in order, so a quick second choice can't be overtaken by the first.
    roles_wanted: Vec<(craft_anything_ai::Role, Option<String>)>,
    /// The job saving role choices, while one runs.
    roles_job: Option<u64>,
    /// A Start that waits for role choices to be saved, so the build uses them.
    start_after_roles: Option<state::MakeDraft>,
    /// Jobs started before the last role save ended have this smaller id: their list of AIs may
    /// predate the save, so it doesn't change the builder or extractor shown.
    roles_floor: u64,
    /// A website sign-in window open from Make (one at a time; Start waits for it).
    pub signing_in: Option<u64>,
    /// A change to the open project's build limits still being saved, by its tool: its control
    /// waits for it, so the last choice is the one saved (two jobs could finish in either order).
    pub(crate) limit_jobs: std::collections::HashMap<&'static str, u64>,
    /// The site Make last asked about (its sign-in key) and whether a sign-in is saved for it:
    /// read from disk once, not every frame, and read again after any job or chat tool ends.
    sign_in_known: Option<(String, bool)>,
    /// Tools the UI started that wait for the person's consent, by the id on their card.
    pending_consent: std::collections::HashMap<u64, (String, Value, Route, bool)>,
    next_consent: u64,
    /// Projects whose build is waiting for the person's answer (a question or approval).
    pub asking: std::collections::HashSet<ProjectKey>,
    /// Projects whose Pause was pressed and whose build hasn't stopped yet (#551).
    pub pausing: std::collections::HashSet<(ProjectKey, Instant)>,
    /// A build asked something since the last frame: the taskbar flashes if the window is behind.
    attention: bool,
    /// Jobs whose result goes into the conversation (a first look, an answer without an AI):
    /// what the Ask screen waits on and its Stop cancels.
    chat_jobs: Vec<u64>,
    view_dirty: bool,
    last_view: Option<Instant>,
    applied_theme: Option<ThemeKind>,
    /// The system's light or dark appearance, read each frame: the System theme follows it.
    system_theme: Option<egui::Theme>,
    started: bool,
}

impl CraftApp {
    /// Show the last update's result once the native window begins drawing.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn show_update_outcome_on_start(&mut self) {
        self.updates.startup();
    }

    /// Look for a newer release once the native window begins drawing, when the person allows it
    /// (Settings → General). Home offers one that is found; no answer says nothing.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn check_for_updates_on_start(&mut self) {
        if self.settings.check_for_updates {
            self.updates.check_at_start();
        }
    }

    /// Initialize UI state from the shared engine's saved settings, waiting rather than substituting defaults.
    pub fn new(engine: Arc<Engine>, hub: Arc<AiHub>) -> Self {
        // Wait for the engine if it's busy: defaults here would show Clean room and no AI, and the
        // next settings change would save them over the person's own.
        let (settings, cargo_env) = {
            let session = engine.session();
            (session.settings.clone(), session.cargo())
        };
        i18n::set_language(&settings.language);
        let mut app = CraftApp {
            #[cfg(not(target_arch = "wasm32"))]
            updates: Default::default(),
            engine,
            hub,
            state: UiState::default(),
            settings,
            first_frames: None,
            renderer_set_aside: None,
            persist: true,
            headless: false,
            #[cfg(target_os = "macos")]
            menu_bar: None,
            view: SessionView::default(),
            view_project_root: None,
            jobs: jobs::Jobs::default(),
            conversation: None,
            raw: Default::default(),
            raw_projects: Default::default(),
            conversation_detaches: false,
            backends: Vec::new(),
            backend_options: Default::default(),
            program_replaced: Default::default(),
            model_picker: None,
            agent_model_picker: None,
            model_request: 0,
            model_tuning: Default::default(),
            model_save_jobs: Default::default(),
            picking_program_for: None,
            folder_inputs: Default::default(),
            builder: None,
            extractor: None,
            roles_wanted: Vec::new(),
            roles_job: None,
            start_after_roles: None,
            roles_floor: 0,
            missing_key: Default::default(),
            detected: None,
            detect_hints: Vec::new(),
            detect_left_out: Vec::new(),
            detecting: false,
            agent_connections: Default::default(),
            agent_sign_ins: Default::default(),
            stale_agent_checks: Default::default(),
            agent_connection_jobs: Default::default(),
            backend_choices: 0,
            log: Vec::new(),
            key_inputs: Default::default(),
            card_models: Default::default(),
            model_seq: 0,
            comfy_form: model_pick::ComfyForm::default(),
            row_tests: Default::default(),
            server_form: ServerForm::default(),
            runs: craft_anything_ai::rebuild::RunSet::new(craft_anything_engine::settings::BuildSettings::default().parallel),
            drafts: Default::default(),
            pending_paste: None,
            pending_attach_checks: Default::default(),
            project_draft_roots: Default::default(),
            restored_project_drafts: Default::default(),
            pending_make_checks: 0,
            send_after_checks: Default::default(),
            failed_messages: Vec::new(),
            restored_failed_messages: Vec::new(),
            deleted_projects: Default::default(),
            start_after_pictures: None,
            usage: Default::default(),
            session_usage: Default::default(),
            last_run: Default::default(),
            usage_attempt: Default::default(),
            workspace: None,
            conversation_jobs: Default::default(),
            projects_read: 0,
            workspace_writes: Default::default(),
            start_refused: Default::default(),
            projects: Vec::new(),
            preview: None,
            pins: Vec::new(),
            pinned_copy_bytes: None,
            asked: Default::default(),
            activity_windows: Vec::new(),
            pins_read_at: None,
            open_url: None,
            thumbs: Default::default(),
            feed_heights: Default::default(),
            previews: Default::default(),
            kinds: craft_anything_ai::rebuild::KindRegistry::built_in(),
            game_engines: None,
            cargo_env,
            asset_keys: None,
            backend_keys: None,
            backend_keys_request: 0,
            backends_read: 0,
            backend_key_inputs: Default::default(),
            backend_key_pending: Default::default(),
            facts: Default::default(),
            facts_reader: Default::default(),
            engine_flow: Default::default(),
            ghidra: Default::default(),
            toast_at: Vec::new(),
            text_was_focused: false,
            toast_error_revision: 0,
            settings_dirty: false,
            save_due: None,
            saving: None,
            creating: None,
            signing_in: None,
            limit_jobs: std::collections::HashMap::new(),
            sign_in_known: None,
            chat_jobs: Vec::new(),
            asking: Default::default(),
            pausing: Default::default(),
            pending_consent: Default::default(),
            next_consent: 1,
            attention: false,
            view_dirty: true,
            last_view: None,
            applied_theme: None,
            system_theme: None,
            started: false,
        };
        // A config.toml that couldn't be read or set aside is said here, where the person is
        // looking, and not only in the log: every save is refused until it's fixed.
        if let Some(said) = settings_ui::not_loaded_warning(&app.settings) {
            app.toast(said, true);
        }
        app
    }

    /// Fonts and image loaders; call once with the egui context.
    pub fn setup_context(ctx: &egui::Context) {
        theme::install_fonts(ctx);
        egui_extras::install_image_loaders(ctx);
        // The zoom keys are ours (`shortcuts`), so zoom stays inside ZOOM_RANGE.
        ctx.options_mut(|o| {
            o.zoom_with_keyboard = false;
            o.input_options.line_scroll_speed = theme::WHEEL_STEP;
        });
    }

    /// Gives the macOS app its menu bar (nothing elsewhere). Call once the window is open.
    pub fn install_menu_bar(&mut self, ctx: &egui::Context) {
        #[cfg(target_os = "macos")]
        {
            self.menu_bar = menu::MenuBar::install(ctx);
        }
        #[cfg(not(target_os = "macos"))]
        let _ = ctx;
    }

    /// Call `done` once [`FIRST_FRAMES`] frames have been drawn and shown: the window is really up by
    /// then. eframe opens the window hidden and draws its first frame after the app is built, so
    /// a graphics driver that crashes while presenting does so after that (#74).
    pub fn after_first_frames(&mut self, done: impl FnOnce() + Send + 'static) {
        self.first_frames = Some(FirstFrames { drawn: 0, done: Box::new(done) });
    }

    /// Windows, at start: the renderer `chosen` in Settings isn't used this start, for `why`, and the
    /// window draws as Automatic would. Settings says so beside the choice; when it is news (the
    /// start before this one failed with it, or its mark couldn't be saved) it is also said here.
    pub fn renderer_choice_set_aside(&mut self, chosen: craft_anything_engine::settings::RendererChoice, why: RendererSetAside) {
        self.renderer_set_aside = Some((chosen, why));
        let renderer = tr(chosen.title());
        let said = match why {
            RendererSetAside::Failed => return,
            RendererSetAside::JustFailed => i18n::trf(
                "The window couldn't open with {renderer}, the renderer chosen in Settings, so Craft Anything draws it as Automatic would until you choose another one in Settings › General and start Craft Anything again.",
                &[("renderer", &renderer)],
            ),
            RendererSetAside::NotRecorded => i18n::trf(
                "Your choice of {renderer} in Settings was set aside at this start: Craft Anything couldn't save a note beside its settings, which it needs in case the window doesn't open. The window draws as Automatic would until that note can be saved.",
                &[("renderer", &renderer)],
            ),
        };
        self.toast(said, true);
    }

    /// Restore remembered preferences.
    pub fn load_prefs(&mut self, storage: Option<&dyn eframe::Storage>) {
        let Some(text) = storage.and_then(|s| s.get_string(PREFS_KEY)) else { return };
        let Ok(p) = serde_json::from_str::<Prefs>(&text) else { return };
        self.state.purpose = p.purpose;
        self.state.backend = p.backend;
        if let Some(v) = p.explain_new {
            self.state.explain_new = v;
        }
        if let Some(v) = p.rail {
            self.state.rail = v;
        }
        if let Some(v) = p.center {
            self.state.center = v;
        }
        if let Some(v) = p.bottom_open {
            self.state.bottom_open = v;
        }
        self.state.sidebar_folded = p.sidebar_folded;
        self.state.pins_collapsed = p.pins_collapsed;
        // Typed drafts come back, so a restart doesn't lose them.
        if let Some(d) = p.make {
            self.state.make = d;
        }
        self.state.unsent.clear();
        let mut identities = p.unsent_identities;
        self.restored_project_drafts = p
            .unsent
            .into_iter()
            .map(|(root, text)| {
                let identity = identities.remove(&root);
                SavedProjectDraft { root, text, identity, owner: None, pictures: Vec::new() }
            })
            .collect();
        self.restored_project_drafts.extend(p.retained_project_drafts);
        self.restored_failed_messages = p.failed_project_messages;
        // Back to the project that was open, with its conversation, if it's still there.
        // Restoring `last_project` must not silently re-add an unlisted folder to `project_folders` (#2340).
        if let Some(ws) = p.last_project.and_then(|root| craft_anything_engine::workspace::Workspace::open(&root).ok()) {
            self.open_workspace_mode(ws, false);
        }
    }

    pub fn prefs(&self) -> Prefs {
        let mut saved = self.restored_project_drafts.clone();
        for (root, (text, _)) in &self.state.unsent {
            if text.trim().is_empty() {
                continue;
            }
            let project = self.project_draft_roots.values().find(|(_, saved_root)| saved_root == root).map(|(project, _)| project);
            SavedProjectDraft::retain(&mut saved, SavedProjectDraft::capture(root.clone(), project, text.clone(), Vec::new()));
        }
        if let Some(ws) = &self.workspace
            && !self.state.project_input.trim().is_empty()
        {
            SavedProjectDraft::retain(
                &mut saved,
                SavedProjectDraft::capture(ws.root.clone(), ws.identity().ok(), self.state.project_input.clone(), Vec::new()),
            );
        }
        let mut by_path = std::collections::BTreeMap::<PathBuf, SavedProjectDraft>::new();
        let mut retained_project_drafts = Vec::new();
        for mut draft in saved.into_iter().filter(|draft| !draft.text.trim().is_empty()) {
            if let Some(identity) = &draft.identity
                && by_path.get(&draft.root).is_some_and(|saved| saved.identity.as_ref().is_some_and(|owner| owner.root != identity.root))
            {
                draft.root.clone_from(&identity.root);
            }
            if let Some(displaced) = by_path.insert(draft.root.clone(), draft) {
                retained_project_drafts.push(displaced);
            }
        }
        let mut unsent = std::collections::BTreeMap::new();
        let mut unsent_identities = std::collections::BTreeMap::new();
        for (root, draft) in by_path {
            unsent.insert(root.clone(), draft.text);
            if let Some(identity) = draft.identity {
                unsent_identities.insert(root, identity);
            }
        }
        let m = &self.state.make;
        let make = (!m.request.trim().is_empty() || !m.url.trim().is_empty() || !m.pictures.is_empty()).then(|| m.clone());
        let mut failed_project_messages = self.restored_failed_messages.clone();
        failed_project_messages.extend(
            self.failed_messages
                .iter()
                .map(|message| SavedProjectDraft::capture(message.project.root().to_path_buf(), Some(&message.project), message.text.clone(), Vec::new())),
        );
        Prefs {
            make,
            unsent,
            unsent_identities,
            retained_project_drafts,
            failed_project_messages,
            sidebar_folded: self.state.sidebar_folded,
            pins_collapsed: self.state.pins_collapsed,
            purpose: self.state.purpose,
            backend: self.state.backend.clone(),
            explain_new: Some(self.state.explain_new),
            rail: Some(self.state.rail),
            center: Some(self.state.center),
            bottom_open: Some(self.state.bottom_open),
            last_project: (self.state.screen == Screen::Project).then(|| self.workspace.as_ref().map(|w| w.root.clone())).flatten(),
        }
    }

    pub fn mode(&self) -> Mode {
        self.settings.mode
    }

    pub fn beginner(&self) -> bool {
        self.settings.mode == Mode::Beginner
    }

    /// The theme drawn with: the one chosen, or with System, the system's appearance.
    pub fn theme_kind(&self) -> ThemeKind {
        theme::resolve(&self.settings.theme, self.system_theme)
    }

    pub fn log(&mut self, error: bool, text: impl Into<String>) {
        let text = text.into();
        if error {
            log::warn!("{text}");
        } else {
            log::info!("{text}");
        }
        self.log.push(LogLine { at: Instant::now(), error, text });
        if self.log.len() > 500 {
            self.log.drain(..100);
        }
    }

    pub fn toast(&mut self, text: impl Into<String>, error: bool) {
        const KEPT: usize = 4;
        let text = text.into();
        if error {
            self.toast_error_revision = self.toast_error_revision.wrapping_add(1);
        }
        // The same message again moves to the front instead of stacking up.
        if let Some(i) = self.state.toasts.iter().position(|(t, _)| *t == text) {
            self.state.toasts.remove(i);
            if i < self.toast_at.len() {
                self.toast_at.remove(i);
            }
        }
        // A confirmation takes the place of the one before it: two in a row (a switch flipped
        // and flipped back) would only pile up over the screen.
        if !error {
            while let Some(i) = self.state.toasts.iter().position(|(_, e)| !e) {
                self.state.toasts.remove(i);
                if i < self.toast_at.len() {
                    self.toast_at.remove(i);
                }
            }
        }
        self.state.toasts.push((text, error));
        self.toast_at.push(Instant::now());
        // The oldest confirmations go first when there are too many; errors are kept longest.
        while self.state.toasts.len() > KEPT {
            let i = self.state.toasts.iter().position(|(_, e)| !e).unwrap_or(0);
            self.state.toasts.remove(i);
            if i < self.toast_at.len() {
                self.toast_at.remove(i);
            }
        }
    }

    pub fn has_tool(&self, id: &str) -> bool {
        self.engine.registry().get(id).is_some()
    }

    /// The first registered tool among `ids`.
    pub fn first_tool(&self, ids: &[&'static str]) -> Option<&'static str> {
        ids.iter().copied().find(|id| self.has_tool(id))
    }

    // ---- settings -------------------------------------------------------------------------------

    /// Mark settings changed: they are pushed into the session and saved on a worker.
    pub fn settings_changed(&mut self) {
        self.settings_dirty = true;
    }

    /// Set app zoom from a Settings control or keyboard shortcut, not from the native device scale.
    pub(crate) fn set_ui_scale(&mut self, ctx: &egui::Context, scale: f32) {
        let scale = bounded_zoom(scale);
        ctx.set_zoom_factor(scale);
        if self.settings.ui_scale != Some(scale) {
            self.settings.ui_scale = Some(scale);
            self.settings_changed();
        }
    }

    /// Changed settings go into the session at once, and to disk a moment after the last change.
    fn flush_settings(&mut self, ctx: &egui::Context) {
        const QUIET: Duration = Duration::from_millis(600);
        if self.settings_dirty
            && let Some(mut s) = self.engine.try_session()
        {
            // A Ghidra setting changed (its folder, its Java): look for it again.
            if s.settings.engines.ghidra != self.settings.engines.ghidra {
                self.ghidra.status = None;
            }
            // The `ai` table belongs to the ai crate (it edits it in the session); keep its copy.
            self.settings.ai = s.settings.ai.clone();
            s.settings = self.settings.clone();
            drop(s);
            self.settings_dirty = false;
            self.view_dirty = true;
            if self.persist {
                self.save_due = Some(Instant::now() + QUIET);
            }
        }
        let Some(due) = self.save_due.filter(|_| self.saving.is_none()) else { return };
        let wait = due.saturating_duration_since(Instant::now());
        if !wait.is_zero() {
            ctx.request_repaint_after(wait);
            return;
        }
        self.save_due = None;
        let engine = self.engine.clone();
        // What's in the session when it runs, so the newest settings are the ones written.
        self.saving = Some(self.jobs.spawn("Save settings", false, move |_| {
            // Keep the guard through the write so a model-selection save cannot be overtaken
            // by an older settings snapshot. This runs on the worker, never the UI thread.
            let session = engine.session();
            session.label("Save settings");
            session.settings.save().map_err(|e| settings_ui::settings_not_saved(&e))?;
            Ok(Done::Nothing)
        }));
    }

    pub fn set_mode(&mut self, mode: Mode) {
        if self.settings.mode != mode {
            self.settings.mode = mode;
            self.settings_changed();
            if mode == Mode::Experienced {
                self.state.screen = Screen::Workbench;
                self.ensure_rail_loaded();
            } else if self.state.screen == Screen::Workbench {
                self.state.screen = Screen::Home;
            }
        }
    }

    pub fn set_deep(&mut self, on: bool) {
        if self.settings.deep_mode != on {
            self.settings.deep_mode = on;
            self.settings_changed();
            self.log(false, if on { "Deep mode on" } else { "Clean room on" });
            // Deep mode wants Ghidra: offer to get it now rather than quietly going without.
            if on && self.ghidra_missing() && self.ghidra.job.is_none() {
                self.state.modal = Some(state::Modal::Ghidra);
            }
        }
    }

    pub fn finish_first_run(&mut self) {
        self.settings.first_run_done = true;
        self.settings_changed();
        self.state.screen = Screen::Home;
    }

    // ---- session snapshot -------------------------------------------------------------------

    fn refresh_view(&mut self) {
        let stale = self.last_view.is_none_or(|t| t.elapsed() > Duration::from_millis(1500));
        if !self.view_dirty && !stale {
            return;
        }
        let Some(s) = self.engine.try_session() else { return };
        let targets = s
            .targets()
            .map(|t| TargetInfo {
                id: t.target.id.clone(),
                name: t.target.name.clone(),
                kind: t.target.kind,
                path: t.target.path.clone(),
                sha256: t.target.sha256.clone(),
                bytes: t.target.bytes.clone(),
            })
            .collect();
        let project_root = s.project.as_ref().map(|p| p.root.clone());
        let ledger_changed = self.view_dirty
            || self.view.ledger_len != s.ledger_len()
            || self.view.ledger.first().map(|e| &e.id) != s.ledger().next().map(|e| &e.id)
            || self.view_project_root != project_root;
        let view = SessionView {
            targets,
            active: s.active_id().cloned(),
            clean_room: s.clean_room(),
            ledger: if ledger_changed { s.ledger().take(LEDGER_VIEW_CAP).cloned().collect() } else { std::mem::take(&mut self.view.ledger) },
            ledger_len: s.ledger_len(),
            unknowns: s.unknowns().take(500).cloned().collect(),
            findings: craft_anything_engine::tools::investigation_tools::cached(&s).findings,
            project: s.project.as_ref().map(|p| p.meta.name.clone()),
            project_allows: s.project.as_ref().map(|p| p.meta.allowed_tools.clone()).unwrap_or_default(),
        };
        drop(s);
        self.view = view;
        self.view_project_root = project_root;
        self.view_dirty = false;
        self.last_view = Some(Instant::now());
        self.resolve_chat_evidence();
    }

    /// Fill in proof cards for agent tool calls once their evidence is in the ledger.
    fn resolve_chat_evidence(&mut self) {
        for item in &mut self.state.chat {
            if let ChatItem::Tool { evidence_id: Some(id), evidence: ev @ None, .. } = item
                && let Some(e) = self.view.ledger.iter().find(|e| &e.id == id)
            {
                *ev = Some(Box::new(e.clone()));
            }
        }
    }

    pub fn mark_dirty(&mut self) {
        self.view_dirty = true;
    }

    // ---- tools ------------------------------------------------------------------------------

    /// Build params for a tool from what its schema accepts (so `deny_unknown_fields` tools never
    /// get a field they don't know).
    pub fn params_for(&self, tool: &str, wanted: &[(&str, Value)]) -> Value {
        let mut out = serde_json::Map::new();
        let Some(spec) = self.engine.registry().get(tool) else { return Value::Object(out) };
        let schema = self.engine.registry().input_schema(spec);
        let props = schema.get("properties").and_then(Value::as_object);
        for (k, v) in wanted {
            if props.is_some_and(|p| p.contains_key(*k)) {
                out.insert((*k).to_string(), v.clone());
            }
        }
        Value::Object(out)
    }

    /// Run a tool on a worker; the result goes to `route`.
    pub fn run_tool(&mut self, tool: &str, params: Value, route: Route, consent: Consent) {
        let detach_workspace = matches!(route, Route::Chat { .. });
        self.run_tool_with(tool, params, route, consent, detach_workspace);
    }

    /// As [`CraftApp::run_tool`], letting the caller decide whether to detach any attached build
    /// workspace's `investigation.cany` before running the tool (#2341).
    pub(crate) fn run_tool_with(&mut self, tool: &str, params: Value, route: Route, consent: Consent, detach_workspace: bool) {
        let Some(spec) = self.engine.registry().get(tool).copied() else {
            self.log(true, format!("No tool named {tool}"));
            return;
        };
        match &route {
            Route::Rail(k) => {
                self.state.lists.insert(*k, Fill::Loading);
            }
            Route::View(t) => {
                self.state.views.insert(*t, Fill::Loading);
            }
            Route::Palette => {
                self.state.views.insert(CenterTab::Result, Fill::Loading);
                self.state.center = CenterTab::Result;
            }
            _ => {}
        }
        let engine = self.engine.clone();
        let id = spec.id.to_string();
        let title = spec.title.to_string();
        self.log(false, format!("Running {id}"));
        let chat = matches!(route, Route::Chat { .. });
        let writes = self.changes_project_list(tool, &params);
        let job = self.jobs.spawn(title, true, move |j| {
            let detached_no_target = if detach_workspace {
                let mut s = engine.session();
                s.detach_workspace_investigation()
                    && s.active_id().is_none()
                    && chat
                    && params.get("path").is_none()
                    && params.get("target_id").is_none()
                    && matches!(id.as_str(), "core_target_triage" | "core_overview_show" | "native_overview")
            } else {
                false
            };
            if detached_no_target {
                return Ok(Done::Tool { tool: id, params, route, result: Ok(ToolOutput::Value(Value::Null)), detach_workspace, detached_no_target: true });
            }
            let progress = j.reporter();
            let opts = CallOptions::new(Caller::Ui).with_consent(consent).with_cancel(j.cancel.clone()).with_progress(&progress);
            let result = engine.call(&id, params.clone(), opts);
            Ok(Done::Tool { tool: id, params, route, result, detach_workspace, detached_no_target: false })
        });
        if writes {
            self.workspace_writes.insert(job);
            // A read already under way may have opened the file before this write.
            self.refresh_projects();
        }
        if chat {
            self.chat_jobs.push(job);
        }
    }

    /// Run a tool for a button on a worker (play, preview, open a folder…); the result comes back
    /// as `Done::Acted` and is shown by `acted`. A click is the person's consent. The job's id lets
    /// a screen ignore an answer that a newer request has replaced.
    pub fn act(&mut self, tool: &'static str, params: Value, title: String) -> u64 {
        self.act_with(tool, params, title, false)
    }

    /// As [`CraftApp::act`], but first detaches any build workspace's `investigation.cany` from
    /// the shared session so "Just look inside" actions (such as Game files) never write evidence
    /// or journal entries into a previously built project (#2341).
    pub(crate) fn act_detached(&mut self, tool: &'static str, params: Value, title: String) -> u64 {
        self.act_with(tool, params, title, true)
    }

    /// As [`CraftApp::act`], letting the caller decide whether to detach any attached build
    /// workspace's `investigation.cany` before the tool runs. A tool that writes the open project
    /// is tracked until it finishes, so project reads don't race it.
    pub(crate) fn act_with(&mut self, tool: &'static str, params: Value, title: String, detach_workspace: bool) -> u64 {
        let engine = self.engine.clone();
        let scope = params.clone();
        let writes = self.changes_project_list(tool, &params);
        let job = self.jobs.spawn(title, false, move |j| {
            if detach_workspace {
                engine.session().detach_workspace_investigation();
            }
            let progress = j.reporter();
            let opts = CallOptions::new(Caller::Ui).with_consent(Consent::Granted).with_cancel(j.cancel.clone()).with_progress(&progress);
            let result = engine.call(tool, params, opts).map(|o| o.to_json().get("result").cloned().unwrap_or(Value::Null));
            Ok(Done::Acted { tool, params: scope, result })
        });
        if writes {
            self.workspace_writes.insert(job);
            // A read already under way may have opened the file before this write.
            self.refresh_projects();
        }
        job
    }

    /// Whether a tool call changes a project's saved entry or membership, which the project list
    /// must read again. A write inside a project that leaves its `craft.json` alone (a pin copy,
    /// an answer in the inbox, a usage reset) doesn't hold the list back.
    fn changes_project_list(&self, tool: &str, params: &Value) -> bool {
        let Some(spec) = self.engine.registry().get(tool) else { return false };
        spec.effects.intersects(Effects::MUTATES_PROJECT) && params.get("project").and_then(Value::as_str).is_some()
    }

    /// Open a browser window on a website for the person to sign in to it themselves, so studies
    /// of that site see it signed in (`web_site_sign_in`). One window at a time, and not while a
    /// new project is being made: its build would start and study the site before the sign-in ends.
    pub fn sign_in_to_site(&mut self, url: &str) {
        if self.signing_in.is_none() && self.creating.is_none() {
            self.signing_in = Some(self.act(SIGN_IN_TOOL, json!({ "url": url }), tr("Sign in to a website")));
        }
    }

    /// Forget the sign-in saved for a website (`web_site_sign_out`), so studies of it start signed
    /// out again. Not while a sign-in window is open or a new project is being made, as for signing in.
    pub fn forget_site_sign_in(&mut self, url: &str) {
        if self.signing_in.is_none() && self.creating.is_none() {
            self.act(SIGN_OUT_TOOL, json!({ "url": url }), tr("Forget a website sign-in"));
        }
    }

    /// Whether a sign-in is saved for `url`'s site. False too when it can't be read just now (a
    /// tool holds the session): asked again next frame rather than waiting on the lock.
    pub fn sign_in_saved(&mut self, url: &str) -> bool {
        let Ok(key) = site_sign_in::site_key(url) else { return false };
        if let Some((_, saved)) = self.sign_in_known.as_ref().filter(|(known, _)| *known == key) {
            return *saved;
        }
        let Some(saved) = self.engine.try_session().map(|s| site_sign_in::saved(&s, &key).is_some()) else { return false };
        self.sign_in_known = Some((key, saved));
        saved
    }

    fn acted(&mut self, job: u64, tool: &str, params: &Value, result: Result<Value, ToolError>) {
        match (tool, result) {
            ("project_preview", Ok(v)) => {
                let url = v.get("url").and_then(Value::as_str).map(str::to_string);
                self.preview.clone_from(&url);
                self.open_url = url;
            }
            ("project_play", Ok(v)) if v["already_running"].as_bool() == Some(true) => self.toast(tr("It's already open."), false),
            ("project_play", Ok(v)) if !v["closed_at_once"].is_null() => self.toast(pins::quit_at_once(&v), true),
            ("project_play", Ok(_)) => self.toast(tr("Starting… it opens in its own window."), false),
            ("project_play", Err(e)) => self.toast(format!("{} {}", tr("Couldn't start it."), e.for_people()), true),
            (
                "project_assets_budget"
                | "project_assets_allow"
                | craft_anything_engine::tools::project_tools::BUILD_BUDGET_TOOL
                | craft_anything_engine::tools::project_tools::COMMAND_LIMIT_TOOL,
                Ok(_),
            ) => self.assets_changed(),
            (craft_anything_engine::tools::project_tools::USAGE_RESET_TOOL, r) => self.usage_reset(r),
            ("rebuild_question_ask", r) => self.question_done(r),
            ("project_build_finish", Ok(v)) => {
                if let Some(ws) = self.workspace.as_mut().filter(|w| v["project"].as_str().is_some_and(|p| w.root == std::path::Path::new(p))) {
                    let _ = ws.reload();
                    // The tool saved the completion. Replace any older read so this row is
                    // shown once whether that worker saw the save before or after it finished.
                    let ws = ws.clone();
                    self.read_conversation(&ws);
                }
                self.toast(tr("Called done. A new message carries on from here."), false);
            }
            ("project_approvals_set", r) => self.approval_set(r),
            ("project_questions_set", Ok(v)) => {
                // What was saved (the person's other changes on disk come along).
                if let Some(ws) = self.workspace.as_mut().filter(|w| v["project"].as_str().is_some_and(|p| w.root == std::path::Path::new(p))) {
                    let _ = ws.reload();
                }
                let decide = v["questions"].as_str() == Some("decide");
                self.toast(
                    tr(if decide { "The builder will decide its questions and tell you what it chose." } else { "The builder's questions will come to you." }),
                    false,
                );
            }
            ("project_pins_list" | "project_pin_create" | "project_pin_open" | "project_pin_stop" | "project_pin_rename" | "project_pin_delete", r) => {
                self.pin_done(tool, r)
            }
            ("project_rename" | "project_duplicate" | "project_delete", r) => self.managed(tool, r, None),
            // The tool changed the session's plugin list; take it, so saving settings keeps it.
            ("plugins_add" | "plugins_remove", Ok(_)) => {
                if let Some(s) = self.engine.try_session() {
                    self.settings.plugins = s.settings.plugins.clone();
                }
                // Only the form that was added: one edited meanwhile keeps the new entry.
                if tool == "plugins_add" && self.state.plugin_form.params().as_ref() == Some(params) {
                    self.state.plugin_form = Default::default();
                }
                self.toast(tr(if tool == "plugins_add" { "Plugin added. Read its tools to start using them." } else { "Plugin removed." }), false);
            }
            ("plugins_test", Ok(v)) => {
                let tools: Vec<&str> = v["tools"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
                let words = match tools.as_slice() {
                    [] => tr("It answered, with no tools."),
                    _ => i18n::trf("It answered with {n} tools: {names}.", &[("n", &tools.len().to_string()), ("names", &tools.join(", "))]),
                };
                self.toast(words, false);
            }
            ("plugins_test", Err(e)) => {
                let why = tr("The plugin's test failed.");
                self.toast(format!("{why} {}", e.for_people()), true);
            }
            ("plugins_refresh", Ok(v)) => {
                let failed: Vec<String> = v["refreshed"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|r| r.get("error").and_then(Value::as_str).map(|e| format!("{}: {e}", r["id"].as_str().unwrap_or("?"))))
                    .collect();
                if failed.is_empty() {
                    self.toast(tr("Plugins read. Their new tools are offered from the next start."), false);
                } else {
                    self.toast(format!("{} {}", tr("Some plugins couldn't be read:"), failed.join("; ")), true);
                }
            }
            // Each message names the site it was for: the address on Make may have changed since.
            (SIGN_IN_TOOL, Ok(v)) => {
                let (words, warn) = make::sign_in_words(&v);
                self.toast(format!("{}: {words}", make::site_name(params)), warn);
            }
            // "Stop waiting" before the window was up (or while another tool held the session).
            (SIGN_IN_TOOL, Err(e)) if e.code == ErrorCode::Cancelled => {
                let stopped = tr("Stopped the sign-in.");
                self.toast(format!("{}: {stopped}", make::site_name(params)), false)
            }
            (SIGN_IN_TOOL, Err(e)) if !clean_room::is_refusal(&e) => {
                let failed = tr("Couldn't sign in to the site.");
                self.toast(format!("{}: {failed} {}", make::site_name(params), e.for_people()), true);
            }
            (SIGN_OUT_TOOL, Ok(v)) => {
                let words = tr(if v["removed"].as_bool() == Some(true) {
                    "Forgot the saved sign-in. Studies of this site start signed out again."
                } else {
                    "No sign-in was saved, so there was nothing to forget."
                });
                self.toast(format!("{}: {words}", make::site_name(params)), false);
            }
            (SIGN_OUT_TOOL, Err(e)) if !clean_room::is_refusal(&e) => {
                let failed = tr("Couldn't forget the sign-in.");
                self.toast(format!("{}: {failed} {}", make::site_name(params), e.for_people()), true);
            }
            ("project_open_folder", Err(e)) => self.toast(format!("{} {}", tr("Couldn't open the folder."), e.message), true),
            (
                "game_archives_list"
                | "game_pak_list"
                | "game_unity_list"
                | "game_iostore_list"
                | "game_unity_bundle_list"
                | "game_unreal_texture_export"
                | "game_unity_asset_export",
                r,
            ) => game_files::tool_done(self, job, tool, params, r),
            // The Game files screen's look at a picked game.
            ("core_target_triage", r) => game_files::tool_done(self, job, tool, params, r),
            (_, Ok(_)) => {}
            (_, Err(e)) if clean_room::is_refusal(&e) => self.state.modal = Some(state::Modal::DeepMode),
            (_, Err(e)) => self.toast(e.for_people(), true),
        }
    }

    /// Says when a lock got stuck (crates/platform/src/sync.rs), with a way out.
    fn stuck_banner(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        use craft_anything_platform::sync::{self, ProblemKind};
        let Some(problem) = sync::problems().into_iter().find(|p| p.kind != ProblemKind::SlowJob) else { return };
        let t = theme::Tokens::get(ctx);
        let text = match problem.kind {
            ProblemKind::Broken => "Part of the app got stuck, so it was stopped and the rest carried on. Your work is kept.",
            _ => "Part of the app is stuck. Restarting clears it, and your work is kept.",
        };
        egui::Panel::top("stuck-banner").frame(egui::Frame::new().fill(t.card).inner_margin(theme::pad::BAR)).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                icons::show(ui, "triangle-alert", crate::theme::icon::MD, t.danger);
                ui.label(egui::RichText::new(i18n::tr(text)).color(t.text)).on_hover_text(problem.summary.clone());
                if let Some(path) = &problem.log
                    && widgets::secondary(ui, None, "Open log").on_hover_text(path.display().to_string()).clicked()
                {
                    self.open_log(path);
                }
                if widgets::secondary(ui, None, "Restart").clicked() {
                    match craft_anything_platform::process::start_another_copy() {
                        Ok(_) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                        Err(e) => self.toast(e.message, true),
                    }
                }
                if widgets::secondary(ui, None, "Dismiss").clicked() {
                    sync::dismiss(&problem.summary);
                }
            });
        });
    }

    /// Show a failure log in the system's viewer for text files.
    pub(crate) fn open_log(&mut self, path: &std::path::Path) {
        if let Err(e) = craft_anything_platform::open_path(path) {
            self.toast(format!("{}: {}", e.message, path.display()), true);
        }
    }

    /// Open a file or folder as the active target.
    pub fn open_path(&mut self, path: PathBuf) {
        self.open_path_with(path, true);
    }

    /// As [`CraftApp::open_path`], letting the caller choose whether to detach any attached build
    /// workspace's `investigation.cany` before opening the target (#2341).
    pub(crate) fn open_path_with(&mut self, path: PathBuf, detach_workspace: bool) {
        let path = if path.is_absolute() { path } else { std::env::current_dir().map(|d| d.join(&path)).unwrap_or(path) };
        let engine = self.engine.clone();
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string());
        self.toast(i18n::trf("Opening {name}…", &[("name", &name)]), false);
        self.jobs.spawn(i18n::trf("Open {name}", &[("name", &name)]), true, move |j| {
            if detach_workspace {
                engine.session().detach_workspace_investigation();
            }
            let params = json!({"path": path.to_string_lossy()});
            let result = engine.call("core_target_open", params, CallOptions::new(Caller::Ui).with_cancel(j.cancel.clone())).map(|o| match o {
                ToolOutput::Value(v) => v,
                ToolOutput::Evidence(e) => serde_json::to_value(*e).unwrap_or(Value::Null),
            });
            Ok(Done::Opened { path, result, detach_workspace })
        });
    }

    /// Show a native file dialog on a worker thread.
    pub fn pick(&mut self, pick: Pick) {
        if self.headless {
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        let target = match project::picture_picker_target(self, pick) {
            Ok(target) => target,
            Err(error) => return self.toast(error.message, true),
        };
        #[cfg(not(target_arch = "wasm32"))]
        let suggested = game_files::suggested_name(self);
        #[cfg(not(target_arch = "wasm32"))]
        self.jobs.spawn("Choose a file", false, move |_| {
            let d = rfd::AsyncFileDialog::new();
            if let Some(target) = target {
                const PICTURES: &[&str] = &["png", "jpg", "jpeg", "webp", "gif"];
                let d = if pick == Pick::Pictures {
                    d.set_title(tr("Pictures of the original")).add_filter(tr("Pictures"), PICTURES)
                } else {
                    // A message also takes videos (`workspace::is_video`); either kind can be picked.
                    let both: Vec<&str> = PICTURES.iter().chain(&["mp4", "webm", "mov"]).copied().collect();
                    d.set_title(tr("Attach pictures or videos"))
                        .add_filter(tr("Pictures and videos"), &both)
                        .add_filter(tr("Pictures"), PICTURES)
                        .add_filter(tr("Videos"), &["mp4", "webm", "mov"])
                };
                let files = pollster::block_on(d.pick_files());
                let files: Vec<PathBuf> = files.unwrap_or_default().iter().map(|h| h.path().to_path_buf()).collect();
                return Ok(if pick == Pick::Pictures { Done::Pictures { files, target } } else { Done::ToAttach { files, target } });
            }
            let handle = match pick {
                Pick::OpenFile => pollster::block_on(d.set_title(tr("Open an app or file")).pick_file()),
                Pick::OpenFolder => pollster::block_on(d.set_title(tr("Open a folder or app bundle")).pick_folder()),
                Pick::GhidraDir => pollster::block_on(d.set_title(tr("Where is Ghidra installed?")).pick_folder()),
                Pick::TargetFile => pollster::block_on(d.set_title(tr("Pick the app, game or file to rebuild")).pick_file()),
                Pick::TargetFolder => pollster::block_on(d.set_title(tr("Pick the app or game folder")).pick_folder()),
                Pick::ProjectsDir => pollster::block_on(d.set_title(tr("Where should new projects go?")).pick_folder()),
                Pick::ProjectFolder => pollster::block_on(d.set_title(tr("Pick the folder for this project")).pick_folder()),
                Pick::OwnProject => pollster::block_on(d.set_title(tr("Pick your project's folder")).pick_folder()),
                Pick::ExtraProjectsDir => pollster::block_on(d.set_title(tr("Pick a folder with projects in it")).pick_folder()),
                Pick::GameFolder => pollster::block_on(d.set_title(tr("Pick the game's folder")).pick_folder()),
                Pick::SavePicture => pollster::block_on(d.set_title(tr("Save the picture")).add_filter("PNG", &["png"]).set_file_name(&suggested).save_file()),
                Pick::AgentProgram => pollster::block_on(d.set_title(tr("Where is the program?")).pick_file()),
                Pick::Pictures | Pick::Attach => None,
            };
            Ok(Done::Picked { pick, path: handle.map(|h| h.path().to_path_buf()) })
        });
    }

    /// The overview tool used for a "first look" and for answering without an AI.
    pub fn first_look_tool(&self) -> Option<&'static str> {
        self.first_tool(&["core_target_triage", "core_overview_show", "native_overview", "core_session_show"])
    }

    pub fn first_look(&mut self, intro: &str, cta: bool) {
        self.first_look_with(intro, cta, true);
    }

    /// Run the overview tool for chat, letting the caller decide whether to detach any attached
    /// build workspace's `investigation.cany` first (#2341).
    pub(crate) fn first_look_with(&mut self, intro: &str, cta: bool, detach_workspace: bool) {
        if let Some(tool) = self.first_look_tool() {
            self.run_tool_with(tool, json!({}), Route::Chat { intro: intro.to_string(), cta }, Consent::NotAsked, detach_workspace);
        }
    }

    /// Load the current rail list if it hasn't been.
    pub fn ensure_rail_loaded(&mut self) {
        let kind = self.state.rail;
        // A stale snapshot (the session was busy) would pick the old target's tool; the
        // workbench asks again each frame while the list is idle.
        // Saved findings come from the evidence, so they show with nothing open too.
        if kind == RailKind::Targets || (self.view.active.is_none() && kind != RailKind::Saved) || self.view_dirty {
            return;
        }
        if matches!(self.state.lists.get(&kind), None | Some(Fill::Idle)) {
            self.load_rail(kind);
        }
    }

    pub fn load_rail(&mut self, kind: RailKind) {
        if kind == RailKind::Saved {
            self.load_saved();
            return;
        }
        let target = self.view.active_target().map(|t| (t.kind, t.path.display().to_string()));
        let Some(tool) = self.first_tool(kind.tools(target.as_ref().map(|t| t.0))) else {
            self.state.lists.insert(kind, Fill::Unavailable(i18n::trf("{name} isn't available yet in this build.", &[("name", &tr(kind.title()))])));
            return;
        };
        if let Some(blocked) = self.blocked(tool) {
            self.state.lists.insert(kind, blocked);
            return;
        }
        let path = target.map(|t| t.1).unwrap_or_default();
        let params = self.params_for(tool, &[("offset", json!(0)), ("limit", json!(2000)), ("input_path", json!(path))]);
        self.run_tool(tool, params, Route::Rail(kind), Consent::NotAsked);
    }

    /// Read one kind of saved findings (`core_evidence_groups_list`) into the Saved findings list.
    pub fn load_saved(&mut self) {
        use craft_anything_engine::tools::evidence_groups::GROUPS_TOOL;
        self.state.saved_seen = Some(self.view.ledger_len);
        if let Some(blocked) = self.blocked(GROUPS_TOOL) {
            self.state.lists.insert(RailKind::Saved, blocked);
            return;
        }
        let params = json!({"group": self.state.saved_group, "offset": 0, "limit": 500});
        self.run_tool(GROUPS_TOOL, params, Route::Rail(RailKind::Saved), Consent::NotAsked);
    }

    /// `Some(Fill::Blocked)` when a tool can't run right now (checked without waiting).
    pub fn blocked(&self, tool: &str) -> Option<Fill> {
        let spec = self.engine.registry().get(tool)?;
        let s = self.engine.try_session()?;
        let a = self.engine.availability(spec, &s);
        let deep_needed = s.clean_room() && !clean_room::allows(tool);
        (!a.available).then(|| if deep_needed { Fill::DeepNeeded } else { Fill::Blocked(a.reason.unwrap_or_default(), a.remediation) })
    }

    /// Fill a centre view for the current selection.
    pub fn load_view(&mut self, tab: CenterTab) {
        let Some(tool) = self.first_tool(tab.tools()) else {
            self.state.views.insert(tab, Fill::Unavailable(i18n::trf("The {name} view isn't available yet in this build.", &[("name", &tr(tab.title()))])));
            return;
        };
        let sel = self.state.selection.clone().unwrap_or(Value::Null);
        let address = workbench::row_address(&sel);
        let name = workbench::row_name(&sel);
        let mut wanted: Vec<(&str, Value)> = vec![("offset", json!(0)), ("limit", json!(4096))];
        if let Some(a) = address.as_ref().or(name.as_ref()) {
            wanted.extend([("address", json!(a)), ("function", json!(a))]);
        }
        if let Some(n) = &name {
            wanted.extend([("name", json!(n)), ("module", json!(n)), ("path", json!(n))]);
        }
        let params = self.params_for(tool, &wanted);
        self.run_tool(tool, params, Route::View(tab), Consent::NotAsked);
    }

    // ---- AI ---------------------------------------------------------------------------------

    pub fn refresh_backends(&mut self) {
        let hub = self.hub.clone();
        self.jobs.spawn("Read AI settings", false, move |_| Ok(backends(&hub)));
    }

    /// Find out which API backends have a key saved in the app, rather than only in the environment
    /// (in the background: the keychain can be slow). Run after the backends are read.
    pub fn check_backend_keys(&mut self) {
        if self.headless {
            return;
        }
        self.backend_keys_request = self.backend_keys_request.wrapping_add(1);
        let (request, hub) = (self.backend_keys_request, self.hub.clone());
        self.jobs.spawn("Read AI settings", false, move |_| Ok(Done::BackendKeys { request, keys: hub.stored_backend_keys() }));
    }

    /// Replace the key saved for an API backend, keeping the backend and its options (#1358).
    pub fn save_backend_key(&mut self, name: String, key: String) {
        self.backend_keys_request = self.backend_keys_request.wrapping_add(1);
        self.backend_key_pending.insert(name.clone());
        let (request, hub) = (self.backend_keys_request, self.hub.clone());
        self.jobs.spawn(tr("Save the key"), true, move |_| {
            let result = hub.set_backend_key(&name, &key);
            let saved_key = result.is_ok().then(|| key.clone());
            let error = result.err().map(|e| e.message);
            Ok(Done::BackendKeyResult { request, name: name.clone(), keys: hub.stored_backend_keys(), error, saved_key, forgot: false })
        });
    }

    /// Forget the key saved for an API backend, so the one in the environment is used again. The
    /// backend itself stays.
    pub fn remove_backend_key(&mut self, name: String) {
        self.backend_keys_request = self.backend_keys_request.wrapping_add(1);
        self.backend_key_pending.insert(name.clone());
        let (request, hub) = (self.backend_keys_request, self.hub.clone());
        self.jobs.spawn(tr("Forget the key"), true, move |_| {
            let error = hub.remove_backend_key(&name).err().map(|e| e.message);
            Ok(Done::BackendKeyResult { request, name: name.clone(), keys: hub.stored_backend_keys(), error, saved_key: None, forgot: true })
        });
    }

    /// Choose the backend that builds or extracts (`None`: its default). Choices are saved one
    /// job at a time and the latest wins, whatever order threads would have run in.
    pub fn set_role(&mut self, role: craft_anything_ai::Role, name: Option<String>) {
        match self.roles_wanted.iter_mut().find(|(r, _)| *r == role) {
            Some(wanted) => wanted.1 = name,
            None => self.roles_wanted.push((role, name)),
        }
        self.save_roles();
    }

    /// Save the role choices made since the last save, unless a save is already running (its
    /// end starts the next).
    fn save_roles(&mut self) {
        if self.roles_job.is_some() || self.roles_wanted.is_empty() {
            return;
        }
        let (hub, wanted) = (self.hub.clone(), std::mem::take(&mut self.roles_wanted));
        self.roles_job = Some(self.jobs.spawn(tr("Choose an AI's job"), true, move |_| {
            for (role, name) in &wanted {
                hub.set_role(*role, name.as_deref()).map_err(|e| e.message)?;
            }
            Ok(backends(&hub))
        }));
    }

    /// A role save ended well: the next choices go out, and a Start that waited for them builds now.
    fn roles_saved_next(&mut self) {
        self.save_roles();
        if !self.roles_saving()
            && let Some(draft) = self.start_after_roles.take()
        {
            self.start_draft(draft);
        }
    }

    /// Role choices are still being saved: a build started now waits for them.
    pub fn roles_saving(&self) -> bool {
        self.roles_job.is_some() || !self.roles_wanted.is_empty()
    }

    pub fn detect_backends(&mut self) {
        if self.detecting {
            return;
        }
        self.detecting = true;
        let hub = self.hub.clone();
        self.jobs.spawn("Look for AI on this computer", true, move |_| Ok(Done::Detected(hub.detect_report(), hub.detect_hints())));
    }

    /// Check a selected local agent through the headless API without blocking the UI.
    pub fn check_agent_connection(&mut self, name: String) {
        if self.agent_connections.get(&name) == Some(&None) {
            return;
        }
        self.agent_connections.insert(name.clone(), None);
        let hub = self.hub.clone();
        let agent = name.clone();
        let job = self.jobs.spawn("Check", true, move |_| {
            let report = hub.test_backend(&agent);
            let sign_in = report.as_ref().ok().and_then(|r| r.billing.map(|billing| (billing, r.account.clone())));
            let status = report.map(|report| report.reply).map_err(|error| error.for_people());
            Ok(Done::AgentConnection(agent, status, sign_in))
        });
        self.agent_connection_jobs.insert(job, name);
    }

    pub fn add_backend(&mut self, config: BackendConfig, key: Option<String>) {
        self.add_backend_with_options(config, BackendOptions::default(), key);
    }

    /// Add a backend with options (an SSH agent's remote command), cancellable with its job.
    pub fn add_backend_with_options(&mut self, config: BackendConfig, options: BackendOptions, key: Option<String>) {
        let hub = self.hub.clone();
        let name = config.name.clone();
        let choices = self.backend_choices;
        let submitted_command = options.command.as_deref().map(str::trim).filter(|c| !c.is_empty()).map(str::to_string);
        self.jobs.spawn(i18n::trf("Connect {name}", &[("name", &name)]), true, move |j| {
            let entry = BackendEntry { config, options };
            let result = hub.add_backend_with_until(entry, key, &j.cancel);
            Ok(Done::BackendAdded { name, result, choices, address: String::new(), submitted_command })
        });
    }

    pub fn choose_backend(&mut self, name: Option<String>) {
        self.backend_choices = self.backend_choices.wrapping_add(1);
        self.select_backend(name);
    }

    /// Select a backend without counting it as the person's choice (an add that finished).
    fn select_backend(&mut self, name: Option<String>) {
        if self.state.backend != name {
            self.state.backend = name;
            if let Some(mut c) = self.conversation.take() {
                c.stop();
            }
        }
    }

    /// Send a question: to the AI when one is set up, otherwise answered by the built-in engines.
    ///
    /// `detach_workspace` is `true` for Beginner Ask ("Just look inside") so a fresh conversation
    /// or no-AI first look detaches any attached build workspace's `investigation.cany`, and
    /// `false` for the Experienced workbench console so it stays attached to the current project.
    pub fn send(&mut self, text: &str, detach_workspace: bool) {
        let text = text.trim().to_string();
        if text.is_empty() {
            return;
        }
        // A saved item attached with "Ask about this" goes with this message, and is shown with it.
        let attachment = self.state.chat_attachment.take();
        let shown = match &attachment {
            Some(a) => format!("{text}\n\n{}", i18n::trf("Attached: {what}", &[("what", &a.label)])),
            None => text.clone(),
        };
        self.state.chat.push(ChatItem::User(shown));
        if self.state.backend.is_some() {
            // Each message to this AI is a choice too: an AI that finishes connecting meanwhile
            // doesn't take over (and stop) the answer.
            self.backend_choices = self.backend_choices.wrapping_add(1);
        }
        if self.conversation.is_some()
            && self.conversation_detaches != detach_workspace
            && let Some(mut c) = self.conversation.take()
        {
            c.stop();
        }
        if self.state.backend.is_some() && self.conversation.is_none() {
            let started = if detach_workspace {
                self.hub.start_detached(self.state.backend.as_deref(), self.beginner())
            } else {
                self.hub.start(self.state.backend.as_deref(), self.beginner())
            };
            match started {
                Ok(c) => {
                    self.conversation = Some(c);
                    self.conversation_detaches = detach_workspace;
                }
                // The AI that was picked didn't start (it may be turned off), so the error is the
                // answer; an AI is set up, so the built-in engines' "no AI brain" line would be wrong.
                Err(e) => {
                    self.state.chat.push(ChatItem::Error { message: e.message, remediation: e.remediation, log: None });
                    return;
                }
            }
        }
        if let Some(c) = self.conversation.as_mut() {
            let sent = if self.settings.mode == Mode::Beginner && self.state.explain_new {
                format!("{text}\n\n(Explain like I'm new to this: plain words, short sentences, no jargon.)")
            } else {
                text
            };
            let sent = match &attachment {
                Some(a) => format!("{sent}\n\n{}", a.for_ai()),
                None => sent,
            };
            self.raw.record_sent(&raw_view::console_agent(self.state.backend.as_deref()), &sent);
            c.send(&sent);
            return;
        }
        if self.view.active.is_none() {
            self.state.chat.push(ChatItem::Assistant {
                text: tr("Open something first: drop a file or app here, or choose \"Just look inside\" on New project. Then I can look inside it."),
                backend: None,
                streaming: false,
            });
            return;
        }
        self.first_look_with(&tr("There's no AI brain set up yet, so here's what the built-in engines found:"), true, detach_workspace);
    }

    /// Stop the answer being worked on: the AI's, and tools working for the conversation. Builds,
    /// downloads and other jobs carry on.
    pub fn stop(&mut self) {
        if let Some(c) = self.conversation.as_mut() {
            c.stop();
        }
        for id in &self.chat_jobs {
            self.jobs.cancel(*id);
        }
    }

    /// An answer is being worked on (the Ask screen's "Working on your answer" and Stop).
    pub fn answering(&self) -> bool {
        self.conversation.as_ref().is_some_and(|c| c.is_busy()) || self.jobs.running().any(|j| self.chat_jobs.contains(&j.id))
    }

    pub fn busy(&self) -> bool {
        self.conversation.as_ref().is_some_and(|c| c.is_busy()) || self.jobs.busy() || self.runs.any_busy()
    }

    fn poll_conversation(&mut self) {
        let Some(c) = self.conversation.as_mut() else { return };
        let events = c.poll();
        if events.is_empty() {
            return;
        }
        self.raw.record(&raw_view::console_agent(self.state.backend.as_deref()), &events);
        for e in events {
            chat::apply_event(&mut self.state.chat, e.clone());
            match e {
                // A chat answer's tool may have saved or forgotten a sign-in, and no job ends for it.
                AgentEvent::ToolFinished { .. } => {
                    self.view_dirty = true;
                    self.sign_in_known = None;
                }
                AgentEvent::TurnDone { backend, input_tokens, output_tokens, tokens_unknown, cost_usd, cost_is_estimate } => {
                    self.view_dirty = true;
                    self.session_usage.tokens_incomplete |= tokens_unknown;
                    self.session_usage.add_turn(input_tokens, output_tokens, cost_usd, cost_is_estimate);
                    let cost = cost_usd.map(|c| format!(", ${c:.4}")).unwrap_or_default();
                    let usage = if tokens_unknown { "token count unknown".into() } else { format!("{input_tokens} in / {output_tokens} out") };
                    self.log(false, format!("{backend}: {usage}{cost}"));
                }
                AgentEvent::Error { message, .. } => self.log(true, message),
                _ => {}
            }
        }
    }

    /// Answer a consent card (from the agent or from a UI-started tool).
    pub fn answer_consent(&mut self, call_id: &str, answer: ConsentAnswer) {
        let mut tool = None;
        for item in &mut self.state.chat {
            if let ChatItem::Consent { call_id: id, answer: a @ None, tool: t, .. } = item
                && id == call_id
            {
                *a = Some(answer);
                tool = Some(t.clone());
            }
        }
        let allow = answer != ConsentAnswer::Deny;
        if answer == ConsentAnswer::AlwaysForProject
            && let Some(t) = &tool
        {
            self.allow_for_project(t.clone());
        }
        if let Some(rest) = call_id.strip_prefix("ui:") {
            // A tool the UI started: run it again with consent.
            let call = rest.parse().ok().and_then(|id| self.pending_consent.remove(&id));
            if allow && let Some((tool, params, route, detach_workspace)) = call {
                self.run_tool_with(&tool, params, route, Consent::Granted, detach_workspace);
            }
        } else if let Some(c) = self.conversation.as_mut() {
            c.answer_consent(call_id, allow);
        }
    }

    fn allow_for_project(&mut self, tool: String) {
        let engine = self.engine.clone();
        self.jobs.spawn("Remember permission", false, move |_| {
            let mut s = engine.session();
            if let Some(p) = s.project.as_mut() {
                if !p.meta.allowed_tools.contains(&tool) {
                    p.meta.allowed_tools.push(tool);
                }
                p.save_meta().map_err(|e| e.message)?;
            }
            Ok(Done::Nothing)
        });
    }

    // ---- report -----------------------------------------------------------------------------

    pub fn export_report(&mut self) {
        let md = report::markdown(&self.state.chat, self.view.active_target(), self.view.clean_room);
        if self.headless {
            return;
        }
        let name = self.view.active_target().map(|t| format!("{} report.md", t.name)).unwrap_or_else(|| "Craft Anything report.md".into());
        let engine = self.engine.clone();
        #[cfg(not(target_arch = "wasm32"))]
        self.jobs.spawn("Export report", true, move |_| {
            let picked = pollster::block_on(
                rfd::AsyncFileDialog::new().set_title(tr("Save the report")).set_file_name(&name).add_filter("Markdown", &["md"]).save_file(),
            );
            let Some(h) = picked else { return Ok(Done::Wrote { what: "report".into(), path: None }) };
            let path = h.path().to_path_buf();
            // Written by the core_report_save tool, as any other client would.
            let params = json!({"path": path.display().to_string(), "text": md});
            engine.call("core_report_save", params, CallOptions::new(Caller::Ui)).map_err(|e| e.message)?;
            Ok(Done::Wrote { what: "report".into(), path: Some(path) })
        });
    }

    // ---- results ----------------------------------------------------------------------------

    /// Apply a whole hub read, keeping edits whose worker has not answered yet. `job` is the job
    /// that read it, and `roles_saved` says it was a role save's own result.
    fn apply_backends(&mut self, snapshot: BackendSnapshot, job: u64, roles_saved: bool) -> bool {
        let BackendSnapshot { read, backends, builder, extractor, options, replaced, missing_key } = snapshot;
        // A snapshot read before the one shown is dropped (#1721), so a slow refresh can't put
        // back what a save changed. A role save's own result still sends the next choices out;
        // its list is older than one already shown, so read it again.
        if read < self.backends_read {
            if roles_saved {
                self.roles_saved_next();
                if !self.roles_saving() {
                    self.refresh_backends();
                }
            }
            return false;
        }
        self.backends_read = read;
        if self.state.backend.as_ref().is_some_and(|n| !backends.iter().any(|c| &c.name == n)) {
            self.state.backend = None;
        }
        self.backends = backends;
        // While role choices are being saved, or when this read was started before the last save
        // ended, its roles may predate the save: keep what's shown, which the save's own result
        // (or the read after a failed one) set.
        if roles_saved || (!self.roles_saving() && job >= self.roles_floor) {
            self.builder = builder;
            self.extractor = extractor;
        }
        self.missing_key = missing_key;
        self.backend_options = options;
        self.program_replaced = replaced;
        self.model_tuning.retain(|name, state| {
            let keep = self.backends.iter().any(|backend| backend.name == *name && craft_anything_ai::model_options::supported(backend))
                && self.backend_options.get(name).and_then(|options| options.cli_model.as_ref()) == state.cli_model.as_ref();
            if keep && !state.saving {
                state.restore_context(self.backend_options.get(name).and_then(|options| options.cli_context));
            }
            keep
        });
        if roles_saved {
            self.roles_saved_next();
        }
        // Settings shows which backends have a saved key; the list may have changed.
        self.check_backend_keys();
        true
    }

    /// Apply a completed background job, reporting failures and accepting picker results only for matching requests.
    fn handle_done(&mut self, done: jobs::Finished<Done>) {
        let job = done.job;
        // A project write that just finished may have changed the open project's saved entry.
        // A projects read started before it could hold the file from before it, so start a new
        // one now (or when the last of several writes finishes, see `refresh_projects`).
        if self.workspace_writes.remove(&job) {
            self.refresh_projects();
        }
        let checked_agent = self.agent_connection_jobs.remove(&job);
        let model_save = self.model_save_jobs.iter().find_map(|(name, id)| (*id == job).then(|| name.clone()));
        if let Some(name) = &model_save {
            self.model_save_jobs.remove(name);
            if let Some(state) = self.model_tuning.get_mut(name) {
                state.saving = false;
                if let Some(options) = self.backend_options.get(name)
                    && options.cli_model == state.cli_model
                {
                    state.restore_context(options.cli_context);
                }
            }
        }
        if self.saving == Some(job) {
            self.saving = None;
        }
        if self.creating == Some(job) {
            self.creating = None;
        }
        self.limit_jobs.retain(|_, id| *id != job);
        if self.signing_in == Some(job) {
            self.signing_in = None;
        }
        // Any job may have saved or forgotten a sign-in (a button, the palette).
        self.sign_in_known = None;
        // The form's own request: a newer Add replaces it, and an older answer is then stale.
        let form_request = self.server_form.connecting.as_ref().is_some_and(|(id, ..)| *id == job);
        if form_request {
            self.server_form.connecting = None;
        }
        let roles_saved = self.roles_job == Some(job);
        if roles_saved {
            self.roles_job = None;
            // Reads started from here on see this save; older ones may not have.
            self.roles_floor = self.jobs.next_id();
        }
        self.chat_jobs.retain(|id| *id != job);
        let done = match done.result {
            Ok(d) => d,
            Err(e) => {
                self.log(true, e.clone());
                // A role choice that couldn't be saved keeps a waiting Start from building
                // with the old one; choices made since are still saved.
                if roles_saved {
                    self.start_after_roles = None;
                    self.save_roles();
                    // Part of the batch may have been saved before it failed: show what's saved
                    // now. A save started just above brings its own list instead, and a read
                    // that arrives while another save is pending can't replace the choice shown.
                    if !self.roles_saving() {
                        self.refresh_backends();
                    }
                }
                self.conversation_job_failed(job);
                // A Game files job that failed in the worker settles only its own request; one a
                // newer pick replaced is logged above and says nothing.
                if let Some(pending) = self.state.game.finish(job) {
                    if pending.current {
                        match pending.kind {
                            GameJob::FolderScan => self.state.game.looking = false,
                            GameJob::Listing => self.state.game.loading = false,
                            // What the game is made of holds neither spinner.
                            GameJob::Triage => {}
                        }
                        self.toast(e, true);
                    }
                    return;
                }
                if let Some(agent) = checked_agent {
                    // A check that couldn't run says nothing about the account: stop naming it.
                    self.agent_sign_ins.remove(&agent);
                    self.stale_agent_checks.remove(&agent);
                    self.agent_connections.insert(agent, Some(Err(e.clone())));
                }
                self.detecting = false;
                self.facts_read(job, None);
                // A failed or cancelled engine download frees the button to try again.
                if self.engine_flow.job.is_some_and(|(_, id)| id == job) {
                    self.engine_flow.job = None;
                }
                if self.ghidra.job == Some(job) {
                    self.ghidra.job = None;
                    // The upgrade dialog was closed while this ran, and nothing is left to carry
                    // its intent: a Ghidra dialog opened later says what is true. With that dialog
                    // still open the intent stays, so a retry reads right.
                    if self.state.modal != Some(state::Modal::Ghidra) {
                        self.ghidra.upgrade = false;
                    }
                }
                self.toast(e, true);
                return;
            }
        };
        match done {
            Done::Nothing => {}
            Done::Projects { mut projects, active, read } => {
                // Reads can finish out of order. One that began before the newest read is
                // already older than what the newest one will deliver, even if both began from
                // the same workspace, so it can't put its list or active entry back.
                if read == self.projects_read {
                    projects.retain(|w| self.settings.lists_project(&w.root));
                    // The disk listing is authoritative: a project deleted or moved outside the
                    // app isn't put back from the open workspace's cached copy.
                    // Only take the refreshed active project when it still matches the workspace
                    // the read began with. A person-field change such as a budget through
                    // `try_set_person` may not move `manifest.updated_ms`, so compare the
                    // workspace itself; an unlisted active project stays as it is.
                    let unchanged = match (active.as_deref(), &self.workspace) {
                        (Some(snapshot), Some(current)) => snapshot == current,
                        (None, None) => true,
                        _ => false,
                    };
                    if unchanged
                        && let Some(current) = &self.workspace
                        && let Ok(owner) = current.identity()
                        && let Some(refreshed) = projects.iter().find(|w| w.root == current.root && w.identity().is_ok_and(|project| project == owner)).cloned()
                    {
                        // A replacement at the same path belongs in the list, but doesn't
                        // silently acquire the open project's draft or active conversation.
                        self.set_workspace(refreshed);
                    }
                    self.projects = projects;
                    self.refresh_pins();
                    if !unchanged {
                        // The workspace changed while this read ran, so the active entry it saw
                        // is old. Read again from the workspace as it is now.
                        self.refresh_projects();
                    }
                }
            }
            Done::Facts(f) => self.facts_read(job, Some(f)),
            Done::PicturesAdded(added) => self.pictures_added(added),
            Done::Created { ws, request, backend, pictures, attached, feed } => self.created(*ws, request, backend, pictures, attached, feed),
            Done::ProjectFeed { root, items } => self.conversation_read(job, root, items),
            Done::ProjectAnswer { root, id, shown, result, every_new_project } => self.answer_written(job, root, id, shown, result, every_new_project),
            Done::Thumb { path, image } => self.thumb_ready(path, image),
            Done::Preview { path, image } => self.preview_ready(path, image),
            Done::Tool { tool, params, route, result, detach_workspace, detached_no_target } => {
                if detached_no_target && matches!(route, Route::Chat { .. }) {
                    self.view_dirty = true;
                    self.state.chat.push(ChatItem::Assistant {
                        text: tr("Open something first: drop a file or app here, or choose \"Just look inside\" on New project. Then I can look inside it."),
                        backend: None,
                        streaming: false,
                    });
                } else {
                    self.tool_done(tool, params, route, result, detach_workspace);
                }
            }
            Done::Acted { tool, params, result } => self.acted(job, tool, &params, result),
            Done::ProjectDeleted { project, result } => self.managed("project_delete", result, Some(&project)),
            Done::Opened { path, result, detach_workspace } => match result {
                Ok(v) => {
                    // Another target: a new conversation, so answers about two things don't mix. The
                    // engine keeps one target per content, so compare with the path it kept.
                    let kept = v.get("path").and_then(Value::as_str).map_or_else(|| path.clone(), PathBuf::from);
                    if self.view.active_target().is_some_and(|t| t.path != kept) {
                        self.state.chat.clear();
                        if let Some(mut c) = self.conversation.take() {
                            c.stop();
                        }
                    }
                    self.settings.recent.retain(|p| p != &path);
                    self.settings.recent.insert(0, path.clone());
                    self.settings.recent.truncate(12);
                    self.settings_changed();
                    self.state.lists.clear();
                    self.state.views.clear();
                    self.state.selection = None;
                    self.view_dirty = true;
                    let name = v.get("name").and_then(Value::as_str).unwrap_or("it").to_string();
                    self.toast(i18n::trf("Opened {name}", &[("name", &name)]), false);
                    self.log(false, format!("Opened {}", path.display()));
                    if self.beginner() {
                        self.state.screen = Screen::Ask;
                        self.state.chat.push(ChatItem::Status(i18n::trf("Opened {name}. Taking a first look…", &[("name", &name)])));
                        self.first_look_with(&tr("Here's a first look:"), false, detach_workspace);
                    } else {
                        self.state.screen = Screen::Workbench;
                        self.state.rail = if self.state.rail == RailKind::Targets { RailKind::Functions } else { self.state.rail };
                        // The list's tool depends on the new target's kind, not the one shown before.
                        self.refresh_view();
                        self.ensure_rail_loaded();
                    }
                }
                Err(e) if clean_room::is_refusal(&e) => self.state.modal = Some(state::Modal::DeepMode),
                Err(e) => {
                    self.log(true, format!("Couldn't open {}: {}", path.display(), e.message));
                    self.toast(e.for_people(), true);
                }
            },
            Done::Detected(report, hints) => {
                self.detect_hints = hints;
                self.detecting = false;
                self.log(false, format!("Found {} AI option(s) on this computer", report.found.len()));
                self.detect_left_out = report.left_out;
                self.detected = Some(report.found);
            }
            Done::AgentConnection(name, result, sign_in) => {
                let stale = self.stale_agent_checks.remove(&name);
                match sign_in.filter(|_| !stale) {
                    Some(seen) => self.agent_sign_ins.insert(name.clone(), seen),
                    None => self.agent_sign_ins.remove(&name),
                };
                self.agent_connections.insert(name, Some(result));
            }
            Done::Backends(snapshot) => {
                // An agent app found by an earlier look isn't saved: with nothing set up that can
                // build, look again, or "Automatic (Claude Code)" from setup is gone after a restart.
                // Not when an agent app is saved: one the person turned off stays off.
                if self.apply_backends(snapshot, job, roles_saved)
                    && self.detected.is_none()
                    && !self.can_build()
                    && !self.backends.iter().any(|b| b.kind == craft_anything_ai::BackendKind::AgentCli)
                {
                    self.detect_backends();
                }
            }
            Done::BackendKeys { request, keys } => {
                if request == self.backend_keys_request {
                    self.backend_keys = Some(keys);
                }
            }
            Done::BackendKeyResult { request, name, keys, error, saved_key, forgot } => {
                self.backend_key_pending.remove(&name);
                if forgot && error.is_none() {
                    self.backend_key_inputs.remove(&name);
                } else if let Some(key) = saved_key
                    && self.backend_key_inputs.get(&name).is_some_and(|draft| draft.trim() == key)
                {
                    self.backend_key_inputs.remove(&name);
                }
                if request == self.backend_keys_request {
                    self.backend_keys = Some(keys);
                } else {
                    // A later check superseded this mutation and may have read before it landed.
                    self.check_backend_keys();
                }
                if let Some(error) = error {
                    self.log(true, error.clone());
                    self.toast(error, true);
                }
            }
            Done::ModelsListed { slot, seq, result } => model_pick::listed(self, &slot, seq, result),
            Done::EndpointTested { seq, result } => model_pick::endpoint_tested(self, seq, result),
            Done::ComfyTested { seq, result } => model_pick::comfy_tested(self, seq, result),
            Done::BackendTested { name, result } => model_pick::backend_tested(self, name, result),
            Done::ModelChoices { name, result } => match result {
                // Kept only while the picker is still open for that AI.
                Ok(models) if self.model_picker.as_ref().is_some_and(|(n, _)| *n == name) => self.model_picker = Some((name, Some(models))),
                Ok(_) => {}
                Err(e) => {
                    self.model_picker = None;
                    self.toast(e.for_people(), true);
                }
            },
            Done::AgentModelChoices { request, context, result } => {
                // Keep a matching result even while the engine is busy. Settings invalidates
                // changed contexts once it can read the session again; saving rechecks too.
                if let Some(picker) = self.agent_model_picker.as_mut().filter(|p| p.request == request && p.context == *context) {
                    picker.result = Some(result.map_err(|e| e.for_people()));
                }
            }
            Done::ModelTuning { name, cli_model, result } => {
                let current = self.backend_options.get(&name).and_then(|options| options.cli_model.clone());
                if self.model_tuning.get(&name).is_some_and(|state| state.cli_model == cli_model) {
                    if current != cli_model {
                        self.model_tuning.remove(&name);
                    } else {
                        match result {
                            Ok(choices) => {
                                if let Some(draft) = self.model_tuning.get_mut(&name) {
                                    draft.set_choices(choices);
                                }
                            }
                            Err(error) => {
                                if let Some(state) = self.model_tuning.get_mut(&name) {
                                    state.error = Some(error.for_people());
                                }
                            }
                        }
                    }
                }
            }
            Done::ModelChanged { name, result } => match result {
                Ok(snapshot) => {
                    if self.apply_backends(snapshot, job, roles_saved) && model_save.as_deref() == Some(name.as_str()) {
                        self.model_tuning.remove(&name);
                    }
                }
                Err(error) => {
                    self.toast(error.for_people(), true);
                }
            },
            Done::ModelOptionsSaved { result } => match result {
                Ok(snapshot) => {
                    self.apply_backends(snapshot, job, roles_saved);
                }
                Err(error) => {
                    self.toast(error.for_people(), true);
                }
            },
            Done::BackendAdded { name, result, choices, address, submitted_command } => match result {
                Ok(()) => {
                    if self.server_form.name.trim() == name {
                        self.server_form = ServerForm::default();
                    }
                    self.toast(i18n::trf("{name} is ready", &[("name", &name)]), false);
                    // Clear only the draft this add sent: a command edited while the check ran is
                    // newer and stays.
                    if self.state.remote_commands.get(&name).is_some_and(|draft| draft.trim() == submitted_command.as_deref().unwrap_or("")) {
                        self.state.remote_commands.remove(&name);
                    }
                    // Picking another AI (or none) while this one connected wins.
                    if choices == self.backend_choices {
                        self.select_backend(Some(name));
                    }
                    self.refresh_backends();
                }
                // Stopping an add says nothing new about the server: a list it offered stays.
                Err(e) if e.code == ErrorCode::Cancelled => self.toast(i18n::trf("Stopped adding {name}.", &[("name", &name)]), false),
                Err(e) => {
                    // The form's own request answered: several chat models and none known to be
                    // loaded fill the form's model list when it has none yet, for the address that
                    // was asked and only while the form still shows that server. Nothing is picked
                    // for the person: the list stays on Automatic until they choose.
                    if form_request {
                        let models = craft_anything_ai::models_to_choose(&e);
                        let same = self.server_form.name.trim() == name && self.server_form.address.trim() == address;
                        if same && !models.is_empty() && self.server_form.choice.models.is_empty() {
                            self.server_form.choice.models = models;
                        }
                    }
                    self.toast(e.for_people(), true);
                }
            },
            Done::Picked { pick, path } => {
                if let Some(path) = path {
                    match pick {
                        Pick::OpenFile | Pick::OpenFolder => self.open_path_with(path, self.state.screen != Screen::Workbench),
                        Pick::GhidraDir => {
                            self.settings.engines.ghidra.install_dir = Some(path);
                            self.settings_changed();
                        }
                        Pick::TargetFile | Pick::TargetFolder => {
                            self.state.make.target = craft_anything_engine::workspace::TargetRef::Local { path: path.clone() };
                            self.state.make.game = pick == Pick::TargetFolder;
                            self.state.make.editing_url = false;
                            self.state.make.builder = None;
                            self.detect_game_engine(path);
                        }
                        Pick::ProjectsDir => {
                            self.settings.projects_dir = Some(path);
                            self.settings_changed();
                            self.refresh_projects();
                        }
                        Pick::ProjectFolder => folders::picked(self, path),
                        Pick::OwnProject => folders::picked_own(self, path),
                        Pick::ExtraProjectsDir => self.add_project_folder(path),
                        Pick::GameFolder => game_files::folder_picked(self, path),
                        Pick::SavePicture => game_files::save_to(self, path),
                        Pick::AgentProgram => {
                            if let Some(name) = self.picking_program_for.take() {
                                self.set_agent_program(&name, Some(path.display().to_string()));
                            }
                        } // Several files: these come back as Done::Pictures / Done::ToAttach.
                        Pick::Pictures | Pick::Attach => {}
                    }
                }
            }
            Done::Pictures { files, target } | Done::ToAttach { files, target } => self.check_pictures(files, target),
            Done::Pasted { project, files, refused } => self.pasted(project, files, refused),
            Done::PicturesChecked { files, refused, target } => self.pictures_checked(files, refused, target),
            Done::Attached { ws, text, attachments, files } => self.deliver(*ws, text, attachments, files),
            Done::GameEngines(inv) => self.engines_found(inv),
            Done::GameFound { path, found } => {
                // Only if that game is still the one picked.
                if self.state.make.target == (craft_anything_engine::workspace::TargetRef::Local { path }) {
                    self.state.make.found = found;
                }
            }
            Done::EngineGot { builder, installer } => self.engine_got(builder, installer),
            Done::GhidraGot(launcher) => self.ghidra_got(launcher),
            Done::AssetKeys(keys) => self.asset_keys = Some(keys),
            Done::Wrote { what, path } => {
                if let Some(p) = path {
                    self.toast(format!("{} {}", tr("Saved"), p.display()), false);
                    self.log(false, format!("Wrote {what} to {}", p.display()));
                }
            }
        }
    }

    fn tool_done(&mut self, tool: String, params: Value, route: Route, result: Result<ToolOutput, ToolError>, detach: bool) {
        self.view_dirty = true;
        let fill = match &result {
            Ok(ToolOutput::Evidence(e)) => Fill::Ready(e.clone()),
            Ok(ToolOutput::Value(v)) => Fill::Value(v.clone()),
            Err(e) if e.code == ErrorCode::ConsentRequired => Fill::Blocked(e.message.clone(), e.remediation.clone()),
            Err(e) if clean_room::is_refusal(e) => Fill::DeepNeeded,
            Err(e) => Fill::Error(e.message.clone(), e.remediation.clone()),
        };
        match &result {
            Ok(_) => self.log(false, format!("{tool} finished")),
            Err(e) => self.log(true, format!("{tool}: {}", e.message)),
        }
        match route {
            Route::Rail(k) => {
                self.state.lists.insert(k, fill);
            }
            Route::View(t) => {
                self.state.views.insert(t, fill);
            }
            Route::Palette => {
                if let Fill::Ready(e) = &fill {
                    self.state.selected_evidence = Some(e.id.clone());
                }
                self.state.views.insert(CenterTab::Result, fill);
                self.state.center = CenterTab::Result;
            }
            Route::Silent => {}
            Route::Chat { intro, cta } => {
                match result {
                    Ok(ToolOutput::Evidence(e)) => self.state.chat.push(ChatItem::Proof { intro, evidence: e }),
                    Ok(ToolOutput::Value(v)) => {
                        self.state.chat.push(ChatItem::Assistant { text: format!("{intro}\n\n{}", chat::describe_value(&v)), backend: None, streaming: false })
                    }
                    Err(e) if e.code == ErrorCode::ConsentRequired => {
                        let title = self.engine.registry().get(&tool).map(|s| s.title.to_string()).unwrap_or_else(|| tool.clone());
                        // The card carries a short id; the call it stands for waits here.
                        let id = self.next_consent;
                        self.next_consent += 1;
                        self.pending_consent.insert(id, (tool.clone(), params, Route::Chat { intro, cta }, detach));
                        self.state.chat.push(ChatItem::Consent { call_id: format!("ui:{id}"), tool, title, explanation: e.message, answer: None });
                        return;
                    }
                    Err(e) if clean_room::is_refusal(&e) => {
                        self.state.modal = Some(state::Modal::DeepMode);
                        return;
                    }
                    Err(e) => self.state.chat.push(ChatItem::Error { message: e.message, remediation: e.remediation, log: None }),
                }
                if cta {
                    self.state.chat.push(ChatItem::AddBrain);
                }
            }
        }
    }

    // ---- frame ------------------------------------------------------------------------------

    /// Per-frame housekeeping: results, events, snapshot, theme. Never blocks.
    pub fn tick(&mut self, ctx: &egui::Context) {
        if !self.started {
            self.started = true;
            // Apply an explicit saved scale only when this profile starts. A new frame must not
            // override egui's current zoom or its native pixels-per-point.
            if let Some(scale) = self.settings.ui_scale {
                ctx.set_zoom_factor(bounded_zoom(scale));
            }
            // Advanced mode opens on the workbench, unless a project was open.
            if !self.beginner() && self.state.screen == Screen::Home {
                self.state.screen = Screen::Workbench;
            }
            self.jobs.set_repaint(ctx);
            if !self.headless {
                self.refresh_backends();
                self.refresh_projects();
                self.refresh_game_engines();
                self.check_asset_keys();
                if !self.settings.first_run_done {
                    self.detect_backends();
                }
            }
        }
        // eframe reports the system's appearance in each frame's input, and again when it changes.
        self.system_theme = ctx.system_theme();
        let want = self.theme_kind();
        if self.applied_theme != Some(want) {
            theme::apply(ctx, want);
            self.applied_theme = Some(want);
        }
        self.take_finished_jobs();
        if let Some(url) = self.open_url.take() {
            ctx.open_url(egui::OpenUrl::new_tab(url));
        }
        guard("conversation", || self.poll_conversation());
        guard("rebuild", || self.poll_run());
        guard("pins", || self.poll_pins(ctx));
        // Back from another window: projects may have been added, moved or removed meanwhile.
        if !self.headless && ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::WindowFocused(true)))) {
            self.refresh_projects();
            self.refresh_side_panel();
        }
        // Another project shown (or none read yet): read its files.
        if let Some(root) = self.workspace.as_ref().map(|w| &w.root).filter(|r| **r != self.facts.root) {
            self.facts = project::Facts { root: root.clone(), ..Default::default() };
            self.thumbs.clear();
            self.refresh_side_panel();
        }
        self.read_facts(ctx);
        self.flush_settings(ctx);
        // A build asked something while the window is behind others: flash it in the taskbar.
        if std::mem::take(&mut self.attention) && !ctx.input(|i| i.viewport().focused.unwrap_or(true)) {
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational));
        }
        self.refresh_view();
        // A busy session needs another snapshot attempt even when the workbench is empty.
        // A conversation and jobs are checked on a timer; runs repaint the window themselves
        // (`RunOptions::wake`), so only a slow check covers them.
        if self.view_dirty || self.conversation.as_ref().is_some_and(|c| c.is_busy()) || self.jobs.busy() {
            ctx.request_repaint_after(Duration::from_millis(100));
        } else if self.runs.any_busy() {
            ctx.request_repaint_after(Duration::from_secs(1));
        }
        // Dropped pictures go to the prompt box on Make or a project (videos too, on a project);
        // anything else opens.
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect());
        let pictures = !dropped.is_empty() && dropped.iter().all(|p| craft_anything_engine::workspace::is_picture(p));
        let attachments = !dropped.is_empty() && dropped.iter().all(|p| craft_anything_engine::workspace::is_attachment(p));
        match self.state.screen {
            Screen::Project if attachments => self.attach(dropped),
            Screen::Home if pictures => self.add_pictures(dropped),
            _ => {
                if let Some(p) = dropped.into_iter().next() {
                    self.open_path_with(p, self.state.screen != Screen::Workbench);
                }
            }
        }
    }

    /// Whether an update may install now: it closes the app, so not while work is running or
    /// unsaved, nor while a sign-in window is open (its job is invisible, and closing would lose
    /// the sign-in before the browser profile is saved).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn safe_to_install(&self) -> bool {
        !self.jobs.busy()
            && !self.runs.any_busy()
            && !self.conversation.as_ref().is_some_and(|c| c.is_busy())
            && !self.settings_dirty
            && self.save_due.is_none()
            && self.saving.is_none()
            && self.signing_in.is_none()
    }

    /// Draw the whole interface.
    pub fn show(&mut self, ui: &mut egui::Ui) {
        self.draw(ui);
        // Read after drawing, on every path out of it: the next frame's Esc needs it.
        self.text_was_focused = ui.ctx().text_edit_focused();
    }

    fn draw(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        #[cfg(not(target_arch = "wasm32"))]
        {
            let safe = self.safe_to_install();
            if self.updates.show(&ctx, safe) {
                return;
            }
        }
        self.tick(&ctx);
        self.shortcuts(&ctx);
        #[cfg(target_os = "macos")]
        menu::update(self, &ctx);
        let t = theme::Tokens::get(&ctx);
        // The title bar is on every screen: it is how the window moves, resizes and closes.
        titlebar::bar(self, ui);
        self.stuck_banner(ui, &ctx);
        if !self.settings.first_run_done {
            egui::CentralPanel::default().frame(egui::Frame::new().fill(t.canvas)).show(ui, |ui| guard_ui(ui, "first run", |ui| first_run::show(self, ui)));
            // An AI added from the first run reports a failure here (a wrong address or key).
            self.toasts(&ctx);
            widgets::text_box_menu(&ctx);
            titlebar::window_edge(&ctx);
            titlebar::resize_edges(&ctx);
            return;
        }

        if self.beginner() || self.state.screen != Screen::Workbench {
            egui::Panel::left("app-sidebar")
                .exact_size(sidebar::width(self, &ctx))
                .resizable(false)
                .frame(egui::Frame::new().fill(t.chrome).inner_margin(theme::pad::GUTTER))
                .show(ui, |ui| guard_ui(ui, "sidebar", |ui| sidebar::show(self, ui)));
            egui::CentralPanel::default().frame(egui::Frame::new().fill(t.canvas)).show(ui, |ui| {
                guard_ui(ui, "simple", |ui| match self.state.screen {
                    Screen::Home | Screen::Workbench => home::show(self, ui),
                    Screen::Ask => chat::ask_screen(self, ui),
                    Screen::Project => project::show(self, ui),
                    Screen::GameFiles => game_files::show(self, ui),
                })
            });
        } else {
            guard_ui(ui, "workbench", |ui| workbench::show(self, ui));
        }
        palette::show(self, &ctx);
        settings_ui::show(self, &ctx);
        home::modals(self, &ctx);
        activity_box::windows(self, &ctx);
        self.toasts(&ctx);
        widgets::text_focus_ring(&ctx);
        widgets::text_box_menu(&ctx);
        self.drop_overlay(&ctx);
        titlebar::window_edge(&ctx);
        titlebar::resize_edges(&ctx);
    }

    /// Messages float over the bottom of the window, newest at the bottom: the screen under them
    /// doesn't move when one comes or goes.
    fn toasts(&mut self, ctx: &egui::Context) {
        const CONFIRMATION: Duration = Duration::from_secs(4);
        // Times and messages stay in step even if something cleared the messages directly.
        self.toast_at.resize(self.state.toasts.len(), Instant::now());
        let mut i = 0;
        while i < self.state.toasts.len() {
            let gone = !self.state.toasts[i].1 && self.toast_at.get(i).is_some_and(|t| t.elapsed() >= CONFIRMATION);
            if gone {
                self.state.toasts.remove(i);
                self.toast_at.remove(i);
            } else {
                i += 1;
            }
        }
        if let Some(next) = self.state.toasts.iter().zip(&self.toast_at).filter(|((_, e), _)| !e).map(|(_, t)| CONFIRMATION.saturating_sub(t.elapsed())).min() {
            ctx.request_repaint_after(next);
        }
        // Settings already renders errors inside its bounded page. Keep them stored for its
        // dismissal controls (and for when Settings closes), without painting a second copy.
        let settings_errors = self.state.settings_open && self.settings.first_run_done;
        if self.state.toasts.iter().all(|(_, error)| settings_errors && *error) {
            return;
        }
        let t = theme::Tokens::get(ctx);
        // Under the title bar, in the middle. Anywhere a message sits it is over something (at
        // the bottom, the prompt box's switches just pressed; in a corner, a side panel; here, a
        // screen's tabs), so the card lets clicks through to what is under it. Only its close
        // button, drawn in a layer of its own, takes a click.
        let width = (ctx.content_rect().width() - 2.0 * theme::space::LG).clamp(200.0, 420.0);
        let mut dismiss = None;
        // Where each card keeps room for its close button.
        let mut close_at = Vec::with_capacity(self.state.toasts.len());
        egui::Area::new(egui::Id::unique("toasts"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, titlebar::HEIGHT + theme::space::SM))
            .interactable(false)
            .fade_in(true)
            .show(ctx, |ui| {
                ui.set_width(width);
                ui.spacing_mut().item_spacing = egui::vec2(theme::space::SM, theme::space::XS);
                // The mark and the close button are boxes of one size, and the words between
                // them sit on that box's middle line: the same room on every side, however many
                // lines the message takes.
                let side = theme::ControlSize::Small.height();
                let line = theme::leading(theme::SMALL);
                let nudge = ((side - line) / 2.0).max(0.0);
                let inner = width - 2.0 * theme::space::MD - 2.0;
                for (i, (text, error)) in self.state.toasts.iter().enumerate() {
                    if settings_errors && *error {
                        continue;
                    }
                    egui::Frame::new()
                        .fill(t.field)
                        .stroke(egui::Stroke::new(1.0, t.card_border))
                        .corner_radius(t.r_lg())
                        .shadow(egui::Shadow { offset: [0, 8], blur: 24, spread: 0, color: t.shadow })
                        .inner_margin(theme::pad::PANEL)
                        .show(ui, |ui| {
                            ui.set_width(inner);
                            ui.horizontal_top(|ui| {
                                let (icon, col) = if *error { ("triangle-alert", t.danger) } else { ("check", t.success) };
                                let (mark, _) = ui.allocate_exact_size(egui::Vec2::splat(side), egui::Sense::hover());
                                icons::paint(ui, mark, icon, theme::icon::MD, col);
                                ui.vertical(|ui| {
                                    ui.spacing_mut().item_spacing.y = 0.0;
                                    ui.set_width(inner - 2.0 * (side + theme::space::SM));
                                    ui.add_space(nudge);
                                    ui.add(egui::Label::new(egui::RichText::new(text).size(theme::SMALL).line_height(Some(line)).color(t.text)).wrap());
                                    ui.add_space(nudge);
                                });
                                let (slot, _) = ui.allocate_exact_size(egui::Vec2::splat(side), egui::Sense::hover());
                                close_at.push((i, slot));
                            });
                        });
                }
            });
        for (i, slot) in close_at {
            egui::Area::new(egui::Id::unique(("toast-close", i))).order(egui::Order::Tooltip).fixed_pos(slot.min).show(ctx, |ui| {
                if icons::button(ui, "x", theme::ControlSize::Small, false, "Dismiss").clicked() {
                    dismiss = Some(i);
                }
            });
        }
        if let Some(i) = dismiss {
            self.state.toasts.remove(i);
            if i < self.toast_at.len() {
                self.toast_at.remove(i);
            }
        }
    }

    fn drop_overlay(&self, ctx: &egui::Context) {
        if !ctx.input(|i| !i.raw.hovered_files.is_empty()) {
            return;
        }
        let t = theme::Tokens::get(ctx);
        let rect = ctx.content_rect();
        let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("drop")));
        painter.rect_filled(rect, 0.0, t.shadow);
        let inner = rect.shrink(40.0);
        painter.rect_stroke(inner, t.radius_lg, egui::Stroke::new(2.0, t.accent), egui::StrokeKind::Inside);
        // Pictures dropped on Make or a project are attached; anything else opens.
        let pictures = ctx.input(|i| i.raw.hovered_files.iter().all(|f| f.path.as_deref().is_some_and(craft_anything_engine::workspace::is_picture)));
        let attach = pictures && matches!(self.state.screen, Screen::Home | Screen::Project);
        let g = theme::heading_galley(&painter, tr(if attach { "Drop to attach" } else { "Drop to open it" }), theme::TITLE, t.text, f32::INFINITY);
        painter.galley(inner.center() - g.size() / 2.0, g, t.text);
    }

    /// Keys that work on every screen: Ctrl/⌘ K for the palette, and Esc to close what's on top
    /// (the palette, a dialog, Settings, the update window) or go back home.
    fn shortcuts(&mut self, ctx: &egui::Context) {
        let (palette, esc) = ctx.input_mut(|i| (i.consume_key(egui::Modifiers::COMMAND, egui::Key::K), i.key_pressed(egui::Key::Escape)));
        if palette {
            palette::toggle(self);
        }
        // Cmd/Ctrl + / − / 0. A zoom saved from outside the range comes back inside it.
        let zoom = ctx.zoom_factor();
        let asked = ctx.input_mut(|i| {
            use egui::gui_zoom::kb_shortcuts::{ZOOM_IN, ZOOM_IN_SECONDARY, ZOOM_OUT, ZOOM_RESET};
            if i.consume_shortcut(&ZOOM_RESET) {
                Some(1.0)
            } else if i.consume_shortcut(&ZOOM_IN) || i.consume_shortcut(&ZOOM_IN_SECONDARY) {
                Some(zoom + 0.1)
            } else if i.consume_shortcut(&ZOOM_OUT) {
                Some(zoom - 0.1)
            } else {
                None
            }
        });
        if let Some(scale) = asked {
            self.set_ui_scale(ctx, scale);
        } else {
            let next = bounded_zoom(zoom);
            if next != zoom {
                ctx.set_zoom_factor(next);
            }
        }
        if esc {
            if self.state.palette.open {
                self.state.palette.open = false;
            } else if self.state.modal.is_some() {
                home::dismiss(self);
            } else if self.state.settings_open {
                self.state.settings_open = false;
            } else if self.updates.dismiss() {
                // After the dialogs and Settings: they are Modals, drawn over the update window.
            } else if !matches!(self.state.screen, Screen::Home | Screen::Workbench) && !self.text_was_focused {
                // Back to Home, unless Esc was meant for a text field. egui has already let go of
                // the field's focus this frame, so ask the last one; the field keeps its text,
                // and a second Esc, with nothing focused, goes home.
                self.state.screen = Screen::Home;
            }
        }
    }
}

/// How far the app zooms (Cmd/Ctrl + / −). Below half size its text is unreadable; above double,
/// the smallest window has room for almost nothing. egui's own limits are 20% and 500%.
pub const ZOOM_RANGE: std::ops::RangeInclusive<f32> = 0.5..=2.0;

/// `zoom` on a 10% step, inside [`ZOOM_RANGE`].
pub fn bounded_zoom(zoom: f32) -> f32 {
    if !zoom.is_finite() {
        return 1.0;
    }
    ((zoom * 10.0).round() / 10.0).clamp(*ZOOM_RANGE.start(), *ZOOM_RANGE.end())
}

/// The 256 px app icon.
pub static APP_ICON_PNG: &[u8] = include_bytes!("../../../assets/app-icon/hicolor/256x256/apps/ai.storyteller.craft-anything.png");
/// The app icon's master SVG, drawn at the exact pixel size wherever the app shows its icon.
pub static APP_ICON_SVG: &[u8] = include_bytes!("../../../assets/app-icon/craft-anything.svg");

/// The app icon at `size` points.
pub fn app_icon(size: f32) -> egui::Image<'static> {
    egui::Image::from_bytes("bytes://app-icon.svg", APP_ICON_SVG).fit_to_exact_size(egui::Vec2::splat(size))
}

/// Run an action; a panic is logged and swallowed so one bad action never takes the app down.
/// The configured backends, the ones chosen to build and to extract, each one's options, the saved
/// programs that are gone, and which lack a key they need (read off the UI thread: keys live in
/// the system keychain).
pub(crate) fn backends(hub: &AiHub) -> Done {
    Done::Backends(read_backends(hub))
}

pub(crate) fn read_backends(hub: &AiHub) -> BackendSnapshot {
    // Numbered before reading: a snapshot read after a save always outnumbers one read before it.
    static READS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let read = READS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let backends = hub.backends();
    let missing_key = backends.iter().filter(|b| !hub.has_key(&b.name)).map(|b| b.name.clone()).collect();
    BackendSnapshot {
        read,
        backends,
        builder: hub.chosen(craft_anything_ai::Role::Builder),
        extractor: hub.chosen(craft_anything_ai::Role::Extractor),
        options: hub.options(),
        replaced: hub.replaced_programs(),
        missing_key,
    }
}

impl CraftApp {
    /// Act on every background job that has finished since the last frame.
    pub(crate) fn take_finished_jobs(&mut self) {
        for f in self.jobs.poll() {
            let (job, ok) = (f.job, f.result.is_ok());
            guard("job result", || self.handle_done(f));
            guard("pasted message", || self.paste_done(job, ok));
        }
    }
}

pub fn guard<R>(what: &str, f: impl FnOnce() -> R) -> Option<R> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(r) => Some(r),
        Err(p) => {
            let msg = p.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| p.downcast_ref::<String>().cloned()).unwrap_or_default();
            log::error!("{what} panicked: {msg}");
            None
        }
    }
}

/// Draw part of the UI; a panic shows a calm notice in its place instead of crashing.
pub fn guard_ui(ui: &mut egui::Ui, what: &str, f: impl FnOnce(&mut egui::Ui)) {
    let ok = guard(what, || f(ui)).is_some();
    if !ok {
        let t = theme::Tokens::get(ui.ctx());
        ui.colored_label(t.danger, tr("Part of this screen hit a bug and was skipped. Your work is safe."));
    }
}

impl eframe::App for CraftApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        // This frame is being built, so the ones before it have been shown.
        if let Some(f) = self.first_frames.as_mut() {
            f.drawn += 1;
            if f.drawn > FIRST_FRAMES
                && let Some(f) = self.first_frames.take()
            {
                (f.done)();
            } else {
                // egui only draws when something changed; keep drawing until the frames have been shown.
                ui.ctx().request_repaint();
            }
        }
        self.show(ui);
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        #[cfg(target_os = "macos")]
        menu::feed(self, ctx, raw_input);
        #[cfg(not(target_os = "macos"))]
        let _ = (ctx, raw_input);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        if let Ok(s) = serde_json::to_string(&self.prefs()) {
            storage.set_string(PREFS_KEY, s);
        }
    }

    fn on_exit(&mut self) {
        // Closed before the frames were counted: the window opened, so nothing crashed.
        if let Some(f) = self.first_frames.take() {
            (f.done)();
        }
        // A running build saves the project's conversation itself (rebuild::feed).
        if let Some(c) = self.conversation.as_mut() {
            c.stop();
        }
        self.runs.stop_all();
        for j in self.jobs.running() {
            j.cancel.cancel();
        }
        craft_anything_engine::tools::deep::stop_analyses(std::time::Duration::from_secs(12));
        // A change not written yet (or one being written as the window closed) is written now.
        if self.persist && (self.settings_dirty || self.save_due.is_some() || self.saving.is_some()) {
            let saved = if let Some(mut session) = self.engine.try_session() {
                session.label("Save settings on exit");
                // AI changes belong to the session; keep the app's other pending edits.
                self.settings.ai = session.settings.ai.clone();
                session.settings = self.settings.clone();
                session.settings.save().is_ok()
            } else {
                false
            };
            if saved {
                // This full save supersedes any deferred edits left by a failed recovery.
                if let Err(e) = Settings::discard_pending(&Settings::path()) {
                    log::error!("Couldn't discard superseded settings on exit: {}", e.message);
                }
            } else if let Err(e) = self.settings.defer_save_to(&Settings::path()) {
                // A tool can hold the session for hours. Keep edits separately for startup recovery;
                // never race its eventual save by merging a disk snapshot into config.toml here.
                log::error!("Couldn't keep pending settings on exit: {}", e.message);
            }
        }
    }
}

/// Short display of a path for recents.
pub fn short_path(p: &Path) -> String {
    let s = p.display().to_string();
    // Windows keeps the home folder in USERPROFILE.
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from)
        && let Ok(rest) = p.strip_prefix(&home)
    {
        return format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display());
    }
    s
}

/// Human byte size.
pub fn human_bytes(n: usize) -> String {
    craft_anything_engine::evidence::human_bytes(n as u64)
}

/// Icon for a target kind.
pub fn kind_icon(k: TargetKind) -> &'static str {
    match k {
        TargetKind::Elf | TargetKind::Pe | TargetKind::MachO | TargetKind::MachOFat | TargetKind::DosCom | TargetKind::RawBinary => "cpu",
        TargetKind::Managed | TargetKind::Jar | TargetKind::JavaClass => "boxes",
        TargetKind::Wasm => "binary",
        TargetKind::Apk | TargetKind::Dex => "smartphone",
        TargetKind::Zip | TargetKind::Asar => "package",
        TargetKind::Directory => "folder",
        TargetKind::Script => "file-code",
        TargetKind::Text => "file",
        TargetKind::NetworkCapture => "network",
        TargetKind::Plist => "list-tree",
        TargetKind::Evm => "zap",
        TargetKind::Sqlite => "database",
        TargetKind::Unknown => "file",
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub mod updates;

#[cfg(not(target_arch = "wasm32"))]
impl Drop for CraftApp {
    fn drop(&mut self) {
        self.updates.finish();
    }
}

#[cfg(test)]
mod backend_snapshot_tests {
    use super::*;

    fn configured_app() -> CraftApp {
        let app = demo::app(demo::engine(Mode::Experienced, true));
        for (name, kind, model) in [
            ("First", craft_anything_ai::BackendKind::OpenaiCompatible, "first-old"),
            ("Second", craft_anything_ai::BackendKind::OpenaiCompatible, "second-old"),
            ("Copilot", craft_anything_ai::BackendKind::AgentCli, "copilot"),
        ] {
            app.hub.add_backend(BackendConfig { name: name.into(), kind, model: model.into(), base_url: None, ssh_host: None, enabled: true }, None).unwrap();
        }
        let mut app = app;
        app.handle_done(jobs::Finished { job: 0, result: Ok(backends(&app.hub)) });
        app
    }

    /// Hold a real worker result back while a later snapshot is shown. The save itself and the
    /// result construction both run through the same path as Settings; no race timing is needed.
    fn take_last_job(app: &mut CraftApp) -> jobs::Finished<Done> {
        let job = app.jobs.list.last().unwrap().id;
        let started = Instant::now();
        loop {
            let mut picked = None;
            for finished in app.jobs.poll() {
                if finished.job == job {
                    picked = Some(finished);
                } else {
                    app.handle_done(finished);
                }
            }
            if let Some(finished) = picked {
                assert!(finished.result.is_ok());
                return finished;
            }
            assert!(started.elapsed() < Duration::from_secs(20), "settings worker did not finish");
            std::thread::park_timeout(Duration::from_millis(1));
        }
    }

    fn options(context: craft_anything_ai::config::CliContext) -> craft_anything_ai::model_options::SetModelOptions {
        craft_anything_ai::model_options::SetModelOptions { backend: "Copilot".into(), expected_cli_model: None, context: Some(context) }
    }

    fn shown_model<'a>(app: &'a CraftApp, name: &str) -> &'a str {
        &app.backends.iter().find(|backend| backend.name == name).unwrap().model
    }

    fn tuning(context: craft_anything_ai::config::CliContext) -> ModelTuningDraft {
        ModelTuningDraft { backend: "Copilot".into(), cli_model: None, choices: None, context: Some(context), saving: false, error: None }
    }

    #[test]
    fn a_model_save_outnumbers_a_refresh_read_before_it() {
        let mut app = configured_app();
        let old = backends(&app.hub);
        app.set_model("First", "first-new");
        let saved = take_last_job(&mut app);
        app.handle_done(saved);
        assert_eq!(shown_model(&app, "First"), "first-new");
        app.handle_done(jobs::Finished { job: 0, result: Ok(old) });
        assert_eq!(shown_model(&app, "First"), "first-new", "a delayed refresh cannot undo a completed model save");
    }

    #[test]
    fn a_delayed_model_result_cannot_replace_a_newer_snapshot() {
        let mut app = configured_app();
        app.set_model("First", "first-intermediate");
        let delayed = take_last_job(&mut app);
        app.hub.set_model("First", "first-newest").unwrap();
        app.handle_done(jobs::Finished { job: 0, result: Ok(backends(&app.hub)) });
        app.handle_done(delayed);
        assert_eq!(shown_model(&app, "First"), "first-newest");
    }

    #[test]
    fn a_model_options_save_outnumbers_a_refresh_read_before_it() {
        let mut app = configured_app();
        let old = backends(&app.hub);
        app.set_model_options(options(craft_anything_ai::config::CliContext::Long));
        let saved = take_last_job(&mut app);
        app.handle_done(saved);
        app.handle_done(jobs::Finished { job: 0, result: Ok(old) });
        assert_eq!(app.backend_options["Copilot"].cli_context, Some(craft_anything_ai::config::CliContext::Long));
    }

    #[test]
    fn a_delayed_options_result_cannot_replace_a_newer_snapshot() {
        let mut app = configured_app();
        app.set_model_options(options(craft_anything_ai::config::CliContext::Long));
        let delayed = take_last_job(&mut app);
        app.hub.set_model_options(&options(craft_anything_ai::config::CliContext::Standard)).unwrap();
        app.handle_done(jobs::Finished { job: 0, result: Ok(backends(&app.hub)) });
        app.handle_done(delayed);
        assert_eq!(app.backend_options["Copilot"].cli_context, Some(craft_anything_ai::config::CliContext::Standard));
    }

    #[test]
    fn model_saves_on_different_backends_survive_reversed_results() {
        let mut app = configured_app();
        app.set_model("First", "first-new");
        let first = take_last_job(&mut app);
        app.set_model("Second", "second-new");
        let second = take_last_job(&mut app);
        app.handle_done(second);
        app.handle_done(first);
        assert_eq!(shown_model(&app, "First"), "first-new");
        assert_eq!(shown_model(&app, "Second"), "second-new");
    }

    #[test]
    fn a_failed_model_save_keeps_the_current_settings_and_reports_the_error() {
        let mut app = configured_app();
        app.set_model("First", "");
        let failed = take_last_job(&mut app);
        app.handle_done(failed);
        assert_eq!(shown_model(&app, "First"), "first-old");
        assert!(app.state.toasts.iter().any(|(message, error)| *error && message.contains("Name a model")));
    }

    #[test]
    fn an_older_options_result_does_not_settle_a_newer_save() {
        use craft_anything_ai::config::CliContext::{Long, Standard};
        let mut app = configured_app();
        app.model_tuning.insert("Copilot".into(), tuning(Long));
        app.set_model_options(options(Long));
        let old = take_last_job(&mut app);
        app.model_tuning.get_mut("Copilot").unwrap().context = Some(Standard);
        app.set_model_options(options(Standard));
        let new = take_last_job(&mut app);

        app.handle_done(old);
        assert!(app.model_tuning["Copilot"].saving, "the newer worker still owns the controls");
        assert_eq!(app.model_tuning["Copilot"].context, Some(Standard));
        app.handle_done(new);
        assert!(!app.model_tuning["Copilot"].saving);
        assert_eq!(app.model_tuning["Copilot"].context, Some(Standard));
        assert_eq!(app.backend_options["Copilot"].cli_context, Some(Standard));
    }

    #[test]
    fn a_superseded_options_save_settles_to_the_newest_shown_values() {
        use craft_anything_ai::config::CliContext::{Long, Standard};
        let mut app = configured_app();
        app.model_tuning.insert("Copilot".into(), tuning(Long));
        app.set_model_options(options(Long));
        let delayed = take_last_job(&mut app);
        app.hub.set_model_options(&options(Standard)).unwrap();
        app.handle_done(jobs::Finished { job: 0, result: Ok(backends(&app.hub)) });

        app.handle_done(delayed);
        assert!(!app.model_tuning["Copilot"].saving);
        assert_eq!(app.model_tuning["Copilot"].context, Some(Standard));
    }

    fn context_choices(values: Option<Vec<craft_anything_ai::config::CliContext>>) -> ModelTuningDraft {
        let mut draft = tuning(craft_anything_ai::config::CliContext::Long);
        if let Some(values) = values {
            draft.set_choices(craft_anything_ai::model_options::ModelTuning {
                model: "test-model".into(),
                context: values
                    .into_iter()
                    .map(|value| craft_anything_ai::model_options::ModelOption { value, label: "Context".into(), description: None })
                    .collect(),
                reasoning: Vec::new(),
            });
        }
        draft
    }

    #[test]
    fn a_refreshed_context_respects_loaded_model_choices() {
        use craft_anything_ai::config::CliContext::{Long, Standard};
        for (choices, expected) in [(None, Some(Long)), (Some(vec![Long]), Some(Long)), (Some(vec![Standard]), None), (Some(Vec::new()), None)] {
            let mut app = configured_app();
            app.hub.set_model_options(&options(Long)).unwrap();
            let draft = context_choices(choices);
            app.model_tuning.insert("Copilot".into(), draft);
            app.handle_done(jobs::Finished { job: 0, result: Ok(backends(&app.hub)) });
            assert_eq!(app.model_tuning["Copilot"].params().context, expected);
            assert_eq!(app.backend_options["Copilot"].cli_context, Some(Long), "discovery filters controls, not the saved configuration");
        }
    }

    #[test]
    fn a_settled_context_respects_loaded_model_choices() {
        use craft_anything_ai::config::CliContext::{Long, Standard};
        for (choices, expected) in [(None, Some(Long)), (Some(vec![Long]), Some(Long)), (Some(vec![Standard]), None), (Some(Vec::new()), None)] {
            let mut app = configured_app();
            let mut draft = context_choices(choices);
            draft.context = None;
            app.model_tuning.insert("Copilot".into(), draft);
            app.set_model_options(craft_anything_ai::model_options::SetModelOptions { backend: "Copilot".into(), expected_cli_model: None, context: None });
            let delayed = take_last_job(&mut app);
            app.hub.set_model_options(&options(Long)).unwrap();
            app.handle_done(jobs::Finished { job: 0, result: Ok(backends(&app.hub)) });
            app.handle_done(delayed);
            assert!(!app.model_tuning["Copilot"].saving);
            assert_eq!(app.model_tuning["Copilot"].params().context, expected);
            assert_eq!(app.backend_options["Copilot"].cli_context, Some(Long));
        }
    }

    #[test]
    fn a_delayed_model_result_keeps_controls_for_the_newer_backend_configuration() {
        let mut app = configured_app();
        app.set_model("First", "intermediate-model");
        let delayed = take_last_job(&mut app);
        // A later configuration read replaced this API backend with a CLI backend. Its model
        // controls must survive the older API save's result; no installed CLI is needed here.
        let mut config = app.backends.iter().find(|backend| backend.name == "First").unwrap().clone();
        config.kind = craft_anything_ai::BackendKind::AgentCli;
        config.model = "copilot".into();
        app.hub
            .add_backend_with(
                craft_anything_ai::BackendEntry {
                    config,
                    options: craft_anything_ai::BackendOptions { cli_model: Some("newest-model".into()), ..Default::default() },
                },
                None,
            )
            .unwrap();
        app.handle_done(jobs::Finished { job: 0, result: Ok(backends(&app.hub)) });
        let mut draft = tuning(craft_anything_ai::config::CliContext::Long);
        draft.backend = "First".into();
        draft.cli_model = Some("newest-model".into());
        draft.error = Some("Fresh discovery".into());
        app.model_tuning.insert("First".into(), draft);

        app.handle_done(delayed);
        assert_eq!(app.backend_options["First"].cli_model.as_deref(), Some("newest-model"));
        assert_eq!(app.model_tuning["First"].error.as_deref(), Some("Fresh discovery"));
    }

    #[test]
    fn a_rejected_options_save_restores_the_controls_and_reports_the_error() {
        let mut app = configured_app();
        app.model_tuning.insert("Copilot".into(), tuning(craft_anything_ai::config::CliContext::Long));
        let mut params = options(craft_anything_ai::config::CliContext::Long);
        params.expected_cli_model = Some("a-model-that-is-no-longer-selected".into());
        app.set_model_options(params);
        let failed = take_last_job(&mut app);

        app.handle_done(failed);
        assert!(!app.model_tuning["Copilot"].saving);
        assert_eq!(app.model_tuning["Copilot"].context, None);
        assert_eq!(app.backend_options["Copilot"].cli_context, None);
        assert!(app.state.toasts.iter().any(|(_, error)| *error));
    }

    /// A backends snapshot read before the one already shown (a slow refresh finishing after a
    /// save's) is dropped, so it can't put back what the save changed.
    #[test]
    fn an_older_backends_snapshot_does_not_replace_a_newer_one() {
        let mut app = demo::app(demo::engine(Mode::Experienced, true));
        let snapshot = |read: u64, name: &str| {
            let backend = BackendConfig {
                name: name.into(),
                kind: craft_anything_ai::BackendKind::AgentCli,
                model: "claude-code".into(),
                base_url: None,
                ssh_host: None,
                enabled: true,
            };
            Done::Backends(BackendSnapshot {
                read,
                backends: vec![backend],
                builder: None,
                extractor: None,
                options: Default::default(),
                replaced: Default::default(),
                missing_key: Default::default(),
            })
        };
        app.handle_done(jobs::Finished { job: 1, result: Ok(snapshot(10, "New")) });
        app.handle_done(jobs::Finished { job: 2, result: Ok(snapshot(5, "Old")) });
        assert_eq!(app.backends.iter().map(|b| b.name.as_str()).collect::<Vec<_>>(), ["New"]);
        app.handle_done(jobs::Finished { job: 3, result: Ok(snapshot(11, "Newer")) });
        assert_eq!(app.backends.iter().map(|b| b.name.as_str()).collect::<Vec<_>>(), ["Newer"]);
    }

    /// The coding agent setup found is only remembered while the app runs. After a restart, a
    /// backends read with nothing that can build looks on this computer again; one with a builder
    /// set up doesn't.
    #[test]
    fn a_restart_with_nothing_set_up_looks_for_coding_agents_again() {
        let snapshot = |read: u64, backends: Vec<BackendConfig>| {
            Done::Backends(BackendSnapshot {
                read,
                backends,
                builder: None,
                extractor: None,
                options: Default::default(),
                replaced: Default::default(),
                missing_key: Default::default(),
            })
        };
        let mut app = demo::app(demo::engine(Mode::Experienced, true));
        app.detected = None;
        app.detecting = false;
        let agent = BackendConfig {
            name: "Fixture agent".into(),
            kind: craft_anything_ai::BackendKind::AgentCli,
            model: "claude-code".into(),
            base_url: None,
            ssh_host: None,
            enabled: true,
        };
        app.handle_done(jobs::Finished { job: 1, result: Ok(snapshot(10, vec![agent.clone()])) });
        assert!(!app.detecting, "a builder that is set up needs no look");
        let off = BackendConfig { enabled: false, ..agent };
        app.handle_done(jobs::Finished { job: 2, result: Ok(snapshot(11, vec![off])) });
        assert!(!app.detecting, "an agent app the person turned off isn't looked for and offered again");
        app.handle_done(jobs::Finished { job: 3, result: Ok(snapshot(12, Vec::new())) });
        assert!(app.detecting, "nothing set up can build: look for coding agents again");
    }

    /// #2341: opening a file (`open_path`) or website (`run_tool("web_site_open", Route::Chat)`)
    /// from "Just look inside" detaches any build workspace's `investigation.cany` on the worker
    /// thread before the tool runs.
    #[test]
    fn just_look_inside_open_path_and_web_site_open_detach_build_investigation() {
        use craft_anything_engine::project::{Project, Purpose};
        use craft_anything_engine::workspace::{TargetRef, Workspace};

        let dir = tempfile::tempdir().unwrap();
        let engine = demo::engine(Mode::Beginner, true);
        let ws = Workspace::create(&dir.path().join("projects"), "ProjectA", "Build A", TargetRef::None).unwrap();
        let inv_a = ws.investigation_dir();
        let attach = || {
            let p = Project::open(&inv_a).or_else(|_| Project::create(&inv_a, "ProjectA", Purpose::default())).unwrap();
            engine.session().open_project(p).unwrap();
        };
        let drain_jobs = |app: &mut CraftApp, targets: &[u64]| {
            let mut pending: std::collections::HashSet<u64> = targets.iter().copied().collect();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while !pending.is_empty() && std::time::Instant::now() < deadline {
                for f in app.jobs.poll() {
                    pending.remove(&f.job);
                    app.handle_done(f);
                }
                if !pending.is_empty() {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            }
            assert!(pending.is_empty(), "background jobs did not finish: {pending:?}");
        };

        let mut app = demo::app(engine.clone());
        // Deep mode lets core_target_open load file_b instead of being refused by Clean room.
        demo::deep(&mut app);
        let journal_of_a = || {
            std::fs::read_dir(inv_a.join("journal"))
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|e| std::fs::read_to_string(e.path()).ok())
                .collect::<Vec<_>>()
                .join("\n")
        };

        // 1. `open_path` detaches build workspace A on its own worker (verified before
        //    `Done::Opened` runs `first_look`), and any follow-up `first_look` chat job started in
        //    Beginner mode finishes before later steps re-attach A.
        attach();
        let file_b = dir.path().join("other.bin");
        std::fs::write(&file_b, b"unrelated target B").unwrap();
        let chat_before = app.chat_jobs.len();
        app.open_path(file_b.clone());
        let open_job = app.jobs.list.last().expect("open_path spawned a job").id;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut opened = None;
        while opened.is_none() && std::time::Instant::now() < deadline {
            for f in app.jobs.poll() {
                if f.job == open_job {
                    opened = Some(f);
                } else {
                    app.handle_done(f);
                }
            }
            if opened.is_none() {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
        let opened = opened.expect("open_path job finished");
        match &opened.result {
            Ok(Done::Opened { result: Ok(_), .. }) => {}
            Ok(Done::Opened { result: Err(e), .. }) => panic!("open_path failed for unrelated target B: {e:?}"),
            Ok(_) => panic!("open_path job returned unexpected Done variant"),
            Err(e) => panic!("open_path worker failed: {e}"),
        }
        assert!(engine.session().project.is_none(), "open_path worker detached build workspace A before first_look");
        assert_eq!(
            engine.session().active().expect("opened target B is active").target.path,
            file_b,
            "session active target must be file_b rather than the demo target"
        );
        app.handle_done(opened);
        let follow_up: Vec<u64> = app.chat_jobs[chat_before..].to_vec();
        if !follow_up.is_empty() {
            drain_jobs(&mut app, &follow_up);
        }

        // 2. `run_tool("web_site_open", ..., Route::Chat)` detaches build workspace A.
        attach();
        app.run_tool("web_site_open", json!({"url": "not-a-valid-url"}), Route::Chat { intro: String::new(), cta: false }, Consent::NotAsked);
        let web_job = *app.chat_jobs.last().expect("web_site_open spawned a chat job");
        drain_jobs(&mut app, &[web_job]);
        assert!(engine.session().project.is_none(), "web_site_open chat entry detached build workspace A");

        // 3a. With no AI backend configured, `send(..., true)` while build project A and A's target
        //     are attached detaches A, closes A's target, avoids leaking `core_target_triage` into
        //     A's journal, and shows the "Open something first" guidance instead of an error card.
        app.state.backend = None;
        app.conversation = None;
        app.state.chat.clear();
        attach();
        engine.session().add_target(craft_anything_engine::Target::from_bytes(file_b.clone(), "other.bin".into(), b"unrelated target B".to_vec()));
        app.mark_dirty();
        app.refresh_view();
        assert!(app.view.active.is_some(), "attached build target is active before send()");
        let chat_before = app.chat_jobs.len();
        app.send("What is inside this file?", true);
        let first_look_jobs: Vec<u64> = app.chat_jobs[chat_before..].to_vec();
        assert!(!first_look_jobs.is_empty(), "send() without an AI backend spawned a first_look chat job");
        drain_jobs(&mut app, &first_look_jobs);
        assert!(engine.session().project.is_none(), "no-AI first_look chat detached build workspace A");
        assert!(engine.session().active_id().is_none(), "detaching A also cleared A's target");
        assert!(
            !app.state.chat.iter().any(|item| matches!(item, ChatItem::Error { .. })),
            "detaching build workspace A must not show a No-target error card: {:?}",
            app.state.chat
        );
        assert!(
            app.state.chat.iter().any(|item| matches!(item, ChatItem::Assistant { text, .. } if text.contains("Open something first"))),
            "detaching build workspace A must guide the user to open something first: {:?}",
            app.state.chat
        );
        let journal = journal_of_a();
        assert!(!journal.contains("core_target_triage"), "no-AI first_look must not leak core_target_triage into A's journal: {journal}");

        // 3b. After detaching A and opening an unrelated target B, no-AI `send(..., true)` runs
        //     `core_target_triage` on B and shows a Proof card without error.
        app.state.chat.clear();
        engine.session().add_target(craft_anything_engine::Target::from_bytes(file_b.clone(), "other.bin".into(), b"unrelated target B".to_vec()));
        app.mark_dirty();
        app.refresh_view();
        let chat_before = app.chat_jobs.len();
        app.send("Inspect B", true);
        let b_jobs: Vec<u64> = app.chat_jobs[chat_before..].to_vec();
        assert!(!b_jobs.is_empty());
        drain_jobs(&mut app, &b_jobs);
        assert!(
            app.state.chat.iter().any(|item| matches!(item, ChatItem::Proof { .. })),
            "no-AI Ask on an already-detached target B must show a proof card: {:?}",
            app.state.chat
        );
        assert!(!app.state.chat.iter().any(|item| matches!(item, ChatItem::Error { .. })));

        // 4. "A game's files": each GameFiles action re-attaches A first, drains its own job(s),
        //    and asserts A was detached and its tool was not journaled into A.
        attach();
        let game_dir = dir.path().join("unrelated-game");
        std::fs::create_dir_all(&game_dir).unwrap();
        game_files::folder_picked(&mut app, game_dir.clone());
        let game_jobs: Vec<u64> = app.state.game.jobs.keys().copied().collect();
        assert_eq!(game_jobs.len(), 2, "folder_picked spawned archive scan and triage jobs");
        drain_jobs(&mut app, &game_jobs);
        assert!(engine.session().project.is_none(), "game_files::folder_picked detached build workspace A");
        let journal = journal_of_a();
        assert!(
            !journal.contains("game_archives_list") && !journal.contains("core_target_triage"),
            "folder_picked tools must not leak into build project A's journal: {journal}"
        );

        let fake_archive = game_dir.join("missing.pak").display().to_string();
        for (kind, tool) in
            [("unreal_pak", "game_pak_list"), ("unity_assets", "game_unity_list"), ("unreal_iostore", "game_iostore_list"), ("other", "game_unity_bundle_list")]
        {
            attach();
            let before_jobs = app.jobs.list.len();
            game_files::open_archive(&mut app, fake_archive.clone(), kind.into());
            let new_jobs: Vec<u64> = app.jobs.list[before_jobs..].iter().map(|j| j.id).collect();
            assert_eq!(new_jobs.len(), 1, "open_archive({kind}) spawned a listing job");
            drain_jobs(&mut app, &new_jobs);
            assert!(engine.session().project.is_none(), "open_archive({kind}) detached build workspace A");
            let journal = journal_of_a();
            assert!(!journal.contains(tool), "open_archive({kind}) must not leak {tool} into A's journal: {journal}");
        }

        for (kind, item, tool) in [
            ("unreal_pak", json!({"path": "Hero/Tex.uasset"}), "game_unreal_texture_export"),
            ("unity_bundle", json!({"file": "CAB-1", "path_id": 1}), "game_unity_asset_export"),
        ] {
            attach();
            app.state.game.pending = Some(state::PendingPicture { archive: fake_archive.clone(), kind: kind.into(), item, name: "pic.png".into() });
            let before_jobs = app.jobs.list.len();
            game_files::save_to(&mut app, dir.path().join(format!("out-{kind}.png")));
            let new_jobs: Vec<u64> = app.jobs.list[before_jobs..].iter().map(|j| j.id).collect();
            assert_eq!(new_jobs.len(), 1, "save_to({kind}) spawned an export job");
            drain_jobs(&mut app, &new_jobs);
            assert!(engine.session().project.is_none(), "save_to({kind}) detached build workspace A");
            let journal = journal_of_a();
            assert!(!journal.contains(tool), "save_to({kind}) must not leak {tool} into A's journal: {journal}");
        }
    }

    /// #2341 review: opening a project's own target in the workbench (`open_path_with(..., false)`)
    /// and opening additional targets from `Screen::Workbench` (`Done::Picked` for `Pick::OpenFile`)
    /// keep build project A attached and preserve previously opened workbench targets.
    #[test]
    fn workbench_open_path_keeps_build_project_and_existing_targets() {
        use craft_anything_engine::project::{Project, Purpose};
        use craft_anything_engine::workspace::{TargetRef, Workspace};

        let dir = tempfile::tempdir().unwrap();
        let engine = demo::engine(Mode::Experienced, true);
        let ws = Workspace::create(&dir.path().join("projects"), "ProjectA", "Build A", TargetRef::None).unwrap();
        let inv_a = ws.investigation_dir();
        let p = Project::open(&inv_a).or_else(|_| Project::create(&inv_a, "ProjectA", Purpose::default())).unwrap();
        engine.session().open_project(p).unwrap();

        let mut app = demo::app(engine.clone());
        demo::deep(&mut app);
        app.state.screen = Screen::Workbench;
        let drain_jobs = |app: &mut CraftApp, targets: &[u64]| {
            let mut pending: std::collections::HashSet<u64> = targets.iter().copied().collect();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while !pending.is_empty() && std::time::Instant::now() < deadline {
                for f in app.jobs.poll() {
                    pending.remove(&f.job);
                    app.handle_done(f);
                }
                if !pending.is_empty() {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            }
            assert!(pending.is_empty(), "background jobs did not finish: {pending:?}");
        };

        let file_a = dir.path().join("project-a.bin");
        let file_c = dir.path().join("helper.bin");
        std::fs::write(&file_a, b"project A target").unwrap();
        std::fs::write(&file_c, b"companion helper").unwrap();

        // 1. "Open in the workbench" opens the project's own target without detaching project A.
        app.open_path_with(file_a.clone(), false);
        let open_job = app.jobs.list.last().expect("open_path_with spawned a job").id;
        drain_jobs(&mut app, &[open_job]);
        assert_eq!(engine.session().project.as_ref().map(|p| p.root.clone()), Some(inv_a.clone()), "open_path_with(..., false) keeps build project A attached");
        assert!(engine.session().targets().any(|t| t.target.path == file_a), "project A's target is open");

        // 2. Opening another target from `Screen::Workbench` (`+` / Open file picker) keeps A and
        //    both targets open together.
        let before_jobs = app.jobs.list.len();
        app.handle_done(jobs::Finished { job: 9999, result: Ok(Done::Picked { pick: Pick::OpenFile, path: Some(file_c.clone()) }) });
        let pick_jobs: Vec<u64> = app.jobs.list[before_jobs..].iter().map(|j| j.id).collect();
        assert_eq!(pick_jobs.len(), 1, "workbench OpenFile spawned an open job");
        drain_jobs(&mut app, &pick_jobs);
        assert_eq!(
            engine.session().project.as_ref().map(|p| p.root.clone()),
            Some(inv_a.clone()),
            "opening another target in Screen::Workbench keeps build project A attached"
        );
        assert!(engine.session().targets().any(|t| t.target.path == file_a), "existing workbench target stays open");
        assert!(engine.session().targets().any(|t| t.target.path == file_c), "second workbench target is added");
    }

    /// #2341 review: `refresh_view` must reload the cached evidence ledger after detaching a build
    /// project even when the new session records the same number of entries as the detached one.
    #[test]
    fn refresh_view_reloads_ledger_when_detached_project_has_same_entry_count() {
        use craft_anything_engine::evidence::{Confidence, Environment, EvidenceBuilder, Subject};
        use craft_anything_engine::project::{Project, Purpose};
        use craft_anything_engine::workspace::{TargetRef, Workspace};

        let dir = tempfile::tempdir().unwrap();
        let mut session = craft_anything_engine::Session::isolated(&dir.path().join("cfg"));
        session.settings.language = "en".into();
        let engine = Arc::new(Engine::new(session));
        let ws = Workspace::create(&dir.path().join("projects"), "ProjectA", "Build A", TargetRef::None).unwrap();
        let inv_a = Project::create(&ws.investigation_dir(), "ProjectA", Purpose::default()).unwrap();
        let make_ev = |tool: &str| {
            EvidenceBuilder::new(tool, Subject { kind: "file".into(), sha256: None, name: Some(tool.into()) }, Environment::builtin(false))
                .result(json!({"from": tool}))
                .summary(tool)
                .confidence(Confidence::Observed)
                .build()
                .unwrap()
        };
        let ev_a = make_ev("tool_from_project_a");
        inv_a.store_evidence(&ev_a).unwrap();
        engine.session().open_project(inv_a).unwrap();

        let mut app = demo::app(engine.clone());
        app.mark_dirty();
        app.refresh_view();
        assert_eq!(app.view.ledger.len(), 1);
        assert_eq!(app.view.ledger[0].id, ev_a.id, "initial view shows project A's evidence");

        // Detach project A and record 1 new evidence entry (same count as before) without marking
        // `view_dirty`, simulating a periodic `refresh_view` after a detached worker call.
        assert!(engine.session().detach_workspace_investigation());
        let ev_b = make_ev("tool_after_detach");
        engine.session().record(ev_b.clone()).unwrap();
        assert!(!app.view_dirty);
        app.last_view = Some(Instant::now() - Duration::from_secs(5));
        app.refresh_view();

        assert_eq!(app.view.ledger.len(), 1);
        assert_eq!(app.view.ledger[0].id, ev_b.id, "refreshed view shows new evidence instead of detached project A's");
        assert!(app.view.project.is_none());

        // Same project (None) and same entry count (1), but a different head entry must also reload.
        engine.session().clear_ledger();
        let ev_c = make_ev("tool_after_clear");
        engine.session().record(ev_c.clone()).unwrap();
        assert!(!app.view_dirty);
        app.last_view = Some(Instant::now() - Duration::from_secs(5));
        app.refresh_view();
        assert_eq!(app.view.ledger.len(), 1);
        assert_eq!(app.view.ledger[0].id, ev_c.id, "refreshed view reloads when head id changes with the same project and count");
    }

    /// Local loopback HTTP server that answers every request with HTTP 500 so `ApiConversation`
    /// finishes a turn quickly without depending on closed-port timeout behaviour.
    struct MockApiServer {
        base_url: String,
        stop: Arc<std::sync::atomic::AtomicBool>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl MockApiServer {
        fn start() -> Self {
            use std::io::{Read, Write};
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let addr = listener.local_addr().unwrap();
            let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let stop_flag = stop.clone();
            let thread = std::thread::spawn(move || {
                while !stop_flag.load(std::sync::atomic::Ordering::Acquire) {
                    let mut stream = match listener.accept() {
                        Ok((stream, _)) => stream,
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(5));
                            continue;
                        }
                        Err(_) => break,
                    };
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
                    let (mut got, mut buf) = (Vec::new(), [0u8; 4096]);
                    while !got.windows(4).any(|w| w == b"\r\n\r\n") {
                        match stream.read(&mut buf) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => got.extend_from_slice(&buf[..n]),
                        }
                    }
                    let _ = stream.write_all(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    let _ = stream.flush();
                }
            });
            Self { base_url: format!("http://{addr}/v1"), stop, thread: Some(thread) }
        }
    }

    impl Drop for MockApiServer {
        fn drop(&mut self) {
            self.stop.store(true, std::sync::atomic::Ordering::Release);
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }

    /// Build a headless `CraftApp` pointed at `server` with isolated English settings.
    fn make_local_api_app(cfg_dir: &std::path::Path, mode: Mode, server: &MockApiServer) -> (Arc<Engine>, CraftApp) {
        let mut session = craft_anything_engine::Session::isolated(cfg_dir);
        session.settings.mode = mode;
        session.settings.language = "en".into();
        let engine = Arc::new(Engine::new(session));
        let mut app = demo::app(engine.clone());
        let cfg = BackendConfig {
            name: "LocalBox".into(),
            kind: craft_anything_ai::BackendKind::OpenaiCompatible,
            model: "m".into(),
            base_url: Some(server.base_url.clone()),
            ssh_host: None,
            enabled: true,
        };
        app.hub.add_backend(cfg, None).unwrap();
        app.state.backend = Some("LocalBox".into());
        (engine, app)
    }

    /// Poll `app`'s active conversation until the current turn finishes (up to 30s).
    fn wait_turn(app: &mut CraftApp) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while std::time::Instant::now() < deadline {
            app.poll_conversation();
            if !app.answering() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("conversation did not finish turn");
    }

    /// #2341 review: sending from the Experienced workbench console (`detach_workspace = false`)
    /// keeps build project A attached, while sending from Beginner Ask (`detach_workspace = true`)
    /// detaches A.
    #[test]
    fn workbench_send_keeps_build_project_while_ask_send_detaches_it() {
        use craft_anything_engine::project::{Project, Purpose};
        use craft_anything_engine::workspace::{TargetRef, Workspace};

        let server = MockApiServer::start();
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::create(&dir.path().join("projects"), "ProjectA", "Build A", TargetRef::None).unwrap();
        let inv_a = ws.investigation_dir();
        let make_attached = |mode: Mode| {
            let (engine, app) = make_local_api_app(&dir.path().join(format!("cfg-{mode:?}")), mode, &server);
            let p = Project::open(&inv_a).or_else(|_| Project::create(&inv_a, "ProjectA", Purpose::default())).unwrap();
            engine.session().open_project(p).unwrap();
            (engine, app)
        };

        // 1. Experienced workbench console path keeps build project A attached.
        let (wb_engine, mut wb_app) = make_attached(Mode::Experienced);
        wb_app.send("Inspect build project A", false);
        wait_turn(&mut wb_app);
        assert_eq!(
            wb_engine.session().project.as_ref().map(|p| p.root.clone()),
            Some(inv_a.clone()),
            "workbench console chat must keep build project A attached"
        );

        // 2. Beginner Ask ("Just look inside") path detaches build project A.
        let (ask_engine, mut ask_app) = make_attached(Mode::Beginner);
        ask_app.send("Look inside something else", true);
        wait_turn(&mut ask_app);
        assert!(ask_engine.session().project.is_none(), "Beginner Ask chat must detach build project A");
    }

    /// #2341 review: switching between Beginner Ask (`detach_workspace = true`) and the
    /// Experienced workbench console (`detach_workspace = false`) on the same `CraftApp` replaces
    /// the active conversation with the matching mode without clearing `state.chat`.
    #[test]
    fn send_switches_conversation_when_detach_mode_changes() {
        use craft_anything_engine::project::{Project, Purpose};
        use craft_anything_engine::workspace::{TargetRef, Workspace};

        let server = MockApiServer::start();
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::create(&dir.path().join("projects"), "ProjectA", "Build A", TargetRef::None).unwrap();
        let inv_a = ws.investigation_dir();
        let attach = |engine: &Arc<Engine>| {
            let p = Project::open(&inv_a).or_else(|_| Project::create(&inv_a, "ProjectA", Purpose::default())).unwrap();
            engine.session().open_project(p).unwrap();
        };

        // 1. Ask (detached) -> attach A -> workbench (attached): A must stay attached and chat stays intact.
        let (engine1, mut app1) = make_local_api_app(&dir.path().join("cfg-ask-to-wb"), Mode::Beginner, &server);
        app1.send("First ask", true);
        wait_turn(&mut app1);
        attach(&engine1);
        app1.send("Continue in workbench", false);
        wait_turn(&mut app1);
        assert_eq!(
            engine1.session().project.as_ref().map(|p| p.root.clone()),
            Some(inv_a.clone()),
            "switching from Ask to workbench chat must keep build project A attached"
        );
        assert!(
            app1.state.chat.iter().any(|item| matches!(item, ChatItem::User(t) if t == "First ask")),
            "switching conversation mode must not clear existing chat history"
        );

        // 2. Workbench (attached) -> attach A -> Ask (detached): A must be detached and chat stays intact.
        let (engine2, mut app2) = make_local_api_app(&dir.path().join("cfg-wb-to-ask"), Mode::Experienced, &server);
        app2.send("First workbench", false);
        wait_turn(&mut app2);
        attach(&engine2);
        app2.send("Switch to Ask", true);
        wait_turn(&mut app2);
        assert!(engine2.session().project.is_none(), "switching from workbench to Ask chat must detach build project A");
        assert!(
            app2.state.chat.iter().any(|item| matches!(item, ChatItem::User(t) if t == "First workbench")),
            "switching conversation mode must not clear existing chat history"
        );
    }
}
