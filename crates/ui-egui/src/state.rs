//! UI state. Plain serde data: everything the screens show is derived from this plus the engine.

use craft_anything_engine::TargetKind;
use craft_anything_engine::evidence::Evidence;
use craft_anything_engine::project::Purpose;
use craft_anything_engine::workspace::TargetRef;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::PathBuf;

/// Simple-mode screens (Advanced mode is one workbench).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Screen {
    #[default]
    Home,
    /// Questions about one opened target.
    Ask,
    /// One thing being made: progress, questions, checks, preview.
    Project,
    /// A game's archives, and saving its pictures.
    GameFiles,
    /// Advanced mode's workbench: every tool on the open target. Projects and their builds keep
    /// their own screens beside it, so nothing being built goes out of sight.
    Workbench,
}

/// What the person is about to make (the Home prompt).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MakeDraft {
    pub target: TargetRef,
    /// The address being typed for a website target.
    pub url: String,
    pub request: String,
    /// The website field is open.
    pub editing_url: bool,
    /// Pictures of the original to match (copied into the project when it starts).
    #[serde(default)]
    pub pictures: Vec<PathBuf>,
    /// The engine the chosen game was made with (looked up when it's picked).
    #[serde(default)]
    pub found: Option<craft_anything_engines::game::Found>,
    /// The engine the person picked to build with (else the original's own, or Unity).
    #[serde(default)]
    pub builder: Option<craft_anything_engines::game::Builder>,
    /// The builder may generate pictures and 3D models for this game (saved with the project).
    #[serde(default)]
    pub generate_assets: bool,
    /// The person chose to build without Ghidra (Deep mode with the built-in decompiler) this time.
    #[serde(default)]
    pub skip_ghidra: bool,
    /// The front door is on "Just look inside" rather than "Make my own version".
    #[serde(default)]
    pub look: bool,
    /// The front door is on "Work on my project": the person's own folder, edited in place.
    #[serde(default)]
    pub mine: bool,
    /// The folder the person picked for the project (else a new one in the projects folder).
    #[serde(default)]
    pub folder: Option<PathBuf>,
    /// What's already in that folder: the first names and how many.
    #[serde(default)]
    pub folder_files: Option<(Vec<String>, usize)>,
    /// The stack those files are built with, read when they're chosen as the app.
    #[serde(default)]
    pub folder_stack: Option<String>,
    /// What those files are to the project.
    #[serde(default)]
    pub existing: Option<craft_anything_engine::workspace::ExistingFiles>,
    /// "Don't ask again" is ticked in the question about them.
    #[serde(default)]
    pub remember_existing: bool,
    /// The AI the person picked to build it ("Built by"); none: the default.
    #[serde(default)]
    pub ai: Option<String>,
    /// The original picked is a game ("A game"), not an app: decided by the tile, not by
    /// whether the path is a folder (an app can be a folder too).
    #[serde(default)]
    pub game: bool,
}

impl Default for MakeDraft {
    fn default() -> Self {
        MakeDraft {
            target: TargetRef::None,
            url: String::new(),
            request: String::new(),
            editing_url: false,
            pictures: Vec::new(),
            found: None,
            builder: None,
            generate_assets: false,
            skip_ghidra: false,
            look: false,
            mine: false,
            folder: None,
            folder_files: None,
            folder_stack: None,
            existing: None,
            remember_existing: false,
            ai: None,
            game: false,
        }
    }
}

pub use craft_anything_ai::rebuild::feed::{FeedItem, PlanStatus, PlanStep, UserItem};

/// The first-run steps. Never more than five.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum FirstRunStep {
    #[default]
    Welcome,
    Brain,
    /// The builds' limits (R5.3): the command time limit, and the spending limit for a builder
    /// billed to an API key.
    Limits,
    Purpose,
    Done,
}

impl FirstRunStep {
    pub fn index(self) -> usize {
        match self {
            FirstRunStep::Welcome => 0,
            FirstRunStep::Brain => 1,
            FirstRunStep::Limits => 2,
            FirstRunStep::Purpose => 3,
            FirstRunStep::Done => 4,
        }
    }
}

/// How the user answered a consent request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConsentAnswer {
    Once,
    AlwaysForProject,
    Deny,
}

