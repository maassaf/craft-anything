//! User settings (`config.toml`). No environment variables are required for anything.

use crate::versioned::{Step, upgrade};
use craft_anything_evidence::{ErrorCode, ToolError};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Local bookkeeping for quiet desktop update checks, independent of user settings.
#[derive(Default, Deserialize, Serialize)]
pub struct StartupUpdateCache {
    pub attempted_at: Option<u64>,
    pub offer: Option<CachedUpdateOffer>,
}

/// Display metadata only; installer assets must come from a fresh release check.
#[derive(Deserialize, Serialize)]
pub struct CachedUpdateOffer {
    pub tag: String,
    pub page: String,
}

impl StartupUpdateCache {
    pub fn load(path: &Path) -> Self {
        std::fs::read(path).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
    }

    pub fn save(&self, path: &Path) {
        if let Ok(bytes) = serde_json::to_vec(self) {
            let _ = craft_anything_platform::fs::write_atomic(path, &bytes);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Beginner,
    Experienced,
}

/// How the desktop app draws its window, as the person chose in Settings. Only Windows reads it;
/// elsewhere it is kept but changes nothing. `Automatic` tries DX12 first and moves on to the next
/// renderer after a start that failed (the app's `renderer` module); the others always start with
/// that renderer, unless a start with it failed to open the window. The words in config.toml are
/// the app's own names for the renderers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum RendererChoice {
    #[default]
    Automatic,
    /// DX12 on the graphics card.
    Dx12,
    /// DX12 with Windows' software renderer.
    Warp,
    Vulkan,
    Gl,
}

impl RendererChoice {
    /// Every choice, in the order Settings lists them.
    pub const ALL: [RendererChoice; 5] = [RendererChoice::Automatic, RendererChoice::Dx12, RendererChoice::Warp, RendererChoice::Vulkan, RendererChoice::Gl];

    /// Its word in config.toml and `settings_set`.
    pub fn name(self) -> &'static str {
        match self {
            RendererChoice::Automatic => "automatic",
            RendererChoice::Dx12 => "dx12",
            RendererChoice::Warp => "warp",
            RendererChoice::Vulkan => "vulkan",
            RendererChoice::Gl => "gl",
        }
    }

    /// What people read: in Settings, and in the app's start-failure dialog.
    pub fn title(self) -> &'static str {
        match self {
            RendererChoice::Automatic => "Automatic",
            RendererChoice::Dx12 => "DirectX 12",
            RendererChoice::Warp => "Windows' software renderer",
            RendererChoice::Vulkan => "Vulkan",
            RendererChoice::Gl => "OpenGL",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GhidraSettings {
    /// A Ghidra install to use instead of the managed one.
    pub install_dir: Option<PathBuf>,
    /// A Java runtime to use instead of the managed one.
    pub java_home: Option<PathBuf>,
    /// Seconds to wait for Ghidra to import and analyse a target.
    pub startup_timeout_secs: Option<u64>,
    /// A Ghidra language id to force, e.g. `RISCV:LE:64:RV64GC`, `PowerPC:BE:32:default`,
    /// `6502:LE:16:default`, `MIPS:BE:32:default`, `ARM:LE:32:v7`. Lets Deep mode target
    /// processors our own engine doesn't cover, with no per-architecture code. Only used in Deep
    /// mode with Ghidra installed.
    pub language_id: Option<String>,
    /// A Ghidra compiler-spec id to pair with `language_id` (e.g. `gcc`, `default`, `windows`).
    pub compiler_spec: Option<String>,
    /// Memory for Ghidra in GB (1 to 31). More makes its first look at a big program faster; less
    /// keeps a small computer or container usable. `None`: half this computer's memory (4 to 31).
    pub memory_gb: Option<u64>,
}

/// One list for the per-engine path overrides: it declares the `ToolPaths` fields, `override_for`,
/// and the list the Engines settings page shows. The ids and their order are exactly the engines in
/// `craft_anything_engines::ENGINES` that have a path setting (a test checks it).
macro_rules! tool_paths {
    ($($id:ident),* $(,)?) => {
        /// Paths to external tools when the user prefers their own install over the managed one.
        #[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(default)]
        pub struct ToolPaths {
            $(pub $id: Option<PathBuf>,)*
        }

        impl ToolPaths {
            /// Every override as `(engine id, path)`, in settings-page order.
            pub fn entries_mut(&mut self) -> Vec<(&'static str, &mut Option<PathBuf>)> {
                vec![$((stringify!($id), &mut self.$id)),*]
            }
        }

        impl craft_anything_engines::ToolPathLookup for ToolPaths {
            fn override_for(&self, id: &str) -> Option<PathBuf> {
                match id {
                    $(stringify!($id) => self.$id.clone(),)*
                    _ => None,
                }
            }
        }
    };
}

// Ghidra is not here: its folder is `GhidraSettings::install_dir`.
tool_paths!(adb, jadx, apktool, chromium, frida, gdb, lldb, mitmdump, binwalk, unblob, ilspy, java, tshark, objdump, rizin, rtl433, vineflower);

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EngineSettings {
    pub ghidra: GhidraSettings,
    pub tools: ToolPaths,
    /// Folder for managed engine installs; defaults to `<data dir>/engines`.
    pub store_dir: Option<PathBuf>,
    /// URL of a user-run JEB MCP server, e.g. `http://127.0.0.1:8425/mcp` (loopback, plain HTTP only).
    pub jeb_url: Option<String>,
    /// Find engines only where these settings and the managed store say, never on PATH or in the
    /// usual install folders. Never saved: test sessions set it so they don't find what this
    /// computer has installed ([`crate::testing::session`]).
    #[serde(skip)]
    pub only_configured: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// The config.toml format version ([`SETTINGS_VERSION`]). Missing means 0: written before versions.
    pub version: u32,
    pub mode: Mode,
    /// Deep mode: tools may look inside the original (its code, files and page source), with our
    /// own engines and with Ghidra when it's installed. Off is Clean room: nothing inside the
    /// original is read, only what can be seen from outside ([`crate::clean_room`]).
    pub deep_mode: bool,
    /// `system` (follow the system's light or dark appearance, the default), `studio` (dark) or
    /// `studio-light`.
    pub theme: String,
    /// App zoom, independent of the OS display scale. Absent until explicitly set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ui_scale: Option<f32>,
    /// How the desktop app draws its window on Windows; read when it starts.
    pub renderer: RendererChoice,
    /// UI language (BCP 47), empty = system.
    pub language: String,
    pub first_run_done: bool,
    pub engines: EngineSettings,
    /// AI backends and roles. Owned and parsed by the `ai` crate; kept opaque here so the engine
    /// doesn't depend on it.
    pub ai: toml::Table,
    /// Ask before running tools that execute code or change devices (always true unless a project allows them).
    pub ask_before_running: bool,
    /// Auto mode: a build keeps going without stopping to ask the person. The builder's actions are
    /// allowed except a few that are never done unasked (deleting outside the project, system
    /// changes, publishing), and, unless `questions` says otherwise, its questions get "decide
    /// yourself". On by default.
    pub auto_mode: bool,
    /// What the builder's questions get in projects that don't choose (`Manifest::questions`):
    /// none follows Auto mode (decide when it's on, ask when it's off).
    pub questions: Option<crate::workspace::Questions>,
    /// Study an app or game target by running it once and picturing its window
    /// (`native_window_capture` into capture/window.png). Off by default: it runs the person's
    /// program.
    pub runtime_study: bool,
    /// Check quietly for a newer Craft Anything when the app opens, and say so on Home.
    /// The requests carry no personal information, but their servers see network metadata such as the
    /// public IP address; a failure is silent.
    pub check_for_updates: bool,
    /// Recently opened projects and targets.
    pub recent: Vec<PathBuf>,
    /// Where new projects are created; `None` = `Documents/Craft Anything`.
    pub projects_dir: Option<PathBuf>,
    /// More places projects are listed from: folders of projects, or projects started in a folder
    /// the person picked (added when they start one there).
    pub project_folders: Vec<PathBuf>,
    /// What the files already in a folder picked for a new project are: `None` asks each time;
    /// the person's "don't ask again" answer otherwise.
    pub existing_files: Option<crate::workspace::ExistingFiles>,
    /// Generated game assets: the budget a new project starts with and the picture model.
    pub assets: AssetSettings,
    /// External MCP servers whose tools are offered as Craft Anything tools (`[[plugins.mcp]]`).
    pub plugins: crate::plugins::PluginSettings,
    /// How builds are checked and when refining stops (`[build]`).
    pub build: BuildSettings,
    /// Why config.toml, though there, wasn't loaded (in plain words): it couldn't be read, or
    /// couldn't be used and couldn't be set aside. These settings are then defaults standing in
    /// for the person's, and [`Settings::save_to`] refuses to write them over that file. Never
    /// saved, so code that rebuilds settings from their saved form carries it over.
    #[serde(skip)]
    pub not_loaded: Option<String>,
}

/// How builds are checked and when refining stops.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BuildSettings {
    /// Likeness (percent) at which a compared build is good enough and refining stops.
    pub good_enough: f64,
    /// Refinement rounds after the first build in the app (the CLI's `--rounds` sets its own).
    pub max_rounds: u32,
    /// Widths (CSS px) a website and its rebuild are compared at.
    pub web_widths: Vec<u32>,
    /// Other pages of a website studied and checked besides the start page.
    pub max_pages: usize,
    /// When set, an app or game must look at least this alike (percent) to the person's pictures
    /// (or the original running) to be good enough; unset, that likeness is only reported.
    pub picture_good_enough: Option<f64>,
    /// Projects that may build at the same time; more wait their turn (at least 1).
    pub parallel: usize,
    /// Hold every page of a website build to an accessibility floor of its own: controls without
    /// a name, pictures with no `alt` attribute and a missing page language fail a claim even
    /// when the original has them too. Off by default: then only what the build makes worse
    /// than the original is flagged.
    pub a11y_floor: bool,
    /// The spending limit a new project's builds start with (US dollars): what builds billed to an
    /// API key may spend before the build stops and asks. `"none"` starts new projects with no
    /// limit. Each project keeps its own once created; read it through
    /// [`BuildSettings::spending_limit`].
    #[serde(with = "limit_or_none")]
    pub spending_limit_usd: Option<f64>,
    /// The most minutes one of the builder's own shell commands may run when it asks for longer
    /// (#2429). Read through [`BuildSettings::command_limit`], which holds it to 1 minute to 8 hours.
    pub command_limit_minutes: u32,
    /// A new project's first build waits on a card that names the limits it will use, with Start
    /// and Change (R5.3). Turned off by that card's "use these for every new project"; then the
    /// build's feed names them instead.
    pub limits_before_first_build: bool,
}

/// An amount of dollars, or no limit. TOML has no null, so no limit is kept as the word `"none"`
/// (a missing key is the default limit); null is read as no limit too, for a JSON caller.
mod limit_or_none {
    use serde::{Deserialize, Deserializer, Serializer};

    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Stored {
        Amount(f64),
        Word(String),
        Nothing(()),
    }

    /// A damaged amount (negative, or not a number) is saved as the default limit: JSON has no
    /// NaN, and the null it would become reads as no limit.
    pub fn serialize<S: Serializer>(limit: &Option<f64>, s: S) -> Result<S::Ok, S::Error> {
        match limit {
            Some(amount) if amount.is_finite() && *amount >= 0.0 => s.serialize_f64(*amount),
            Some(_) => s.serialize_f64(crate::workspace::BUILD_BUDGET_USD),
            None => s.serialize_str("none"),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
        match Stored::deserialize(d)? {
            Stored::Amount(amount) => Ok(Some(amount)),
            Stored::Word(w) if w.trim().eq_ignore_ascii_case("none") => Ok(None),
            Stored::Word(w) => Err(serde::de::Error::custom(format!("{w:?} isn't an amount of dollars or \"none\""))),
            Stored::Nothing(()) => Ok(None),
        }
    }
}

/// How long one of the builder's own shell commands runs when it names no limit, unless the
/// person's ceiling ([`BuildSettings::command_limit`]) is lower (#2429).
pub const COMMAND_DEFAULT_LIMIT: Duration = Duration::from_secs(20 * 60);

/// The minutes [`BuildSettings::command_limit_minutes`], or a project's own, may be: 1 minute to 8
/// hours.
pub const COMMAND_LIMIT_MINUTES: std::ops::RangeInclusive<u32> = 1..=480;

impl Default for BuildSettings {
    fn default() -> Self {
        BuildSettings {
            good_enough: 90.0,
            max_rounds: 6,
            web_widths: vec![1440, 768, 390],
            max_pages: 4,
            picture_good_enough: None,
            parallel: 2,
            a11y_floor: false,
            spending_limit_usd: Some(crate::workspace::BUILD_BUDGET_USD),
            command_limit_minutes: 120,
            limits_before_first_build: true,
        }
    }
}

impl BuildSettings {
    /// The widths to compare at: the configured ones a capture can take (320-3840 px, at most 4),
    /// else the defaults (desktop, tablet and phone).
    pub fn widths(&self) -> Vec<u32> {
        let w: Vec<u32> = self.web_widths.iter().copied().filter(|w| (320..=3840).contains(w)).take(4).collect();
        if w.is_empty() { BuildSettings::default().web_widths } else { w }
    }