/// One entry in the conversation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ChatItem {
    User(String),
    Assistant {
        text: String,
        backend: Option<String>,
        streaming: bool,
    },
    Status(String),
    Tool {
        call_id: String,
        tool: String,
        /// `None` while running.
        ok: Option<bool>,
        summary: String,
        evidence_id: Option<String>,
        /// The evidence record, once resolved from the session.
        evidence: Option<Box<Evidence>>,
    },
    /// A proof card on its own (no-AI mode, or shared from the workbench).
    Proof {
        intro: String,
        evidence: Box<Evidence>,
    },
    Consent {
        call_id: String,
        tool: String,
        title: String,
        explanation: String,
        answer: Option<ConsentAnswer>,
    },
    Error {
        message: String,
        remediation: Option<String>,
        /// A log with everything known about the failure, to open and inspect.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        log: Option<std::path::PathBuf>,
    },
    /// "Add a brain" and similar calls to action.
    AddBrain,
}

/// A saved item attached to the next chat message: the record it's in and, when one was picked,
/// the row within it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatAttachment {
    pub evidence_id: String,
    pub operation: String,
    /// What the person sees on the chip (the item's name, or the record's summary).
    pub label: String,
    /// The row within the record (a function, a string), when the item is one.
    #[serde(default)]
    pub item: Option<String>,
}

impl ChatAttachment {
    /// What the AI is sent with the message.
    pub fn for_ai(&self) -> String {
        craft_anything_engine::tools::evidence_groups::attachment_text(&self.evidence_id, &self.operation, self.item.as_deref())
    }
}

/// Left-rail sections in Experienced mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
pub enum RailKind {
    #[default]
    Targets,
    Functions,
    Strings,
    Imports,
    Sections,
    Classes,
    Modules,
    Resources,
    /// What studies already found, from the saved evidence (`core_evidence_groups_list`).
    Saved,
}

impl RailKind {
    pub const ALL: [RailKind; 9] = [
        RailKind::Targets,
        RailKind::Functions,
        RailKind::Strings,
        RailKind::Imports,
        RailKind::Sections,
        RailKind::Classes,
        RailKind::Modules,
        RailKind::Resources,
        RailKind::Saved,
    ];

    pub fn title(self) -> &'static str {
        match self {
            RailKind::Targets => "Targets",
            RailKind::Functions => "Functions",
            RailKind::Strings => "Strings",
            RailKind::Imports => "Imports / Exports",
            RailKind::Sections => "Sections",
            RailKind::Classes => "Classes",
            RailKind::Modules => "Modules",
            RailKind::Resources => "Resources",
            RailKind::Saved => "Saved findings",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            RailKind::Targets => "layers",
            RailKind::Functions => "braces",
            RailKind::Strings => "file-code",
            RailKind::Imports => "link",
            RailKind::Sections => "list-tree",
            RailKind::Classes => "boxes",
            RailKind::Modules => "package",
            RailKind::Resources => "folder-open",
            RailKind::Saved => "history",
        }
    }

    /// Registry tools that can fill this list for a target of `kind`, best first. The first
    /// registered one is used.
    pub fn tools(self, kind: Option<TargetKind>) -> &'static [&'static str] {
        match self {
            RailKind::Targets => &[],
            RailKind::Functions => &["native_functions_list"],
            RailKind::Strings => &["native_strings_browse"],
            RailKind::Imports => &["native_named_addresses_list"],
            RailKind::Sections => &["native_sections_list"],
            RailKind::Classes => match kind {
                Some(TargetKind::Managed) => &["managed_members_list"],
                Some(TargetKind::Jar | TargetKind::JavaClass) => &["java_classes_find"],
                Some(TargetKind::Apk | TargetKind::Dex) => &["android_classes_find"],
                _ => &["apple_objc_classes_list"],
            },
            RailKind::Modules => &["js_app_map"],
            RailKind::Resources => &["native_pe_resources_list"],
            RailKind::Saved => &[craft_anything_engine::tools::evidence_groups::GROUPS_TOOL],
        }
    }
}

/// Centre tabs in Experienced mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
pub enum CenterTab {
    #[default]
    PseudoC,
    Disassembly,
    Hex,
    Graph,
    Source,
    Network,
    Result,
}

impl CenterTab {
    pub const ALL: [CenterTab; 7] =
        [CenterTab::PseudoC, CenterTab::Disassembly, CenterTab::Hex, CenterTab::Graph, CenterTab::Source, CenterTab::Network, CenterTab::Result];

    pub fn title(self) -> &'static str {
        match self {
            CenterTab::PseudoC => "Pseudo-C",
            CenterTab::Disassembly => "Disassembly",
            CenterTab::Hex => "Hex",
            CenterTab::Graph => "Graph",
            CenterTab::Source => "Source",
            CenterTab::Network => "Network",
            CenterTab::Result => "Result",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            CenterTab::PseudoC => "code",
            CenterTab::Disassembly => "cpu",
            CenterTab::Hex => "binary",
            CenterTab::Graph => "workflow",
            CenterTab::Source => "file-code",
            CenterTab::Network => "network",
            CenterTab::Result => "clipboard-list",
        }
    }

    /// Tools that produce this view for the selected item, best first.
    pub fn tools(self) -> &'static [&'static str] {
        match self {
            CenterTab::PseudoC => &["native_function_pseudocode"],
            CenterTab::Disassembly => &["native_function_disassemble"],
            CenterTab::Hex => &["native_bytes_show"],
            CenterTab::Graph => &["native_call_graph_show"],
            CenterTab::Source => &["js_sources_restore"],
            CenterTab::Network => &["web_page_watch"],
            CenterTab::Result => &[],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum RightTab {
    #[default]
    Inspector,
    Evidence,
    Unknowns,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum BottomTab {
    #[default]
    Agent,
    Jobs,
    Log,
    /// Each agent's raw stream (#547), when Settings shows it.
    Raw,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SettingsTab {
    #[default]
    General,
    Engines,
    Ai,
    Builds,
    Plugins,
    Safety,
    /// The app's name and version.
    About,
}

/// A list or view that a tool fills.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub enum Fill {
    /// Not asked for yet.
    #[default]
    Idle,
    Loading,
    /// No registered tool can produce it (yet).
    Unavailable(String),
    /// The tool exists but can't run now (reason, remediation).
    Blocked(String, Option<String>),
    /// The tool looks inside the original, which Clean room never does.
    DeepNeeded,
    Error(String, Option<String>),
    Ready(Box<Evidence>),
    /// A non-evidence tool result.
    Value(Value),
}

/// A friendly modal.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Modal {
    Requests,
    ComingSoon {
        title: String,
        body: String,
        icon: String,
    },
    Website,
    Tutorial(usize),
    About,
    /// Getting a game engine (Unity, Unreal, Godot, Rust), step by step.
    Engine(craft_anything_engines::game::Builder),
    /// Asking for a fal.ai key when generated assets are turned on without one.
    Assets,
    /// Getting Ghidra for Deep mode.
    Ghidra,
    /// "Do you have permission?" before a game's files are unpacked.
    GamePermission,
    /// Clean room refused a look inside: turn on Deep mode?
    DeepMode,
    /// The folder picked for a new project has files: the app itself, or material to start from?
    ExistingFiles,
    /// Nothing can build yet: set something up (`start`: then start the project on Make).
    NeedBuilder {
        start: bool,
    },
    /// A new name for the project in this folder.
    Rename(PathBuf),
    /// Delete the project in this folder? (Asked, since it can't be undone.)
    Delete(PathBuf),
    /// Pin the open project's build: frozen or light (`UiState::pin_draft`).
    Pin,
    /// A new name for a pin (project folder, pin id).
    PinRename(PathBuf, u32),
    /// Remove a pin? (Its copy can't be brought back.)
    PinDelete(PathBuf, u32),
    /// More than one Android device is connected: pick which one to run on.
    AndroidDevicePicker(AndroidDeviceChoice),
}

/// One connected Android device offered by [`Modal::AndroidDevicePicker`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AndroidDeviceOption {
    pub serial: String,
    pub label: String,
    /// What `adb_default_device_set` saves: the AVD name for an emulator, else the serial.
    pub device: String,
}

/// State for [`Modal::AndroidDevicePicker`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AndroidDeviceChoice {
    pub project: PathBuf,
    pub devices: Vec<AndroidDeviceOption>,
    pub selected: usize,
    pub remember: bool,
}