    /// The spending limit for a new project; none: no limit. An amount that isn't a sensible
    /// number (negative, or too large to be one) gives the built-in default, never no limit.
    pub fn spending_limit(&self) -> Option<f64> {
        self.spending_limit_usd.map(|l| if l.is_finite() && l >= 0.0 { l } else { crate::workspace::BUILD_BUDGET_USD })
    }

    /// The ceiling for one of the builder's own shell commands: `command_limit_minutes`, held to
    /// 1 minute to 8 hours.
    pub fn command_limit(&self) -> Duration {
        command_ceiling(self.command_limit_minutes)
    }

    /// The ceiling for one of the builder's own shell commands in `project`: its own minutes when
    /// it set them, else [`BuildSettings::command_limit`]; held to 1 minute to 8 hours either way.
    /// Every place that runs or sets up a builder's shell takes its ceiling from here.
    pub fn command_limit_for(&self, project: &crate::workspace::Manifest) -> Duration {
        project.command_limit_minutes.map_or_else(|| self.command_limit(), command_ceiling)
    }
}

/// `minutes` held to [`COMMAND_LIMIT_MINUTES`], as a time.
fn command_ceiling(minutes: u32) -> Duration {
    Duration::from_secs(u64::from(minutes.clamp(*COMMAND_LIMIT_MINUTES.start(), *COMMAND_LIMIT_MINUTES.end())) * 60)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AssetSettings {
    /// What a new project may spend on generated pictures and 3D models before the person is
    /// asked (US dollars). Each project keeps its own budget once created.
    pub budget_usd: f64,
    /// The picture model, by its id in the asset table (`nano-banana-pro`, `flux-dev`…); `None` = the
    /// table's default.
    pub image_model: Option<String>,
    /// The ComfyUI server pictures are made on when the picture model is `comfyui`.
    pub comfyui: ComfyUiSettings,
}

impl Default for AssetSettings {
    fn default() -> Self {
        AssetSettings { budget_usd: crate::workspace::ASSET_BUDGET_USD, image_model: None, comfyui: ComfyUiSettings::default() }
    }
}

/// A ComfyUI server of the person's own: where it is, which checkpoint makes the pictures, and
/// an optional API-format workflow file that replaces the built-in graph.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ComfyUiSettings {
    /// `http://host:port`. Empty = not set up.
    pub address: String,
    /// The checkpoint's file name as the server lists it.
    pub checkpoint: String,
    /// A workflow exported in API format; `None` = the built-in text-to-image graph.
    pub workflow: Option<String>,
}

impl AssetSettings {
    /// The budget for a new project; a negative or non-number value gives the built-in default.
    pub fn budget(&self) -> f64 {
        if self.budget_usd.is_finite() && self.budget_usd >= 0.0 { self.budget_usd } else { crate::workspace::ASSET_BUDGET_USD }
    }

    /// Pictures come from the person's own ComfyUI server: it's the picture model, with the same
    /// two fields the asset tools need before they send anything (an address and a checkpoint).
    pub fn comfyui_ready(&self) -> bool {
        self.comfyui_chosen() && !self.comfyui.address.trim().is_empty() && !self.comfyui.checkpoint.trim().is_empty()
    }

    /// ComfyUI is the picture model, set up or not.
    pub fn comfyui_chosen(&self) -> bool {
        self.image_model.as_deref() == Some(craft_anything_engines::assets::comfyui::ID)
    }
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            version: SETTINGS_VERSION,
            mode: Mode::Beginner,
            deep_mode: false,
            theme: "system".into(),
            ui_scale: None,
            renderer: RendererChoice::Automatic,
            language: String::new(),
            first_run_done: false,
            engines: EngineSettings::default(),
            ai: toml::Table::new(),
            ask_before_running: true,
            auto_mode: true,
            questions: None,
            runtime_study: false,
            check_for_updates: true,
            recent: Vec::new(),
            projects_dir: None,
            project_folders: Vec::new(),
            existing_files: None,
            assets: AssetSettings::default(),
            plugins: crate::plugins::PluginSettings::default(),
            build: BuildSettings::default(),
            not_loaded: None,
        }
    }
}

/// How many config files that couldn't be used are kept beside config.toml: `config.toml.broken`,
/// then `.broken.1` to `.broken.15`. An earlier copy is never replaced by a later one.
const BROKEN_KEPT: u32 = 16;

/// What a read of `path` left unsaid when it answered "not found": a link whose target is missing
/// (a drive that isn't attached, a folder that isn't there yet) answers like a missing file, but
/// the link is there, and a save would replace it with a file. `None` when nothing is at `path`.
fn link_without_target(path: &Path) -> Option<String> {
    link_without_target_from(path, std::fs::symlink_metadata(path).map(|meta| meta.file_type().is_symlink()), std::fs::read_link(path).ok())
}

/// [`link_without_target`] from what the system said: whether `path` itself is a link, and where
/// it points if that could be read.
fn link_without_target_from(path: &Path, is_link: std::io::Result<bool>, target: Option<PathBuf>) -> Option<String> {
    match is_link {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        // A file put there since the read is another program's save, not something left behind.
        Ok(false) => None,
        Ok(true) => Some(match target {
            Some(target) => format!("{} is a link to {}, which isn't there", path.display(), target.display()),
            None => format!("{} is a link to a file that isn't there", path.display()),
        }),
        Err(e) => Some(format!("{} couldn't be looked at ({e})", path.display())),
    }
}

/// Move a settings file that can't be used aside, under the first backup name that is free. On an
/// error (the system refuses, or every name is taken) the file is still where it was.
fn set_aside(path: &Path) -> std::io::Result<PathBuf> {
    for n in 0..BROKEN_KEPT {
        let to = path.with_extension(if n == 0 { "toml.broken".to_string() } else { format!("toml.broken.{n}") });
        match std::fs::symlink_metadata(&to) {
            Ok(_) => continue,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        std::fs::rename(path, &to)?;
        return Ok(to);
    }
    Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, format!("{BROKEN_KEPT} earlier copies are already kept beside it")))
}

/// The current `config.toml` format version. Bumping it means appending a step to [`SETTINGS_STEPS`].
pub const SETTINGS_VERSION: u32 = 3;

/// The steps that bring an older `config.toml` forward; step `i` goes from version `i` to `i + 1`.
const SETTINGS_STEPS: &[Step<toml::Table>] = &[settings_v0_to_v1, settings_v1_to_v2, settings_v2_to_v3];
const _: () = assert!(SETTINGS_STEPS.len() == SETTINGS_VERSION as usize, "one step per config.toml version");

/// Version 0 (no `version` key) has the same shape as version 1; only the number is new.
fn settings_v0_to_v1(_: &mut toml::Table) -> Result<(), String> {
    Ok(())
}

/// Version 2: Deep mode is its own switch. `[engines.ghidra] enabled` (the old switch, which
/// already meant Deep mode with or without Ghidra installed) becomes the top-level `deep_mode`.
fn settings_v1_to_v2(table: &mut toml::Table) -> Result<(), String> {
    let old = table
        .get_mut("engines")
        .and_then(toml::Value::as_table_mut)
        .and_then(|e| e.get_mut("ghidra"))
        .and_then(toml::Value::as_table_mut)
        .and_then(|g| g.remove("enabled"));
    if let Some(v) = old {
        let on = v.as_bool().ok_or_else(|| format!("engines.ghidra.enabled ({v}) isn't true or false"))?;
        table.entry("deep_mode").or_insert(toml::Value::Boolean(on));
    }
    Ok(())
}

/// Version 3 adds more project folders and the answer about a picked folder's files; both start
/// empty. The number is new so an older build doesn't save over the list (and lose it).
fn settings_v2_to_v3(_: &mut toml::Table) -> Result<(), String> {
    Ok(())
}

/// `(modified time, byte length)` of a `config.toml` file, for detecting external changes cheaply.
pub type SettingsStamp = (std::time::SystemTime, u64);

/// Unsaved UI edits recorded as field paths in the serialized `Settings` TOML tree.
/// `Some(value)` sets the field; `None` clears an optional field (omitted in TOML).
/// `version` and `ai` are excluded: `version` belongs to the file format, and `ai` is owned by the
/// AI crate and saved directly through the session.
/// Per-plugin `enabled` toggles are tracked by plugin ID rather than replacing `plugins.mcp` /
/// `plugins.wasm` wholesale, so external plugin additions survive and removed plugins are never
/// restored.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PendingUiEdits {
    fields: std::collections::BTreeMap<Vec<String>, Option<toml::Value>>,
    mcp_plugin_enabled: std::collections::BTreeMap<String, bool>,
    wasm_plugin_enabled: std::collections::BTreeMap<String, bool>,
}

impl PendingUiEdits {
    pub fn is_empty(&self) -> bool {
        self.fields.is_empty() && self.mcp_plugin_enabled.is_empty() && self.wasm_plugin_enabled.is_empty()
    }

    pub fn clear(&mut self) {
        self.fields.clear();
        self.mcp_plugin_enabled.clear();
        self.wasm_plugin_enabled.clear();
    }

    /// Record fields that differ between `base` and `edited` (ignoring `version` and `ai`),
    /// overwriting any earlier pending edit for the same field path.
    pub fn record_diff(&mut self, base: &Settings, edited: &Settings) -> Result<(), ToolError> {
        let toml::Value::Table(base_table) = toml::Value::try_from(base).map_err(|e| ToolError::new(ErrorCode::BadSettings, e.to_string()))? else {
            return Err(ToolError::new(ErrorCode::BadSettings, "Settings did not serialize as a table."));
        };
        let toml::Value::Table(edited_table) = toml::Value::try_from(edited).map_err(|e| ToolError::new(ErrorCode::BadSettings, e.to_string()))? else {
            return Err(ToolError::new(ErrorCode::BadSettings, "Settings did not serialize as a table."));
        };
        let mcp_path = vec!["plugins".to_string(), "mcp".to_string()];
        let wasm_path = vec!["plugins".to_string(), "wasm".to_string()];
        let mcp_toggles = if self.fields.contains_key(&mcp_path) { None } else { only_mcp_enabled_changes(&base.plugins.mcp, &edited.plugins.mcp) };
        let wasm_toggles = if self.fields.contains_key(&wasm_path) { None } else { only_wasm_enabled_changes(&base.plugins.wasm, &edited.plugins.wasm) };
        let mut prefix = Vec::new();
        diff_settings_tables(&mut prefix, &base_table, &edited_table, mcp_toggles.is_some(), wasm_toggles.is_some(), &mut self.fields);
        match mcp_toggles {
            Some(toggles) => self.mcp_plugin_enabled.extend(toggles),
            None => self.mcp_plugin_enabled.clear(),
        }
        match wasm_toggles {
            Some(toggles) => self.wasm_plugin_enabled.extend(toggles),
            None => self.wasm_plugin_enabled.clear(),
        }
        Ok(())
    }

    /// Apply these pending UI edits on top of `target`, keeping every untouched field (and
    /// runtime-only flags) from `target`. When both `target` and these pending edits changed the
    /// same field, the user's pending UI edit wins.
    pub fn apply_to(&self, target: &Settings) -> Result<Settings, ToolError> {
        if self.is_empty() {
            return Ok(target.clone());
        }
        let mut merged = if self.fields.is_empty() {
            target.clone()
        } else {
            let toml::Value::Table(mut table) = toml::Value::try_from(target).map_err(|e| ToolError::new(ErrorCode::BadSettings, e.to_string()))? else {
                return Err(ToolError::new(ErrorCode::BadSettings, "Settings did not serialize as a table."));
            };
            for (path, value) in &self.fields {
                apply_settings_field(&mut table, path, value.as_ref());
            }
            let mut merged: Settings = table.try_into().map_err(|e: toml::de::Error| ToolError::new(ErrorCode::BadSettings, e.to_string()))?;
            merged.engines.only_configured = target.engines.only_configured;
            merged.not_loaded.clone_from(&target.not_loaded);
            merged
        };
        for (id, &enabled) in &self.mcp_plugin_enabled {
            for plugin in &mut merged.plugins.mcp {
                if plugin.id == *id {
                    plugin.enabled = enabled;
                }
            }
        }
        for (id, &enabled) in &self.wasm_plugin_enabled {
            for plugin in &mut merged.plugins.wasm {
                if plugin.id == *id {
                    plugin.enabled = enabled;
                }
            }
        }
        Ok(merged)
    }

    /// Defer only these pending UI edits to `config.pending.toml` without touching `config.toml`.
    /// Startup recovery merges them onto the latest `config.toml` on disk so unrelated external
    /// edits survive even when `config.toml` could not be read at shutdown.
    pub fn defer_save_to(&self, path: &Path, guard: &Settings) -> Result<(), ToolError> {
        if let Some(why) = &guard.not_loaded {
            return Err(ToolError::new(ErrorCode::BadSettings, format!("Settings weren't saved: {why}, so these are defaults standing in for it."))
                .with_remediation("Nothing was written. Make that file readable or move it aside, then start Craft Anything again."));
        }
        if guard.version > SETTINGS_VERSION {
            return Err(ToolError::new(
                ErrorCode::BadSettings,
                format!("{} was written by a newer Craft Anything (version {}), so this one doesn't change it.", path.display(), guard.version),
            )
            .with_remediation("Update Craft Anything to change settings, or move config.toml aside to start fresh. Nothing was written."));
        }
        let deferred = DeferredPendingEdits::from_edits(self);
        let text = toml::to_string_pretty(&deferred).map_err(|e| ToolError::new(ErrorCode::BadSettings, e.to_string()))?;
        let pending_path = path.with_extension("pending.toml");
        if let Some(dir) = pending_path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir).map_err(|e| ToolError::io(dir.display(), e))?;
            craft_anything_platform::fs::set_private_dir(dir)?;
        }
        craft_anything_platform::write_atomic_private(&pending_path, text.as_bytes())
    }
}

/// Non-integer `version` marker for a deferred `PendingUiEdits` patch in `config.pending.toml`.
/// Older builds expect an integer `version` in `read_settings` and refuse this file cleanly
/// instead of deserializing defaults over `config.toml`.
const PENDING_EDITS_FORMAT: &str = "pending-edits";

/// Wire format for a deferred `PendingUiEdits` patch stored in `config.pending.toml`.
/// Field order keeps scalars and arrays before tables/arrays-of-tables for TOML serialization.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DeferredPendingEdits {
    version: String,
    settings_version: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    clear: Vec<Vec<String>>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    mcp_plugin_enabled: std::collections::BTreeMap<String, bool>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    wasm_plugin_enabled: std::collections::BTreeMap<String, bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    set: Vec<DeferredFieldSet>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DeferredFieldSet {
    path: Vec<String>,
    value: toml::Value,
}

impl DeferredPendingEdits {
    fn from_edits(edits: &PendingUiEdits) -> Self {
        let mut set = Vec::new();
        let mut clear = Vec::new();
        for (path, value) in &edits.fields {
            match value {
                Some(v) => set.push(DeferredFieldSet { path: path.clone(), value: v.clone() }),
                None => clear.push(path.clone()),
            }
        }
        Self {
            version: PENDING_EDITS_FORMAT.to_string(),
            settings_version: SETTINGS_VERSION,
            clear,
            mcp_plugin_enabled: edits.mcp_plugin_enabled.clone(),
            wasm_plugin_enabled: edits.wasm_plugin_enabled.clone(),
            set,
        }
    }

    fn into_pending_ui_edits(self) -> Result<PendingUiEdits, ToolError> {
        let valid_path = |path: &[String]| !path.is_empty() && !path.iter().any(String::is_empty) && !matches!(path[0].as_str(), "version" | "ai");
        let mut fields = std::collections::BTreeMap::new();
        for entry in self.set {
            if !valid_path(&entry.path) {
                return Err(ToolError::new(ErrorCode::BadSettings, format!("Invalid pending edit path {:?}.", entry.path)));
            }
            fields.insert(entry.path, Some(entry.value));
        }
        for path in self.clear {
            if !valid_path(&path) {
                return Err(ToolError::new(ErrorCode::BadSettings, format!("Invalid pending clear path {path:?}.")));
            }
            fields.insert(path, None);
        }
        Ok(PendingUiEdits { fields, mcp_plugin_enabled: self.mcp_plugin_enabled, wasm_plugin_enabled: self.wasm_plugin_enabled })
    }
}

fn only_mcp_enabled_changes(base: &[crate::plugins::McpPlugin], edited: &[crate::plugins::McpPlugin]) -> Option<Vec<(String, bool)>> {
    if base.len() != edited.len() {
        return None;
    }
    let mut seen = std::collections::HashSet::with_capacity(base.len());
    let mut toggles = Vec::new();
    for (b, e) in base.iter().zip(edited) {
        if b.id != e.id || !seen.insert(b.id.as_str()) {
            return None;
        }
        let mut same_except_enabled = b.clone();
        same_except_enabled.enabled = e.enabled;
        if same_except_enabled != *e {
            return None;
        }
        if b.enabled != e.enabled {
            toggles.push((e.id.clone(), e.enabled));
        }
    }
    Some(toggles)
}

fn only_wasm_enabled_changes(base: &[crate::wasm_plugins::WasmPluginConfig], edited: &[crate::wasm_plugins::WasmPluginConfig]) -> Option<Vec<(String, bool)>> {
    if base.len() != edited.len() {
        return None;
    }
    let mut seen = std::collections::HashSet::with_capacity(base.len());
    let mut toggles = Vec::new();
    for (b, e) in base.iter().zip(edited) {
        if b.id != e.id || !seen.insert(b.id.as_str()) {
            return None;
        }
        let mut same_except_enabled = b.clone();
        same_except_enabled.enabled = e.enabled;
        if same_except_enabled != *e {
            return None;
        }
        if b.enabled != e.enabled {
            toggles.push((e.id.clone(), e.enabled));
        }
    }
    Some(toggles)
}

/// Compare two TOML values, treating any two `NaN` floats as equal so an untouched `nan` field
/// (e.g. `budget_usd = nan`) is never recorded as a pending edit; everything else keeps derived
/// equality.
fn toml_values_equal(a: &toml::Value, b: &toml::Value) -> bool {
    match (a, b) {
        (toml::Value::Float(x), toml::Value::Float(y)) => (x.is_nan() && y.is_nan()) || x == y,
        (toml::Value::Array(x), toml::Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(a, b)| toml_values_equal(a, b)),
        (toml::Value::Table(x), toml::Value::Table(y)) => x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|yv| toml_values_equal(v, yv))),
        _ => a == b,
    }
}

fn insert_pending_field(out: &mut std::collections::BTreeMap<Vec<String>, Option<toml::Value>>, path: Vec<String>, value: Option<toml::Value>) {
    out.retain(|k, _| !(k.len() > path.len() && k.starts_with(&path)));
    out.insert(path, value);
}

fn diff_settings_tables(
    prefix: &mut Vec<String>,
    base: &toml::Table,
    edited: &toml::Table,
    skip_mcp_plugins: bool,
    skip_wasm_plugins: bool,
    out: &mut std::collections::BTreeMap<Vec<String>, Option<toml::Value>>,
) {
    for (key, edited_val) in edited {
        if prefix.is_empty() && matches!(key.as_str(), "version" | "ai") {
            continue;
        }
        prefix.push(key.clone());
        if (skip_mcp_plugins && prefix.as_slice() == ["plugins", "mcp"]) || (skip_wasm_plugins && prefix.as_slice() == ["plugins", "wasm"]) {
            prefix.pop();
            continue;
        }
        match (base.get(key), edited_val) {
            (Some(toml::Value::Table(b)), toml::Value::Table(e)) => {
                diff_settings_tables(prefix, b, e, skip_mcp_plugins, skip_wasm_plugins, out);
            }
            (Some(b), e) if toml_values_equal(b, e) => {}
            (_, e) => insert_pending_field(out, prefix.clone(), Some(e.clone())),
        }
        prefix.pop();
    }
    for key in base.keys() {
        if prefix.is_empty() && matches!(key.as_str(), "version" | "ai") {
            continue;
        }
        if !edited.contains_key(key) {
            prefix.push(key.clone());
            if (skip_mcp_plugins && prefix.as_slice() == ["plugins", "mcp"]) || (skip_wasm_plugins && prefix.as_slice() == ["plugins", "wasm"]) {
                prefix.pop();
                continue;
            }
            insert_pending_field(out, prefix.clone(), None);
            prefix.pop();
        }
    }
}

fn apply_settings_field(root: &mut toml::Table, path: &[String], value: Option<&toml::Value>) {
    let Some((last, parents)) = path.split_last() else { return };
    let mut cur = root;
    for seg in parents {
        if !cur.get(seg).is_some_and(toml::Value::is_table) {
            if value.is_none() {
                return;
            }
            cur.insert(seg.clone(), toml::Value::Table(toml::Table::new()));
        }
        let Some(toml::Value::Table(next)) = cur.get_mut(seg) else { return };
        cur = next;
    }
    match value {
        Some(v) => {
            cur.insert(last.clone(), v.clone());
        }
        None => {
            cur.remove(last);
        }
    }
}

/// Strictly read `path` before merging and saving pending UI edits: a genuinely absent path falls
/// back to `fallback`, while a regular file that appeared after `NotFound` retries the strict read
/// once, and a broken symlink, unreadable file, invalid UTF-8, malformed TOML, or newer-version
/// file returns an error so the file on disk is never overwritten.
pub(crate) fn read_for_merge_save(path: &Path, fallback: &Settings) -> Result<Settings, ToolError> {
    read_for_merge_save_with(
        path,
        fallback,
        &mut |p| std::fs::read(p),
        &mut |p| std::fs::symlink_metadata(p).map(|meta| meta.file_type().is_symlink()),
        &mut |p| std::fs::read_link(p).ok(),
    )
}

fn read_for_merge_save_with(
    path: &Path,
    fallback: &Settings,
    read_file: &mut dyn FnMut(&Path) -> std::io::Result<Vec<u8>>,
    is_symlink: &mut dyn FnMut(&Path) -> std::io::Result<bool>,
    read_link: &mut dyn FnMut(&Path) -> Option<PathBuf>,
) -> Result<Settings, ToolError> {
    if let Some(why) = &fallback.not_loaded {
        return Err(ToolError::new(ErrorCode::BadSettings, format!("Settings weren't saved: {why}, so these are defaults standing in for it."))
            .with_remediation("Nothing was written. Make that file readable or move it aside, then start Craft Anything again."));
    }
    if fallback.version > SETTINGS_VERSION {
        return Err(ToolError::new(
            ErrorCode::BadSettings,
            format!("{} was written by a newer Craft Anything (version {}), so this one doesn't change it.", path.display(), fallback.version),
        )
        .with_remediation("Update Craft Anything to change settings, or move config.toml aside to start fresh. Nothing was written."));
    }
    let mut retried = false;
    let bytes = loop {
        match read_file(path) {
            Ok(bytes) => break bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => match is_symlink(path) {
                Err(meta_err) if meta_err.kind() == std::io::ErrorKind::NotFound => return Ok(fallback.clone()),
                Ok(false) => {
                    if !retried {
                        retried = true;
                        continue;
                    }
                    return Err(ToolError::io(path.display(), e));
                }
                other => {
                    let why = link_without_target_from(path, other, read_link(path)).unwrap_or_else(|| format!("{} couldn't be looked at", path.display()));
                    return Err(ToolError::new(ErrorCode::BadSettings, format!("Settings weren't saved: {why}."))
                        .with_remediation("Nothing was written. Restore that link's target or move the link aside."));
                }
            },
            Err(e) => return Err(ToolError::io(path.display(), e)),
        }
    };
    let text = std::str::from_utf8(&bytes).map_err(|e| {
        ToolError::new(ErrorCode::BadSettings, format!("{} isn't UTF-8 text: {e}", path.display()))
            .with_remediation("Nothing was written. Fix config.toml or move it aside before saving settings.")
    })?;
    let disk = read_settings(text).map_err(|e| {
        ToolError::new(ErrorCode::BadSettings, format!("{} couldn't be read: {e}", path.display()))
            .with_remediation("Nothing was written. Fix config.toml or move it aside before saving settings.")
    })?;
    if disk.version > SETTINGS_VERSION {
        return Err(ToolError::new(
            ErrorCode::BadSettings,
            format!("{} was written by a newer Craft Anything (version {}), so this one doesn't change it.", path.display(), disk.version),
        )
        .with_remediation("Update Craft Anything to change settings, or move config.toml aside to start fresh. Nothing was written."));
    }
    Ok(disk)
}

/// Read `(modified time, byte length)` of `path`; `None` when missing, not a regular file, or unreadable.
pub fn file_stamp(path: &Path) -> Option<SettingsStamp> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    Some((meta.modified().ok()?, meta.len()))
}