/// The command palette.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PaletteState {
    pub open: bool,
    pub query: String,
    pub selected: usize,
    /// The tool whose params form is open.
    pub form_tool: Option<String>,
    pub form: BTreeMap<String, String>,
    pub form_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiState {
    /// Which half of Detect's findings is showing (a view choice, not part of the project).
    #[serde(skip)]
    pub detect_tab: Option<crate::detect_tabs::DetectTab>,
    pub screen: Screen,
    pub first_run: FirstRunStep,
    pub purpose: Purpose,
    /// Chosen AI backend name; `None` = no AI.
    pub backend: Option<String>,
    pub explain_new: bool,
    pub chat: Vec<ChatItem>,
    pub input: String,
    pub rail: RailKind,
    pub rail_filter: String,
    pub lists: BTreeMap<RailKind, Fill>,
    pub center: CenterTab,
    pub views: BTreeMap<CenterTab, Fill>,
    pub right: RightTab,
    pub bottom: BottomTab,
    pub bottom_open: bool,
    /// The row picked in a rail list (JSON of the row).
    pub selection: Option<Value>,
    pub selected_evidence: Option<String>,
    /// Which kind of saved findings the Saved findings list shows.
    #[serde(default)]
    pub saved_group: craft_anything_engine::tools::evidence_groups::Group,
    /// The saved item the next message to the AI is about (from "Ask about this").
    #[serde(default)]
    pub chat_attachment: Option<ChatAttachment>,
    /// Put the keyboard in the agent's prompt box on the next frame.
    #[serde(skip)]
    pub focus_composer: bool,
    /// The ledger size the Saved findings list was last read at; it reads again when it changes.
    #[serde(skip)]
    pub saved_seen: Option<usize>,
    pub palette: PaletteState,
    pub settings_open: bool,
    pub settings_tab: SettingsTab,
    pub modal: Option<Modal>,
    pub url_input: String,
    /// One-line message at the bottom of the window (errors and confirmations).
    /// Newest last: (text, is an error). Confirmations go after a few seconds; errors stay until
    /// dismissed, so a later message never hides one.
    pub toasts: Vec<(String, bool)>,
    pub make: MakeDraft,
    /// The open project's activity.
    pub feed: Vec<FeedItem>,
    /// The follow-up box on the project screen.
    pub project_input: String,
    /// Pictures attached to the next follow-up message.
    #[serde(default)]
    pub project_attachments: Vec<PathBuf>,
    /// The person folded the sidebar to icons (it also folds by itself in a narrow window).
    #[serde(default)]
    pub sidebar_folded: bool,
    /// The sidebar's Pinned section is folded away.
    #[serde(default)]
    pub pins_collapsed: bool,
    /// The project's prompt box asks questions about the build instead of asking for changes.
    #[serde(default)]
    pub just_ask: bool,
    /// How tall the plan's steps are, dragged by the person (#826); `None`: the usual height.
    #[serde(default)]
    pub plan_height: Option<f32>,
    /// What the Pin dialog is choosing.
    #[serde(skip)]
    pub pin_draft: crate::pins::PinDraft,
    /// The name being typed in the Rename dialog.
    #[serde(default)]
    pub rename_input: String,
    /// What was typed (and attached) in other projects' boxes and not sent yet, by project folder:
    /// each project keeps its own until it's opened again.
    #[serde(default)]
    pub unsent: BTreeMap<PathBuf, (String, Vec<PathBuf>)>,
    /// Typed answers to open questions, by request id.
    pub answers: BTreeMap<String, String>,
    /// Settings → Plugins: the plugin being added.
    #[serde(default)]
    pub plugin_form: PluginForm,
    /// The remote command being typed for an SSH agent suggestion, by suggestion name.
    #[serde(default)]
    pub remote_commands: BTreeMap<String, String>,
    /// The Game files screen.
    #[serde(default)]
    pub game: GameFiles,
    /// The console has a Raw tab with each agent's raw stream (#547). Off until turned on.
    #[serde(default)]
    pub show_raw: bool,
    /// The Raw tab's kinds of entry the person turned off.
    #[serde(default)]
    pub raw_hidden: std::collections::BTreeSet<craft_anything_ai::raw::RawFilter>,
    /// The agent whose raw stream is showing; `None`: the newest.
    #[serde(skip)]
    pub raw_agent: Option<String>,
}