/// Read a `config.toml` of any version: older ones are brought forward step by step; a newer one is
/// read as far as its keys are known and keeps its version, so [`Settings::save_to`] won't write it.
pub fn read_settings(text: &str) -> Result<Settings, String> {
    let mut table: toml::Table = toml::from_str(text).map_err(|e| e.to_string())?;
    let found = match table.get("version") {
        None => 0,
        Some(v) => v.as_integer().and_then(|n| u32::try_from(n).ok()).ok_or_else(|| format!("its version ({v}) isn't a whole number"))?,
    };
    if found <= SETTINGS_VERSION {
        let reached = upgrade(&mut table, found, 0, SETTINGS_STEPS)?;
        table.insert("version".into(), toml::Value::Integer(reached.into()));
    }
    table.try_into::<Settings>().map_err(|e| e.to_string())
}

static CONFIG_DIR_OVERRIDE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Locks [`config_dir`] to an app-validated directory (such as a Nightly launch profile) for the
/// lifetime of the process without mutating environment variables.
pub fn set_config_dir_override(dir: PathBuf) -> Result<(), PathBuf> {
    CONFIG_DIR_OVERRIDE.set(dir)
}

/// Where settings, logs and the engine store live: a process-locked override (Nightly profile),
/// `CRAFT_ANYTHING_CONFIG_DIR`, then a portable `portable.txt` marker next to the executable,
/// then the platform config dir.
pub fn config_dir() -> PathBuf {
    chosen_config_dir().unwrap_or_else(|| dirs::config_dir().map(|d| d.join("craft-anything")).unwrap_or_else(|| PathBuf::from(".craft-anything")))
}

/// [`config_dir`] when something other than the platform default chose it (a Nightly profile,
/// `CRAFT_ANYTHING_CONFIG_DIR` or `portable.txt`), so per-user files such as the window's saved
/// state can follow it instead of being shared with every other copy (#2893).
pub fn chosen_config_dir() -> Option<PathBuf> {
    if let Some(dir) = CONFIG_DIR_OVERRIDE.get() {
        return Some(dir.clone());
    }
    if let Some(dir) = std::env::var_os("CRAFT_ANYTHING_CONFIG_DIR") {
        return Some(PathBuf::from(dir));
    }
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .filter(|exe_dir| exe_dir.join("portable.txt").exists())
        .map(|exe_dir| exe_dir.join("CraftAnythingData"))
}

impl Settings {
    /// The folder new projects go in.
    pub fn projects_dir(&self) -> PathBuf {
        self.projects_dir.clone().unwrap_or_else(crate::workspace::default_projects_dir)
    }

    /// What the builder's questions get in a project that doesn't choose.
    pub fn questions(&self) -> crate::workspace::Questions {
        use crate::workspace::Questions;
        self.questions.unwrap_or(if self.auto_mode { Questions::Decide } else { Questions::Ask })
    }

    /// What the builder's questions get in `project` (its own choice, else the app's default).
    pub fn questions_in(&self, project: Option<&crate::workspace::Manifest>) -> crate::workspace::Questions {
        project.and_then(|m| m.questions).unwrap_or_else(|| self.questions())
    }

    /// Everywhere projects are listed from: the folder new projects go in, then the others, each once.
    pub fn project_locations(&self) -> Vec<PathBuf> {
        let mut v = vec![self.projects_dir()];
        for f in &self.project_folders {
            if !v.contains(f) {
                v.push(f.clone());
            }
        }
        v
    }

    /// Whether `root` is already listed by the projects folder or one of `project_folders`
    /// (either listed directly, or sitting directly inside one of them), using normalized paths.
    pub fn lists_project(&self, root: &Path) -> bool {
        let root = crate::workspace::normalized(root);
        let parent = root.parent();
        self.project_locations().into_iter().map(|l| crate::workspace::normalized(&l)).any(|l| l == root || parent == Some(l.as_path()))
    }

    /// Keep a project started in a picked folder in the list. Returns whether the list changed:
    /// false when one of the locations already shows it (it is one, or sits directly in one).
    pub fn remember_project(&mut self, root: &Path) -> bool {
        let shown = self.lists_project(root);
        if !shown {
            self.project_folders.push(root.to_path_buf());
        }
        !shown
    }

    pub fn path() -> PathBuf {
        config_dir().join("config.toml")
    }

    /// The settings saved in `dir`'s config.toml now, as the next session started there would
    /// read them, without changing anything (a broken file isn't set aside): the defaults when
    /// there is none. `None` when it is there but can't be read or understood.
    pub fn saved_in(dir: &Path) -> Option<Settings> {
        match std::fs::read(dir.join("config.toml")) {
            Ok(bytes) => std::str::from_utf8(&bytes).ok().and_then(|text| read_settings(text).ok()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && link_without_target(&dir.join("config.toml")).is_none() => Some(Settings::default()),
            Err(_) => None,
        }
    }

    /// Defaults standing in for a config.toml that is there but wasn't loaded; never saved over it.
    fn standing_in(why: String) -> Settings {
        Settings { not_loaded: Some(why), ..Settings::default() }
    }

    /// Load settings; a missing file gives defaults and an older one is brought up to date. A file
    /// that is there but can't be used is never a crash and never lost: one that can't be
    /// understood (not TOML, not UTF-8 text) is set aside under a new name and replaced with
    /// defaults; one that can't be read at all, or can't be set aside, stays where it is, and the
    /// defaults returned refuse to be saved over it ([`Settings::not_loaded`]). A link whose
    /// target isn't there is such a file too, not a missing one: a save would replace the link.
    pub fn load_from(path: &Path) -> Settings {
        Settings::from_read(path, std::fs::read(path))
    }

    /// [`Settings::load_from`] given what reading `path` gave.
    fn from_read(path: &Path, read: std::io::Result<Vec<u8>>) -> Settings {
        let bytes = match read {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // Only a path with nothing at it is a first start. A link with no target is the
                // person's own, and saving defaults would put a file where it is.
                let Some(why) = link_without_target(path) else { return Settings::default() };
                log::warn!("{why}; using defaults, and changes won't be saved over it");
                return Settings::standing_in(why);
            }
            Err(e) => {
                // It may hold the person's settings (a lock, a permission, a failing disk): the
                // defaults used meanwhile must never be written over it.
                log::warn!("{} couldn't be read ({e}); using defaults, and changes won't be saved over it", path.display());
                return Settings::standing_in(format!("{} couldn't be read ({e})", path.display()));
            }
        };
        let read = match std::str::from_utf8(&bytes) {
            Ok(text) => read_settings(text),
            Err(e) => Err(format!("it isn't UTF-8 text: {e}")),
        };
        let e = match read {
            Ok(s) => {
                if s.version > SETTINGS_VERSION {
                    log::warn!("{} is from a newer Craft Anything (version {}); changes won't be saved over it", path.display(), s.version);
                }
                return s;
            }
            Err(e) => e,
        };
        // A newer file this build can't read is left in place, and never saved over.
        let newer = toml::from_str::<toml::Table>(&String::from_utf8_lossy(&bytes))
            .ok()
            .and_then(|t| t.get("version").and_then(toml::Value::as_integer))
            .and_then(|n| u32::try_from(n).ok());
        if let Some(version) = newer.filter(|v| *v > SETTINGS_VERSION) {
            log::warn!("{} is from a newer Craft Anything (version {version}) and unreadable here ({e}); using defaults without saving", path.display());
            return Settings { version, ..Settings::default() };
        }
        match set_aside(path) {
            Ok(kept) => {
                log::warn!("{} is unreadable ({e}); using defaults and keeping it as {}", path.display(), kept.display());
                Settings::default()
            }
            Err(io) => {
                log::warn!("{} is unreadable ({e}) and couldn't be set aside ({io}); using defaults, and changes won't be saved over it", path.display());
                Settings::standing_in(format!("{} can't be used ({e}) and couldn't be set aside ({io})", path.display()))
            }
        }
    }

    /// Load startup settings, first recovering app edits deferred by a busy shutdown.
    pub fn load() -> Settings {
        Settings::load_waiting(&Settings::path(), &STARTUP_READ_WAITS, &mut |p| std::fs::read(p))
    }

    /// [`Settings::load`] for `path`. A virus scan or another program may hold config.toml for a
    /// moment, and the whole session would otherwise run on defaults that refuse every save, so
    /// it is read again after each of `waits`.
    fn load_waiting(path: &Path, waits: &[Duration], read_file: &mut dyn FnMut(&Path) -> std::io::Result<Vec<u8>>) -> Settings {
        let read = read_waiting(path, waits, &mut *read_file);
        // Still unreadable: deferred edits stay beside it for the next start, as the defaults
        // standing in for it can't be saved. Merged into a file read now, they'd be lost when the
        // session's own save at exit discards them.
        if matches!(&read, Err(e) if e.kind() != std::io::ErrorKind::NotFound) {
            return Settings::from_read(path, read);
        }
        if let Err(e) = Self::recover_pending(path) {
            log::warn!("Couldn't recover pending settings: {}", e.message);
        }
        Settings::from_read(path, read_waiting(path, waits, read_file))
    }

    /// Keep pending non-AI edits without touching config.toml or waiting for the engine session.
    /// The sidecar uses the settings schema/version and migrations; startup merges it with the
    /// latest committed AI table, so a writer still finishing at shutdown cannot be overwritten.
    pub fn defer_save_to(&self, path: &Path) -> Result<(), ToolError> {
        let mut pending = self.clone();
        pending.ai.clear();
        pending.save_to(&path.with_extension("pending.toml"))
    }

    /// Remove deferred edits superseded by a successful full save. A missing sidecar is fine.
    pub fn discard_pending(path: &Path) -> Result<(), ToolError> {
        let pending_path = path.with_extension("pending.toml");
        match std::fs::remove_file(&pending_path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(ToolError::io(pending_path.display(), e)),
        }
    }

    /// Recover a deferred snapshot or pending UI edit patch only when both files are readable and
    /// supported. Leave the sidecar intact on failure, and remove it only after the merged
    /// settings are saved.
    fn recover_pending(path: &Path) -> Result<(), ToolError> {
        let pending_path = path.with_extension("pending.toml");
        let text = match std::fs::read_to_string(&pending_path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(ToolError::io(pending_path.display(), e)),
        };
        let bad_settings = |e: String| ToolError::new(ErrorCode::BadSettings, e);
        let read_current = || match std::fs::read_to_string(path) {
            Ok(text) => read_settings(&text).map_err(bad_settings),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => match link_without_target(path) {
                None => Ok(Settings::default()),
                Some(why) => Err(bad_settings(why)),
            },
            Err(e) => Err(ToolError::io(path.display(), e)),
        };
        let table: toml::Table = toml::from_str(&text).map_err(|e| bad_settings(e.to_string()))?;
        if table.get("version").and_then(toml::Value::as_str) == Some(PENDING_EDITS_FORMAT) {
            let settings_version = match table.get("settings_version") {
                Some(v) => v
                    .as_integer()
                    .and_then(|n| u32::try_from(n).ok())
                    .ok_or_else(|| bad_settings(format!("its settings_version ({v}) isn't a whole number")))?,
                None => return Err(bad_settings("pending edits file is missing settings_version".into())),
            };
            if settings_version > SETTINGS_VERSION {
                return Err(ToolError::new(ErrorCode::BadSettings, "Update Craft Anything to recover settings saved by a newer version."));
            }
            let deferred: DeferredPendingEdits = table.try_into().map_err(|e: toml::de::Error| bad_settings(e.to_string()))?;
            let edits = deferred.into_pending_ui_edits()?;
            let current = read_current()?;
            if current.version > SETTINGS_VERSION {
                return Err(ToolError::new(ErrorCode::BadSettings, "Update Craft Anything to recover settings saved by a newer version."));
            }
            let merged = edits.apply_to(&current)?;
            merged.save_to(path)?;
            return Self::discard_pending(path);
        }
        let mut pending = read_settings(&text).map_err(bad_settings)?;
        let current = read_current()?;
        if current.version > SETTINGS_VERSION || pending.version > SETTINGS_VERSION {
            return Err(ToolError::new(ErrorCode::BadSettings, "Update Craft Anything to recover settings saved by a newer version."));
        }
        pending.ai = current.ai;
        pending.save_to(path)?;
        Self::discard_pending(path)
    }

    /// Save settings privately. A non-empty parent is treated as a dedicated config directory:
    /// create it if needed and restrict it to 0700 on Unix before replacing the 0600 file.
    /// This includes an existing directory selected by `CRAFT_ANYTHING_CONFIG_DIR`; callers must
    /// not select an unrelated shared directory. Ancestors are not chmodded. A bare filename does
    /// not change the working directory's permissions. Directory preparation failure leaves any
    /// existing config file unchanged; directory creation/permission changes are not rolled back.
    pub fn save_to(&self, path: &Path) -> Result<(), ToolError> {
        self.save_to_with_dir_permissions(path, craft_anything_platform::fs::set_private_dir)
    }

    fn save_to_with_dir_permissions(&self, path: &Path, set_private_dir: impl FnOnce(&Path) -> Result<(), ToolError>) -> Result<(), ToolError> {
        if let Some(why) = &self.not_loaded {
            return Err(ToolError::new(ErrorCode::BadSettings, format!("Settings weren't saved: {why}, so these are defaults standing in for it."))
                .with_remediation("Nothing was written. Make that file readable or move it aside, then start Craft Anything again."));
        }
        if self.version > SETTINGS_VERSION {
            return Err(ToolError::new(
                ErrorCode::BadSettings,
                format!("{} was written by a newer Craft Anything (version {}), so this one doesn't change it.", path.display(), self.version),
            )
            .with_remediation("Update Craft Anything to change settings, or move config.toml aside to start fresh. Nothing was written."));
        }
        let text = toml::to_string_pretty(self).map_err(|e| ToolError::new(ErrorCode::BadSettings, e.to_string()))?;
        // `config.toml` can hold plugin headers and environment (API keys), so it is owner-only,
        // as is the folder that holds it (audit: craft-anything #2).
        if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir).map_err(|e| ToolError::io(dir.display(), e))?;
            set_private_dir(dir)?;
        }
        craft_anything_platform::write_atomic_private(path, text.as_bytes())
    }

    pub fn save(&self) -> Result<(), ToolError> {
        self.save_to(&Settings::path())
    }

    pub fn engine_store_dir(&self) -> PathBuf {
        self.engines.store_dir.clone().unwrap_or_else(|| config_dir().join("engines"))
    }

    /// Ghidra's headless launcher, when Deep mode can really use Ghidra (`None`: not installed).
    pub fn ghidra_launcher(&self) -> Option<PathBuf> {
        let (dir, store) = (self.engines.ghidra.install_dir.as_deref(), self.engine_store_dir());
        if self.engines.only_configured {
            craft_anything_engines::ghidra::get::headless_configured(dir, &store)
        } else {
            craft_anything_engines::ghidra::get::headless(dir, &store)
        }
    }

    /// Whether the Ghidra folder set in Settings selects an install other than `launcher`. Once a
    /// guided setup has `launcher` ready, that folder would still win the search, so it stops
    /// selecting anything (the other copy stays on disk). `engines_install` and the app's own
    /// dialog ask this, so both switch to the same install.
    pub fn ghidra_folder_selects_other(&self, launcher: &Path) -> bool {
        self.engines.ghidra.install_dir.is_some() && self.ghidra_launcher().as_deref() != Some(launcher)
    }

    /// The one verdict on Ghidra that every listing shows (`engines_list`, the Settings page, the
    /// doctor, `Requires::Ghidra`): usable or not, found where, on which Java. All four take
    /// theirs from here, so none can disagree with what Deep mode does. A test session
    /// (`engines.only_configured`) keeps to the settings and the store, as everywhere here.
    pub fn ghidra_status(&self) -> craft_anything_engines::ghidra::get::GhidraStatus {
        craft_anything_engines::ghidra::get::status_limited(
            self.engines.ghidra.install_dir.as_deref(),
            self.engines.ghidra.java_home.as_deref(),
            &self.engine_store_dir(),
            !self.engines.only_configured,
        )
    }

    /// The Java runtime Ghidra runs on (`None`: let Ghidra find its own). The floor follows the
    /// Ghidra that would run: a kept 12.1.4 takes the managed Java 21 beside a Java 25.
    pub fn ghidra_java(&self) -> Option<PathBuf> {
        let launcher = self.ghidra_launcher();
        craft_anything_engines::ghidra::get::java_home(launcher.as_deref(), self.engines.ghidra.java_home.as_deref(), &self.engine_store_dir())
    }

    /// Where an external engine is on this computer, honouring every setting that can name one:
    /// the path overrides (`engines.tools`) and, for Ghidra, its own folder setting
    /// (`engines.ghidra.install_dir`). The one lookup behind every listing (`engines_list`,
    /// `doctor`, `capabilities`) and behind `Requires::Engine`, so they all agree with what Deep
    /// mode actually runs.
    pub fn engine_path(&self, id: &str) -> Option<PathBuf> {
        if id == craft_anything_engines::ghidra::get::ID {
            return self.ghidra_launcher();
        }
        if let Some(java) = (id == "java").then(|| self.java_set_for_ghidra()).flatten() {
            return Some(java);
        }
        if self.engines.only_configured {
            craft_anything_engines::locate_configured(id, &self.engines.tools, &self.engine_store_dir())
        } else {
            craft_anything_engines::locate(id, &self.engines.tools, &self.engine_store_dir())
        }
    }

    /// The `java` in the Java folder set for Ghidra, unless a path is set for the Java runtime
    /// itself: the other Java tools (Vineflower, JADX…) run on it too.
    pub fn java_set_for_ghidra(&self) -> Option<PathBuf> {
        use craft_anything_engines::ToolPathLookup;
        if self.engines.tools.override_for("java").is_some() {
            return None;
        }
        let home = self.engines.ghidra.java_home.as_deref()?;
        Some(home.join("bin").join(if cfg!(windows) { "java.exe" } else { "java" })).filter(|p| p.is_file())
    }

    /// Why an engine wasn't found and what to do about it, as (reason, remediation).
    pub fn engine_not_found(&self, id: &str) -> (String, String) {
        use craft_anything_engines::ToolPathLookup;
        craft_anything_engines::not_found_help(id, self.engines.tools.override_for(id).as_deref(), craft_anything_platform::in_flatpak())
    }
}

/// How long startup waits before each new try at a config.toml that couldn't be read: 2 s in all.
const STARTUP_READ_WAITS: [Duration; 6] = [
    Duration::from_millis(100),
    Duration::from_millis(200),
    Duration::from_millis(300),
    Duration::from_millis(400),
    Duration::from_millis(500),
    Duration::from_millis(500),
];