/// The Game files screen: a game's folder, its archives, the one open and its rows.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GameFiles {
    pub folder: Option<PathBuf>,
    /// game_archives_list's rows.
    pub archives: Vec<Value>,
    pub looking: bool,
    /// The archive shown (its path) and its kind.
    pub open: Option<String>,
    pub open_kind: String,
    /// Its files (a pak) or objects (a Unity file).
    pub rows: Vec<Value>,
    pub loading: bool,
    pub filter: String,
    /// The game folder the person said they may unpack.
    pub permitted: Option<PathBuf>,
    /// The picture to save once a place is picked.
    pub pending: Option<PendingPicture>,
    /// What the game is made of (triage's result for its folder).
    #[serde(default)]
    pub profile: Option<Value>,
    /// The Game files jobs still in flight, by job id. A job a newer pick replaced stays here,
    /// marked not current, so its failure is logged without being shown.
    #[serde(default)]
    pub jobs: BTreeMap<u64, PendingGameJob>,
}

/// What a Game files job will settle when it finishes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GameJob {
    /// `game_archives_list`: the folder's archives; settles `looking`.
    FolderScan,
    /// `core_target_triage`: what the game is made of; settles no spinner.
    Triage,
    /// An archive listing; settles `loading`.
    Listing,
}

/// A Game files job in flight, and whether the screen still waits for it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PendingGameJob {
    pub kind: GameJob,
    /// A newer request of the same kind replaces this one: its answer is ignored, and its
    /// failure is logged but not shown.
    pub current: bool,
}

impl GameFiles {
    /// A job the screen started, whose answer it still waits for.
    pub fn start(&mut self, job: u64, kind: GameJob) {
        self.jobs.insert(job, PendingGameJob { kind, current: true });
    }

    /// A newer request of `kind` replaces the older ones: they may still answer, but the screen
    /// no longer waits for them.
    pub fn supersede(&mut self, kind: GameJob) {
        for pending in self.jobs.values_mut().filter(|pending| pending.kind == kind) {
            pending.current = false;
        }
    }

    /// Take a finished job out, saying whether the screen was still waiting for it.
    pub fn finish(&mut self, job: u64) -> Option<PendingGameJob> {
        self.jobs.remove(&job)
    }
}

/// A picture waiting for where to be saved.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PendingPicture {
    pub archive: String,
    pub kind: String,
    /// Its row (a pak file's `path`, a Unity object's `path_id`).
    pub item: Value,
    /// The file name to suggest.
    pub name: String,
}

/// What the person typed to add a plugin: an id, and a command or an https address.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PluginForm {
    pub id: String,
    /// A command (a local server), an https:// address (a remote one) or a `.wasm` file.
    pub place: String,
    /// Arguments for a command, separated by spaces, or a JSON array of strings as other
    /// clients' configuration files write them (the only way to give an argument with a space).
    pub args: String,
}

/// What a plugin's arguments field holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginArgs {
    /// Arguments separated by spaces.
    Words(Vec<String>),
    /// A JSON array of strings, as other clients' configuration files write them.
    List(Vec<String>),
    /// Text in square brackets that isn't a JSON array of strings (`[1, 2]`, a trailing comma):
    /// meant as a list, so it's refused rather than split on spaces (#2153).
    BadList,
}

/// Reads a plugin's arguments field: text in square brackets is a JSON list, anything else is
/// split on spaces.
pub fn plugin_args(text: &str) -> PluginArgs {
    let text = text.trim();
    if text.starts_with('[') && text.ends_with(']') {
        match serde_json::from_str::<Vec<String>>(text) {
            Ok(list) => PluginArgs::List(list),
            Err(_) => PluginArgs::BadList,
        }
    } else {
        PluginArgs::Words(text.split_whitespace().map(str::to_owned).collect())
    }
}

impl PluginForm {
    /// Whether the place is a command, the only kind that takes arguments.
    fn is_command(&self) -> bool {
        let place = self.place.trim();
        !(place.starts_with("https://") || place.starts_with("http://") || place.to_ascii_lowercase().ends_with(".wasm"))
    }

    /// Whether the arguments are in square brackets but aren't a list of quoted words, so the
    /// form can't be added until they're fixed.
    pub fn args_refused(&self) -> bool {
        self.is_command() && plugin_args(&self.args) == PluginArgs::BadList
    }

    /// The plugins_test params: those of plugins_add for an MCP server (a .wasm file has no
    /// server to start).
    pub fn test_params(&self) -> Option<serde_json::Value> {
        self.params().filter(|p| p.get("wasm").is_none())
    }

    /// The plugins_add params, or None while it's incomplete or its arguments are refused.
    pub fn params(&self) -> Option<serde_json::Value> {
        let (id, place) = (self.id.trim(), self.place.trim());
        if id.is_empty() || place.is_empty() {
            return None;
        }
        if !self.is_command() {
            return Some(if place.starts_with("https://") || place.starts_with("http://") {
                serde_json::json!({"id": id, "url": place})
            } else {
                serde_json::json!({"id": id, "wasm": place})
            });
        }
        // A pasted JSON array is the arguments as written; split on spaces it would leave
        // brackets, quotes and commas in them (#2153).
        let args = match plugin_args(&self.args) {
            PluginArgs::Words(args) | PluginArgs::List(args) => args,
            PluginArgs::BadList => return None,
        };
        Some(serde_json::json!({"id": id, "command": place, "args": args}))
    }
}

impl Default for UiState {
    fn default() -> Self {
        UiState {
            detect_tab: None,
            screen: Screen::Home,
            first_run: FirstRunStep::Welcome,
            purpose: Purpose::OwnOrAuthorized,
            backend: None,
            explain_new: true,
            chat: Vec::new(),
            input: String::new(),
            rail: RailKind::Functions,
            rail_filter: String::new(),
            lists: BTreeMap::new(),
            center: CenterTab::PseudoC,
            views: BTreeMap::new(),
            right: RightTab::Inspector,
            bottom: BottomTab::Agent,
            bottom_open: true,
            selection: None,
            selected_evidence: None,
            saved_group: Default::default(),
            chat_attachment: None,
            focus_composer: false,
            saved_seen: None,
            palette: PaletteState::default(),
            settings_open: false,
            settings_tab: SettingsTab::General,
            modal: None,
            url_input: String::new(),
            toasts: Vec::new(),
            make: MakeDraft::default(),
            feed: Vec::new(),
            project_input: String::new(),
            project_attachments: Vec::new(),
            unsent: BTreeMap::new(),
            rename_input: String::new(),
            sidebar_folded: false,
            pins_collapsed: false,
            just_ask: false,
            plan_height: None,
            pin_draft: Default::default(),
            answers: BTreeMap::new(),
            plugin_form: PluginForm::default(),
            remote_commands: BTreeMap::new(),
            game: GameFiles::default(),
            show_raw: false,
            raw_hidden: Default::default(),
            raw_agent: None,
        }
    }
}