/// Read `path`, trying again after each wait while it fails in a way that may pass (a lock, a
/// sharing violation, a denied access), not when it is missing or isn't a file at all.
fn read_waiting(path: &Path, waits: &[Duration], mut read: impl FnMut(&Path) -> std::io::Result<Vec<u8>>) -> std::io::Result<Vec<u8>> {
    use std::io::ErrorKind::{InvalidFilename, InvalidInput, IsADirectory, NotADirectory, NotFound};
    let mut waits = waits.iter();
    loop {
        match read(path) {
            Err(e) if !matches!(e.kind(), NotFound | IsADirectory | NotADirectory | InvalidFilename | InvalidInput) => match waits.next() {
                Some(wait) => {
                    log::info!("{} couldn't be read ({e}); trying again in {} ms", path.display(), wait.as_millis());
                    std::thread::sleep(*wait);
                }
                None => return Err(e),
            },
            done => return done,
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn ui_scale_round_trips_without_migrating_older_settings() {
        let old: super::Settings = toml::from_str("version = 1").unwrap();
        assert_eq!(old.ui_scale, None);
        assert!(!toml::to_string(&old).unwrap().contains("ui_scale"));

        let saved = super::Settings { ui_scale: Some(1.5), ..old };
        let reloaded: super::Settings = toml::from_str(&toml::to_string(&saved).unwrap()).unwrap();
        assert_eq!(reloaded.ui_scale, Some(1.5));
    }

    #[test]
    fn build_settings_have_safe_widths_and_old_configs_get_defaults() {
        let b = BuildSettings { web_widths: vec![10, 1280, 99_999, 375, 200], ..BuildSettings::default() };
        assert_eq!(b.widths(), [1280, 375], "widths a capture can't take are dropped");
        assert_eq!(BuildSettings { web_widths: vec![], ..BuildSettings::default() }.widths(), [1440, 768, 390]);
        // A command ceiling of none, or of a week, is held to 1 minute to 8 hours.
        let limit = |command_limit_minutes| BuildSettings { command_limit_minutes, ..BuildSettings::default() }.command_limit();
        assert!(limit(0) >= Duration::from_secs(60) && limit(0) <= limit(1), "{:?}", limit(0));
        assert!(limit(10_000) <= Duration::from_secs(8 * 3600) && limit(10_000) >= limit(480), "{:?}", limit(10_000));
        let old: Settings = toml::from_str(
            "version = 1
auto_mode = true
",
        )
        .unwrap();
        assert_eq!(old.build, BuildSettings::default());
        assert_eq!(old.build.picture_good_enough, None, "picture likeness is only reported unless set");
    }

    use super::*;

    #[test]
    fn only_configured_finds_no_engine_from_this_computer_but_keeps_the_ones_set() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Settings::default();
        s.engines.store_dir = Some(dir.path().join("engines"));
        s.engines.only_configured = true;
        assert_eq!(s.ghidra_launcher(), None, "PATH and the usual install folders aren't searched");
        assert_eq!(s.engine_path("java"), None);
        // The folder the person picked still counts, and so does the managed store.
        let launcher_name = if cfg!(windows) { "analyzeHeadless.bat" } else { "analyzeHeadless" };
        let picked = dir.path().join("picked").join("ghidra_12_PUBLIC");
        std::fs::create_dir_all(picked.join("support")).unwrap();
        std::fs::write(picked.join("support").join(launcher_name), "").unwrap();
        s.engines.ghidra.install_dir = Some(dir.path().join("picked"));
        assert_eq!(s.ghidra_launcher(), Some(picked.join("support").join(launcher_name)));
        assert_eq!(s.engine_path("ghidra"), s.ghidra_launcher());
        s.engines.ghidra.install_dir = None;
        let managed = dir.path().join("engines").join("ghidra").join("ghidra_12_PUBLIC").join("support");
        std::fs::create_dir_all(&managed).unwrap();
        std::fs::write(managed.join(launcher_name), "").unwrap();
        assert_eq!(s.ghidra_launcher(), Some(managed.join(launcher_name)));
        // The Java Ghidra's setup brings is the Java runtime the listing and `Requires` see.
        let java = dir.path().join("engines").join("jdk").join("jdk-21").join("bin").join(if cfg!(windows) { "java.exe" } else { "java" });
        std::fs::create_dir_all(java.parent().unwrap()).unwrap();
        std::fs::write(&java, "").unwrap();
        assert_eq!(s.engine_path("java"), Some(java));
        // It is never written to config.toml, and a loaded config looks around the computer.
        let text = toml::to_string_pretty(&s).unwrap();
        assert!(!text.contains("only_configured"), "{text}");
        let loaded: Settings = toml::from_str(&text).unwrap();
        assert!(!loaded.engines.only_configured);
    }

    /// The one verdict, everywhere: `ghidra_status` and `engine_path` agree on whether Ghidra is
    /// usable and where it is, so no listing can contradict the Settings page or Deep mode. (The
    /// `engines_list` tool takes both from the same calls, so it cannot drift apart.)
    #[test]
    fn the_ghidra_verdict_is_the_same_in_every_listing() {
        use craft_anything_engines::ghidra::get::GhidraState;
        let dir = tempfile::tempdir().unwrap();
        let mut s = Settings::default();
        s.engines.store_dir = Some(dir.path().join("engines"));
        s.engines.only_configured = true;
        // Nothing set up: not found, and no listing claims otherwise.
        assert_eq!(s.ghidra_status().state, GhidraState::NotFound, "{:?}", s.ghidra_status());
        assert_eq!(s.engine_path("ghidra"), None);
        // A managed 12.2 install with a good Java: ready, and both say the same launcher.
        let launcher_name = if cfg!(windows) { "analyzeHeadless.bat" } else { "analyzeHeadless" };
        let managed = dir.path().join("engines").join("ghidra").join("ghidra_12.2_PUBLIC").join("support");
        std::fs::create_dir_all(&managed).unwrap();
        std::fs::write(managed.join(launcher_name), "").unwrap();
        let jdk = dir.path().join("jdk-25");
        std::fs::create_dir_all(jdk.join("bin")).unwrap();
        std::fs::write(jdk.join("bin").join(if cfg!(windows) { "java.exe" } else { "java" }), "").unwrap();
        std::fs::write(jdk.join("release"), "JAVA_VERSION=\"25.0.1\"\n").unwrap();
        s.engines.ghidra.java_home = Some(jdk);
        let st = s.ghidra_status();
        assert_eq!(st.state, GhidraState::Ready, "{st:?}");
        assert_eq!(st.install.as_ref().map(|i| i.launcher.as_path()), s.engine_path("ghidra").as_deref());
        // A Java too old for this release doesn't hide the launcher (a listing still says where
        // Ghidra is), but the state says Deep mode can't use it yet.
        let old = dir.path().join("jdk-21");
        std::fs::create_dir_all(old.join("bin")).unwrap();
        std::fs::write(old.join("bin").join(if cfg!(windows) { "java.exe" } else { "java" }), "").unwrap();
        std::fs::write(old.join("release"), "JAVA_VERSION=\"21.0.5\"\n").unwrap();
        s.engines.ghidra.java_home = Some(old);
        let st = s.ghidra_status();
        assert_eq!(st.state, GhidraState::JavaTooOld, "{st:?}");
        assert!(s.engine_path("ghidra").is_some(), "the launcher is still listed");
        // A kept legacy install stays usable and says its real version — in a store of its own:
        // with 12.2 beside it, the newest version wins and the Java floor follows it.
        s.engines.store_dir = Some(dir.path().join("legacy-engines"));
        s.engines.ghidra.install_dir = None;
        let legacy = dir.path().join("legacy-engines").join("ghidra").join("ghidra_12.1.4_PUBLIC").join("support");
        std::fs::create_dir_all(&legacy).unwrap();
        std::fs::write(legacy.join(launcher_name), "").unwrap();
        let st = s.ghidra_status();
        assert_eq!(st.state, GhidraState::Legacy, "{st:?}");
        assert_eq!(st.install.as_ref().unwrap().version_hint.as_ref().map(|v| v.to_string()).as_deref(), Some("12.1.4"));
    }

    #[test]
    fn a_java_set_for_ghidra_runs_the_other_java_tools_unless_one_is_set_for_them() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Settings::default();
        s.engines.store_dir = Some(dir.path().join("engines"));
        s.engines.only_configured = true;
        let exe = if cfg!(windows) { "java.exe" } else { "java" };
        let empty = dir.path().join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        s.engines.ghidra.java_home = Some(empty);
        assert_eq!(s.engine_path("java"), None, "a folder with no bin/java isn't a Java");
        let home = dir.path().join("jdk");
        std::fs::create_dir_all(home.join("bin")).unwrap();
        std::fs::write(home.join("bin").join(exe), "").unwrap();
        s.engines.ghidra.java_home = Some(home.clone());
        assert_eq!(s.engine_path("java"), Some(home.join("bin").join(exe)));
        let own = dir.path().join("own");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::write(own.join(exe), "").unwrap();
        s.engines.tools.java = Some(own.clone());
        assert_eq!(s.java_set_for_ghidra(), None, "a path set for Java itself wins");
        assert_eq!(s.engine_path("java"), Some(own.join(exe)));
    }

    #[test]
    fn the_test_session_looks_only_where_its_settings_say() {
        assert!(crate::testing::session().settings.engines.only_configured);
    }

    #[test]
    fn path_overrides_match_the_engine_table_exactly() {
        use craft_anything_engines::ToolPathLookup;
        let mut paths = ToolPaths::default();
        let ids: Vec<&str> = paths.entries_mut().into_iter().map(|(id, _)| id).collect();
        let table: Vec<&str> = craft_anything_engines::path_setting_ids().collect();
        assert_eq!(ids, table, "tool_paths! must list the engine table's path-setting ids, in table order");
        for (id, v) in paths.entries_mut() {
            *v = Some(PathBuf::from(format!("/opt/{id}")));
        }
        for id in table {
            assert_eq!(paths.override_for(id), Some(PathBuf::from(format!("/opt/{id}"))), "no override for {id}");
        }
        // An older config.toml without the newer fields still loads.
        let old: ToolPaths = toml::from_str("adb = \"/x/adb\"\n").unwrap();
        assert_eq!(old.adb, Some(PathBuf::from("/x/adb")));
        assert_eq!(old.tshark, None);
    }

    /// A config.toml as written before versions existed.
    const CONFIG_V0: &str = r#"mode = "experienced"
theme = "studio-light"
language = ""
first_run_done = true
ask_before_running = true
auto_mode = false
recent = ["/home/me/app.exe"]

[engines]
store_dir = "/data/engines"

[engines.ghidra]
enabled = true

[engines.tools]
adb = "/x/adb"

[ai]
default = "Claude Code"
"#;

    #[test]
    fn configs_from_before_versions_load_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, CONFIG_V0).unwrap();
        let s = Settings::load_from(&path);
        assert_eq!(s.version, SETTINGS_VERSION);
        assert_eq!((s.mode, s.theme.as_str(), s.first_run_done, s.auto_mode), (Mode::Experienced, "studio-light", true, false));
        assert!(s.deep_mode, "the old Ghidra switch becomes Deep mode");
        assert_eq!(s.engines.tools.adb, Some(PathBuf::from("/x/adb")));
        assert_eq!(s.ai.get("default").and_then(|v| v.as_str()), Some("Claude Code"));
        assert!(!path.with_extension("toml.broken").exists());
        s.save_to(&path).unwrap();
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.starts_with(&format!("version = {SETTINGS_VERSION}\n")) && saved.contains("deep_mode = true") && !saved.contains("enabled"), "{saved}");
        assert_eq!(Settings::load_from(&path), s);
    }

    #[test]
    fn newer_configs_load_but_are_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let newer = format!("version = 9\nsomething_new = 3\n{CONFIG_V0}");
        std::fs::write(&path, &newer).unwrap();
        let s = Settings::load_from(&path);
        assert_eq!((s.version, s.mode), (9, Mode::Experienced));
        let err = s.save_to(&path).unwrap_err();
        assert!(err.message.contains("newer") && err.remediation.is_some());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), newer);
        // Newer and unreadable here: defaults, but the file stays where it is and isn't saved over.
        let unreadable = "version = 9\nmode = { kind = \"pro\" }\n";
        std::fs::write(&path, unreadable).unwrap();
        let s = Settings::load_from(&path);
        assert_eq!(s, Settings { version: 9, ..Settings::default() });
        assert!(s.save_to(&path).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), unreadable);
        assert!(!path.with_extension("toml.broken").exists());
        // A version that isn't a number is a broken file: set aside, defaults used.
        std::fs::write(&path, "version = \"two\"\n").unwrap();
        assert_eq!(Settings::load_from(&path), Settings::default());
        assert!(path.with_extension("toml.broken").exists());
        assert!(read_settings("version = -1").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn config_is_saved_owner_only() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        Settings::default().save_to(&path).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        let nested = dir.path().join("cfg").join("config.toml");
        Settings::default().save_to(&nested).unwrap();
        assert_eq!(std::fs::metadata(nested.parent().unwrap()).unwrap().permissions().mode() & 0o777, 0o700);
    }

    #[test]
    fn directory_permission_failure_leaves_config_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let old = b"previous settings";
        std::fs::write(&path, old).unwrap();
        let changed = Settings { language: "de".into(), ..Settings::default() };
        let error = changed
            .save_to_with_dir_permissions(&path, |parent| {
                assert_eq!(parent, dir.path());
                assert_eq!(std::fs::read(&path).unwrap(), old);
                Err(ToolError::io(parent.display(), std::io::Error::new(std::io::ErrorKind::PermissionDenied, "injected chmod refusal")))
            })
            .unwrap_err();
        assert!(error.message.contains("injected chmod refusal"));
        assert_eq!(std::fs::read(&path).unwrap(), old);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);

        let new_path = dir.path().join("new-config").join("config.toml");
        assert!(
            changed
                .save_to_with_dir_permissions(&new_path, |parent| {
                    assert!(parent.is_dir());
                    assert!(!new_path.exists());
                    Err(ToolError::io(parent.display(), std::io::Error::new(std::io::ErrorKind::PermissionDenied, "injected chmod refusal")))
                })
                .is_err()
        );
        assert!(!new_path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn only_the_selected_existing_config_directory_is_made_private() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("selected-config");
        let unrelated = root.path().join("unrelated");
        std::fs::create_dir(&parent).unwrap();
        std::fs::create_dir(&unrelated).unwrap();
        for path in [root.path(), parent.as_path(), unrelated.as_path()] {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let path = parent.join("config.toml");
        Settings::default()
            .save_to_with_dir_permissions(&path, |dir| {
                assert!(!path.exists(), "the file must not be written before securing its directory");
                craft_anything_platform::fs::set_private_dir(dir)
            })
            .unwrap();
        for (path, mode) in [(root.path(), 0o755), (parent.as_path(), 0o700), (unrelated.as_path(), 0o755), (path.as_path(), 0o600)] {
            assert_eq!(std::fs::metadata(path).unwrap().permissions().mode() & 0o777, mode);
        }
    }

    #[test]
    fn round_trip_and_corrupt_file_recovery() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut s = Settings { mode: Mode::Experienced, ..Default::default() };
        s.deep_mode = true;
        s.save_to(&path).unwrap();
        assert_eq!(Settings::load_from(&path), s);
        std::fs::write(&path, "mode = [[[").unwrap();
        assert_eq!(Settings::load_from(&path), Settings::default());
        assert!(path.with_extension("toml.broken").exists());
    }

    /// A config.toml that isn't UTF-8 used to read as "no file": defaults, then the next save over it.
    #[test]
    fn a_config_that_isnt_utf8_is_set_aside_whole_before_anything_is_saved() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let first: &[u8] = b"mode = \"experienced\"\ntheme = \"caf\xe9\"\n";
        std::fs::write(&path, first).unwrap();
        let s = Settings::load_from(&path);
        assert_eq!(s, Settings::default(), "defaults that may be saved: the file is kept under another name");
        assert!(!path.exists());
        assert_eq!(std::fs::read(path.with_extension("toml.broken")).unwrap(), first, "every byte of it");
        s.save_to(&path).unwrap();
        assert_eq!(Settings::load_from(&path), s);
        // A later file that can't be used gets its own name; the earlier copy isn't replaced.
        let second: &[u8] = b"\xff\xfe not text at all";
        std::fs::write(&path, second).unwrap();
        assert_eq!(Settings::load_from(&path), Settings::default());
        assert_eq!(std::fs::read(path.with_extension("toml.broken")).unwrap(), first);
        assert_eq!(std::fs::read(path.with_extension("toml.broken.1")).unwrap(), second);
        // Not UTF-8, but plainly from a newer version: left where it is, like any newer file.
        let newer: &[u8] = b"version = 9\nmode = { kind = \"caf\xe9\" }\n";
        std::fs::write(&path, newer).unwrap();
        let s = Settings::load_from(&path);
        assert_eq!(s, Settings { version: 9, ..Settings::default() });
        assert!(s.save_to(&path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), newer);
        assert!(!path.with_extension("toml.broken.2").exists());
    }

    /// Any read failure but "not found" used to read as "no file" too. The defaults it gives now
    /// refuse to be saved (or deferred) over a file nobody could read or copy.
    #[test]
    fn a_config_that_cant_be_read_is_never_saved_over() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        // A folder in its place can't be read as a file on any system, and can't be backed up as one.
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join("mine.txt"), "mine").unwrap();
        let s = Settings::load_from(&path);
        assert!(s.not_loaded.as_deref().is_some_and(|why| why.contains("couldn't be read")), "{:?}", s.not_loaded);
        assert_eq!(Settings { not_loaded: None, ..s.clone() }, Settings::default());
        let mut edited = s.clone();
        edited.language = "de".into();
        for settings in [&s, &edited] {
            let err = settings.save_to(&path).unwrap_err();
            assert_eq!(err.code, ErrorCode::BadSettings);
            assert!(err.message.contains("couldn't be read") && err.remediation.is_some(), "{err:?}");
            assert!(settings.defer_save_to(&path).is_err(), "a deferred save would be merged over it at the next start");
        }
        assert!(!path.with_extension("pending.toml").exists());
        assert!(!path.with_extension("toml.broken").exists());
        assert_eq!(std::fs::read_to_string(path.join("mine.txt")).unwrap(), "mine");
        // The reason is not part of the file, and a missing file is still plain defaults.
        assert!(!toml::to_string_pretty(&s).unwrap().contains("not_loaded"));
        assert_eq!(Settings::load_from(&dir.path().join("none.toml")), Settings::default());
        assert_eq!(Settings::load_from(&dir.path().join("no-folder").join("config.toml")).not_loaded, None);
    }

    /// The file a person has, unreadable only for a moment (another program holds it): the
    /// defaults loaded meanwhile must not replace it once it can be written again.
    #[cfg(windows)]
    #[test]
    fn a_config_another_program_holds_is_not_replaced_by_defaults() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        Settings { language: "de".into(), first_run_done: true, ..Settings::default() }.save_to(&path).unwrap();
        let original = std::fs::read(&path).unwrap();
        // Held with no sharing: reading fails with a sharing violation, not "not found".
        let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(&path).unwrap();
        let s = Settings::load_from(&path);
        assert!(s.not_loaded.is_some(), "a held file isn't a missing file");
        drop(held);
        assert!(s.save_to(&path).is_err(), "readable again, but what's in memory is still only defaults");
        assert_eq!(std::fs::read(&path).unwrap(), original);
        assert_eq!(Settings::load_from(&path).language, "de", "the next start reads it as usual");
        // Held so it can be read but not renamed: a file that can't be used can't be set aside
        // either, so it stays, and isn't saved over.
        let garbled: &[u8] = b"mode = [[[ \xff";
        std::fs::write(&path, garbled).unwrap();
        let held = std::fs::OpenOptions::new().read(true).share_mode(1).open(&path).unwrap();
        let s = Settings::load_from(&path);
        assert!(s.not_loaded.as_deref().is_some_and(|why| why.contains("couldn't be set aside")), "{:?}", s.not_loaded);
        drop(held);
        assert!(s.save_to(&path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), garbled);
        assert!(!path.with_extension("toml.broken").exists());
    }

    /// The same on Unix, where it is a permission that stops the read.
    #[cfg(unix)]
    #[test]
    fn a_config_without_read_permission_is_not_replaced_by_defaults() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        Settings { language: "de".into(), first_run_done: true, ..Settings::default() }.save_to(&path).unwrap();
        let original = std::fs::read(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read(&path).is_ok() {
            return; // Run as root: nothing is unreadable.
        }
        let s = Settings::load_from(&path);
        let refused = s.save_to(&path);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(s.not_loaded.is_some() && refused.is_err());
        assert!(s.save_to(&path).is_err(), "readable again, but what's in memory is still only defaults");
        assert_eq!(std::fs::read(&path).unwrap(), original);
        assert!(!path.with_extension("toml.broken").exists());
        assert_eq!(Settings::load_from(&path).language, "de");
    }

    /// Startup tries a file it couldn't read again, after each wait, and stops at "not found".
    #[test]
    fn a_config_that_cant_be_read_is_tried_again() {
        let path = Path::new("config.toml");
        let held = || std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        let waits = [Duration::ZERO; 3];
        let mut tries = 0;
        let read = read_waiting(path, &waits, |_| {
            tries += 1;
            if tries < 3 { Err(held()) } else { Ok(b"language = \"de\"".to_vec()) }
        });
        assert_eq!((read.unwrap(), tries), (b"language = \"de\"".to_vec(), 3));
        tries = 0;
        let read = read_waiting(path, &waits, |_| {
            tries += 1;
            Err(held())
        });
        assert_eq!((read.unwrap_err().kind(), tries), (std::io::ErrorKind::PermissionDenied, 4));
        tries = 0;
        let read = read_waiting(path, &waits, |_| {
            tries += 1;
            Err(std::io::Error::from(std::io::ErrorKind::NotFound))
        });
        assert_eq!((read.unwrap_err().kind(), tries), (std::io::ErrorKind::NotFound, 1));
        // Nor is a folder where the file should be.
        let dir = tempfile::tempdir().unwrap();
        tries = 0;
        let read = read_waiting(dir.path(), &waits, |p| {
            tries += 1;
            std::fs::read(p)
        });
        assert!(read.is_err());
        if cfg!(unix) {
            assert_eq!(tries, 1);
        }
        assert_eq!(STARTUP_READ_WAITS.iter().sum::<Duration>(), Duration::from_secs(2));
    }

    /// A file unreadable for a moment at startup is read once it can be, instead of the session
    /// running on defaults that refuse every save.
    #[cfg(unix)]
    #[test]
    fn a_config_readable_again_within_the_waits_is_loaded() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        Settings { language: "de".into(), first_run_done: true, ..Settings::default() }.save_to(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read(&path).is_ok() {
            return; // Run as root: nothing is unreadable.
        }
        // Without waits, as before: defaults standing in for it.
        assert!(Settings::from_read(&path, read_waiting(&path, &[], |p| std::fs::read(p))).not_loaded.is_some());
        let mut tries = 0;
        let s = Settings::from_read(
            &path,
            read_waiting(&path, &[Duration::ZERO; 3], |p| {
                tries += 1;
                if tries == 3 {
                    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o600)).unwrap();
                }
                std::fs::read(p)
            }),
        );
        assert_eq!((s.not_loaded, s.language.as_str(), tries), (None, "de", 3));
    }

    /// Edits deferred at the last exit are merged only into a file startup could read: while it
    /// can't, they stay beside it (the session's save at exit would otherwise discard them).
    #[cfg(unix)]
    #[test]
    fn deferred_edits_wait_for_a_config_startup_can_read() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        Settings { language: "de".into(), first_run_done: true, ..Settings::default() }.save_to(&path).unwrap();
        Settings { language: "fr".into(), first_run_done: true, ..Settings::default() }.defer_save_to(&path).unwrap();
        let pending = path.with_extension("pending.toml");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read(&path).is_ok() {
            return; // Run as root: nothing is unreadable.
        }
        let s = Settings::load_waiting(&path, &[Duration::ZERO; 2], &mut |p| std::fs::read(p));
        assert!(s.not_loaded.is_some() && s.save_to(&path).is_err());
        assert!(pending.exists(), "kept for the next start");
        // Readable on the second try: the edits are merged, not left for an exit save to discard.
        let mut tries = 0;
        let s = Settings::load_waiting(&path, &[Duration::ZERO; 2], &mut |p| {
            tries += 1;
            if tries == 2 {
                std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o600)).unwrap();
            }
            std::fs::read(p)
        });
        assert_eq!((s.not_loaded, s.language.as_str(), pending.exists()), (None, "fr", false));
    }

    /// A file that can't be used and can't be set aside (here: every backup name is taken) stays
    /// where it is, and the defaults used instead are never saved over it.
    #[test]
    fn a_config_that_cant_be_set_aside_is_never_saved_over() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let kept = |n: u32| path.with_extension(if n == 0 { "toml.broken".to_string() } else { format!("toml.broken.{n}") });
        for n in 0..BROKEN_KEPT {
            std::fs::write(kept(n), format!("earlier {n}")).unwrap();
        }
        let garbled = "mode = [[[";
        std::fs::write(&path, garbled).unwrap();
        let s = Settings::load_from(&path);
        assert!(s.not_loaded.as_deref().is_some_and(|why| why.contains("couldn't be set aside")), "{:?}", s.not_loaded);
        assert_eq!(s.save_to(&path).unwrap_err().code, ErrorCode::BadSettings);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), garbled);
        for n in 0..BROKEN_KEPT {
            assert_eq!(std::fs::read_to_string(kept(n)).unwrap(), format!("earlier {n}"), "no earlier copy is replaced");
        }
        // With a name free again it is set aside there, and settings can be saved.
        std::fs::remove_file(kept(7)).unwrap();
        let s = Settings::load_from(&path);
        assert_eq!(s, Settings::default());
        assert_eq!(std::fs::read_to_string(kept(7)).unwrap(), garbled);
        s.save_to(&path).unwrap();
    }

    /// Deferred saves cannot replace damaged/newer data, and failed recovery keeps both originals.
    #[test]
    fn deferred_settings_keep_ai_and_refuse_unsupported_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let pending_path = path.with_extension("pending.toml");
        let mut pending = Settings { language: "de".into(), ..Settings::default() };
        pending.ai.insert("model".into(), "stale".into());
        pending.defer_save_to(&path).unwrap();
        let pending_text = std::fs::read_to_string(&pending_path).unwrap();
        assert!(read_settings(&pending_text).unwrap().ai.is_empty());
        assert!(!path.exists(), "deferring never writes the shared config");
        for invalid in ["mode = [[[", "version = 999\n", "version = 999\nmode = []"] {
            std::fs::write(&path, invalid).unwrap();
            assert!(Settings::recover_pending(&path).is_err());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), invalid);
            assert_eq!(std::fs::read_to_string(&pending_path).unwrap(), pending_text);
        }
        let mut current = Settings::default();
        current.ai.insert("model".into(), "latest".into());
        current.save_to(&path).unwrap();
        let original = std::fs::read_to_string(&path).unwrap();
        for invalid in ["mode = [[[", "version = 999\n"] {
            std::fs::write(&pending_path, invalid).unwrap();
            assert!(Settings::recover_pending(&path).is_err());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
            assert_eq!(std::fs::read_to_string(&pending_path).unwrap(), invalid);
        }
        std::fs::write(&pending_path, &pending_text).unwrap();
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(Settings::recover_pending(&path).is_err(), "I/O failure must not consume pending edits");
        assert_eq!(std::fs::read_to_string(&pending_path).unwrap(), pending_text);
        std::fs::remove_dir(&path).unwrap();
        std::fs::write(&path, original).unwrap();
        // An old sidecar migrates through the existing settings schema before recovery.
        std::fs::write(&pending_path, "language = \"de\"\n[ai]\nmodel = \"stale\"\n").unwrap();
        Settings::recover_pending(&path).unwrap();
        let recovered = Settings::load_from(&path);
        assert_eq!(recovered.version, SETTINGS_VERSION);
        assert_eq!(recovered.language, "de");
        assert_eq!(recovered.ai, current.ai);
        assert!(!pending_path.exists());
    }

    #[test]
    fn the_asset_budget_is_a_setting_and_old_configs_load() {
        let old: Settings = toml::from_str("mode = \"experienced\"\nauto_mode = false\n").unwrap();
        assert_eq!(old.assets.budget(), 5.0, "a config without [assets] gets the built-in budget");
        assert_eq!(old.assets.image_model, None);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut s = Settings::default();
        s.assets.budget_usd = 12.5;
        s.assets.image_model = Some("flux-schnell".into());
        s.save_to(&path).unwrap();
        assert_eq!(Settings::load_from(&path), s);
        let odd: Settings = toml::from_str("[assets]\nbudget_usd = -3.0\n").unwrap();
        assert_eq!(odd.assets.budget(), 5.0, "a negative budget isn't used");
    }

    /// #399: new projects' build spending limit is on unless the person turned it off, and "no
    /// limit" survives a save, though TOML has no null.
    #[test]
    fn the_build_spending_limit_is_on_by_default_and_no_limit_is_kept() {
        let old: Settings = toml::from_str("mode = \"experienced\"\n").unwrap();
        assert!(old.build.spending_limit().is_some(), "a config from before the setting gets a limit");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let off = crate::tools::setup_tools::with_setting(&Settings::default(), "build.spending_limit_usd", serde_json::Value::Null).unwrap();
        off.save_to(&path).unwrap();
        assert_eq!(Settings::load_from(&path).build.spending_limit(), None, "no limit is kept");
        let raised = crate::tools::setup_tools::with_setting(&off, "build.spending_limit_usd", serde_json::json!(25)).unwrap();
        raised.save_to(&path).unwrap();
        assert_eq!(Settings::load_from(&path).build.spending_limit(), Some(25.0));
        let odd: Settings = toml::from_str("[build]\nspending_limit_usd = -3.0\n").unwrap();
        assert!(odd.build.spending_limit().is_some_and(|l| l >= 0.0), "a damaged amount is never no limit");
        // Changing any setting goes through JSON, which has no NaN: a damaged amount stays a limit.
        let nan: Settings = toml::from_str("[build]\nspending_limit_usd = nan\n").unwrap();
        let changed = crate::tools::setup_tools::with_setting(&nan, "auto_mode", serde_json::json!(false)).unwrap();
        assert!(changed.build.spending_limit().is_some_and(|l| l >= 0.0), "{:?}", changed.build.spending_limit_usd);
    }

    #[test]
    fn projects_are_listed_from_more_folders_and_a_picked_one_is_remembered() {
        let mut s = Settings { projects_dir: Some(PathBuf::from("/p/.")), ..Settings::default() };
        assert_eq!(s.project_locations(), [PathBuf::from("/p/.")]);
        assert!(!s.remember_project(Path::new("/p/notes")), "already listed: it's in the projects folder");
        assert!(s.remember_project(Path::new("/work/mine")));
        assert!(!s.remember_project(Path::new("/work/mine")), "once");
        assert!(!s.remember_project(Path::new("/work/./mine/")), "normalized duplicate is not added again");
        assert!(s.lists_project(Path::new("/p/notes")));
        assert!(s.lists_project(Path::new("/work/mine")));
        assert!(s.lists_project(Path::new("/work/./mine/")));
        assert!(!s.lists_project(Path::new("/other/app")));
        s.project_folders.push(PathBuf::from("/extra/./folder/"));
        assert!(s.lists_project(Path::new("/extra/folder/demo")), "normalized stored project_folder matches child");
        s.project_folders.pop();
        s.project_folders.push(PathBuf::from("/p/."));
        assert_eq!(s.project_locations(), [PathBuf::from("/p/."), PathBuf::from("/work/mine")], "each place once");
        // Saved and read back, with the answer about a picked folder's files.
        s.existing_files = Some(crate::workspace::ExistingFiles::StartFrom);
        let back = read_settings(&toml::to_string(&s).unwrap()).unwrap();
        assert_eq!(back.project_folders, s.project_folders);
        assert_eq!(back.existing_files, s.existing_files);
        // A version 2 config has neither, and asks.
        let v2 = read_settings("version = 2\ndeep_mode = true\n").unwrap();
        assert_eq!(v2.version, SETTINGS_VERSION);
        assert!(v2.project_folders.is_empty() && v2.existing_files.is_none() && v2.deep_mode);
    }

    /// A config.toml that is a link to a file that isn't there answers "not found" like a missing
    /// file. Only a path with nothing at it is one: the decision, from what the system says.
    #[test]
    fn a_link_without_its_target_isnt_a_missing_file() {
        use std::io::{Error, ErrorKind};
        let path = Path::new("cfg").join("config.toml");
        // Nothing there, or a file another program has saved since the read: plain defaults.
        assert_eq!(link_without_target_from(&path, Err(Error::from(ErrorKind::NotFound)), None), None);
        assert_eq!(link_without_target_from(&path, Ok(false), None), None);
        // A link is named, with where it points when that could be read.
        let why = link_without_target_from(&path, Ok(true), Some(Path::new("elsewhere").join("config.toml"))).unwrap();
        assert!(why.contains("config.toml is a link to elsewhere") && why.ends_with("which isn't there"), "{why}");
        let why = link_without_target_from(&path, Ok(true), None).unwrap();
        assert!(why.ends_with("config.toml is a link to a file that isn't there"), "{why}");
        // Not knowing what is there isn't knowing that nothing is.
        let why = link_without_target_from(&path, Err(Error::from(ErrorKind::PermissionDenied)), None).unwrap();
        assert!(why.contains("couldn't be looked at"), "{why}");
        // On disk: no file and an ordinary file are both nothing left behind.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        assert_eq!(link_without_target(&path), None);
        assert_eq!(Settings::load_from(&path), Settings::default());
        std::fs::write(&path, "language = \"de\"\n").unwrap();
        assert_eq!(link_without_target(&path), None);
    }

    /// The same through a real link: it used to load as plain defaults, and the next save, or a
    /// deferred one recovered at the start, put a file where the link was.
    #[test]
    fn a_config_link_without_its_target_is_never_saved_over() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let target = dir.path().join("away").join("config.toml");
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(&target, &path);
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_file(&target, &path);
        // Only Windows may refuse: creating a link there needs Developer Mode or an admin. Anywhere
        // else a link that can't be made fails the test rather than passing it unexamined.
        #[cfg(windows)]
        if made.is_err() {
            eprintln!("skipped: this Windows account can't create symbolic links");
            return;
        }
        made.unwrap();
        let s = Settings::load_from(&path);
        assert!(s.not_loaded.as_deref().is_some_and(|why| why.contains("is a link to") && why.ends_with("which isn't there")), "{:?}", s.not_loaded);
        assert_eq!(Settings { not_loaded: None, ..s.clone() }, Settings::default());
        assert_eq!(s.save_to(&path).unwrap_err().code, ErrorCode::BadSettings);
        assert_eq!(std::fs::read_link(&path).unwrap(), target, "the link is still there");
        // Edits kept by a busy exit aren't recovered over it either, and they stay kept.
        Settings { language: "de".into(), ..Settings::default() }.defer_save_to(&path).unwrap();
        assert_eq!(Settings::recover_pending(&path).unwrap_err().code, ErrorCode::BadSettings);
        assert!(path.with_extension("pending.toml").exists());
        assert_eq!(std::fs::read_link(&path).unwrap(), target);
        // With its target back, the link is read through as any config.toml is.
        std::fs::create_dir(dir.path().join("away")).unwrap();
        std::fs::write(&target, "language = \"fr\"\n").unwrap();
        let s = Settings::load_from(&path);
        assert_eq!((s.language.as_str(), s.not_loaded), ("fr", None));
    }

    /// An untouched `budget_usd = nan` must not be recorded as a pending edit when another field
    /// changes, so an external finite budget written on disk survives the merge.
    #[test]
    fn pending_ui_edits_treats_nan_budget_as_unchanged() {
        let base = read_settings("[assets]\nbudget_usd = nan\n").unwrap();
        assert!(base.assets.budget_usd.is_nan());
        let mut edited = base.clone();
        edited.language = "fr".into();

        let mut pending = PendingUiEdits::default();
        pending.record_diff(&base, &edited).unwrap();
        assert!(!pending.is_empty());

        let mut disk = Settings::default();
        disk.assets.budget_usd = 25.0;
        let merged = pending.apply_to(&disk).unwrap();
        assert_eq!(merged.language, "fr");
        assert_eq!(merged.assets.budget_usd, 25.0, "untouched NaN budget must not overwrite external finite budget");

        // Explicitly replacing NaN with a finite budget IS recorded and applied.
        let mut finite_edit = base.clone();
        finite_edit.assets.budget_usd = 12.5;
        let mut pending_finite = PendingUiEdits::default();
        pending_finite.record_diff(&base, &finite_edit).unwrap();
        let merged_finite = pending_finite.apply_to(&disk).unwrap();
        assert_eq!(merged_finite.assets.budget_usd, 12.5);
    }

    /// Toggling a plugin's `enabled` flag merges by plugin ID so an external `plugins_add` of
    /// plugin B survives disabling plugin A, and a plugin another writer removed is not restored.
    #[test]
    fn pending_ui_edits_merges_plugin_toggles_by_id() {
        let plugin = |id: &str, enabled: bool| crate::plugins::McpPlugin {
            id: id.into(),
            name: None,
            command: format!("{id}-mcp"),
            args: Vec::new(),
            env: Default::default(),
            cwd: None,
            url: None,
            headers: Default::default(),
            enabled,
            consent: true,
        };
        let mut base = Settings::default();
        base.plugins.mcp.push(plugin("alpha", true));
        let mut edited = base.clone();
        edited.plugins.mcp[0].enabled = false;

        let mut pending = PendingUiEdits::default();
        pending.record_diff(&base, &edited).unwrap();
        assert!(!pending.is_empty());

        // Case 1: external writer added plugin B while UI disabled plugin A -> both survive.
        let mut disk_with_b = Settings::default();
        disk_with_b.plugins.mcp.push(plugin("alpha", true));
        disk_with_b.plugins.mcp.push(plugin("beta", true));
        let merged = pending.apply_to(&disk_with_b).unwrap();
        assert_eq!(merged.plugins.mcp.len(), 2);
        assert_eq!(merged.plugins.mcp[0].id, "alpha");
        assert!(!merged.plugins.mcp[0].enabled, "disabled plugin A stays disabled");
        assert_eq!(merged.plugins.mcp[1].id, "beta");
        assert!(merged.plugins.mcp[1].enabled, "externally added plugin B survives");

        // Case 2: external writer removed plugin A and added plugin B -> A is not restored.
        let mut disk_removed_a = Settings::default();
        disk_removed_a.plugins.mcp.push(plugin("beta", true));
        let merged = pending.apply_to(&disk_removed_a).unwrap();
        assert_eq!(merged.plugins.mcp.len(), 1);
        assert_eq!(merged.plugins.mcp[0].id, "beta");
        assert!(merged.plugins.mcp[0].enabled);

        // Same per-ID merge for WASM plugin toggles.
        let wasm_plugin = |id: &str, enabled: bool| crate::wasm_plugins::WasmPluginConfig {
            id: id.into(),
            name: None,
            path: PathBuf::from(format!("/plugins/{id}.wasm")),
            enabled,
        };
        let mut wasm_base = Settings::default();
        wasm_base.plugins.wasm.push(wasm_plugin("wa", true));
        let mut wasm_edited = wasm_base.clone();
        wasm_edited.plugins.wasm[0].enabled = false;
        let mut wasm_pending = PendingUiEdits::default();
        wasm_pending.record_diff(&wasm_base, &wasm_edited).unwrap();
        let mut wasm_disk = Settings::default();
        wasm_disk.plugins.wasm.push(wasm_plugin("wa", true));
        wasm_disk.plugins.wasm.push(wasm_plugin("wb", true));
        let merged_wasm = wasm_pending.apply_to(&wasm_disk).unwrap();
        assert_eq!(merged_wasm.plugins.wasm.len(), 2);
        assert!(!merged_wasm.plugins.wasm[0].enabled);
        assert!(merged_wasm.plugins.wasm[1].enabled);
    }

    /// `read_for_merge_save` falls back to `fallback` only when the file is still absent; if a
    /// regular file appeared after `NotFound`, it retries the strict read once and applies the
    /// normal parse and version checks.
    #[test]
    fn read_for_merge_save_retries_when_regular_file_appears_after_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let fallback = Settings { language: "en".into(), ..Settings::default() };

        // First-start: genuinely absent path uses fallback and saves cleanly.
        let first = read_for_merge_save(&path, &fallback).unwrap();
        assert_eq!(first, fallback);
        first.save_to(&path).unwrap();
        assert!(path.exists());

        // Simulated race: first read returns NotFound, then a regular file is present.
        let race_path = dir.path().join("raced.toml");
        let run_race = |appeared: &'static [u8]| {
            let mut reads = 0usize;
            read_for_merge_save_with(
                &race_path,
                &fallback,
                &mut |_| {
                    reads += 1;
                    if reads == 1 { Err(std::io::Error::from(std::io::ErrorKind::NotFound)) } else { Ok(appeared.to_vec()) }
                },
                &mut |_| Ok(false),
                &mut |_| None,
            )
            .map(|s| (s, reads))
        };

        // Valid regular file appeared -> retried once and read strictly.
        let (loaded, reads) = run_race(b"version = 3\ntheme = \"studio\"\n").unwrap();
        assert_eq!(reads, 2);
        assert_eq!(loaded.theme, "studio");

        // Malformed regular file appeared -> retried once and refused with BadSettings.
        let err = run_race(b"mode = [[[").unwrap_err();
        assert_eq!(err.code, ErrorCode::BadSettings);

        // Newer-version regular file appeared -> retried once and refused with BadSettings.
        let err = run_race(b"version = 99\nlanguage = \"ja\"\n").unwrap_err();
        assert_eq!(err.code, ErrorCode::BadSettings);
    }

    /// Deferring a `PendingUiEdits` patch preserves unrelated external edits (including non-AI
    /// fields) on startup recovery, round-trips cleared optional fields and plugin toggles,
    /// refuses unsupported/forbidden sidecars, and is rejected by older builds' `read_settings`.
    #[test]
    fn deferred_pending_ui_edits_patch_preserves_external_fields_on_recovery() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let pending_path = path.with_extension("pending.toml");
        let plugin = |id: &str, enabled: bool| crate::plugins::McpPlugin {
            id: id.into(),
            name: None,
            command: format!("{id}-mcp"),
            args: Vec::new(),
            env: Default::default(),
            cwd: None,
            url: None,
            headers: Default::default(),
            enabled,
            consent: true,
        };

        let mut base = Settings { language: "en".into(), theme: "system".into(), ui_scale: Some(1.5), ..Settings::default() };
        base.plugins.mcp.push(plugin("alpha", true));
        let mut edited = base.clone();
        edited.language = "fr".into();
        edited.ui_scale = None;
        edited.plugins.mcp[0].enabled = false;

        let mut pending = PendingUiEdits::default();
        pending.record_diff(&base, &edited).unwrap();
        pending.defer_save_to(&path, &edited).unwrap();
        let sidecar_text = std::fs::read_to_string(&pending_path).unwrap();

        // Older builds calling `read_settings` refuse the non-integer marker instead of applying defaults.
        assert!(read_settings(&sidecar_text).is_err(), "older builds must refuse pending-edits sidecars");

        // External writer updates theme, AI table, and adds plugin B on disk before recovery.
        let mut external = base.clone();
        external.theme = "studio".into();
        external.ai.insert("default".into(), toml::Value::String("Latest".into()));
        external.plugins.mcp.push(plugin("beta", true));
        external.save_to(&path).unwrap();

        // Newer-version config.toml is never overwritten by a pending-edits sidecar.
        let newer = "version = 99\ntheme = \"studio\"\n";
        std::fs::write(&path, newer).unwrap();
        assert_eq!(Settings::recover_pending(&path).unwrap_err().code, ErrorCode::BadSettings);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), newer);
        assert!(pending_path.exists());

        // Restore valid external config and verify recovery merges only the deferred edits.
        external.save_to(&path).unwrap();
        Settings::recover_pending(&path).unwrap();
        let recovered = Settings::load_from(&path);
        assert_eq!(recovered.language, "fr");
        assert_eq!(recovered.ui_scale, None);
        assert_eq!(recovered.theme, "studio", "external non-AI edit survives deferred patch recovery");
        assert_eq!(recovered.ai, external.ai);
        assert_eq!(recovered.plugins.mcp.len(), 2);
        assert!(!recovered.plugins.mcp[0].enabled);
        assert!(recovered.plugins.mcp[1].enabled);
        assert!(!pending_path.exists());

        // Newer-version or forbidden-path pending-edits sidecars are refused cleanly.
        let original = std::fs::read_to_string(&path).unwrap();
        for bad in [
            "version = \"pending-edits\"\nsettings_version = 999\n",
            "version = \"pending-edits\"\nsettings_version = 3\n[[set]]\npath = [\"ai\", \"default\"]\nvalue = \"x\"\n",
        ] {
            std::fs::write(&pending_path, bad).unwrap();
            assert_eq!(Settings::recover_pending(&path).unwrap_err().code, ErrorCode::BadSettings);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
            assert_eq!(std::fs::read_to_string(&pending_path).unwrap(), bad);
        }
    }
}