/// Plain-words purposes for the first-run picker.
pub fn purposes() -> [(Purpose, &'static str, &'static str); 5] {
    [
        (Purpose::OwnOrAuthorized, "It's mine, or I'm allowed to look", "Software I made, bought, or have permission to examine."),
        (Purpose::Education, "I'm learning how things work", "Studying software to understand it."),
        (Purpose::Interoperability, "I want to make things work together", "Making my own thing talk to something else."),
        (Purpose::Security, "I'm checking whether it's safe", "Security research on software I'm allowed to examine."),
        (Purpose::Preservation, "I'm keeping old software alive", "Preserving software that's no longer supported."),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_plugin_form_turns_into_plugins_add_params() {
        let f = |id: &str, place: &str, args: &str| PluginForm { id: id.into(), place: place.into(), args: args.into() }.params();
        assert_eq!(f("docs", " https://mcp.example.com/mcp ", "ignored"), Some(serde_json::json!({"id": "docs", "url": "https://mcp.example.com/mcp"})));
        assert_eq!(f("fs", "npx", "-y  @scope/server  /tmp"), Some(serde_json::json!({"id": "fs", "command": "npx", "args": ["-y", "@scope/server", "/tmp"]})));
        assert_eq!(f("words", r"C:\plugins\Words.WASM", "ignored"), Some(serde_json::json!({"id": "words", "wasm": r"C:\plugins\Words.WASM"})));
        // #2153: a JSON array pasted from another client's configuration is the arguments, spaces
        // and backslashes included; anything else that starts with a bracket is split as before.
        assert_eq!(
            f("ls", "server", r#" ["--stdio", "--workspace", "C:\\my project"] "#),
            Some(serde_json::json!({"id": "ls", "command": "server", "args": ["--stdio", "--workspace", r"C:\my project"]}))
        );
        assert_eq!(f("ls", "server", "[]"), Some(serde_json::json!({"id": "ls", "command": "server", "args": []})));
        assert_eq!(f("ls", "server", "[1, 2] --x"), Some(serde_json::json!({"id": "ls", "command": "server", "args": ["[1,", "2]", "--x"]})));
        assert_eq!(f("", "npx", ""), None);
        assert_eq!(f("x", "  ", ""), None);
    }

    #[test]
    fn only_a_plugin_server_is_tested() {
        let form = |place: &str| PluginForm { id: "docs".into(), place: place.into(), args: String::new() };
        assert_eq!(form("npx").test_params(), form("npx").params());
        assert!(form("https://mcp.example.com/mcp").test_params().is_some());
        assert_eq!(form("/plugins/words.wasm").test_params(), None);
        assert_eq!(form("").test_params(), None);
    }

    #[test]
    fn bracketed_plugin_arguments_that_arent_a_list_of_quoted_words_are_refused() {
        let form = |place: &str, args: &str| PluginForm { id: "ls".into(), place: place.into(), args: args.into() };
        let words = |w: &[&str]| w.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(plugin_args(r#" ["--port", "8080"] "#), PluginArgs::List(words(&["--port", "8080"])));
        assert_eq!(plugin_args("[]"), PluginArgs::List(Vec::new()));
        assert_eq!(plugin_args(" -y  @scope/server "), PluginArgs::Words(words(&["-y", "@scope/server"])));
        assert_eq!(plugin_args(""), PluginArgs::Words(Vec::new()));
        // Doesn't end with a bracket, so it isn't meant as a list: split as before.
        assert_eq!(plugin_args("[1, 2] --x"), PluginArgs::Words(words(&["[1,", "2]", "--x"])));
        assert_eq!(plugin_args("--x [1]"), PluginArgs::Words(words(&["--x", "[1]"])));
        for bad in ["[1, 2]", r#"["a", "b",]"#, r#"[["a"]]"#, r#"["a" "b"]"#, "[--stdio]", "[ ]x]", r#"["a", null]"#] {
            assert_eq!(plugin_args(bad), PluginArgs::BadList, "{bad}");
            let f = form("server", bad);
            assert!(f.args_refused(), "{bad}");
            assert_eq!(f.params(), None, "a bad list is never saved: {bad}");
        }
        // Addresses and .wasm files take no arguments, so what's in the field doesn't stop them.
        for place in ["https://mcp.example.com/mcp", r"C:\plugins\words.wasm"] {
            let f = form(place, "[1, 2]");
            assert!(!f.args_refused(), "{place}");
            assert!(f.params().is_some(), "{place}");
        }
        assert_eq!(form("https://mcp.example.com/a.wasm", "").params(), Some(serde_json::json!({"id": "ls", "url": "https://mcp.example.com/a.wasm"})));
        // Fixed, the same form is added.
        assert_eq!(form("server", r#"["a", "b"]"#).params(), Some(serde_json::json!({"id": "ls", "command": "server", "args": ["a", "b"]})));
    }

    #[test]
    fn ui_state_round_trips_as_json() {
        let mut s = UiState::default();
        s.chat.push(ChatItem::User("hi".into()));
        s.chat.push(ChatItem::Consent {
            call_id: "1".into(),
            tool: "run".into(),
            title: "Run".into(),
            explanation: "x".into(),
            answer: Some(ConsentAnswer::Once),
        });
        s.lists.insert(RailKind::Strings, Fill::Unavailable("not yet".into()));
        let j = serde_json::to_string(&s).unwrap();
        let back: UiState = serde_json::from_str(&j).unwrap();
        assert_eq!(back, s);
    }
}
