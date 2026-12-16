//! A workspace is one thing the person is making: a folder under their projects directory that
//! holds what we learned about the target and what we built from it.
//!
//! ```text
//! <projects>/<slug>/
//!   craft.json           the manifest (request, target, status, history)
//!   investigation.cany/  evidence, memory and journal (a regular project)
//!   capture/             what we recorded from the target (screenshots, blueprint)
//!   reference/           pictures of the original the person added (the look to match)
//!   app/                 the generated project (its own git repository)
//!   checks/              comparisons of the build against the target, one folder per round
//!   inbox/               the save lock, questions and approvals waiting for the person
//!   build-activity.log   what the runs did, line by line (with .old.log, the one before it)
//! ```
//!
//! A project can also start in a folder the person picks ([`Workspace::create_at`]). When it
//! already has their files, they're either the app itself (`app_in_root`: the builder edits them in
//! place and the folders above sit beside them) or material to start from, with the app in app/.

use crate::inbox::{next_counter, now_ms};
use crate::project::write_atomic;
use crate::versioned::{self, upgrade};
use craft_anything_evidence::{ErrorCode, ToolError};
use craft_anything_platform::fs::{open_regular_file, read_file_capped};
use craft_anything_platform::sync::Mutex;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::PoisonError;

pub mod lifecycle;
pub mod progress;
pub use lifecycle::{ProjectGuard, ProjectIdentity};

pub const MANIFEST: &str = "craft.json";

/// The lock every writer of [`MANIFEST`] holds from its read to its write, so a save from another
/// process can't land between them and be lost. It lives inside the project's reserved inbox, not
/// at the root, so a file the person already has named `craft.lock` is never opened or changed.
pub const MANIFEST_LOCK: &str = "inbox/craft.lock";
/// What requests of builds under way have reserved against the project's spending limit (R5.3,
/// `ai::rebuild::ledger`), and the lock every change to it holds.
pub const SPENDING_HOLDS: &str = "inbox/spending-holds.json";
pub const SPENDING_LOCK: &str = "inbox/spending.lock";
/// How long a save waits for [`MANIFEST_LOCK`] before saying the project is busy.
const MANIFEST_LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(2);
/// How often a waiting save asks for [`MANIFEST_LOCK`] again.
const MANIFEST_LOCK_POLL: std::time::Duration = std::time::Duration::from_millis(5);

/// Folders a copy of a project leaves out: what a build makes again, which can be gigabytes.
const REBUILT: &[&str] = &["node_modules", "target", ".godot", "Library", "Temp", ".venv", "__pycache__", ".next", ".turbo"];
/// An `obj` directory is ambiguous: these neighbouring project files identify managed build output.
const MANAGED_PROJECTS: &[&str] = &["csproj", "fsproj", "vbproj"];
/// How deep a copy of a project's folders goes.
const COPY_DEPTH: usize = 64;

pub(crate) fn rebuilt(p: &Path) -> bool {
    let Some(name) = p.file_name().and_then(|n| n.to_str()) else { return false };
    if name != "obj" {
        return REBUILT.contains(&name) && p.is_dir();
    }
    if !p.is_dir() {
        return false;
    }
    // Runtime models commonly live in assets/obj. Without evidence that a folder is compiler
    // output, keep it; an unreadable or unusually large parent must not cause data to be omitted.
    p.parent().and_then(|parent| std::fs::read_dir(parent).ok()).is_some_and(|entries| {
        entries.take(4096).flatten().any(|entry| {
            entry.path().extension().and_then(|e| e.to_str()).is_some_and(|ext| MANAGED_PROJECTS.iter().any(|project| ext.eq_ignore_ascii_case(project)))
                && entry.file_type().is_ok_and(|kind| kind.is_file())
        })
    })
}

/// Copy a folder's files and folders (links are skipped), leaving out what `skip` says.
fn copy_tree(from: &Path, to: &Path, skip: &dyn Fn(&Path) -> bool, depth: usize) -> Result<(), ToolError> {
    if depth > COPY_DEPTH {
        return Err(ToolError::new(ErrorCode::OverLimit, format!("{} is nested more than {COPY_DEPTH} folders deep.", from.display())));
    }
    std::fs::create_dir_all(to).map_err(|e| ToolError::io(to.display(), e))?;
    for entry in std::fs::read_dir(from).map_err(|e| ToolError::io(from.display(), e))? {
        let entry = entry.map_err(|e| ToolError::io(from.display(), e))?;
        let (path, kind) = (entry.path(), entry.file_type().map_err(|e| ToolError::io(entry.path().display(), e))?);
        if skip(&path) || kind.is_symlink() {
            continue;
        }
        let dest = to.join(entry.file_name());
        if kind.is_dir() {
            copy_tree(&path, &dest, skip, depth + 1)?;
        } else if kind.is_file() {
            std::fs::copy(&path, &dest).map_err(|e| ToolError::io(path.display(), e))?;
        }
    }
    Ok(())
}

/// Ghidra was stopped for this project's builds (`tools::deep::STOPPED`), and its lock file.
pub const GHIDRA_STOPPED: &str = "ghidra-stopped";
pub const GHIDRA_STOP_LOCK: &str = "ghidra-stop.lock";

/// The current `craft.json` format version. Bumping it means appending a step to [`MANIFEST_STEPS`].
pub const MANIFEST_VERSION: u32 = 11;

/// The steps that bring an older `craft.json` forward; step `i` goes from version `i` to `i + 1`.
const MANIFEST_STEPS: &[versioned::Step<Value>] = &[
    manifest_v0_to_v1,
    manifest_v1_to_v2,
    manifest_v2_to_v3,
    manifest_v3_to_v4,
    manifest_v4_to_v5,
    manifest_v5_to_v6,
    manifest_v6_to_v7,
    manifest_v7_to_v8,
    manifest_v8_to_v9,
    manifest_v9_to_v10,
    manifest_v10_to_v11,
];
const _: () = assert!(MANIFEST_STEPS.len() == MANIFEST_VERSION as usize, "one step per craft.json version");

/// Version 0 (no `version` field) has the same shape as version 1; only the number is new.
fn manifest_v0_to_v1(doc: &mut Value) -> Result<(), String> {
    if doc.is_object() { Ok(()) } else { Err("the manifest isn't a JSON object".into()) }
}

/// Version 2 adds where the app is (`app_in_root`) and the files a picked folder started with;
/// both default to a project made the usual way. The number is new so an older build, which would
/// look for the app in app/, opens such a project read-only instead of saving over it.
fn manifest_v1_to_v2(doc: &mut Value) -> Result<(), String> {
    if doc.is_object() { Ok(()) } else { Err("the manifest isn't a JSON object".into()) }
}

/// Version 3 adds the person's approval choices (`approvals`), none by default. The number is new
/// so an older build, which would drop them when it saves (a refused kind would then follow Auto
/// mode again), opens such a project read-only instead.
fn manifest_v2_to_v3(doc: &mut Value) -> Result<(), String> {
    if doc.is_object() { Ok(()) } else { Err("the manifest isn't a JSON object".into()) }
}

/// Version 4 adds the mode a saved builder session ran in (`agent_session_deep`). A version-3
/// manifest predates the field; a session it saved is the legacy case this build treats as Deep,
/// so the step fills `true` for it. A mode an early build of this change already wrote is kept.
fn manifest_v3_to_v4(doc: &mut Value) -> Result<(), String> {
    let obj = doc.as_object_mut().ok_or("the manifest isn't a JSON object")?;
    let has_session = obj.get("agent_session").and_then(Value::as_str).is_some_and(|s| !s.is_empty());
    if has_session && !obj.contains_key("agent_session_deep") {
        obj.insert("agent_session_deep".into(), Value::Bool(true));
    }
    Ok(())
}

/// Version 5 adds the mode the current `capture/` was studied in (`capture_deep`). A version-4
/// manifest predates the field; a capture it left is the legacy case this build treats as Deep,
/// so the step fills `true` for it. A mode an early build of this change already wrote is kept.
fn manifest_v4_to_v5(doc: &mut Value) -> Result<(), String> {
    let obj = doc.as_object_mut().ok_or("the manifest isn't a JSON object")?;
    if !obj.contains_key("capture_deep") {
        obj.insert("capture_deep".into(), Value::Bool(true));
    }
    Ok(())
}

/// Version 6 adds the toolchain a move to another language was confirmed with (`toolchain`), none
/// by default. The number is new so an older build, which would drop it when it saves (and a
/// Java port's checks could go back to Maven), opens such a project read-only instead.
fn manifest_v5_to_v6(doc: &mut Value) -> Result<(), String> {
    if doc.is_object() { Ok(()) } else { Err("the manifest isn't a JSON object".into()) }
}

/// Version 7 keeps the person's latest website-language choice. Earlier preview builds also
/// wrote the optional field at version 6; migration keeps those values unchanged.
fn manifest_v6_to_v7(doc: &mut Value) -> Result<(), String> {
    if doc.is_object() { Ok(()) } else { Err("the manifest isn't a JSON object".into()) }
}

/// Version 8 adds the spending limit on builds billed to an API key (`build_budget_usd`). A
/// project from before it has none, as it had none then: nobody's limit changes unseen. The number
/// is new so an older build, which would drop a limit when it saves, opens such a project
/// read-only instead.
fn manifest_v7_to_v8(doc: &mut Value) -> Result<(), String> {
    if doc.is_object() { Ok(()) } else { Err("the manifest isn't a JSON object".into()) }
}

/// Version 9 adds the project's own ceiling for the builder's shell commands
/// (`command_limit_minutes`). A project from before it has none and goes on using the one in
/// Settings. The number is new so an older build, which would drop it when it saves, opens such a
/// project read-only instead.
fn manifest_v8_to_v9(doc: &mut Value) -> Result<(), String> {
    if doc.is_object() { Ok(()) } else { Err("the manifest isn't a JSON object".into()) }
}

/// Version 10 adds what a project still has to be told about its build limits before its next
/// build (`limits_to_tell`). A project from before it was made before the limits' defaults
/// changed, so the step marks it `changed`: its next build first says so, once. A value an early
/// build of this change already wrote is kept.
fn manifest_v9_to_v10(doc: &mut Value) -> Result<(), String> {
    let obj = doc.as_object_mut().ok_or("the manifest isn't a JSON object")?;
    if !obj.contains_key("limits_to_tell") {
        obj.insert("limits_to_tell".into(), Value::from("changed"));
    }
    Ok(())
}

/// Version 11 binds new projects to an incarnation independent of their path and clock.
/// Legacy projects keep None; an already-open legacy writer never adopts a later project's id.
fn manifest_v10_to_v11(doc: &mut Value) -> Result<(), String> {
    if doc.is_object() { Ok(()) } else { Err("the manifest isn't a JSON object".into()) }
}

/// Read a `craft.json` document of any version this build understands. A newer manifest is read
/// as far as its fields are known and keeps its version, so [`Workspace::save`] refuses to write it.
pub fn read_manifest(bytes: &[u8]) -> Result<Manifest, ToolError> {
    let mut doc: Value = serde_json::from_slice(bytes).map_err(|e| ToolError::invalid(format!("it isn't valid JSON: {e}")))?;
    let found = match doc.get("version") {
        None | Some(Value::Null) => 0,
        Some(v) => v.as_u64().and_then(|n| u32::try_from(n).ok()).ok_or_else(|| ToolError::invalid(format!("its version ({v}) isn't a whole number")))?,
    };
    if found > MANIFEST_VERSION {
        let read: Result<Manifest, _> = serde_json::from_value(doc);
        return read
            .map(|mut m| {
                m.number_checks();
                m
            })
            .map_err(|e| {
                ToolError::unsupported(format!(
                "This project was made by a newer Craft Anything (craft.json version {found}; this one reads up to {MANIFEST_VERSION}) and can't be read: {e}"
            ))
            .with_remediation("Update Craft Anything to open it.")
            });
    }
    let reached = upgrade(&mut doc, found, 0, MANIFEST_STEPS).map_err(|e| ToolError::invalid(format!("it couldn't be brought up to date: {e}")))?;
    if let Some(obj) = doc.as_object_mut() {
        obj.insert("version".into(), Value::from(reached));
    }
    let mut manifest: Manifest = serde_json::from_value(doc).map_err(|e| ToolError::invalid(e.to_string()))?;
    manifest.number_checks();
    Ok(manifest)
}

/// The JSON Schema of `craft.json` as published in `docs/schemas/craft.schema.json`.
pub fn manifest_schema() -> String {
    let schema = schemars::generate::SchemaSettings::draft2020_12().into_generator().into_root_schema_for::<Manifest>();
    serde_json::to_string_pretty(&schema).map(|s| s + "\n").unwrap_or_default()
}

/// What is being rebuilt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TargetRef {
    Website {
        url: String,
    },
    /// An app, game, executable, archive or folder on this computer.
    Local {
        path: PathBuf,
    },
    /// Only a description.
    None,
}

impl TargetRef {
    /// A URL becomes a website; an existing path a local target; anything else nothing.
    pub fn parse(s: &str) -> TargetRef {
        let t = s.trim().trim_matches('"');
        if t.starts_with("http://") || t.starts_with("https://") {
            return TargetRef::Website { url: t.to_string() };
        }
        let p = PathBuf::from(t);
        if !t.is_empty() && p.is_absolute() && p.exists() { TargetRef::Local { path: p } } else { TargetRef::None }
    }

    pub fn label(&self) -> String {
        match self {
            TargetRef::Website { url } => url.clone(),
            TargetRef::Local { path } => path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string()),
            TargetRef::None => String::new(),
        }
    }
}

/// What a project still has to be told about its build limits before its next build (R5.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LimitsToTell {
    /// A new project: the limits it will use, before its first build.
    New,
    /// A project from before the limits' defaults changed: the command time limit's new ceiling,
    /// and a spending limit offered when it has none.
    Changed,
}

/// Where a workspace is in its life.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    #[default]
    New,
    Inspecting,
    Building,
    Checking,
    /// Waiting for the person (a question, an approval, or after an error).
    NeedsYou,
    Ready,
    Stopped,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Status::New => "New",
            Status::Inspecting => "Studying",
            Status::Building => "Building",
            Status::Checking => "Checking",
            Status::NeedsYou => "Needs you",
            Status::Ready => "Ready",
            Status::Stopped => "Paused",
        }
    }
}

/// The four stages the person sees.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    Study,
    Build,
    Check,
    Done,
}

impl Step {
    pub const ALL: [Step; 4] = [Step::Study, Step::Build, Step::Check, Step::Done];

    pub fn label(self) -> &'static str {
        match self {
            Step::Study => "Study",
            Step::Build => "Build",
            Step::Check => "Check",
            Step::Done => "Ready",
        }
    }
}

/// One check of the build: whether it works and, when it could be compared with the original,
/// how alike it is. Decisions read `passed` and `similarity`, never `note` (which is for people).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(from = "CheckRecord")]
pub struct CheckResult {
    /// The round of checks it ran in (its screenshots are in `checks/round-N/`). A round runs
    /// several checks, so this alone doesn't tell one result from another.
    pub round: u32,
    /// Its place among all of the build's checks, from 1: its position in [`Manifest::checks`],
    /// which only grows, so the numbers carry on across runs. The feed titles each card by it.
    /// 0 until it is recorded there (see [`Manifest::number_checks`]).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub number: u32,
    /// Which check ran: [`CheckResult::BUILD`], [`CheckResult::WEB_VISUAL`], or another check's id.
    pub check: String,
    /// The build works: it built, or it was served and compared.
    pub passed: bool,
    /// An optional check did not run. Readiness is still determined by `good`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub skipped: bool,
    /// 0..=100, higher is closer. `None` when the build wasn't compared.
    pub similarity: Option<f64>,
    pub note: String,
    /// Files the check made, relative to the project folder (screenshots…).
    pub artifacts: Vec<PathBuf>,
    pub at_ms: u64,
    /// This check's own bar for `similarity` (e.g. likeness to the person's pictures), instead of
    /// the run's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub good_enough: Option<f64>,
    /// Each page compared, for a website with several (`similarity` is their mean).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pages: Vec<PageLikeness>,
    /// What the check meant to compare but couldn't ("/about at 768 px couldn't be pictured").
    /// Missing evidence never counts as alike, so a check with any isn't good enough.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unknowns: Vec<String>,
    /// The things the build must do, each judged on its own; one that fails keeps the check from
    /// being good enough, however alike the rest looks.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub claims: Vec<Claim>,
}

/// One thing a build must do, checked on its own ("The start page doesn't scroll sideways at
/// 390 px").
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Claim {
    pub title: String,
    pub passed: bool,
    /// Why it failed, in plain words (empty when it passed).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

impl Claim {
    pub fn new(title: impl Into<String>, passed: bool, detail: impl Into<String>) -> Claim {
        Claim { title: title.into(), passed, detail: if passed { String::new() } else { detail.into() } }
    }
}

/// How alike one page of a website and its rebuild are.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PageLikeness {
    /// What people see: "start page" or the page's path ("/about").
    pub name: String,
    /// Its screenshots' folder inside `capture/` and `checks/round-N/`: "" for the start page,
    /// `routes/<slug>` for another.
    pub dir: String,
    /// 0..=100, as [`CheckResult::similarity`].
    pub similarity: f64,
}

impl CheckResult {
    /// The project's own build ran (cargo, npm, or the game engine's).
    pub const BUILD: &'static str = "build";
    /// The built site was served and its screenshots compared with the original's.
    pub const WEB_VISUAL: &'static str = "web-visual";

    pub fn new(check: &str, round: u32, passed: bool, note: impl Into<String>) -> CheckResult {
        CheckResult {
            round,
            number: 0,
            check: check.into(),
            passed,
            skipped: false,
            similarity: None,
            note: note.into(),
            artifacts: Vec::new(),
            at_ms: crate::inbox::now_ms(),
            good_enough: None,
            pages: Vec::new(),
            unknowns: Vec::new(),
            claims: Vec::new(),
        }
    }

    /// Passed with nothing left unknown and every claim holding, and (when compared) at least as
    /// alike as its own bar, else `good_enough`.
    pub fn good(&self, good_enough: f64) -> bool {
        self.passed
            && self.unknowns.is_empty()
            && self.claims.iter().all(|c| c.passed)
            && self.similarity.is_none_or(|s| s >= self.good_enough.unwrap_or(good_enough))
    }

    /// The number its card is titled by ("Check 3"): its place among the build's checks, or its
    /// round for a result that was never recorded in a manifest.
    pub fn shown_number(&self) -> u32 {
        if self.number == 0 { self.round } else { self.number }
    }

    /// The claims that don't hold yet.
    pub fn failed_claims(&self) -> impl Iterator<Item = &Claim> {
        self.claims.iter().filter(|c| !c.passed)
    }
}

/// A check as stored. Projects from before `check` and `passed` existed are read the way their
/// results were judged then: compared means it worked, else the note said "Build succeeded".
#[derive(Deserialize, JsonSchema)]
struct CheckRecord {
    round: u32,
    #[serde(default)]
    number: u32,
    #[serde(default)]
    check: Option<String>,
    #[serde(default)]
    passed: Option<bool>,
    #[serde(default)]
    skipped: bool,
    similarity: Option<f64>,
    note: String,
    #[serde(default)]
    artifacts: Vec<PathBuf>,
    at_ms: u64,
    #[serde(default)]
    good_enough: Option<f64>,
    #[serde(default)]
    pages: Vec<PageLikeness>,
    #[serde(default)]
    unknowns: Vec<String>,
    #[serde(default)]
    claims: Vec<Claim>,
}

impl From<CheckRecord> for CheckResult {
    /// Turn a stored check record into the result the manifest keeps.
    fn from(r: CheckRecord) -> CheckResult {
        let compared = r.similarity.is_some();
        CheckResult {
            round: r.round,
            number: r.number,
            check: r.check.unwrap_or_else(|| (if compared { CheckResult::WEB_VISUAL } else { CheckResult::BUILD }).into()),
            passed: r.passed.unwrap_or(compared || r.note.starts_with("Build succeeded")),
            skipped: r.skipped,
            similarity: r.similarity,
            note: r.note,
            artifacts: r.artifacts,
            at_ms: r.at_ms,
            good_enough: r.good_enough,
            pages: r.pages,
            unknowns: r.unknowns,
            claims: r.claims,
        }
    }
}

/// The latest explicit language instruction handed to a website's builder. `Original` is kept
/// explicitly: clearing the field would revive a language named in the initial request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WebsiteLanguage {
    Original,
    Requested { tag: String },
}

/// A workspace's manifest (`craft.json`): what the person asked for, the target, status and history.
/// Its schema is published in `docs/schemas/craft.schema.json` (`cargo xtask schemas`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Manifest {
    /// The craft.json format version. Missing means 0: written before files had versions.
    #[serde(default)]
    pub version: u32,
    /// Immutable identity assigned on creation. None identifies a legacy project, whose open
    /// writers also retain the original directory handle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(schema_with = "generation_schema")]
    pub generation: Option<String>,
    pub name: String,
    /// What the person asked for, in their words.
    pub request: String,
    /// The person's most recent explicit website-language request, after it reached the builder.
    /// None predates this record or means no language was explicitly requested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub website_language: Option<WebsiteLanguage>,
    pub target: TargetRef,
    /// The stack chosen for the build ("React + TypeScript (Vite)", "Rust + Bevy"…).
    #[serde(default)]
    pub stack: String,
    /// The toolchain a move to `stack` was confirmed with ("Gradle", for a Java port that wrote
    /// build.gradle.kts beside an old pom.xml), when the stack has more than one; none: not recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub toolchain: Option<String>,
    #[serde(default)]
    pub status: Status,
    /// One line on what's happening or what went wrong.
    #[serde(default)]
    pub note: String,
    pub created_ms: u64,
    pub updated_ms: u64,
    #[serde(default)]
    pub checks: Vec<CheckResult>,
    /// The coding agent's session, so a later request continues the same conversation.
    #[serde(default)]
    pub agent_session: Option<String>,
    /// The coding agent that saved `agent_session` (`claude-code`, `codex`…); none: saved before
    /// this was kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_session_by: Option<String>,
    /// The mode `agent_session` was saved in (`true`: Deep); none: saved before the mode was
    /// kept, so it is only resumed in Deep (it may have read the original there).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_session_deep: Option<bool>,
    /// The mode the current `capture/` was studied in (`true`: Deep); none: no study by this
    /// build recorded it (a failed study, or a capture copied in), so a run studies again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture_deep: Option<bool>,
    /// Kinds of agent action the person allowed for this workspace ("bash:npm", "web_fetch"…).
    #[serde(default)]
    pub allowed_actions: Vec<String>,
    /// The agent's last plain-words summary, shown when the project is reopened.
    #[serde(default)]
    pub last_reply: String,
    /// What generated pictures and 3D models may cost before the person is asked (US dollars).
    #[serde(default = "default_asset_budget")]
    pub asset_budget_usd: f64,
    /// What builds billed to an API key may spend in this project before the build stops and asks
    /// (US dollars); none: no limit. Subscription and local-model builds don't count against it.
    /// The person's, like the asset budget: read it through [`Manifest::build_budget`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_budget_usd: Option<f64>,
    /// The most minutes one of the builder's own shell commands may run in this project; none:
    /// the ceiling in Settings (`build.command_limit_minutes`). The person's, like the spending
    /// limit: read it through [`crate::settings::BuildSettings::command_limit_for`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_limit_minutes: Option<u32>,
    /// What the project's next build first tells the person about its build limits; none once
    /// they were told. A new project starts with `new` (set where the app, CLI and MCP make one), a
    /// project from before version 10 with `changed`. The person's, like the spending limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits_to_tell: Option<LimitsToTell>,
    /// The person lets the builder generate pictures and 3D models (paid, so off until they turn
    /// it on; it also needs a key for an asset provider).
    #[serde(default)]
    pub generate_assets: bool,
    /// The app is the project folder itself: the person's own files, which the builder edits in
    /// place, instead of app/.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub app_in_root: bool,
    /// The names in the person's folder when the project started there (at most
    /// [`START_FILES_SHOWN`]), so the builder knows what to start from.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub start_files: Vec<String>,
    /// The AI the person chose to build this project (a backend's name); none: the default
    /// builder. The person's, like the budget.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub builder: Option<String>,
    /// What the builder's questions get in this project; none: the app's default
    /// (`Settings::questions`). The person's, like the budget.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub questions: Option<Questions>,
    /// What the builder's approvals get in this project, by kind of action; a kind that isn't here
    /// follows Auto mode ([`ActionKind::default_in`]). The person's, like the budget.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    #[schemars(schema_with = "approvals_schema")]
    pub approvals: std::collections::BTreeMap<ActionKind, Approval>,
    /// The builder finished its turn and the run's checks haven't reported on it yet, so a run
    /// that picks this up only needs to check: nothing is left to build.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub awaiting_check: bool,
    /// Checks in a row, across runs, that found the build not working (it didn't build or serve).
    /// A run stops when this reaches the limit; a new request from the person starts it again.
    /// Kept in the project so "Try again" can't restart the count.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub not_working_checks: u32,
    /// The builder has read the original's code (a decompiled function) in this project, in any run.
    /// Deep mode reminds a builder that hasn't; kept here because every request starts a new run, so
    /// a run-only flag repeated the reminder after each request. An older build drops it when it
    /// saves, which costs at most one more reminder, so the format version stays.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub decompiled: bool,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

impl Manifest {
    /// Number every check by its place in [`Manifest::checks`], from 1. The list only grows, so
    /// a check keeps its number, and a later run's checks carry on from the last one; a record
    /// saved before checks were numbered (or by a build that drops the field) is numbered here.
    pub fn number_checks(&mut self) {
        for (i, c) in self.checks.iter_mut().enumerate() {
            c.number = u32::try_from(i).unwrap_or(u32::MAX).saturating_add(1);
        }
    }

    /// The person's own project: their files are the app, edited in place, with nothing to recreate.
    pub fn own_project(&self) -> bool {
        self.app_in_root && self.target == TargetRef::None
    }

    /// The manifest for a new project, at the current format version.
    fn new(name: &str, request: &str, target: TargetRef) -> Result<Manifest, ToolError> {
        let now = now_ms();
        Ok(Manifest {
            version: MANIFEST_VERSION,
            generation: Some(lifecycle::generation()?),
            name: name.trim().to_string(),
            request: request.trim().to_string(),
            website_language: None,
            target,
            stack: String::new(),
            status: Status::New,
            note: String::new(),
            created_ms: now,
            updated_ms: now,
            checks: Vec::new(),
            agent_session: None,
            agent_session_by: None,
            toolchain: None,
            agent_session_deep: None,
            capture_deep: None,
            allowed_actions: Vec::new(),
            last_reply: String::new(),
            asset_budget_usd: ASSET_BUDGET_USD,
            build_budget_usd: None,
            command_limit_minutes: None,
            limits_to_tell: None,
            generate_assets: false,
            app_in_root: false,
            start_files: Vec::new(),
            builder: None,
            questions: None,
            approvals: Default::default(),
            awaiting_check: false,
            not_working_checks: 0,
            decompiled: false,
        })
    }

    /// The saved session, if `agent` (`claude-code`, `codex`…) saved it: another agent can't
    /// continue it (#469). One saved before the agent was kept counts.
    pub fn agent_session_for(&self, agent: &str) -> Option<&str> {
        self.agent_session.as_deref().filter(|_| self.agent_session_by.as_deref().is_none_or(|a| a == agent))
    }

    /// The session `agent` saved in this mode. One saved before the mode was kept counts as
    /// Deep: resuming it in Clean room could carry what it read there.
    pub fn agent_session_for_mode(&self, agent: &str, deep: bool) -> Option<&str> {
        self.agent_session_for(agent).filter(|_| self.agent_session_deep.unwrap_or(true) == deep)
    }

    /// The spending limit on builds billed to an API key; none: no limit. A stored amount that
    /// isn't a sensible number (negative, or too large to be one) is read as the default limit, so
    /// a damaged file never means no limit.
    pub fn build_budget(&self) -> Option<f64> {
        self.build_budget_usd.map(|b| if b.is_finite() && b >= 0.0 { b } else { BUILD_BUDGET_USD })
    }

    /// Take the fields the person owns from `other` (what's on disk).
    fn take_person_fields(&mut self, other: &Manifest) {
        self.asset_budget_usd = other.asset_budget_usd;
        self.build_budget_usd = other.build_budget_usd;
        self.command_limit_minutes = other.command_limit_minutes;
        self.limits_to_tell = other.limits_to_tell;
        self.generate_assets = other.generate_assets;
        self.allowed_actions = other.allowed_actions.clone();
        self.builder.clone_from(&other.builder);
        self.questions = other.questions;
        self.approvals.clone_from(&other.approvals);
        self.name.clone_from(&other.name);
        self.website_language.clone_from(&other.website_language);
    }
}

/// The starting budget for generated assets.
pub const ASSET_BUDGET_USD: f64 = 5.0;

/// The spending limit a new project's builds start with when they're billed to an API key (#399).
pub const BUILD_BUDGET_USD: f64 = 10.0;

fn default_asset_budget() -> f64 {
    ASSET_BUDGET_USD
}

/// One generated asset (a picture or a 3D model) and what it cost.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssetRecord {
    /// Where it was saved, relative to app/; empty for a generation that failed after it was, or
    /// may have been, charged for (its cost still counts against the budget).
    pub file: String,
    /// "image" or "model".
    pub kind: String,
    /// What it was made from (the description, or the picture it was made from).
    pub prompt: String,
    pub cost_usd: f64,
    pub at_ms: u64,
}

/// The list of generated assets, in the workspace folder.
const ASSETS: &str = "assets.json";

/// What a project's builds and questions have taken and used, every run together (`usage.json`),
/// plus the latest build run's own tally for the Try again line. A rebuild turn and a question can
/// add to the totals; everything else reads it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProjectUsage {
    /// The usage.json format version ([`USAGE_VERSION`]).
    pub version: u32,
    /// How long the builds have worked, in milliseconds.
    pub work_ms: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// At least one turn didn't report tokens. The counts only include reported usage.
    pub tokens_incomplete: bool,
    /// Everything reported, in US dollars: what API keys were charged plus coding agents' own
    /// estimates at API prices.
    pub cost_usd: f64,
    /// The part of `cost_usd` charged to an API key. The rest is an estimate, which is all files
    /// from before this field held.
    pub api_billed_usd: f64,
    /// Some of it came with a price; agents that report none leave tokens only.
    pub priced: bool,
    /// Counting started again after an unreadable record was set aside ([`ProjectUsage::reset`]),
    /// so the builds before then aren't in these figures.
    pub restarted: bool,
    /// What the latest build run's turns used, kept in the project so the Try again line
    /// survives an app restart. A question's own cost is not part of this run.
    pub last_run: Option<RunUsage>,
    /// The highest build attempt id given out. A new run's tally takes the next one, so a live
    /// tally can be told apart from an older attempt even when their figures happen to match.
    pub last_attempt: u64,
}

/// What one build run's agent turns (the builder's and any extractor's) used, for the line beside
/// Try again.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RunUsage {
    /// Which build attempt this tally belongs to (0 for a record from before attempts were
    /// kept). It stays the same across every save within the run and changes for a new one.
    pub attempt: u64,
    /// Agent turns in the build run: the builder's turns and any extractor turns, all of which
    /// spend the run's money. A question's turn is counted only in the project totals.
    pub turns: u32,
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// At least one turn didn't report tokens. The counts only include reported usage.
    pub tokens_incomplete: bool,
    /// Everything reported, in US dollars.
    pub cost_usd: f64,
    /// The part of `cost_usd` charged to an API key; the rest is an estimate.
    pub api_billed_usd: f64,
    /// Some turn reported a price.
    pub priced: bool,
    /// At least one turn didn't report a price, so this isn't the whole run's cost.
    pub unpriced: bool,
}

impl RunUsage {
    /// Add one builder turn's tokens and reported cost (a price that isn't a sensible number is
    /// treated as unreported).
    pub fn add_turn(&mut self, input: u64, output: u64, tokens_unknown: bool, cost_usd: Option<f64>, estimate: bool) {
        self.turns = self.turns.saturating_add(1);
        self.tokens_incomplete |= tokens_unknown;
        self.input_tokens = self.input_tokens.saturating_add(input);
        self.output_tokens = self.output_tokens.saturating_add(output);
        match cost_usd.filter(|c| c.is_finite() && *c >= 0.0) {
            Some(c) => {
                self.cost_usd += c;
                if !estimate {
                    self.api_billed_usd += c;
                }
                self.priced = true;
            }
            None => self.unpriced = true,
        }
    }

    pub fn tokens(&self) -> u64 {
        self.input_tokens.saturating_add(self.output_tokens)
    }

    /// The shape the UI's existing total formatters understand.
    pub fn as_project_usage(&self) -> ProjectUsage {
        ProjectUsage {
            input_tokens: self.input_tokens,
            output_tokens: self.output_tokens,
            tokens_incomplete: self.tokens_incomplete,
            cost_usd: self.cost_usd,
            api_billed_usd: self.api_billed_usd,
            priced: self.priced,
            ..ProjectUsage::default()
        }
    }
}

/// What a project's runs did, line by line; the run is its only writer.
pub const ACTIVITY_LOG: &str = "build-activity.log";
/// The log before it, set aside when it grew long.
pub const ACTIVITY_LOG_OLD: &str = "build-activity.old.log";

/// Where [`ProjectUsage`] is kept in the project folder.
pub const USAGE_FILE: &str = "usage.json";
/// The lock every read-modify-write of [`USAGE_FILE`] holds, so writers in different processes
/// can't lose each other's updates.
pub const USAGE_LOCK: &str = "inbox/usage.lock";
/// Where [`ProjectUsage::reset`] moves an unreadable [`USAGE_FILE`], kept for the person to look at.
pub const USAGE_SET_ASIDE: &str = "usage.unreadable.json";
/// The current `usage.json` format version. Bumping it means appending a step to [`USAGE_STEPS`].
pub const USAGE_VERSION: u32 = 4;
/// The steps that bring an older `usage.json` forward; step `i` goes from version `i` to `i + 1`.
const USAGE_STEPS: &[versioned::Step<Value>] = &[usage_v0_to_v1, usage_v1_to_v2, usage_v2_to_v3, usage_v3_to_v4];
const _: () = assert!(USAGE_STEPS.len() == USAGE_VERSION as usize, "one step per usage.json version");

/// Version 0 (no `version` field) has the same shape as version 1; only the number is new.
fn usage_v0_to_v1(doc: &mut Value) -> Result<(), String> {
    if doc.is_object() { Ok(()) } else { Err("usage.json isn't a JSON object".into()) }
}

/// Version 2 adds `restarted`. The number is new so an older build, which would drop it when it
/// saves (the figures would then show as the whole), refuses the record as newer instead. A
/// `restarted` an early build of this change already wrote at version 1 is kept.
fn usage_v1_to_v2(doc: &mut Value) -> Result<(), String> {
    let obj = doc.as_object_mut().ok_or("usage.json isn't a JSON object")?;
    obj.entry("restarted").or_insert(Value::Bool(false));
    Ok(())
}

/// Version 3 adds `last_run`, the latest build run's tally. A record from before it has no run to
/// show, so the field starts empty and the Try again line simply has nothing to say.
fn usage_v2_to_v3(doc: &mut Value) -> Result<(), String> {
    let obj = doc.as_object_mut().ok_or("usage.json isn't a JSON object")?;
    obj.entry("last_run").or_insert(Value::Null);
    Ok(())
}

/// Version 4 adds the build attempt a `last_run` tally belongs to. A tally from before it has no
/// attempt id (`0`), which no live run matches; saving under this version keeps it from now on.
fn usage_v3_to_v4(doc: &mut Value) -> Result<(), String> {
    let obj = doc.as_object_mut().ok_or("usage.json isn't a JSON object")?;
    obj.entry("last_attempt").or_insert(Value::from(0));
    if let Some(run) = obj.get_mut("last_run").and_then(Value::as_object_mut) {
        run.entry("attempt").or_insert(Value::from(0));
    }
    Ok(())
}

/// Both are regular files with the same bytes. They are compared a piece at a time, since a record
/// too big to read as usage is unreadable too and may be set aside.
fn same_bytes(a: &Path, b: &Path) -> bool {
    use std::io::Read as _;
    let (Ok((mut a, about_a)), Ok((mut b, about_b))) = (open_regular_file(a), open_regular_file(b)) else { return false };
    if about_a.len() != about_b.len() {
        return false;
    }
    let (mut piece_a, mut piece_b) = (vec![0; 64 * 1024], vec![0; 64 * 1024]);
    let mut left = about_a.len();
    while left > 0 {
        let n = usize::try_from(left).map_or(piece_a.len(), |left| left.min(piece_a.len()));
        if a.read_exact(&mut piece_a[..n]).is_err() || b.read_exact(&mut piece_b[..n]).is_err() || piece_a[..n] != piece_b[..n] {
            return false;
        }
        left -= n as u64;
    }
    true
}

/// Copy `from` into a new file `to`, created only where nothing is, so a file already there is
/// never replaced. A copy that fails part-way is removed.
fn copy_new(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(to)?;
    let copied = std::fs::File::open(from).and_then(|mut source| std::io::copy(&mut source, &mut file)).and_then(|_| file.sync_all());
    if copied.is_err() {
        drop(file);
        let _ = std::fs::remove_file(to);
    }
    copied
}

/// Read a `usage.json` document of any version this build understands. A newer one is read as far
/// as its fields are known and keeps its version, so [`ProjectUsage::update`] refuses to write it.
fn read_usage(bytes: &[u8]) -> Option<ProjectUsage> {
    let mut doc: Value = serde_json::from_slice(bytes).ok()?;
    let found = match doc.get("version") {
        None => 0,
        Some(v) => v.as_u64().and_then(|n| u32::try_from(n).ok())?,
    };
    if found <= USAGE_VERSION {
        let reached = upgrade(&mut doc, found, 0, USAGE_STEPS).ok()?;
        doc.as_object_mut()?.insert("version".into(), Value::from(reached));
    }
    serde_json::from_value(doc).ok()
}
/// A build's turn and a question can record their cost at the same time. The save is
/// read-modify-write, so both go through one lock or one would overwrite the other.
static USAGE_UPDATE: Mutex<()> = Mutex::new(());
/// A real usage.json is a few hundred bytes; anything this big isn't one.
const MAX_USAGE_BYTES: u64 = 1024 * 1024;

/// What reading a project's usage.json found.
#[derive(Debug, Clone, PartialEq)]
pub enum UsageRead {
    /// There is no file: nothing has been used yet.
    None,
    Known(ProjectUsage),
    /// The file is there but couldn't be read or understood, so what was used isn't known.
    /// It is never shown as zero.
    Unreadable,
}

impl UsageRead {
    /// The usage as far as it's known: `None` when the file couldn't be read.
    pub fn known(self) -> Option<ProjectUsage> {
        match self {
            UsageRead::None => Some(ProjectUsage::default()),
            UsageRead::Known(u) => Some(u),
            UsageRead::Unreadable => None,
        }
    }

    pub fn is_unreadable(&self) -> bool {
        matches!(self, UsageRead::Unreadable)
    }
}

impl ProjectUsage {
    /// Read the saved usage of the project at `root`. Only a missing file means nothing was used;
    /// any other failure, or a file that doesn't parse, is [`UsageRead::Unreadable`].
    pub fn read(root: &Path) -> UsageRead {
        match read_file_capped(&root.join(USAGE_FILE), MAX_USAGE_BYTES) {
            // A reset stopped between setting the record aside and starting the new one: counting
            // has started again all the same, so it isn't a record of everything.
            Err(e) if e.code == ErrorCode::NotFound && std::fs::symlink_metadata(root.join(USAGE_SET_ASIDE)).is_ok() => {
                UsageRead::Known(ProjectUsage::restarted(Self::restarted_attempt(&root.join(USAGE_FILE), &root.join(USAGE_SET_ASIDE))))
            }
            Err(e) if e.code == ErrorCode::NotFound => UsageRead::None,
            Err(_) => UsageRead::Unreadable,
            Ok(bytes) => read_usage(&bytes).map_or(UsageRead::Unreadable, UsageRead::Known),
        }
    }

    /// The attempt the saved latest-run tally belongs to, for matching a live UI tally to it.
    /// `None` when there is no tally, or one from before attempt ids were kept.
    pub fn last_run_attempt(&self) -> Option<u64> {
        self.last_run.as_ref().map(|run| run.attempt).filter(|attempt| *attempt != 0)
    }

    /// Record a running project's usage using the identity captured when that run started.
    /// Returns the attempt of the saved latest-run tally, if it has one.
    pub fn update_project(identity: &ProjectIdentity, f: impl FnOnce(&mut ProjectUsage)) -> Result<Option<u64>, ToolError> {
        let _project = identity.reserve_exclusive()?;
        Self::update(identity.root(), f)
    }

    pub fn reset_project(identity: &ProjectIdentity) -> Result<PathBuf, ToolError> {
        let _project = identity.reserve_exclusive()?;
        Self::reset(identity.root())
    }

    /// Change the saved usage (the run's job). A file from a newer Craft Anything, or one that
    /// can't be read, is left alone: writing over it would lose what it counted. Returns the
    /// attempt of the saved latest-run tally, if it has one.
    pub fn update(root: &Path, f: impl FnOnce(&mut ProjectUsage)) -> Result<Option<u64>, ToolError> {
        let _updating = USAGE_UPDATE.lock().unwrap_or_else(PoisonError::into_inner);
        let _saving = lock_usage(root)?;
        let Some(mut u) = ProjectUsage::read(root).known() else {
            return Err(ToolError::invalid(format!("{USAGE_FILE} couldn't be read, so it isn't changed."))
                .with_remediation(format!("Set it aside and start counting again with {}.", crate::tools::project_tools::USAGE_RESET_TOOL)));
        };
        if u.version > USAGE_VERSION {
            return Err(ToolError::unsupported(format!("{USAGE_FILE} was written by a newer Craft Anything, so it isn't changed.")));
        }
        // A closure may clear the tally (a new attempt does), so raise the highest id it had before
        // it runs: the next attempt must follow it, not reuse an id a cleared tally can't show.
        let before = u.last_run_attempt().unwrap_or(0);
        u.last_attempt = u.last_attempt.max(before);
        f(&mut u);
        u.last_attempt = u.last_attempt.max(u.last_run_attempt().unwrap_or(0));
        u.version = USAGE_VERSION;
        let json = serde_json::to_vec_pretty(&u).map_err(|e| ToolError::internal(e.to_string()))?;
        write_atomic(&root.join(USAGE_FILE), &json)?;
        Ok(u.last_run_attempt())
    }

    /// Set an unreadable usage.json aside as [`USAGE_SET_ASIDE`] and start counting again, so the
    /// project's runs are counted once more. A readable file is never replaced. The new record is
    /// `restarted`, and its token counts are lower bounds, since what the old one held isn't known.
    pub fn reset(root: &Path) -> Result<PathBuf, ToolError> {
        ProjectUsage::reset_linking(root, &|from, to| std::fs::hard_link(from, to))
    }

    /// `reset`, with the way the record is linked given as a parameter, so a test can make linking
    /// fail without needing a drive that can't link.
    fn reset_linking(root: &Path, link: &dyn Fn(&Path, &Path) -> std::io::Result<()>) -> Result<PathBuf, ToolError> {
        let _updating = USAGE_UPDATE.lock().unwrap_or_else(PoisonError::into_inner);
        let _saving = lock_usage(root)?;
        if !ProjectUsage::read(root).is_unreadable() {
            return Err(ToolError::invalid(format!("{USAGE_FILE} can be read, so it isn't set aside.")));
        }
        let (usage, aside) = (root.join(USAGE_FILE), root.join(USAGE_SET_ASIDE));
        let already = || {
            ToolError::invalid(format!("{USAGE_SET_ASIDE} is already there from an earlier record, so this one isn't set aside over it."))
                .with_remediation(format!("Move {USAGE_SET_ASIDE} out of the project folder, then try again."))
        };
        // An earlier set-aside record is the only copy of what it held, and another Craft Anything
        // may be setting this one aside too: a hard link is made only where nothing is, so neither
        // ever replaces it (a rename would, on Unix). On a drive without hard links a copy is made
        // the same way. The new record then replaces usage.json.
        let set_aside = match link(&usage, &aside) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(e),
            Err(_) if std::fs::symlink_metadata(&usage).is_ok_and(|m| m.is_file()) => copy_new(&usage, &aside),
            // Anything else in its place (a folder) can't be copied: checked, then moved. It holds
            // no record, and on Unix a folder isn't renamed over a file.
            Err(_) if std::fs::symlink_metadata(&aside).is_ok() => Err(std::io::ErrorKind::AlreadyExists.into()),
            Err(_) => std::fs::rename(&usage, &aside),
            Ok(()) => Ok(()),
        };
        match set_aside {
            Ok(()) => {}
            // An earlier reset stopped after setting this same record aside: it carries on.
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && same_bytes(&usage, &aside) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Err(already()),
            Err(e) => return Err(ToolError::io(usage.display(), e)),
        }
        let json =
            serde_json::to_vec_pretty(&ProjectUsage::restarted(Self::restarted_attempt(&usage, &aside))).map_err(|e| ToolError::internal(e.to_string()))?;
        write_atomic(&usage, &json)?;
        Ok(aside)
    }

    /// A record counted again from now: earlier use isn't in it, so its tokens are a lower bound.
    fn restarted(last_attempt: u64) -> ProjectUsage {
        ProjectUsage { version: USAGE_VERSION, tokens_incomplete: true, restarted: true, last_attempt, ..ProjectUsage::default() }
    }

    /// A fresh attempt floor for a restarted record: the ids the old record and its set-aside
    /// predecessor showed, and the current time in milliseconds. The time makes a reset in another
    /// process move the ids forward even when the old record can't be parsed, so a stale live tally
    /// can't match a new attempt.
    fn restarted_attempt(usage: &Path, aside: &Path) -> u64 {
        let id = |path: &Path| {
            read_file_capped(path, MAX_USAGE_BYTES).ok().and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok()).map_or(0, |doc| {
                doc.get("last_attempt")
                    .and_then(Value::as_u64)
                    .unwrap_or(0)
                    .max(doc.get("last_run").and_then(|run| run.get("attempt")).and_then(Value::as_u64).unwrap_or(0))
            })
        };
        id(usage).max(id(aside)).max(now_ms()).max(1)
    }

    /// One agent turn's tokens and reported cost (a price that isn't a sensible number is skipped).
    /// `estimate`: the cost is the agent's own guess at API prices, not a key's charge.
    pub fn add_turn(&mut self, input: u64, output: u64, cost_usd: Option<f64>, estimate: bool) {
        self.input_tokens = self.input_tokens.saturating_add(input);
        self.output_tokens = self.output_tokens.saturating_add(output);
        if let Some(c) = cost_usd.filter(|c| c.is_finite() && *c >= 0.0) {
            self.cost_usd += c;
            if !estimate {
                self.api_billed_usd += c;
            }
            self.priced = true;
        }
    }

    /// One agent turn of the build run (the builder's or the extractor's): add it to the project
    /// totals and to the latest run, which is what Try again shows. `first_turn` replaces any
    /// earlier run's tally in this same update, so a failed reset cannot make this run's turns
    /// append to the previous one. A question's cost goes through [`ProjectUsage::add_turn`]
    /// instead, so it never changes the build run's line.
    pub fn add_run_turn(&mut self, input: u64, output: u64, tokens_unknown: bool, cost_usd: Option<f64>, estimate: bool, first_turn: bool) {
        self.tokens_incomplete |= tokens_unknown;
        self.add_turn(input, output, cost_usd, estimate);
        if first_turn {
            self.last_run = None;
        }
        self.run_tally().add_turn(input, output, tokens_unknown, cost_usd, estimate);
    }

    /// The latest run's tally, starting it with the next attempt id when it doesn't have one yet.
    /// Every save in one attempt finds the same id; a new attempt's first turn gets a new one.
    pub fn run_tally(&mut self) -> &mut RunUsage {
        let run = self.last_run.get_or_insert_with(RunUsage::default);
        if run.attempt == 0 {
            self.last_attempt = self.last_attempt.saturating_add(1);
            run.attempt = self.last_attempt;
        } else {
            // A tally installed directly (a hand edit or a test) mustn't push the next id back.
            self.last_attempt = self.last_attempt.max(run.attempt);
        }
        run
    }

    /// The part of the cost that is a coding agent's estimate rather than a key's charge.
    pub fn estimated_usd(&self) -> f64 {
        (self.cost_usd - self.api_billed_usd).max(0.0)
    }

    pub fn tokens(&self) -> u64 {
        self.input_tokens.saturating_add(self.output_tokens)
    }

    pub fn used_anything(&self) -> bool {
        self.tokens() > 0 || self.tokens_incomplete || self.priced
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Workspace {
    pub root: PathBuf,
    pub manifest: Manifest,
    identity: Option<ProjectIdentity>,
}

/// Take [`MANIFEST_LOCK`], waiting a moment for another save. The returned file holds the lock;
/// dropping it releases it. Every caller keeps it from reading the manifest to writing it.
fn lock_manifest(root: &Path) -> Result<std::fs::File, ToolError> {
    crate::inbox::ensure_dir(root)?;
    let path = root.join(MANIFEST_LOCK);
    let file = craft_anything_platform::fs::open_lock_file(&path, true)?;
    let started = std::time::Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::WouldBlock) if started.elapsed() < MANIFEST_LOCK_WAIT => std::thread::sleep(MANIFEST_LOCK_POLL),
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(ToolError::new(ErrorCode::TimedOut, "Another writer is saving this project.")
                    .with_remediation("Try again in a moment. Your change wasn't saved."));
            }
            Err(std::fs::TryLockError::Error(error)) => return Err(ToolError::io(path.display(), error)),
        }
    }
}

/// Take [`USAGE_LOCK`], waiting a moment for another writer. The returned file holds the lock;
/// dropping it releases it. Every caller keeps it across reading, changing and replacing
/// [`USAGE_FILE`], so a writer in another process can't lose the change.
fn lock_usage(root: &Path) -> Result<std::fs::File, ToolError> {
    crate::inbox::ensure_dir(root)?;
    let path = root.join(USAGE_LOCK);
    let file = craft_anything_platform::fs::open_lock_file(&path, true)?;
    let started = std::time::Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::WouldBlock) if started.elapsed() < MANIFEST_LOCK_WAIT => std::thread::sleep(MANIFEST_LOCK_POLL),
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(ToolError::new(ErrorCode::TimedOut, "Another writer is saving this project's usage.")
                    .with_remediation("Try again in a moment. The run keeps those figures for its next save."));
            }
            Err(std::fs::TryLockError::Error(error)) => return Err(ToolError::io(path.display(), error)),
        }
    }
}

/// The refusal for a `craft.json` this build must not change.
fn newer_manifest_error(newer: u32, name: &str) -> ToolError {
    ToolError::unsupported(format!("{name} was made by a newer Craft Anything (craft.json version {newer}), so this one doesn't change it."))
        .with_remediation("Update Craft Anything to keep working on this project. Nothing was written.")
}

/// The absolute form of a project path, for a child that changes into the project folder. An
/// already-absolute path is kept; one that can't be made absolute is returned unchanged.
pub fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

/// `path` with `.` and `..` resolved lexically (no symlinks), made absolute when relative.
pub fn normalized(path: &Path) -> PathBuf {
    let path = absolute(path);
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Whether `path` is the `investigation.cany` store inside a build project workspace
/// (a folder named `investigation.cany` whose parent contains `craft.json`).
pub fn is_workspace_investigation(path: &Path) -> bool {
    let norm = normalized(path);
    norm.file_name().is_some_and(|n| n == "investigation.cany") && norm.parent().is_some_and(|p| p.join(MANIFEST).is_file())
}

/// A folder-name slug: lower-case words joined by dashes, at most 40 characters. Letters and
/// digits of any script are kept, so a Thai, Japanese or Russian name keeps its words (a folder
/// name holds them on every system); a mark drawn on a letter (a Thai tone mark, a combining
/// accent) stays with it.
pub fn slug(s: &str) -> String {
    let mut out = String::new();
    let mut count = 0usize;
    // Where the last letter with its marks starts: the cut falls between such groups.
    let mut group = 0usize;
    for c in s.chars() {
        let mark = joins_previous(c) && !out.is_empty() && !out.ends_with('-');
        if count >= 40 && !mark {
            break;
        }
        if out.len() + c.to_lowercase().map(char::len_utf8).sum::<usize>() > SLUG_BYTES {
            if mark {
                out.truncate(group);
            }
            break;
        }
        if c.is_alphanumeric() || mark {
            if !mark {
                group = out.len();
            }
            out.extend(c.to_lowercase());
            count += usize::from(!mark);
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
            count += 1;
        }
    }
    let out = out.trim_matches('-').to_string();
    if out.is_empty() { "project".into() } else { out }
}

/// The most bytes a slug holds: a folder name is limited to 255 bytes on common file systems, and
/// Thai takes three bytes a character, so 40 characters with their marks could pass it. The rest
/// is room for a `-999` suffix.
const SLUG_BYTES: usize = 200;

/// A mark drawn on the character before it: combining diacritics, and the Thai vowels and tone
/// marks written above and below a letter (U+0E31, U+0E34–0E3A, U+0E47–0E4E), some of which
/// aren't alphanumeric, the Cyrillic, Hebrew and Arabic combining marks, and the Japanese voiced
/// sound marks (U+3099–309A).
fn joins_previous(c: char) -> bool {
    matches!(u32::from(c), 0x0300..=0x036F | 0x0E31 | 0x0E34..=0x0E3A | 0x0E47..=0x0E4E | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F
            | 0x0483..=0x0487 | 0x0591..=0x05BD | 0x05BF | 0x05C1..=0x05C2 | 0x05C4..=0x05C5 | 0x05C7 | 0x064B..=0x065F | 0x0670 | 0x3099..=0x309A)
}

/// At most `n` characters of `s`, the marks on the last one kept with it.
fn first_chars(s: &str, n: usize) -> &str {
    let mut count = 0;
    for (i, c) in s.char_indices() {
        if !joins_previous(c) {
            if count == n {
                return s[..i].trim_end();
            }
            count += 1;
        }
    }
    s
}

/// A short name from a request and target: the site's host, the file's stem, or the first words.
pub fn suggest_name(request: &str, target: &TargetRef) -> String {
    match target {
        TargetRef::Website { url } => {
            let host = url.split("://").nth(1).unwrap_or(url).split(['/', '?', '#', ':']).next().unwrap_or_default();
            host.trim_start_matches("www.").to_string()
        }
        TargetRef::Local { path } => path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
        // The first five words, and at most 40 characters: Thai and Japanese have no spaces
        // between words, so a whole request would otherwise be one "word".
        TargetRef::None => first_chars(&request.split_whitespace().take(5).collect::<Vec<_>>().join(" "), 40).to_string(),
    }
}

fn fresh_root(projects_dir: &Path, manifest: &Manifest) -> Result<(PathBuf, ProjectGuard), ToolError> {
    std::fs::create_dir_all(projects_dir).map_err(|error| ToolError::io(projects_dir.display(), error))?;
    let base = slug(&manifest.name);
    let mut root = projects_dir.join(&base);
    let mut n = 2;
    while let Err(error) = std::fs::create_dir(&root) {
        if error.kind() != std::io::ErrorKind::AlreadyExists {
            return Err(ToolError::io(root.display(), error));
        }
        if std::fs::symlink_metadata(&root).is_ok_and(|metadata| lifecycle::ordinary_directory(&metadata))
            && lifecycle::entry_exists(&root.join(MANIFEST)).is_ok_and(|exists| !exists)
            && let Ok(mut guard) = ProjectGuard::terminal_shell(&root)
            && matches!(folder_state_except_reservation(&root, true), Ok(FolderState::Empty))
        {
            // Claim the next incarnation while still holding the surviving coordination lock.
            guard.begin(manifest)?;
            return Ok((root, guard));
        }
        if n > 999 {
            return Err(ToolError::io(root.display(), error));
        }
        root = projects_dir.join(format!("{base}-{n}"));
        n += 1;
    }
    let guard = ProjectGuard::prepare(&root, manifest)?;
    Ok((root, guard))
}

fn configure_creation(folder: &Path, manifest: &mut Manifest, existing: Option<ExistingFiles>, reserved: bool) -> Result<(), ToolError> {
    match folder_state_except_reservation(folder, reserved)? {
        FolderState::Empty => Ok(()),
        FolderState::Project => Err(ToolError::invalid(format!("{} is already a project.", folder.display()))),
        FolderState::HasFiles { names, .. } => {
            let Some(existing) = existing else {
                return Err(ToolError::invalid(format!("{} already has files.", folder.display())).with_remediation(
                    "Say what they are: the app itself, to edit in place (existing: edit), or material to start from, with the app built in app/ beside them (existing: start_from).",
                ));
            };
            let mut clashes = Vec::new();
            for name in OWN_NAMES.iter().copied().chain((existing == ExistingFiles::StartFrom).then_some("app")) {
                if !(reserved && name == "inbox") && lifecycle::entry_exists(&folder.join(name))? {
                    clashes.push(name);
                }
            }
            if !clashes.is_empty() {
                return Err(ToolError::invalid(format!(
                    "{} already has {}, which Craft Anything would keep its own files in.",
                    folder.display(),
                    clashes.join(", ")
                ))
                .with_remediation("Pick another folder, or move those out of it first; Craft Anything never replaces your files."));
            }
            manifest.app_in_root = existing == ExistingFiles::Edit;
            manifest.start_files = names;
            Ok(())
        }
    }
}

impl Workspace {
    /// Create a new workspace folder under `projects_dir` (a fresh, unique folder).
    pub fn create(projects_dir: &Path, name: &str, request: &str, target: TargetRef) -> Result<Workspace, ToolError> {
        Self::create_with(projects_dir, name, request, target, |_| {})
    }

    /// Create a project with its initial choices present in the first published manifest.
    pub fn create_with(projects_dir: &Path, name: &str, request: &str, target: TargetRef, init: impl FnOnce(&mut Manifest)) -> Result<Workspace, ToolError> {
        let mut manifest = Manifest::new(name, request, target)?;
        init(&mut manifest);
        let (root, guard) = fresh_root(projects_dir, &manifest)?;
        Self::publish(root, manifest, guard)
    }

    fn publish(root: PathBuf, manifest: Manifest, mut guard: ProjectGuard) -> Result<Workspace, ToolError> {
        let _manifest_lock = lock_manifest(&root)?;
        let bytes = serde_json::to_vec_pretty(&manifest).map_err(|error| ToolError::internal(error.to_string()))?;
        write_atomic(&root.join(MANIFEST), &bytes)?;
        guard.activate(&manifest).map_err(|mut error| {
            error.message = format!("Project creation did not finish: {}", error.message);
            let recovery = format!(
                "The project files remain at {}. An interrupted creation may be readable but refuse saves. Open it to inspect or delete it; delete it in Craft Anything before reusing this folder, or choose another folder.",
                root.display()
            );
            let guidance = error.remediation.take().map_or_else(|| recovery.clone(), |previous| format!("{previous} {recovery}"));
            error.with_remediation(guidance)
        })?;
        let identity = ProjectIdentity::capture(&root, &manifest)?;
        guard.check(&identity)?;
        Ok(Workspace { root, manifest, identity: Some(identity) })
    }

    /// A display-only project has no authority to write a filesystem project at this path.
    pub fn for_display(root: PathBuf, manifest: Manifest) -> Workspace {
        Workspace { root, manifest, identity: None }
    }

    pub fn identity(&self) -> Result<&ProjectIdentity, ToolError> {
        self.identity.as_ref().ok_or_else(lifecycle::changed)
    }

    pub fn reserve(&self) -> Result<ProjectGuard, ToolError> {
        self.identity()?.check_directory(&self.root)?;
        self.identity()?.reserve()
    }

    /// Reserve one compound manifest operation, including this workspace's captured path.
    pub fn reserve_exclusive(&self) -> Result<ProjectGuard, ToolError> {
        self.identity()?.check_directory(&self.root)?;
        self.identity()?.reserve_exclusive()
    }

    /// Rename the project (its name, not its folder). The name is the person's: a run saving the
    /// project meanwhile keeps it.
    pub fn rename(&mut self, name: &str) -> Result<(), ToolError> {
        let name = name.trim().to_string();
        if name.is_empty() {
            return Err(ToolError::invalid("A project needs a name."));
        }
        self.set_person(|m| m.name = name)
    }

    /// A copy of the project beside it, named `name`, to try something else from where this one
    /// is: what was built, the pictures of the original and the study, not the conversation,
    /// questions or usage. An app edited in place is copied into the copy's app/. What a build
    /// makes again (dependencies, compiler output) is left out.
    pub fn duplicate(&self, name: &str) -> Result<Workspace, ToolError> {
        self.duplicate_using(name, |from, to, skip| copy_tree(from, to, skip, 0))
    }

    fn duplicate_using(&self, name: &str, mut copy: impl FnMut(&Path, &Path, &dyn Fn(&Path) -> bool) -> Result<(), ToolError>) -> Result<Workspace, ToolError> {
        let source = self.reserve_exclusive()?;
        let parent = self.root.parent().ok_or_else(|| ToolError::invalid(format!("{} has no parent folder to copy it into.", self.root.display())))?;
        let m = Self::read_manifest_at(&self.root)?;
        let mut manifest = Manifest::new(name, &m.request, m.target.clone())?;
        let (root, guard) = fresh_root(parent, &manifest)?;
        let app = if m.app_in_root { self.root.clone() } else { self.root.join("app") };
        let copied = (|| {
            if app.is_dir() {
                copy(&app, &root.join("app"), &|p| rebuilt(p) || (m.app_in_root && self.is_own_record(p)))?;
            }
            for dir in ["reference", "capture"] {
                let from = self.root.join(dir);
                if from.is_dir() {
                    copy(&from, &root.join(dir), &rebuilt)?;
                }
            }
            source.check(self.identity()?)
        })();
        if let Err(error) = copied {
            return Err(error.with_remediation(format!(
                "The incomplete copy remains at {} with its reservation. No project was published there; keep those files or choose another destination.",
                root.display()
            )));
        }
        manifest.stack = m.stack;
        manifest.checks = m.checks;
        manifest.last_reply = m.last_reply;
        manifest.status = if m.status == Status::Ready { Status::Ready } else { Status::Stopped };
        manifest.asset_budget_usd = m.asset_budget_usd;
        manifest.build_budget_usd = m.build_budget_usd;
        manifest.command_limit_minutes = m.command_limit_minutes;
        manifest.generate_assets = m.generate_assets;
        manifest.builder = m.builder;
        manifest.allowed_actions = m.allowed_actions;
        manifest.questions = m.questions;
        manifest.approvals = m.approvals;
        manifest.website_language = m.website_language;
        Self::publish(root, manifest, guard)
    }

    /// Delete the project: everything Craft Anything made in its folder (its records, checks and
    /// what was built in app/). The person's own files stay: an app edited in place, and the
    /// files a project started from. A terminal reservation remains in inbox/ so old writers
    /// cannot regain authority when the folder is reused. This can't be undone.
    pub fn delete(self) -> Result<(), ToolError> {
        self.delete_using(|_| Ok(()))
    }

    fn delete_using(self, before_remove: impl Fn(&Path) -> Result<(), ToolError>) -> Result<(), ToolError> {
        self.identity()?.check_directory(&self.root)?;
        let mut guard = self.identity()?.reserve_delete()?;
        let manifest = Self::read_manifest_at(&self.root)?;
        let mut paths = Vec::new();
        if !manifest.app_in_root {
            paths.push(self.root.join("app"));
        }
        paths.extend(OWN_NAMES.iter().filter(|name| **name != MANIFEST && **name != "inbox").map(|name| self.root.join(name)));
        let inbox = self.inbox_dir();
        for entry in std::fs::read_dir(&inbox).map_err(|error| ToolError::io(inbox.display(), error))? {
            let entry = entry.map_err(|error| ToolError::io(inbox.display(), error))?;
            if entry.file_name() != lifecycle::LOCK && entry.file_name() != lifecycle::RECORD {
                paths.push(entry.path());
            }
        }
        let mut descendants = ProjectGuard::descendants(&paths)?;
        // First end this incarnation. A cleanup failure remains readable and can be deleted
        // again, but no writer may revive its manifest, conversation, inbox, logs or usage.
        guard.terminate()?;
        let mut gone = |path: &Path| -> Result<(), ToolError> {
            before_remove(path)?;
            descendants.remove_legacy_manifests(path)?;
            let metadata = match std::fs::symlink_metadata(path) {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(error) => return Err(ToolError::io(path.display(), error)),
            };
            let result = if metadata.is_dir() && !metadata.file_type().is_symlink() { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path) };
            result.map_err(|error| ToolError::io(path.display(), error))
        };
        for path in paths {
            gone(&path)?;
        }
        // A partial deletion keeps craft.json so the same incarnation can be retried. The
        // terminal reservation and its parent directory deliberately survive successful delete.
        gone(&self.root.join(MANIFEST))
    }

    /// Start a project in `folder` itself, a folder the person picked. A missing or empty folder
    /// is used as it is. One that has their files needs `existing` to say what those files are:
    /// the app, edited in place, or material to start from, with the app built in app/ beside
    /// them. A folder that's already a project, or that has something named like a file Craft
    /// Anything keeps there, is refused, so nothing of theirs is ever replaced.
    pub fn create_at(folder: &Path, name: &str, request: &str, target: TargetRef, existing: Option<ExistingFiles>) -> Result<Workspace, ToolError> {
        Self::create_at_with(folder, name, request, target, existing, |_| {})
    }

    /// Create a project in this folder with its initial choices in the first published manifest.
    pub fn create_at_with(
        folder: &Path,
        name: &str,
        request: &str,
        target: TargetRef,
        existing: Option<ExistingFiles>,
        init: impl FnOnce(&mut Manifest),
    ) -> Result<Workspace, ToolError> {
        let mut manifest = Manifest::new(name, request, target)?;
        init(&mut manifest);
        if lifecycle::entry_exists(&folder.join(MANIFEST))? {
            return Err(ToolError::invalid(format!("{} is already a project.", folder.display()))
                .with_remediation(
                    "Open it to keep working on it. If an earlier creation was interrupted, it may be readable but refuse saves: delete it in Craft Anything before reusing this folder, or pick another folder for a new one.",
                ));
        }
        let mut guard = if lifecycle::entry_exists(&folder.join("inbox"))? {
            // Only a verified, fully cleaned terminal reservation is ours to reuse.
            ProjectGuard::terminal_shell(folder)?
        } else {
            configure_creation(folder, &mut manifest, existing, false)?;
            std::fs::create_dir_all(folder).map_err(|error| ToolError::io(folder.display(), error))?;
            ProjectGuard::prepare(folder, &manifest)?
        };
        configure_creation(folder, &mut manifest, existing, true)?;
        guard.begin(&manifest)?;
        Self::publish(folder.to_path_buf(), manifest, guard)
    }

    pub fn open(root: &Path) -> Result<Workspace, ToolError> {
        // Capture the directory before reading its manifest, then check it again. The handle
        // stays with every clone, including legacy projects whose generation remains None.
        let directory = same_file::Handle::from_path(root).map_err(|error| ToolError::io(root.display(), error))?;
        let manifest = Self::read_manifest_at(root)?;
        let identity = ProjectIdentity::capture(root, &manifest)?;
        if !identity.is_directory(&directory) {
            return Err(lifecycle::changed());
        }
        Ok(Workspace { root: root.to_path_buf(), manifest, identity: Some(identity) })
    }

    pub(super) fn read_manifest_at(root: &Path) -> Result<Manifest, ToolError> {
        let path = root.join(MANIFEST);
        let bytes = read_file_capped(&path, u64::MAX)?;
        read_manifest(&bytes).map_err(|error| {
            if error.code == ErrorCode::NotSupported { error } else { ToolError::invalid(format!("{} is unreadable: {}", path.display(), error.message)) }
        })
    }

    /// Made by a newer Craft Anything: it can be looked at but not changed (saving is refused, so
    /// fields this build doesn't know are never lost).
    pub fn is_read_only(&self) -> bool {
        self.manifest.version > MANIFEST_VERSION
    }

    /// Re-read the manifest from disk (another process may have changed it).
    pub fn reload(&mut self) -> Result<(), ToolError> {
        self.identity()?.check_directory(&self.root)?;
        self.manifest = self.identity()?.workspace()?.manifest;
        Ok(())
    }

    /// Save only this incarnation, preserving the person's latest choices from disk. A missing
    /// or unreadable manifest is an error, never permission to create another project.
    pub fn save(&self) -> Result<(), ToolError> {
        let guard = self.reserve_exclusive()?;
        let _manifest_lock = lock_manifest(&self.root)?;
        let mut manifest = self.manifest.clone();
        manifest.take_person_fields(&Self::read_manifest_at(&self.root)?);
        self.write_manifest(&manifest, &guard)
    }

    /// Change the fields the person owns under the same project reservation as run saves.
    pub fn set_person(&mut self, f: impl FnOnce(&mut Manifest)) -> Result<(), ToolError> {
        if self.is_read_only() {
            return Err(lifecycle::newer_project(self.manifest.version));
        }
        let guard = self.reserve_exclusive()?;
        self.set_person_reserved(&guard, f)
    }

    /// Change person-owned fields while a compound operation holds its exclusive reservation.
    pub fn set_person_reserved(&mut self, guard: &ProjectGuard, f: impl FnOnce(&mut Manifest)) -> Result<(), ToolError> {
        self.try_set_person_reserved(guard, |manifest| {
            f(manifest);
            Ok(())
        })
    }

    /// As [`Workspace::set_person`], but `f` sees the person's fields as saved now and may refuse
    /// the change (nothing is written then). A check of what may change belongs here, not on an
    /// earlier read: the person may have saved since. A project file that can't be read now is an
    /// error here, so `f` never decides on this copy's older values.
    pub fn try_set_person(&mut self, f: impl FnOnce(&mut Manifest) -> Result<(), ToolError>) -> Result<(), ToolError> {
        if self.is_read_only() {
            return Err(lifecycle::newer_project(self.manifest.version));
        }
        let guard = self.reserve_exclusive()?;
        self.try_set_person_reserved(&guard, f)
    }

    fn try_set_person_reserved(&mut self, guard: &ProjectGuard, f: impl FnOnce(&mut Manifest) -> Result<(), ToolError>) -> Result<(), ToolError> {
        if self.is_read_only() {
            return Err(lifecycle::newer_project(self.manifest.version));
        }
        self.identity()?.check_directory(&self.root)?;
        guard.check_exclusive(self.identity()?)?;
        let _manifest_lock = lock_manifest(&self.root)?;
        let mut manifest = Self::read_manifest_at(&self.root)?;
        if manifest.version > MANIFEST_VERSION {
            return Err(lifecycle::newer_project(manifest.version));
        }
        f(&mut manifest)?;
        self.write_manifest(&manifest, guard)?;
        self.manifest = manifest;
        Ok(())
    }

    fn write_manifest(&self, manifest: &Manifest, guard: &ProjectGuard) -> Result<(), ToolError> {
        guard.check(self.identity()?)?;
        if !self.identity()?.matches(manifest) {
            return Err(lifecycle::changed());
        }
        if manifest.version > MANIFEST_VERSION {
            return Err(newer_manifest_error(manifest.version, &manifest.name));
        }
        let bytes = serde_json::to_vec_pretty(manifest).map_err(|error| ToolError::internal(error.to_string()))?;
        write_atomic(&self.root.join(MANIFEST), &bytes)
    }

    /// Set the status and note, and save.
    pub fn set_status(&mut self, status: Status, note: impl Into<String>) -> Result<(), ToolError> {
        self.manifest.status = status;
        self.manifest.note = note.into();
        self.manifest.updated_ms = now_ms();
        self.save()
    }

    pub fn investigation_dir(&self) -> PathBuf {
        self.root.join("investigation.cany")
    }
    pub fn capture_dir(&self) -> PathBuf {
        self.root.join("capture")
    }
    /// The app: app/, or the project folder itself when the person's files are edited in place.
    pub fn app_dir(&self) -> PathBuf {
        if self.manifest.app_in_root { self.root.clone() } else { self.root.join("app") }
    }
    /// Where the app is, in words for messages: "app/", or "the project folder" (#174).
    pub fn app_place(&self) -> &'static str {
        if self.manifest.app_in_root { "the project folder" } else { "app/" }
    }

    /// One of Craft Anything's own records in this project (the manifest, the feed, the inbox,
    /// the person's pictures…), which the builder never changes, even when the app is the
    /// project folder itself. checks/ isn't one: the builder keeps its notes there.
    pub fn is_own_record(&self, p: &Path) -> bool {
        let own = |root: &Path, p: &Path| OWN_NAMES.iter().filter(|n| **n != "checks").any(|n| inside(&root.join(n), p));
        // Also where a link would really take it.
        own(&self.root, p) || matches!((real_path(&self.root), real_path(p)), (Some(root), Some(p)) if own(&root, &p))
    }
    /// Separate from capture/, which a website study replaces.
    pub fn reference_dir(&self) -> PathBuf {
        self.root.join("reference")
    }

    /// The person's pictures of the original, in the order they were added.
    pub fn references(&self) -> Vec<PathBuf> {
        pictures_in(&self.reference_dir())
    }

    /// Copy pictures of the original into reference/ as picture-N.ext. Returns how many were
    /// added; files that aren't PNG, JPEG, WebP or GIF are skipped, and a picture over 20 MB
    /// refuses the whole call before anything is copied.
    pub fn add_references(&self, files: &[PathBuf]) -> Result<usize, ToolError> {
        let project = self.reserve()?;
        copy_pictures(&self.reference_dir(), files, &|| project.check(self.identity()?)).map(|v| v.len())
    }

    /// Every generated asset so far, oldest first.
    pub fn assets(&self) -> Vec<AssetRecord> {
        std::fs::read(self.root.join(ASSETS)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    /// What the builds have taken and used so far, or that it can't be known.
    pub fn usage(&self) -> UsageRead {
        ProjectUsage::read(&self.root)
    }

    /// What generated assets have cost so far.
    pub fn assets_spent(&self) -> f64 {
        // A fold from 0.0: an empty `sum()` of floats is -0.0, which prints as "$-0.00".
        self.assets().iter().fold(0.0, |spent, a| spent + a.cost_usd)
    }

    /// Add a generated asset to the list.
    pub fn record_asset(&self, rec: AssetRecord) -> Result<(), ToolError> {
        let cost_usd = rec.cost_usd;
        (|| {
            let _project = self.reserve_exclusive()?;
            let mut all = self.assets();
            all.push(rec);
            let json = serde_json::to_vec_pretty(&all).map_err(|e| ToolError::internal(e.to_string()))?;
            write_atomic(&self.root.join(ASSETS), &json)
        })()
        .map_err(|mut error: ToolError| {
            error.message = format!(
                "This asset's cost (${cost_usd}) was not counted against the project's asset budget. Do not repeat a paid generation to retry recording its cost. {}",
                error.message
            );
            error
        })
    }

    /// Pictures and videos attached to messages (what the person wants changed), kept apart
    /// from the pictures of the original.
    pub fn attachments_dir(&self) -> PathBuf {
        self.root.join("attachments")
    }

    /// Copy a message's pictures and videos into attachments/ (picture-N.ext, video-N.ext).
    /// Returns where each one went. Other files are skipped. All or nothing: a file over its
    /// kind's limit (by its size, or by what is read from it) or a failed copy leaves
    /// attachments/ as it was.
    pub fn add_attachments(&self, files: &[PathBuf]) -> Result<Vec<PathBuf>, ToolError> {
        let _project = self.reserve()?;
        copy_attachments(&self.attachments_dir(), files, &mut |p| open_regular_file(p).map(|(f, _)| Box::new(f) as Box<dyn std::io::Read>))
    }
    pub fn checks_dir(&self) -> PathBuf {
        self.root.join("checks")
    }
    /// The builder's sheet of how the rebuild plays (`crate::mechanics`).
    pub fn mechanics_path(&self) -> PathBuf {
        self.app_dir().join(crate::mechanics::MECHANICS)
    }
    pub fn inbox_dir(&self) -> PathBuf {
        self.root.join("inbox")
    }
    /// A coding agent's session saved for this project in `deep` mode. A session saved before the
    /// mode was kept counts as Deep, since it may have read inside the original.
    pub fn builder_session_in(&self, deep: bool) -> bool {
        self.manifest.agent_session.as_ref().is_some_and(|_| self.manifest.agent_session_deep.unwrap_or(true) == deep)
    }

    /// The API builder's conversation, kept so a follow-up continues it (`ai::context`).
    pub fn transcript_path(&self) -> PathBuf {
        self.root.join("transcript.json")
    }

    /// A copy of the coding agent's own session (Claude Code's), kept after every turn so the
    /// conversation travels with the project folder to another computer.
    pub fn agent_session_path(&self) -> PathBuf {
        self.root.join(AGENT_SESSION_FILE)
    }

    /// Every workspace under `projects_dir`, most recently updated first. Folders without a
    /// readable manifest are skipped.
    pub fn list(projects_dir: &Path) -> Vec<Workspace> {
        Workspace::list_in(&[projects_dir.to_path_buf()])
    }

    /// Every workspace in `locations`, most recently updated first, each once. A location is a
    /// folder of projects or a project itself (one started in a folder the person picked).
    pub fn list_in(locations: &[PathBuf]) -> Vec<Workspace> {
        let mut roots: Vec<PathBuf> = Vec::new();
        for loc in locations {
            if loc.join(MANIFEST).is_file() {
                roots.push(loc.clone());
            } else if let Ok(rd) = std::fs::read_dir(loc) {
                roots.extend(rd.flatten().map(|e| e.path()).filter(|p| p.join(MANIFEST).is_file()));
            }
        }
        // The same project reached twice (a project listed, and its parent folder listed too).
        let mut seen = std::collections::HashSet::new();
        roots.retain(|r| seen.insert(std::fs::canonicalize(r).unwrap_or_else(|_| r.clone())));
        let mut v: Vec<Workspace> = roots.iter().filter_map(|r| Workspace::open(r).ok()).collect();
        v.sort_by_key(|w| std::cmp::Reverse(w.manifest.updated_ms));
        v
    }
}

/// The coding agent's session, copied into the project ([`Workspace::agent_session_path`]).
pub const AGENT_SESSION_FILE: &str = "agent-session.jsonl";

/// The names Craft Anything keeps in a project folder beside app/. A folder the person picks
/// mustn't already have any of them.
pub const OWN_NAMES: &[&str] = &[
    MANIFEST,
    GHIDRA_STOPPED,
    GHIDRA_STOP_LOCK,
    crate::feed::FEED_FILE,
    crate::questions::QUESTIONS_FILE,
    USAGE_FILE,
    USAGE_SET_ASIDE,
    ACTIVITY_LOG,
    ACTIVITY_LOG_OLD,
    ASSETS,
    "transcript.json",
    "extract-transcript.json",
    AGENT_SESSION_FILE,
    "inbox",
    "checks",
    "capture",
    "reference",
    "attachments",
    "investigation.cany",
    crate::pins::PINNED,
];

/// `p` is `dir` or inside it (case-insensitive on Windows, where paths are).
pub fn inside(dir: &Path, p: &Path) -> bool {
    if cfg!(windows) {
        let (d, p) = (dir.to_string_lossy().to_lowercase().replace('\\', "/"), p.to_string_lossy().to_lowercase().replace('\\', "/"));
        p == d || p.starts_with(&format!("{}/", d.trim_end_matches('/')))
    } else {
        p.starts_with(dir)
    }
}

/// Where `p` really is: its deepest part that exists, with every link in it followed, then the
/// rest as written (parts that don't exist yet can't be links). `None` when an existing part
/// can't be followed, such as a link to nothing, since writing there would follow it.
pub fn real_path(p: &Path) -> Option<PathBuf> {
    let mut existing = p;
    let mut missing = Vec::new();
    while existing.symlink_metadata().is_err() {
        missing.push(existing.file_name()?);
        existing = existing.parent()?;
    }
    let mut real = std::fs::canonicalize(existing).ok()?;
    real.extend(missing.iter().rev());
    Some(real)
}

/// [`inside`], after following links: `p` is inside `dir` where the file system really puts
/// them both, so a link inside `dir` can't lead out of it. Only the real paths are compared: `p`
/// may already be partly resolved (`..` after a link) while `dir` is as written, and a `dir`
/// that sits behind a link (macOS's `/var` → `/private/var`) is still the same folder.
pub fn really_inside(dir: &Path, p: &Path) -> bool {
    matches!((real_path(dir), real_path(p)), (Some(d), Some(p)) if inside(&d, &p))
}

/// The other side of [`really_inside`], for places that must be kept out of: `p` may land in
/// `dir` as written, once links are followed (also links in `dir`'s own path, such as macOS's
/// `/etc` → `/private/etc`), or because a link in `p` can't be followed to tell.
pub fn may_reach(dir: &Path, p: &Path) -> bool {
    inside(dir, p)
        || match real_path(p) {
            Some(real) => inside(dir, &real) || real_path(dir).is_some_and(|d| inside(&d, &real)),
            None => true,
        }
}

/// How many of a picked folder's names are kept for the builder.
pub const START_FILES_SHOWN: usize = 40;

/// What a folder picked for a new project already holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", tag = "state")]
pub enum FolderState {
    /// Missing or empty: the project starts there as usual.
    Empty,
    /// Already a Craft Anything project.
    Project,
    /// The person's files: the first names (sorted, at most [`START_FILES_SHOWN`]) and how many.
    HasFiles { names: Vec<String>, count: usize },
}

/// What the builder's questions (`core_person_ask`) get.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Questions {
    /// Shown to the person as a card; the builder waits for the answer.
    Ask,
    /// Answered at once with "decide yourself and say what you chose".
    Decide,
}

/// A kind of builder action that asks for approval, which a project can decide about ahead of time
/// (`Manifest::approvals`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ActionKind {
    /// Reading websites and searching the web.
    Web,
    /// Commands outside the usual build commands.
    Commands,
    /// Changing files outside the project.
    OutsideFiles,
    /// Pushing to a git server or publishing anywhere (`git push`, `npm publish`, `gh pr create`…).
    Publish,
    /// Deleting anything outside the project or the temp folder.
    DeleteOutside,
    /// Changing the system, its settings or users, system files, or Craft Anything's own records.
    System,
    /// Tools with no rule of their own.
    OtherTools,
}

/// What an action of one [`ActionKind`] gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Approval {
    /// Done without asking.
    Allow,
    /// A card for the person, and the builder waits for the answer.
    Ask,
    /// Not done, without asking: the builder is told to find another way.
    Refuse,
}

fn generation_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": ["string", "null"],
        "minLength": 32,
        "maxLength": 32,
        "pattern": "^[0-9A-Fa-f]{32}$",
    })
}

/// `Manifest::approvals` in the published schema: only the kinds' names as keys, which a map's
/// own schema leaves open.
fn approvals_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
    let names: Vec<&str> = ACTION_KINDS.iter().map(|r| r.name).collect();
    schemars::json_schema!({
        "type": "object",
        "propertyNames": { "enum": names },
        "additionalProperties": generator.subschema_for::<Approval>(),
    })
}

/// One row of [`ACTION_KINDS`].
#[derive(Debug, Clone, Copy)]
pub struct KindRow {
    pub kind: ActionKind,
    /// Its name in tools and slash commands.
    pub name: &'static str,
    /// What it covers, as the builder is told when it's refused ("pushing or publishing anything").
    pub what: &'static str,
    /// What it gets when the project hasn't chosen, with Auto mode on and off.
    pub auto: Approval,
    pub manual: Approval,
}

/// Every kind. Auto mode lets through what can be undone and refuses the rest; without it,
/// everything but reading the web asks.
pub const ACTION_KINDS: &[KindRow] = &[
    KindRow { kind: ActionKind::Web, name: "web", what: "reading the web", auto: Approval::Allow, manual: Approval::Allow },
    KindRow { kind: ActionKind::Commands, name: "commands", what: "commands outside the usual build commands", auto: Approval::Allow, manual: Approval::Ask },
    KindRow { kind: ActionKind::OutsideFiles, name: "outside_files", what: "changing files outside the project", auto: Approval::Allow, manual: Approval::Ask },
    KindRow { kind: ActionKind::Publish, name: "publish", what: "pushing or publishing anything", auto: Approval::Refuse, manual: Approval::Ask },
    KindRow {
        kind: ActionKind::DeleteOutside,
        name: "delete_outside",
        what: "deleting anything outside the project or the temp folder",
        auto: Approval::Refuse,
        manual: Approval::Ask,
    },
    KindRow {
        kind: ActionKind::System,
        name: "system",
        what: "changing the system, its settings or users, system files, or Craft Anything's own records",
        auto: Approval::Refuse,
        manual: Approval::Ask,
    },
    KindRow {
        kind: ActionKind::OtherTools,
        name: "other_tools",
        what: "tools with no approval rule of their own",
        auto: Approval::Refuse,
        manual: Approval::Ask,
    },
];

impl ActionKind {
    fn row(self) -> Option<&'static KindRow> {
        ACTION_KINDS.iter().find(|r| r.kind == self)
    }

    /// Its name in tools and slash commands (`publish`).
    pub fn name(self) -> &'static str {
        self.row().map_or("", |r| r.name)
    }

    /// What it covers, in words for the builder.
    pub fn what(self) -> &'static str {
        self.row().map_or("", |r| r.what)
    }

    /// The kind named `name`, in any case.
    pub fn named(name: &str) -> Option<ActionKind> {
        ACTION_KINDS.iter().find(|r| r.name.eq_ignore_ascii_case(name)).map(|r| r.kind)
    }

    /// What it gets when the project hasn't chosen.
    pub fn default_in(self, auto_mode: bool) -> Approval {
        self.row().map_or(Approval::Ask, |r| if auto_mode { r.auto } else { r.manual })
    }
}

impl Approval {
    /// How much it holds back: allow, then ask, then refuse.
    pub fn strictness(self) -> u8 {
        match self {
            Approval::Allow => 0,
            Approval::Ask => 1,
            Approval::Refuse => 2,
        }
    }
}

impl Manifest {
    /// What an action of `kind` gets in this project.
    pub fn approval(&self, kind: ActionKind, auto_mode: bool) -> Approval {
        self.approvals.get(&kind).copied().unwrap_or_else(|| kind.default_in(auto_mode))
    }
}

/// What the files already in a picked folder are to a new project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ExistingFiles {
    /// The app itself: the builder edits them in place.
    Edit,
    /// Material to start from: the builder reads them and builds the app in app/ beside them.
    StartFrom,
}

/// What's already in `folder` under a name Craft Anything would keep its own files in (app/ too
/// when the app goes beside the person's files). A busy reservation is reported without waiting.
/// A project can start there only when it's empty.
pub fn clashes(folder: &Path, existing: ExistingFiles) -> Result<Vec<&'static str>, ToolError> {
    let terminal = terminal_for_inspection(folder)?;
    Ok(OWN_NAMES
        .iter()
        .copied()
        .chain((existing == ExistingFiles::StartFrom).then_some("app"))
        .filter(|name| !(terminal.is_some() && *name == "inbox") && std::fs::symlink_metadata(folder.join(name)).is_ok())
        .collect())
}

/// What `folder` holds, for starting a project there. A picker never waits for a busy reservation.
pub fn folder_state(folder: &Path) -> Result<FolderState, ToolError> {
    let terminal = terminal_for_inspection(folder)?;
    folder_state_except_reservation(folder, terminal.is_some())
}

fn terminal_for_inspection(folder: &Path) -> Result<Option<ProjectGuard>, ToolError> {
    if lifecycle::entry_exists(&folder.join(MANIFEST))? {
        return Ok(None);
    }
    match ProjectGuard::try_terminal_shell(folder) {
        Ok(guard) => Ok(Some(guard)),
        Err(error) if error.code == ErrorCode::TimedOut => Err(error),
        Err(_) => Ok(None),
    }
}

fn folder_state_except_reservation(folder: &Path, reserved: bool) -> Result<FolderState, ToolError> {
    if lifecycle::entry_exists(&folder.join(MANIFEST))? {
        return Ok(FolderState::Project);
    }
    let rd = match std::fs::read_dir(folder) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(FolderState::Empty),
        Err(e) => return Err(ToolError::io(folder.display(), e)),
    };
    let mut names = Vec::new();
    for entry in rd {
        let entry = entry.map_err(|error| ToolError::io(folder.display(), error))?;
        if !reserved || entry.file_name() != "inbox" {
            names.push(entry.file_name().to_string_lossy().into_owned());
        }
    }
    if names.is_empty() {
        return Ok(FolderState::Empty);
    }
    names.sort();
    let count = names.len();
    names.truncate(START_FILES_SHOWN);
    Ok(FolderState::HasFiles { names, count })
}

/// Picture types the builder agent can open and look at.
pub fn is_picture(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| ["png", "jpg", "jpeg", "webp", "gif"].contains(&e.to_ascii_lowercase().as_str()))
}

/// The pictures in `dir`, in the order they were added.
fn pictures_in(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_file() && is_picture(p)).collect();
    v.sort_by_key(|p| picture_number(p));
    v
}

/// Copy pictures into `dir` as picture-N.ext, numbering on from what's there. Files that aren't
/// PNG, JPEG, WebP or GIF are skipped; a picture over 20 MB is refused before anything is copied.
fn copy_pictures(dir: &Path, files: &[PathBuf], check: &dyn Fn() -> Result<(), ToolError>) -> Result<Vec<PathBuf>, ToolError> {
    // Check the whole list first: a mixed add must not leave the valid pictures half-copied when
    // one is too large.
    if let Some(f) = files.iter().find(|f| picture_too_large(f)) {
        return Err(attachment_refusal(f));
    }
    check()?;
    std::fs::create_dir_all(dir).map_err(|e| ToolError::io(dir.display(), e))?;
    let mut next = pictures_in(dir).iter().map(|p| picture_number(p)).max().unwrap_or(0);
    let mut added = Vec::new();
    for f in files {
        if !attachable_picture(f) {
            continue;
        }
        next += 1;
        let ext = f.extension().and_then(|e| e.to_str()).unwrap_or("png").to_ascii_lowercase();
        let to = dir.join(format!("picture-{next}.{ext}"));
        check()?;
        std::fs::copy(f, &to).map_err(|e| ToolError::io(to.display(), e))?;
        added.push(to);
    }
    Ok(added)
}

/// N in `picture-N.ext` (0 for anything else), for ordering and numbering.
fn picture_number(p: &Path) -> u32 {
    p.file_stem().and_then(|s| s.to_str()).and_then(|s| s.strip_prefix("picture-")).and_then(|n| n.parse().ok()).unwrap_or(0)
}

/// The most pixels a pasted picture may have (a 16K screen): more is refused before encoding.
const MAX_PASTED_PIXELS: u64 = 15360 * 8640;

/// The largest picture a message sends ([`copy_pictures`] refuses bigger files).
const MAX_PICTURE_BYTES: u64 = 20 * 1024 * 1024;

/// Whether the file starts the way a PNG, JPEG, GIF or WebP picture does, whatever its name says.
/// Reads its first bytes, so not while drawing.
pub fn picture_content(p: &Path) -> bool {
    use std::io::Read as _;
    let mut head = Vec::with_capacity(12);
    if std::fs::File::open(p).and_then(|f| f.take(12).read_to_end(&mut head)).is_err() {
        return false;
    }
    head.starts_with(b"\x89PNG\r\n\x1a\n")
        || head.starts_with(&[0xFF, 0xD8, 0xFF])
        || head.starts_with(b"GIF87a")
        || head.starts_with(b"GIF89a")
        || (head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WEBP".as_slice()))
}

/// Whether `p` is a picture larger than a message can take. Reads its size, so not while drawing.
pub fn picture_too_large(p: &Path) -> bool {
    is_picture(p) && p.metadata().is_ok_and(|m| m.is_file() && m.len() > MAX_PICTURE_BYTES)
}

/// A picture file a message can take: a picture ([`is_picture`]) of at most 20 MB. Reads its
/// size, so not while drawing.
pub fn attachable_picture(p: &Path) -> bool {
    is_picture(p) && p.metadata().is_ok_and(|m| m.is_file() && m.len() <= MAX_PICTURE_BYTES)
}

/// Video types a message can carry. The builder gets the file itself, not pictures of its frames
/// (nothing here decodes video).
pub fn is_video(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| ["mp4", "webm", "mov"].contains(&e.to_ascii_lowercase().as_str()))
}

/// The largest video a message sends ([`Workspace::add_attachments`] refuses bigger files).
pub const MAX_VIDEO_BYTES: u64 = 100 * 1024 * 1024;

/// What a message's attachment is, by its name: a picture the builder can look at, or a video it
/// gets as a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttachmentKind {
    Picture,
    Video,
}

impl AttachmentKind {
    /// The largest file of this kind a message takes.
    pub fn max_bytes(self) -> u64 {
        match self {
            AttachmentKind::Picture => MAX_PICTURE_BYTES,
            AttachmentKind::Video => MAX_VIDEO_BYTES,
        }
    }
}

/// A picture or a video, by its name; `None` for anything a message can't carry.
pub fn attachment_kind(p: &Path) -> Option<AttachmentKind> {
    if is_picture(p) {
        Some(AttachmentKind::Picture)
    } else if is_video(p) {
        Some(AttachmentKind::Video)
    } else {
        None
    }
}

/// Whether a message can carry this kind of file (a picture or a video), by its name.
pub fn is_attachment(p: &Path) -> bool {
    attachment_kind(p).is_some()
}

/// Whether `p` is a video larger than a message can take. Reads its size, so not while drawing.
pub fn video_too_large(p: &Path) -> bool {
    is_video(p) && p.metadata().is_ok_and(|m| m.is_file() && m.len() > MAX_VIDEO_BYTES)
}

/// A video file a message can take: a video ([`is_video`]) of at most 100 MB. Reads its size, so
/// not while drawing.
pub fn attachable_video(p: &Path) -> bool {
    is_video(p) && p.metadata().is_ok_and(|m| m.is_file() && m.len() <= MAX_VIDEO_BYTES)
}

/// Whether `p` is a picture or video larger than a message takes. Reads its size, so not while
/// drawing.
pub fn attachment_too_large(p: &Path) -> bool {
    picture_too_large(p) || video_too_large(p)
}

/// The refusal for an attachment over its kind's limit, naming the file and the limit.
fn attachment_refusal(p: &Path) -> ToolError {
    attachment_refusal_as(p, if is_video(p) { AttachmentKind::Video } else { AttachmentKind::Picture })
}

/// [`attachment_refusal`] for a file whose kind is already known.
fn attachment_refusal_as(p: &Path, kind: AttachmentKind) -> ToolError {
    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string());
    if kind == AttachmentKind::Video {
        ToolError::new(ErrorCode::OverLimit, format!("{name} can't be attached: a message takes videos up to 100 MB."))
            .with_remediation("Attach a shorter clip, or save it at a lower resolution.")
    } else {
        ToolError::new(ErrorCode::OverLimit, format!("{name} can't be attached: a message takes pictures up to 20 MB."))
            .with_remediation("Attach a smaller picture, or save it as a JPEG.")
    }
}

/// Opens an attachment for reading ([`Workspace::add_attachments`] opens the file itself; tests
/// put a stand-in reader there).
type OpenAttachment<'a> = dyn FnMut(&Path) -> Result<Box<dyn std::io::Read>, ToolError> + 'a;

/// Copy a message's pictures and videos into `dir` as picture-N.ext and video-N.ext, numbering on
/// from what's there, in the order given; other files are skipped. All or nothing: each file is
/// first copied to a temporary name in `dir`, read no further than its kind's limit (the file can
/// grow after its size was checked), and only once every copy has worked are they renamed.
/// On any failure what this call wrote is removed.
fn copy_attachments(dir: &Path, files: &[PathBuf], open: &mut OpenAttachment) -> Result<Vec<PathBuf>, ToolError> {
    // Refuse a file that is already too large before anything is written, by name.
    if let Some(f) = files.iter().find(|f| attachment_too_large(f)) {
        return Err(attachment_refusal(f));
    }
    let wanted: Vec<(&PathBuf, AttachmentKind)> =
        files.iter().filter_map(|f| attachment_kind(f).map(|k| (f, k))).filter(|(f, _)| f.metadata().is_ok_and(|m| m.is_file())).collect();
    if wanted.is_empty() {
        return Ok(Vec::new());
    }
    std::fs::create_dir_all(dir).map_err(|e| ToolError::io(dir.display(), e))?;
    let mut next_picture = pictures_in(dir).iter().map(|p| picture_number(p)).max().unwrap_or(0);
    let mut next_video = std::fs::read_dir(dir).into_iter().flatten().flatten().filter_map(|e| video_number(&e.path())).max().unwrap_or(0);
    let mut staged = Staged::default();
    for (f, kind) in wanted {
        let (prefix, next, fallback) = match kind {
            AttachmentKind::Picture => ("picture", &mut next_picture, "png"),
            AttachmentKind::Video => ("video", &mut next_video, "mp4"),
        };
        *next = next.saturating_add(1);
        let ext = f.extension().and_then(|e| e.to_str()).unwrap_or(fallback).to_ascii_lowercase();
        let to = dir.join(format!("{prefix}-{next}.{ext}"));
        let tmp = staged.reserve(dir)?;
        copy_capped(open(f)?, &tmp.1, f, kind)?;
        staged.files.push((tmp.0, to));
        staged.pending = None;
    }
    staged.commit()
}

/// N in `video-N.ext`, for numbering.
fn video_number(p: &Path) -> Option<u32> {
    p.file_stem().and_then(|s| s.to_str()).and_then(|s| s.strip_prefix("video-")).and_then(|n| n.parse().ok())
}

/// Copy `from` into the temporary file `to`, reading at most one byte past `kind`'s limit: a file
/// that turns out larger than its size said is refused like one that was too large to begin with.
fn copy_capped(from: Box<dyn std::io::Read>, mut to: &std::fs::File, source: &Path, kind: AttachmentKind) -> Result<(), ToolError> {
    use std::io::Read as _;
    let max = kind.max_bytes();
    let copied = std::io::copy(&mut from.take(max.saturating_add(1)), &mut to).map_err(|e| ToolError::io(source.display(), e))?;
    if copied > max {
        return Err(attachment_refusal_as(source, kind));
    }
    to.sync_all().map_err(|e| ToolError::io(source.display(), e))
}

/// The copies a call has written so far: temporary files and the names they get once every copy
/// has worked. Dropping it before [`Staged::commit`] removes them, so a failure leaves nothing.
#[derive(Default)]
struct Staged {
    /// (temporary file, final name), in the order attached.
    files: Vec<(PathBuf, PathBuf)>,
    /// Renamed already, removed again if a later rename fails.
    done: Vec<PathBuf>,
    /// The temporary file being written, not yet in `files`.
    pending: Option<PathBuf>,
}

impl Staged {
    /// A new, empty temporary file in `dir`, under a name no attachment has (starts with a dot).
    fn reserve(&mut self, dir: &Path) -> Result<(PathBuf, std::fs::File), ToolError> {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        for _ in 0..64 {
            let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let tmp = dir.join(format!(".attaching-{}-{n}", std::process::id()));
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp) {
                Ok(file) => {
                    self.pending = Some(tmp.clone());
                    return Ok((tmp, file));
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(ToolError::io(tmp.display(), e)),
            }
        }
        Err(ToolError::io(dir.display(), std::io::Error::new(std::io::ErrorKind::AlreadyExists, "could not reserve an unused temporary file")))
    }

    /// Give every copy its name. If one rename fails, the ones already renamed are removed too.
    fn commit(mut self) -> Result<Vec<PathBuf>, ToolError> {
        while !self.files.is_empty() {
            let (tmp, to) = self.files.remove(0);
            self.pending = Some(tmp.clone());
            if to.exists() {
                return Err(ToolError::io(to.display(), std::io::Error::new(std::io::ErrorKind::AlreadyExists, "another attachment took this name")));
            }
            std::fs::rename(&tmp, &to).map_err(|e| ToolError::io(to.display(), e))?;
            self.pending = None;
            self.done.push(to);
        }
        Ok(std::mem::take(&mut self.done))
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        let left = self.files.iter().map(|(tmp, _)| tmp).chain(&self.done).chain(&self.pending);
        for p in left {
            if let Err(e) = std::fs::remove_file(p)
                && e.kind() != std::io::ErrorKind::NotFound
            {
                log::warn!("couldn't remove {} after a failed attach: {e}", p.display());
            }
        }
    }
}

/// What the builder is told after a message's text: where its pictures are, so it opens them,
/// and where its videos are, said plainly to be files and not frames.
pub fn with_attachments(text: &str, files: &[PathBuf], root: &Path) -> String {
    let list = |kind: AttachmentKind| {
        files
            .iter()
            .filter(|p| attachment_kind(p) == Some(kind))
            .map(|p| p.strip_prefix(root).unwrap_or(p).display().to_string().replace('\\', "/"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let (pictures, videos) = (list(AttachmentKind::Picture), list(AttachmentKind::Video));
    let mut out = text.to_string();
    if !pictures.is_empty() {
        out.push_str(&format!("\n\nAttached pictures: {pictures}. Open each one with the Read tool; they show what the person means."));
    }
    if !videos.is_empty() {
        out.push_str(&format!(
            "\n\nAttached videos: {videos}. These are video files: you get the file, not pictures of its frames. \
             Watch one only if your tools can play video; otherwise work from the message, and say that you couldn't watch it."
        ));
    }
    out
}

/// Where pictures pasted from the clipboard wait until their message is sent: this person's own
/// cache folder (never a temp folder other users can read).
pub fn pasted_dir() -> PathBuf {
    dirs::cache_dir().or_else(|| dirs::home_dir().map(|h| h.join(".cache"))).unwrap_or_else(std::env::temp_dir).join("Craft Anything").join("pasted")
}

/// Save a picture pasted from the clipboard (8-bit RGBA, `width`×`height`) as `pasted-<time>-<n>.png`
/// in `dir`, readable only by this person, where it waits until its message is sent (which
/// copies it into the project). Pastes from earlier days are cleared out first, except those in
/// `keep` (still attached to a draft or a message).
pub fn save_pasted_picture(dir: &Path, width: u32, height: u32, rgba: Vec<u8>, keep: &[PathBuf]) -> Result<PathBuf, ToolError> {
    let pixels = u64::from(width).saturating_mul(u64::from(height));
    if pixels == 0 || pixels > MAX_PASTED_PIXELS {
        return Err(ToolError::new(ErrorCode::OverLimit, format!("the pasted picture is {width}×{height}; at most a 16K screen fits")));
    }
    if pixels.checked_mul(4) != Some(rgba.len() as u64) {
        return Err(ToolError::invalid("the pasted picture's pixels don't match its size"));
    }
    // Encoded against the limit, so a picture that won't fit never takes a second copy's memory.
    let image = crate::tools::web_common::Image { width, height, rgba };
    let max = usize::try_from(MAX_PICTURE_BYTES).unwrap_or(usize::MAX);
    let Some(png) = crate::tools::web_common::encode_png_within(&image, max)? else {
        return Err(ToolError::new(ErrorCode::OverLimit, "the pasted picture is over 20 MB as a PNG; a message takes pictures up to 20 MB")
            .with_remediation("Paste a smaller part of the screen, or save it as a JPEG and attach the file."));
    };
    std::fs::create_dir_all(dir).map_err(|e| ToolError::io(dir.display(), e))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    forget_old_pastes(dir, keep);
    // The counter makes the name unique within this process, so a paste never reuses a name that
    // forget_old_pastes just freed in the same millisecond; create_new still guards two app copies.
    let ms = now_ms();
    let c = next_counter();
    let mut n = 1u32;
    let path = loop {
        let path = if n == 1 { dir.join(format!("pasted-{ms}-{c}.png")) } else { dir.join(format!("pasted-{ms}-{c}-{n}.png")) };
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(_) => break path,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && n < 1000 => n = n.saturating_add(1),
            Err(e) => return Err(ToolError::io(path.display(), e)),
        }
    };
    craft_anything_platform::fs::write_atomic_private(&path, &png)?;
    Ok(path)
}

/// Remove pastes over a day old from `dir` (only ours: `pasted-….png`), except those in `keep`.
fn forget_old_pastes(dir: &Path, keep: &[PathBuf]) {
    let day = std::time::Duration::from_secs(24 * 60 * 60);
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        let ours = p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("pasted-") && n.ends_with(".png"));
        let old = e.metadata().ok().and_then(|m| m.modified().ok()).and_then(|t| t.elapsed().ok()).is_some_and(|age| age > day);
        if ours && old && !keep.contains(&p) {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// The default projects folder: `Documents/Craft Anything`, else `~/Craft Anything`.
pub fn default_projects_dir() -> PathBuf {
    dirs::document_dir().or_else(dirs::home_dir).unwrap_or_else(|| PathBuf::from(".")).join("Craft Anything")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_takes_picture_files_up_to_20_mb() {
        let dir = tempfile::tempdir().unwrap();
        let small = dir.path().join("small.png");
        std::fs::write(&small, b"png").unwrap();
        let big = dir.path().join("big.PNG");
        std::fs::File::create(&big).unwrap().set_len(MAX_PICTURE_BYTES + 1).unwrap();
        let exact = dir.path().join("exact.png");
        std::fs::File::create(&exact).unwrap().set_len(MAX_PICTURE_BYTES).unwrap();
        let text = dir.path().join("notes.txt");
        std::fs::write(&text, b"hi").unwrap();
        let folder = dir.path().join("folder.png");
        std::fs::create_dir(&folder).unwrap();
        assert!(attachable_picture(&small));
        for no in [&big, &text, &folder, &dir.path().join("gone.png")] {
            assert!(!attachable_picture(no), "{}", no.display());
        }
        assert!(picture_too_large(&big));
        assert!(attachable_picture(&exact));
        assert!(!picture_too_large(&exact), "exactly 20 MB is allowed");
        assert!(!picture_too_large(&small));
        let attachments = dir.path().join("attachments");
        let err = copy_pictures(&attachments, &[small, big], &|| Ok(())).unwrap_err();
        assert_eq!(err.code, ErrorCode::OverLimit, "{err:?}");
        assert!(!attachments.join("picture-1.png").exists(), "nothing is copied before the refusal");
    }

    #[test]
    fn an_oversized_picture_is_refused_by_references_and_attachments() {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::create(dir.path(), "Game", "Copy it", TargetRef::None).unwrap();
        let small = dir.path().join("small.png");
        std::fs::write(&small, b"png").unwrap();
        let big = dir.path().join("big.png");
        std::fs::File::create(&big).unwrap().set_len(MAX_PICTURE_BYTES + 1).unwrap();

        let err = ws.add_references(&[small, big.clone()]).unwrap_err();
        assert_eq!(err.code, ErrorCode::OverLimit, "{err:?}");
        assert!(ws.references().is_empty(), "nothing is copied before the refusal");

        let err = ws.add_attachments(&[big]).unwrap_err();
        assert_eq!(err.code, ErrorCode::OverLimit, "{err:?}");
        assert!(!ws.attachments_dir().join("picture-1.png").exists());
    }

    #[cfg(unix)]
    #[test]
    fn reference_copies_recheck_a_nested_projects_retained_reservation() {
        for replace in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let parent = Workspace::create(dir.path(), "Parent", "Build a site", TargetRef::None).unwrap();
            let root = parent.app_dir().join("child");
            let child = Workspace::create_at(&root, "Child", "Build another site", TargetRef::None, None).unwrap();
            let picture = dir.path().join("source.png");
            std::fs::write(&picture, b"picture bytes").unwrap();
            let guard = child.reserve().unwrap();
            assert_eq!(parent.clone().delete().unwrap_err().code, ErrorCode::TimedOut);
            // A nonparticipating external remover can still change the namespace. Keep the
            // before-write identity checks as well as coordinating Craft's own deletions.
            std::fs::remove_dir_all(&parent.root).unwrap();
            assert!(!root.exists());
            let replacement = replace.then(|| Workspace::create_at(&root, "Replacement", "Keep this project", TargetRef::None, None).unwrap());
            let before = replacement.as_ref().map(|ws| std::fs::read(ws.root.join(MANIFEST)).unwrap());
            let error = copy_pictures(&child.reference_dir(), &[picture], &|| guard.check(child.identity()?)).unwrap_err();
            assert_eq!(error.code, ErrorCode::FileChanged);
            assert!(!child.reference_dir().exists(), "a delayed copy must not recreate reference/ or put pictures in a replacement");
            if let Some(before) = before {
                assert_eq!(std::fs::read(root.join(MANIFEST)).unwrap(), before);
            } else {
                assert!(!root.exists(), "the deleted child directory stays absent");
            }
        }
    }

    #[test]
    fn nested_picture_writes_and_parent_deletion_reserve_each_other() {
        for late_parent in [true, false] {
            let directory = tempfile::tempdir().unwrap();
            let root = directory.path().join("parent");
            std::fs::create_dir(&root).unwrap();
            let mut parent = (!late_parent).then(|| Workspace::create_at(&root, "Parent", "Keep the child while it writes", TargetRef::None, None).unwrap());
            let app = root.join("app");
            std::fs::create_dir(&app).unwrap();
            std::fs::write(app.join(MANIFEST), br#"{"fixture": true}"#).unwrap();
            let child = Workspace::create_at(&app.join("child"), "Child", "Keep my pictures", TargetRef::None, None).unwrap();
            let picture = directory.path().join("source.png");
            std::fs::write(&picture, b"picture bytes").unwrap();
            let guard = child.reserve().unwrap();
            if late_parent {
                // The parent's fresh directory existed before its reservation was published.
                // This child operation therefore has no ancestor lock to protect it.
                let manifest = Manifest::new("Parent", "Keep the existing child operation", TargetRef::None).unwrap();
                let preparing = ProjectGuard::prepare(&root, &manifest).unwrap();
                parent = Some(Workspace::publish(root.clone(), manifest, preparing).unwrap());
            }
            let parent = parent.unwrap();
            let record_path = parent.inbox_dir().join(lifecycle::RECORD);
            let before = std::fs::read(&record_path).unwrap();
            let deletion_waits = || {
                let error = parent.clone().delete().expect_err("a parent deletion must wait for the nested picture write");
                assert_eq!(error.code, ErrorCode::TimedOut);
                assert_eq!(std::fs::read(&record_path).unwrap(), before, "a blocked deletion must not terminate the parent");
            };
            // Try the real deletion after each identity check, immediately before mkdir/copy.
            let copied = copy_pictures(&child.reference_dir(), std::slice::from_ref(&picture), &|| {
                guard.check(child.identity()?)?;
                deletion_waits();
                Ok(())
            })
            .unwrap();
            assert_eq!(std::fs::read(&copied[0]).unwrap(), b"picture bytes");
            let attached = copy_attachments(&child.attachments_dir(), std::slice::from_ref(&picture), &mut |path| {
                deletion_waits();
                open_regular_file(path).map(|(file, _)| Box::new(file) as Box<dyn std::io::Read>)
            })
            .unwrap();
            assert_eq!(std::fs::read(&attached[0]).unwrap(), b"picture bytes");
            drop(guard);

            // In the other order, the parent's exclusive deletion excludes both public APIs.
            parent
                .delete_using(|path| {
                    if path == root.join("app") {
                        assert_eq!(child.add_references(std::slice::from_ref(&picture)).unwrap_err().code, ErrorCode::TimedOut);
                        assert_eq!(child.add_attachments(std::slice::from_ref(&picture)).unwrap_err().code, ErrorCode::TimedOut);
                    }
                    Ok(())
                })
                .unwrap();
            assert!(!app.exists(), "ordinary craft.json fixtures do not make the app undeletable");
            assert_eq!(child.add_references(std::slice::from_ref(&picture)).unwrap_err().code, ErrorCode::FileChanged);
            assert_eq!(child.add_attachments(std::slice::from_ref(&picture)).unwrap_err().code, ErrorCode::FileChanged);
            assert!(!child.root.exists(), "a delayed picture write must not recreate the deleted child");
        }
    }

    #[test]
    fn an_unowned_lock_name_does_not_claim_an_app_but_lifecycle_records_still_do() {
        let directory = tempfile::tempdir().unwrap();
        let parent = Workspace::create(directory.path(), "Parent", "Build an app", TargetRef::None).unwrap();
        let app_inbox = parent.app_dir().join("inbox");
        std::fs::create_dir_all(&app_inbox).unwrap();
        let foreign_lock = app_inbox.join(lifecycle::LOCK);
        std::fs::write(&foreign_lock, b"the application's own lock").unwrap();
        let child = Workspace::create_at(&parent.app_dir().join("child"), "Child", "Save my project", TargetRef::None, None).unwrap();
        child.save().expect("an application lock name must not block a nested project save");
        assert_eq!(std::fs::read(&foreign_lock).unwrap(), b"the application's own lock");
        parent.clone().delete().expect("an application lock name must not block parent deletion");
        assert!(!parent.app_dir().exists());

        for record in [
            br#"{"#.as_slice(),
            br#"{"kind":"craft-anything-project-lifecycle","version":2,"generation":null,"created_ms":1,"app_in_root":false,"state":"active"}"#.as_slice(),
        ] {
            let directory = tempfile::tempdir().unwrap();
            let parent = Workspace::create(directory.path(), "Parent", "Keep uncertain metadata", TargetRef::None).unwrap();
            let app_inbox = parent.app_dir().join("inbox");
            std::fs::create_dir_all(&app_inbox).unwrap();
            std::fs::write(app_inbox.join(lifecycle::LOCK), b"").unwrap();
            std::fs::write(app_inbox.join(lifecycle::RECORD), record).unwrap();
            let before = std::fs::read(parent.inbox_dir().join(lifecycle::RECORD)).unwrap();
            assert!(parent.clone().delete().is_err(), "an unrecognized lifecycle record must still block deletion");
            assert_eq!(std::fs::read(app_inbox.join(lifecycle::RECORD)).unwrap(), record);
            assert_eq!(std::fs::read(parent.inbox_dir().join(lifecycle::RECORD)).unwrap(), before);
        }
    }

    #[test]
    fn a_message_takes_mp4_webm_and_mov_videos_up_to_100_mb() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str, len: u64| {
            let p = dir.path().join(name);
            std::fs::File::create(&p).unwrap().set_len(len).unwrap();
            p
        };
        let (mp4, webm, mov) = (file("a.mp4", 10), file("b.WEBM", 10), file("c.Mov", 10));
        let exact = file("exact.mp4", MAX_VIDEO_BYTES);
        let big = file("big.mp4", MAX_VIDEO_BYTES + 1);
        for yes in [&mp4, &webm, &mov, &exact] {
            assert!(attachable_video(yes), "{}", yes.display());
            assert_eq!(attachment_kind(yes), Some(AttachmentKind::Video));
        }
        for other in [file("d.mkv", 10), file("e.avi", 10), file("f.txt", 10)] {
            assert_eq!(attachment_kind(&other), None, "{}", other.display());
            assert!(!attachable_video(&other));
        }
        assert_eq!(attachment_kind(&file("g.png", 10)), Some(AttachmentKind::Picture));
        assert!(video_too_large(&big) && attachment_too_large(&big));
        assert!(!attachable_video(&big));
        assert!(!video_too_large(&exact), "exactly 100 MB is allowed");
        // A video's limit isn't a picture's: 30 MB is fine for a video.
        let mid = file("mid.mov", 30 * 1024 * 1024);
        assert!(!attachment_too_large(&mid));
        assert!(attachment_too_large(&file("mid.png", 30 * 1024 * 1024)));
    }

    #[test]
    fn a_messages_videos_are_kept_in_attachments_beside_its_pictures() {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::create(dir.path(), "App", "Make it", TargetRef::None).unwrap();
        let src = dir.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        for f in ["bug.MP4", "look.png", "again.webm", "notes.txt"] {
            std::fs::write(src.join(f), "x").unwrap();
        }
        let files: Vec<PathBuf> = ["bug.MP4", "look.png", "notes.txt", "again.webm"].iter().map(|f| src.join(f)).collect();
        let got = ws.add_attachments(&files).unwrap();
        let a = ws.attachments_dir();
        assert_eq!(got, vec![a.join("video-1.mp4"), a.join("picture-1.png"), a.join("video-2.webm")], "in the order attached");
        assert!(got.iter().all(|p| p.is_file()));
        // A second message numbers on.
        assert_eq!(ws.add_attachments(&[src.join("again.webm")]).unwrap(), vec![a.join("video-3.webm")]);

        // A video over 100 MB refuses the whole message before its picture is copied.
        let big = src.join("long.mov");
        std::fs::File::create(&big).unwrap().set_len(MAX_VIDEO_BYTES + 1).unwrap();
        let err = ws.add_attachments(&[src.join("look.png"), big]).unwrap_err();
        assert_eq!(err.code, ErrorCode::OverLimit, "{err:?}");
        assert!(err.message.contains("long.mov") && err.message.contains("videos up to 100 MB"), "{}", err.message);
        assert!(!a.join("picture-2.png").exists(), "nothing is copied before the refusal");
    }

    /// Every name in `dir`, temporary copies included.
    fn names_in(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }

    #[test]
    fn a_video_that_grows_past_100_mb_after_its_size_check_is_refused_while_copying() {
        let dir = tempfile::tempdir().unwrap();
        let attachments = dir.path().join("attachments");
        let src = dir.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        let (pic, vid) = (src.join("look.png"), src.join("clip.mp4"));
        std::fs::write(&pic, "x").unwrap();
        std::fs::write(&vid, "small").unwrap();
        assert!(!attachment_too_large(&vid), "it passes the size check");
        // Between the check and the copy, the video grows to one byte over the limit.
        let mut open = |p: &Path| {
            if p == vid {
                std::fs::OpenOptions::new().write(true).open(p).unwrap().set_len(MAX_VIDEO_BYTES + 1).unwrap();
            }
            open_regular_file(p).map(|(f, _)| Box::new(f) as Box<dyn std::io::Read>)
        };
        let err = copy_attachments(&attachments, &[pic.clone(), vid.clone()], &mut open).unwrap_err();
        assert_eq!(err.code, ErrorCode::OverLimit, "{err:?}");
        assert!(err.message.contains("clip.mp4") && err.message.contains("videos up to 100 MB"), "{}", err.message);
        assert_eq!(names_in(&attachments), Vec::<String>::new(), "neither the picture nor a part of the video is kept");

        // Exactly the limit is still copied whole.
        std::fs::OpenOptions::new().write(true).open(&vid).unwrap().set_len(MAX_VIDEO_BYTES).unwrap();
        let mut open = |p: &Path| open_regular_file(p).map(|(f, _)| Box::new(f) as Box<dyn std::io::Read>);
        let got = copy_attachments(&attachments, &[vid], &mut open).unwrap();
        assert_eq!(got, vec![attachments.join("video-1.mp4")]);
        assert_eq!(std::fs::metadata(&got[0]).unwrap().len(), MAX_VIDEO_BYTES);
        assert_eq!(names_in(&attachments), ["video-1.mp4"]);
    }

    /// Gives a few bytes, then fails, as a disk or a network share can partway through a read.
    struct FailsPartway(bool);

    impl std::io::Read for FailsPartway {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if std::mem::replace(&mut self.0, true) {
                return Err(std::io::Error::other("the drive went away"));
            }
            let n = buf.len().min(3);
            buf[..n].fill(b'x');
            Ok(n)
        }
    }

    #[test]
    fn a_failure_on_the_second_file_leaves_attachments_as_they_were() {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::create(dir.path(), "App", "Make it", TargetRef::None).unwrap();
        let a = ws.attachments_dir();
        let src = dir.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        for f in ["one.png", "two.mp4", "three.png"] {
            std::fs::write(src.join(f), "x").unwrap();
        }
        // An earlier message's picture stays.
        assert_eq!(ws.add_attachments(&[src.join("one.png")]).unwrap(), vec![a.join("picture-1.png")]);

        let files: Vec<PathBuf> = ["one.png", "two.mp4", "three.png"].iter().map(|f| src.join(f)).collect();
        let mut opened = 0;
        let mut open = |p: &Path| -> Result<Box<dyn std::io::Read>, ToolError> {
            opened += 1;
            if opened == 2 { Ok(Box::new(FailsPartway(false))) } else { open_regular_file(p).map(|(f, _)| Box::new(f) as Box<dyn std::io::Read>) }
        };
        let err = copy_attachments(&a, &files, &mut open).unwrap_err();
        assert_eq!(err.code, ErrorCode::FileError, "{err:?}");
        assert!(err.message.contains("two.mp4"), "the error names the file: {}", err.message);
        assert_eq!(opened, 2, "the third file isn't read after the second failed");
        assert_eq!(names_in(&a), ["picture-1.png"], "the first file's copy and the second's partial copy are gone");

        // Sent again once it can be read, it numbers on from what's kept.
        let got = ws.add_attachments(&files).unwrap();
        assert_eq!(got, vec![a.join("picture-2.png"), a.join("video-1.mp4"), a.join("picture-3.png")]);
        assert_eq!(names_in(&a), ["picture-1.png", "picture-2.png", "picture-3.png", "video-1.mp4"]);
    }

    #[test]
    fn the_builder_is_told_an_attached_video_is_a_file_not_frames() {
        let root = Path::new("/p");
        let pic = root.join("attachments/picture-1.png");
        let vid = root.join("attachments/video-1.mp4");
        assert_eq!(with_attachments("Fix it", &[], root), "Fix it");
        let only_pictures = with_attachments("Fix it", std::slice::from_ref(&pic), root);
        assert_eq!(only_pictures, "Fix it\n\nAttached pictures: attachments/picture-1.png. Open each one with the Read tool; they show what the person means.");
        let both = with_attachments("Fix it", &[vid.clone(), pic], root);
        assert!(both.contains("Attached pictures: attachments/picture-1.png."), "{both}");
        assert!(both.contains("Attached videos: attachments/video-1.mp4."), "{both}");
        assert!(both.contains("you get the file, not pictures of its frames"), "{both}");
        assert!(!both.contains("Attached pictures: attachments/video-1.mp4"), "a video isn't listed as a picture: {both}");
    }

    #[test]
    fn a_picture_is_told_by_its_first_bytes_not_its_name() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str, bytes: &[u8]| {
            let p = dir.path().join(name);
            std::fs::write(&p, bytes).unwrap();
            p
        };
        for yes in [
            file("a.png", b"\x89PNG\r\n\x1a\n...."),
            file("b.jpg", &[0xFF, 0xD8, 0xFF, 0xE0]),
            file("c.gif", b"GIF89a.."),
            file("d.webp", b"RIFF\x10\0\0\0WEBPVP8 "),
            file("e.png", &[0xFF, 0xD8, 0xFF, 0xDB]),
        ] {
            assert!(picture_content(&yes), "{}", yes.display());
        }
        for no in [file("f.png", b"png"), file("g.webp", b"RIFF\0\0\0\0WAVE"), file("h.png", b""), dir.path().join("gone.png")] {
            assert!(!picture_content(&no), "{}", no.display());
        }
    }

    #[test]
    fn a_pasted_picture_is_saved_as_a_png_and_bad_sizes_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let p = save_pasted_picture(dir.path(), 2, 1, vec![255, 0, 0, 255, 0, 255, 0, 255], &[]).unwrap();
        assert!(is_picture(&p));
        let bytes = std::fs::read(&p).unwrap();
        assert_eq!(crate::tools::web_common::png_dimensions(&bytes).unwrap(), (2, 1));
        let second = save_pasted_picture(dir.path(), 2, 1, vec![0; 8], &[]).unwrap();
        assert_ne!(p, second, "two pastes in one millisecond don't overwrite each other");
        assert!(save_pasted_picture(dir.path(), 2, 2, vec![0; 8], &[]).is_err(), "pixels that don't match the size");
        assert!(save_pasted_picture(dir.path(), 0, 0, Vec::new(), &[]).is_err());
        assert!(save_pasted_picture(dir.path(), u32::MAX, u32::MAX, Vec::new(), &[]).is_err());
        assert_eq!(pictures_in(dir.path()).len(), 2, "fresh pastes are kept");
        // A day later, a paste clears out old ones, but not one still attached somewhere.
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 24 * 60 * 60);
        for f in [&p, &second] {
            std::fs::File::options().write(true).open(f).unwrap().set_modified(old).unwrap();
        }
        let third = save_pasted_picture(dir.path(), 2, 1, vec![0; 8], std::slice::from_ref(&second)).unwrap();
        // In the same millisecond as the first, the third takes the name its removal freed.
        assert!((third == p || !p.exists()) && second.exists() && third.exists());
        assert_ne!(std::fs::read(&third).ok(), Some(bytes), "the first paste is gone");
        let mut names: Vec<_> = std::fs::read_dir(dir.path()).unwrap().flatten().map(|e| e.file_name()).collect();
        names.sort();
        assert_eq!(names.len(), 2, "no temp files left behind: {names:?}");
    }

    #[test]
    fn a_projects_usage_adds_up_across_runs_and_a_newer_file_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(ProjectUsage::read(dir.path()), UsageRead::None, "nothing yet");
        for cost in [Some(1.25), None, Some(f64::NAN), Some(2.0)] {
            ProjectUsage::update(dir.path(), |u| {
                u.work_ms += 1_000;
                u.add_turn(100, 10, cost, true);
            })
            .unwrap();
        }
        let u = ProjectUsage::read(dir.path()).known().unwrap();
        assert_eq!((u.version, u.work_ms, u.tokens(), u.cost_usd, u.priced), (USAGE_VERSION, 4_000, 440, 3.25, true));
        std::fs::write(dir.path().join(USAGE_FILE), r#"{"version": 99, "work_ms": 5}"#).unwrap();
        assert!(ProjectUsage::update(dir.path(), |u| u.work_ms = 0).is_err());
        assert_eq!(ProjectUsage::read(dir.path()).known().unwrap().work_ms, 5, "read as far as it's known, never written over");
    }

    /// The latest run's tally is kept in usage.json, so the Try again line survives a restart; a
    /// version 2 record has no run to show and comes forward with an empty one.
    #[test]
    fn a_usage_record_keeps_the_last_runs_tally() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(
            root.join(USAGE_FILE),
            br#"{"version":3,"input_tokens":17,"output_tokens":9,"last_run":{"turns":1,"input_tokens":17,"output_tokens":9,"tokens_incomplete":false,"cost_usd":0.25,"api_billed_usd":0.25,"priced":true,"unpriced":false}}"#,
        )
        .unwrap();
        let v = serde_json::to_value(ProjectUsage::read(root).known().unwrap()).unwrap();
        assert_eq!((v["last_run"]["turns"].as_u64(), v["last_run"]["attempt"].as_u64()), (Some(1), Some(0)), "a tally from before attempts keeps no id: {v}");

        std::fs::write(root.join(USAGE_FILE), br#"{"version":2,"work_ms":8,"restarted":true}"#).unwrap();
        let upgraded = ProjectUsage::read(root).known().unwrap();
        assert_eq!(upgraded.version, USAGE_VERSION);
        assert!(upgraded.last_run.is_none(), "an older record has no run to show");
        assert!(upgraded.restarted, "the version 2 field is kept");
    }

    /// One run keeps its attempt id across every save, and a new attempt gets a new one, so the
    /// UI can match a live tally to the saved record it belongs to.
    #[test]
    fn a_run_keeps_its_attempt_id_across_saves_and_a_new_attempt_gets_a_new_one() {
        let dir = tempfile::tempdir().unwrap();
        let first =
            ProjectUsage::update(dir.path(), |u| u.add_run_turn(10, 5, false, Some(0.25), false, true)).unwrap().expect("the first turn starts an attempt");
        assert_eq!(ProjectUsage::read(dir.path()).known().unwrap().last_run_attempt(), Some(first));

        let same = ProjectUsage::update(dir.path(), |u| u.add_run_turn(7, 2, true, None, false, false)).unwrap();
        assert_eq!(same, Some(first), "a later turn in the same run keeps its attempt");
        let question = ProjectUsage::update(dir.path(), |u| u.add_turn(100, 50, Some(0.1), false)).unwrap();
        assert_eq!(question, Some(first), "a question doesn't start a new attempt");

        let next = ProjectUsage::update(dir.path(), |u| u.add_run_turn(1, 1, false, None, false, true)).unwrap().expect("a new attempt gets an id");
        assert!(next > first, "a new attempt is distinct: {next} after {first}");
        let saved = ProjectUsage::read(dir.path()).known().unwrap();
        assert_eq!(saved.last_attempt, next);
        assert_eq!(saved.last_run.as_ref().map(|run| (run.attempt, run.turns)), Some((next, 1)));
    }

    /// A tally installed directly with an id can't make the next attempt go backwards.
    #[test]
    fn a_directly_installed_attempt_raises_the_next_id() {
        let mut u = ProjectUsage { last_run: Some(RunUsage { attempt: 7, ..RunUsage::default() }), ..ProjectUsage::default() };
        assert_eq!(u.run_tally().attempt, 7);
        assert_eq!(u.last_attempt, 7);
        u.last_run = None;
        assert_eq!(u.run_tally().attempt, 8, "the next attempt follows the installed one");
    }

    /// Clearing a tally that was installed through `update` keeps the highest id it carried, so a
    /// later attempt can't reuse one an earlier record showed.
    #[test]
    fn clearing_a_tally_installed_through_update_keeps_its_attempt() {
        let dir = tempfile::tempdir().unwrap();
        let installed =
            ProjectUsage::update(dir.path(), |u| u.last_run = Some(RunUsage { attempt: 7, ..RunUsage::default() })).unwrap().expect("the installed attempt");
        assert_eq!(installed, 7);

        ProjectUsage::update(dir.path(), |u| u.last_run = None).unwrap();
        let cleared = ProjectUsage::read(dir.path()).known().unwrap();
        assert!(cleared.last_run.is_none(), "the tally is cleared");
        assert_eq!(cleared.last_attempt, 7, "the id it carried is kept");

        let next = ProjectUsage::update(dir.path(), |u| u.add_run_turn(1, 1, false, None, false, true)).unwrap().expect("the next attempt gets an id");
        assert_eq!(next, 8, "the next attempt follows the cleared one");
    }

    /// A build turn is part of the latest run; a question's turn is only a project total.
    #[test]
    fn a_build_turn_updates_the_last_run_but_a_question_does_not() {
        let mut u = ProjectUsage::default();
        u.add_run_turn(10, 5, false, Some(0.4), false, true);
        let run = u.last_run.as_ref().expect("the build turn starts a run");
        assert_eq!((run.turns, run.tokens(), run.cost_usd), (1, 15, 0.4));

        u.add_turn(100, 50, Some(1.0), false);
        assert_eq!(u.last_run.as_ref().map(RunUsage::tokens), Some(15), "a question is not part of the build's line");
        assert_eq!(u.tokens(), 165, "the project totals include both");

        u.add_run_turn(2, 3, true, None, false, false);
        let run = u.last_run.as_ref().unwrap();
        assert_eq!((run.turns, run.tokens()), (2, 20));
        assert!(run.tokens_incomplete && run.unpriced, "the second turn's unknown use is said: {run:?}");
        assert_eq!(run.as_project_usage().tokens(), 20);

        let mut stale = ProjectUsage::default();
        stale.add_turn(100, 50, Some(1.0), false);
        stale.last_run = Some(RunUsage { turns: 3, input_tokens: 90, output_tokens: 30, ..RunUsage::default() });
        stale.add_run_turn(7, 2, false, Some(0.1), false, true);
        let run = stale.last_run.as_ref().unwrap();
        assert_eq!((run.turns, run.tokens()), (1, 9), "the first turn replaces the previous run's tally, not appends to it");
        assert_eq!(stale.tokens(), 159, "project totals stay cumulative");
    }

    /// An unreadable usage.json is unknown, never zeros, and a run doesn't write over it.
    #[test]
    fn an_unreadable_usage_file_is_unknown_and_left_alone() {
        let unreadable = |root: &Path, why: &str| {
            assert_eq!(ProjectUsage::read(root), UsageRead::Unreadable, "{why}");
            assert!(ProjectUsage::read(root).known().is_none(), "{why}");
            assert!(ProjectUsage::update(root, |u| u.add_turn(1, 1, Some(1.0), false)).is_err(), "{why}");
        };
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(USAGE_FILE);
        for bytes in [&b"{ not json"[..], b"", b"null", b"\xff\xfe"] {
            std::fs::write(&file, bytes).unwrap();
            unreadable(dir.path(), &format!("{bytes:?}"));
            assert_eq!(std::fs::read(&file).unwrap(), bytes, "the bytes are left as they were");
        }

        // A folder where the file should be.
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(USAGE_FILE)).unwrap();
        unreadable(dir.path(), "a folder");
        assert!(dir.path().join(USAGE_FILE).is_dir());

        // Too big to be a real one.
        let dir = tempfile::tempdir().unwrap();
        std::fs::File::create(dir.path().join(USAGE_FILE)).unwrap().set_len(MAX_USAGE_BYTES + 1).unwrap();
        unreadable(dir.path(), "too big");

        // A file it may not read.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join(USAGE_FILE);
            std::fs::write(&file, br#"{"version":1,"cost_usd":2.0}"#).unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
            // Root reads it anyway; the case only means something where the permission holds.
            if std::fs::read(&file).is_err() {
                unreadable(dir.path(), "no read permission");
            }
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        }

        // A readable one is known, with the fields it has.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(USAGE_FILE), br#"{"version":1,"cost_usd":2.0,"priced":true}"#).unwrap();
        let UsageRead::Known(u) = ProjectUsage::read(dir.path()) else { panic!("a readable file is known") };
        assert_eq!((u.cost_usd, u.priced), (2.0, true));
    }

    /// R5.3: an unreadable usage.json stopped every count. Setting it aside keeps it and starts a
    /// record that counts again, marked as leaving out what came before; a readable one is kept.
    #[test]
    fn an_unreadable_usage_file_is_set_aside_and_counting_starts_again() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert!(ProjectUsage::reset(root).is_err(), "no file: nothing to set aside");
        assert!(!root.join(USAGE_SET_ASIDE).exists());

        std::fs::write(root.join(USAGE_FILE), b"{ not json").unwrap();
        let refused = ProjectUsage::update(root, |u| u.work_ms = 1).unwrap_err();
        assert!(refused.remediation.as_deref().is_some_and(|r| r.contains(crate::tools::project_tools::USAGE_RESET_TOOL)), "{refused:?}");

        assert_eq!(ProjectUsage::reset(root).unwrap(), root.join(USAGE_SET_ASIDE));
        assert_eq!(std::fs::read(root.join(USAGE_SET_ASIDE)).unwrap(), b"{ not json", "kept as it was");
        let fresh = ProjectUsage::read(root).known().unwrap();
        assert!(fresh.restarted && fresh.tokens_incomplete && !fresh.priced && fresh.work_ms == 0, "{fresh:?}");
        assert!(fresh.last_attempt > 0, "a restarted record starts with a fresh attempt floor: {fresh:?}");
        ProjectUsage::update(root, |u| {
            u.work_ms += 1_000;
            u.add_turn(100, 10, Some(0.4), false);
        })
        .unwrap();
        let u = ProjectUsage::read(root).known().unwrap();
        assert_eq!((u.work_ms, u.tokens(), u.cost_usd, u.restarted), (1_000, 110, 0.4, true), "counted again, still marked");
        let floor = fresh.last_attempt;
        let attempt = ProjectUsage::update(root, |u| u.add_run_turn(1, 1, false, None, false, true)).unwrap().expect("the next attempt gets an id");
        assert_eq!(attempt, floor.saturating_add(1), "a new run follows the reset's floor, not an old id");

        // A readable record is never set aside, and an earlier set-aside one is never replaced.
        let before = std::fs::read(root.join(USAGE_FILE)).unwrap();
        assert!(ProjectUsage::reset(root).is_err());
        assert_eq!(std::fs::read(root.join(USAGE_FILE)).unwrap(), before);
        std::fs::write(root.join(USAGE_FILE), b"").unwrap();
        let again = ProjectUsage::reset(root).unwrap_err();
        assert!(again.message.contains(USAGE_SET_ASIDE), "{again:?}");
        assert_eq!(std::fs::read(root.join(USAGE_SET_ASIDE)).unwrap(), b"{ not json");
        assert_eq!(std::fs::read(root.join(USAGE_FILE)).unwrap(), b"", "left as it was");

        // A folder where the file should be is moved aside too.
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(USAGE_FILE)).unwrap();
        ProjectUsage::reset(dir.path()).unwrap();
        assert!(dir.path().join(USAGE_SET_ASIDE).is_dir() && dir.path().join(USAGE_FILE).is_file());

        // Stopped between setting the record aside and writing the new one: what's counted next
        // is still marked as leaving out what came before.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(USAGE_SET_ASIDE), b"{ not json").unwrap();
        let u = ProjectUsage::read(dir.path()).known().unwrap();
        assert!(u.restarted && u.tokens_incomplete, "{u:?}");
        assert!(u.last_attempt > 0, "an interrupted reset still has a fresh attempt floor: {u:?}");
        ProjectUsage::update(dir.path(), |u| u.work_ms = 5).unwrap();
        let u = ProjectUsage::read(dir.path()).known().unwrap();
        assert!(u.restarted && u.tokens_incomplete && u.work_ms == 5, "{u:?}");
    }

    /// #2212 review: a reset that stopped after the hard link (a failed write, or the process
    /// ending) left the same record in both files, and trying again refused for good.
    #[test]
    fn a_reset_stopped_after_setting_the_record_aside_finishes_when_tried_again() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join(USAGE_FILE), b"{ not json").unwrap();
        // A copy, not a link, so the test runs on a drive without hard links too.
        std::fs::write(root.join(USAGE_SET_ASIDE), b"{ not json").unwrap();
        assert_eq!(ProjectUsage::reset(root).unwrap(), root.join(USAGE_SET_ASIDE));
        let fresh = ProjectUsage::read(root).known().unwrap();
        assert!(fresh.restarted && fresh.tokens_incomplete, "{fresh:?}");
        assert_eq!(std::fs::read(root.join(USAGE_SET_ASIDE)).unwrap(), b"{ not json", "the set-aside record is kept as it was");
    }

    /// #2494 review: a record too big to read as usage compared as different from its own set-aside
    /// copy, so a reset that stopped after setting it aside refused for good.
    #[test]
    fn a_stopped_reset_of_a_record_too_big_to_read_finishes_when_tried_again() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::File::create(root.join(USAGE_FILE)).unwrap().set_len(MAX_USAGE_BYTES + 1).unwrap();
        std::fs::copy(root.join(USAGE_FILE), root.join(USAGE_SET_ASIDE)).unwrap();
        assert_eq!(ProjectUsage::reset(root).unwrap(), root.join(USAGE_SET_ASIDE));
        assert!(ProjectUsage::read(root).known().is_some_and(|u| u.restarted), "counting starts again");
        assert!(std::fs::metadata(root.join(USAGE_SET_ASIDE)).unwrap().len() > MAX_USAGE_BYTES, "the set-aside record is kept");
    }

    /// #2212 review: without hard links, reset checked that nothing was set aside and then renamed
    /// over it, so a second Craft Anything in between could replace the set-aside record.
    #[test]
    fn without_hard_links_a_reset_copies_the_record_and_never_replaces_one_set_aside() {
        let no_links = |_: &Path, _: &Path| Err(std::io::Error::other("no hard links here"));
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join(USAGE_FILE), b"{ not json").unwrap();
        assert_eq!(ProjectUsage::reset_linking(root, &no_links).unwrap(), root.join(USAGE_SET_ASIDE));
        assert_eq!(std::fs::read(root.join(USAGE_SET_ASIDE)).unwrap(), b"{ not json", "copied as it was");
        assert!(ProjectUsage::read(root).known().is_some_and(|u| u.restarted), "counting starts again");

        // Another record set aside already: this one is refused and neither changes.
        std::fs::write(root.join(USAGE_FILE), b"").unwrap();
        let refused = ProjectUsage::reset_linking(root, &no_links).unwrap_err();
        assert!(refused.message.contains(USAGE_SET_ASIDE), "{refused:?}");
        assert_eq!(std::fs::read(root.join(USAGE_SET_ASIDE)).unwrap(), b"{ not json", "the earlier record is kept");
        assert_eq!(std::fs::read(root.join(USAGE_FILE)).unwrap(), b"", "left as it was");
    }

    /// #2212 review: a restarted record stayed version 1, which a build from before `restarted`
    /// accepts and saves without the field. It is now saved at a version such a build refuses.
    #[test]
    fn a_version_1_usage_record_is_saved_at_the_current_version_and_keeps_restarted() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let on_disk = || serde_json::from_slice::<Value>(&std::fs::read(root.join(USAGE_FILE)).unwrap()).unwrap();

        std::fs::write(root.join(USAGE_FILE), br#"{"version":1,"work_ms":7,"cost_usd":2.0,"priced":true}"#).unwrap();
        let u = ProjectUsage::read(root).known().unwrap();
        assert!(u.work_ms == 7 && u.priced && !u.restarted, "a version 1 record reads as it was: {u:?}");
        ProjectUsage::update(root, |u| u.work_ms += 1).unwrap();
        let saved = on_disk();
        assert!(saved["version"].as_u64().is_some_and(|v| v > 1), "an older build that reads up to 1 refuses it: {saved}");
        assert_eq!((saved["work_ms"].as_u64(), saved["restarted"].as_bool()), (Some(8), Some(false)));

        // Written restarted at version 1 by #2212 before the number moved: the mark survives.
        std::fs::write(root.join(USAGE_FILE), br#"{"version":1,"work_ms":3,"tokens_incomplete":true,"restarted":true}"#).unwrap();
        assert!(ProjectUsage::read(root).known().is_some_and(|u| u.restarted && u.tokens_incomplete));
        ProjectUsage::update(root, |u| u.work_ms += 1).unwrap();
        assert_eq!(on_disk()["restarted"].as_bool(), Some(true), "still marked after the step");

        // A record newer than this build is read as far as it's known and never written over.
        let newer = format!(r#"{{"version":{},"work_ms":9,"restarted":true}}"#, USAGE_VERSION + 1);
        std::fs::write(root.join(USAGE_FILE), &newer).unwrap();
        assert!(ProjectUsage::read(root).known().is_some_and(|u| u.restarted && u.work_ms == 9));
        assert!(ProjectUsage::update(root, |u| u.work_ms = 0).is_err());
        assert_eq!(std::fs::read_to_string(root.join(USAGE_FILE)).unwrap(), newer, "left as it was");
    }

    /// A build turn and a question can save their cost together: neither may overwrite the other.
    #[test]
    fn concurrent_usage_updates_all_count() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let start = std::sync::Barrier::new(8);
        std::thread::scope(|s| {
            for _ in 0..8 {
                let start = &start;
                s.spawn(move || {
                    start.wait();
                    for _ in 0..25 {
                        ProjectUsage::update(root, |u| u.add_turn(0, 0, Some(0.01), true)).unwrap();
                    }
                });
            }
        });
        let u = ProjectUsage::read(root).known().unwrap();
        assert!((u.cost_usd - 2.0).abs() < 1e-6, "{u:?}");
        assert!(u.priced);
    }

    /// A usage save waits for the project's usage lock, so a writer in another process can't land
    /// between its read and its replacement.
    #[test]
    fn a_usage_save_waits_for_the_projects_usage_lock() {
        use std::sync::mpsc;
        use std::time::Duration;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let held = lock_usage(root).unwrap();
        assert!(root.join(USAGE_LOCK).is_file(), "the lock lives in the project's inbox");
        let (done, finished) = mpsc::channel();
        let saving_root = root.to_path_buf();
        let saving = std::thread::spawn(move || {
            let outcome = ProjectUsage::update(&saving_root, |u| u.work_ms = 5);
            let _ = done.send(outcome);
        });
        assert!(finished.recv_timeout(Duration::from_millis(150)).is_err(), "the save must wait for the lock");
        drop(held);
        let outcome = finished.recv_timeout(Duration::from_secs(10)).expect("the save starts after the lock is free");
        assert!(outcome.is_ok(), "{outcome:?}");
        saving.join().unwrap();
        assert_eq!(ProjectUsage::read(root).known().unwrap().work_ms, 5);
    }

    /// A run's save holds the project lock from its reread to its write: a person's save can't
    /// land between them, and the person's newer value survives. A save that can't get the lock
    /// reports busy instead of waiting forever (see the test below).
    #[test]
    fn a_save_waits_for_the_project_lock_and_keeps_the_persons_newer_value() {
        use std::sync::mpsc;
        use std::time::Duration;
        let dir = tempfile::tempdir().unwrap();
        let mut run = Workspace::create(dir.path(), "game", "A snake game", TargetRef::None).unwrap();
        let root = run.root.clone();
        run.manifest.status = Status::Building;
        run.manifest.note = "Building".into();
        // Another process is saving the person's change and holds the lock. Its write below stands
        // in for a real `set_person`, which does the same read and write inside this lock.
        let held = craft_anything_platform::fs::open_lock_file(&root.join(MANIFEST_LOCK), true).unwrap();
        held.try_lock().unwrap();
        let (started_tx, started) = mpsc::channel();
        let (done, finished) = mpsc::channel();
        let thread_root = root.clone();
        let saving = std::thread::spawn(move || {
            started_tx.send(()).unwrap();
            let outcome = run.save();
            let _ = done.send(outcome.map(|()| Workspace::open(&thread_root).unwrap().manifest));
        });
        started.recv().unwrap();
        assert!(finished.recv_timeout(Duration::from_millis(150)).is_err(), "the save must wait for the lock");
        // The person's save writes a lower budget before it lets the lock go.
        let mut person = Workspace::open(&root).unwrap().manifest;
        person.asset_budget_usd = 3.0;
        write_atomic(&root.join(MANIFEST), &serde_json::to_vec_pretty(&person).unwrap()).unwrap();
        drop(held);
        let saved = finished.recv_timeout(Duration::from_secs(10)).unwrap().unwrap();
        saving.join().unwrap();
        assert_eq!(saved.asset_budget_usd, 3.0, "the person's newer budget is kept");
        assert_eq!((saved.status, saved.note.as_str()), (Status::Building, "Building"), "the run's own fields are saved");
    }

    /// The check an agent's asset-budget change makes runs in the same lock as the save: a
    /// person's lower budget written while the agent saves can't be raised by the agent's older
    /// read. This is the interleaving review of #2773 found.
    #[test]
    fn an_agent_budget_change_waits_and_checks_the_persons_newest_value() {
        use std::sync::mpsc;
        use std::time::Duration;
        let dir = tempfile::tempdir().unwrap();
        let mut agent = Workspace::create(dir.path(), "game", "A snake game", TargetRef::None).unwrap();
        let root = agent.root.clone();
        // The person's save is the bare write below, inside the held lock; a real `set_person`
        // takes the same lock across its read and write.
        let held = craft_anything_platform::fs::open_lock_file(&root.join(MANIFEST_LOCK), true).unwrap();
        held.try_lock().unwrap();
        let (read_tx, read) = mpsc::channel();
        let (go, proceed) = mpsc::channel();
        let lowering = std::thread::spawn(move || {
            agent.try_set_person(|m| {
                let _ = read_tx.send(m.asset_budget_usd);
                let _ = proceed.recv_timeout(Duration::from_secs(5));
                // The rule `project_assets_budget` applies to an agent.
                if 5.0 > m.asset_budget_usd {
                    return Err(ToolError::new(ErrorCode::NoPermission, "an agent can't raise it"));
                }
                m.asset_budget_usd = 5.0;
                Ok(())
            })
        });
        let saw = read.recv_timeout(Duration::from_millis(150));
        // The person saves a lower budget while the agent waits to check.
        let mut person = Workspace::open(&root).unwrap().manifest;
        person.asset_budget_usd = 3.0;
        write_atomic(&root.join(MANIFEST), &serde_json::to_vec_pretty(&person).unwrap()).unwrap();
        drop(held);
        let _ = go.send(());
        let outcome = lowering.join().unwrap();
        assert!(saw.is_err(), "the manifest must not be read before the lock is taken: {saw:?}");
        assert_eq!(outcome.unwrap_err().code, ErrorCode::NoPermission);
        assert_eq!(Workspace::open(&root).unwrap().manifest.asset_budget_usd, 3.0, "the raise is refused, not saved");
    }

    /// A save that can't take the lock in time says the project is busy and writes nothing.
    #[test]
    fn a_save_that_cannot_get_the_project_lock_reports_busy() {
        let dir = tempfile::tempdir().unwrap();
        let mut ws = Workspace::create(dir.path(), "game", "A snake game", TargetRef::None).unwrap();
        let before = std::fs::read(ws.root.join(MANIFEST)).unwrap();
        let held = craft_anything_platform::fs::open_lock_file(&ws.root.join(MANIFEST_LOCK), true).unwrap();
        held.try_lock().unwrap();
        let refused = ws.set_person(|m| m.asset_budget_usd = 42.0).unwrap_err();
        assert_eq!(refused.code, ErrorCode::TimedOut);
        assert_eq!(std::fs::read(ws.root.join(MANIFEST)).unwrap(), before, "nothing is written");
        drop(held);
        ws.set_person(|m| m.asset_budget_usd = 42.0).unwrap();
        assert_eq!(Workspace::open(&ws.root).unwrap().manifest.asset_budget_usd, 42.0);
    }

    #[test]
    fn a_run_holding_an_old_copy_keeps_the_persons_changes() {
        let dir = tempfile::tempdir().unwrap();
        let mut run = Workspace::create(dir.path(), "game", "A snake game", TargetRef::None).unwrap();
        // While the run works, the person raises the budget, turns assets on and always allows npm.
        let mut person = Workspace::open(&run.root).unwrap();
        person
            .set_person(|m| {
                m.asset_budget_usd = 20.0;
                m.generate_assets = true;
                m.allowed_actions.push("bash:npm".into());
            })
            .unwrap();
        // The run saves its own progress from the copy it started with.
        run.manifest.status = Status::Building;
        run.manifest.note = "Building".into();
        run.save().unwrap();
        let disk = Workspace::open(&run.root).unwrap().manifest;
        assert_eq!((disk.asset_budget_usd, disk.generate_assets), (20.0, true));
        assert_eq!(disk.allowed_actions, ["bash:npm"]);
        assert_eq!((disk.status, disk.note.as_str()), (Status::Building, "Building"), "the run's own fields are saved");
        // A setter on the old copy starts from what's on disk too.
        run.set_person(|m| m.asset_budget_usd = 25.0).unwrap();
        let disk = Workspace::open(&run.root).unwrap().manifest;
        assert_eq!((disk.asset_budget_usd, disk.generate_assets), (25.0, true));

        // In the other direction, a settings panel opened before a build's latest save must
        // change only the requested choice, retaining its checks and resumable session.
        run.manifest.status = Status::Checking;
        run.manifest.note = "Checking the current build".into();
        run.manifest.checks.push(CheckResult::new(CheckResult::BUILD, 1, true, "The current build works"));
        run.manifest.agent_session = Some("current-build-session".into());
        run.manifest.agent_session_by = Some("codex".into());
        run.manifest.agent_session_deep = Some(false);
        run.save().unwrap();
        let mut expected = Workspace::open(&run.root).unwrap().manifest;
        person.rename("Snake with tabs").unwrap();
        expected.name = "Snake with tabs".into();
        assert_eq!(Workspace::open(&run.root).unwrap().manifest, expected, "a stale rename must keep the latest build and session");
        assert_eq!(person.manifest, expected);

        run.manifest.status = Status::Ready;
        run.manifest.agent_session = Some("completed-build-session".into());
        run.manifest.checks.push(CheckResult::new(CheckResult::BUILD, 2, true, "The follow-up works"));
        run.save().unwrap();
        let mut expected = Workspace::open(&run.root).unwrap().manifest;
        person.set_person(|m| m.builder = Some("Chosen builder".into())).unwrap();
        expected.builder = Some("Chosen builder".into());
        assert_eq!(Workspace::open(&run.root).unwrap().manifest, expected, "stale settings must keep the latest build and session");
        assert_eq!(person.manifest, expected);

        // A check made while saving sees what the person saved since, and a refusal writes nothing.
        Workspace::open(&run.root).unwrap().set_person(|m| m.asset_budget_usd = 1.0).unwrap();
        let before_refusal = run.manifest.clone();
        let saved_before_refusal = std::fs::read(run.root.join(MANIFEST)).unwrap();
        let seen = std::cell::Cell::new(f64::NAN);
        let refused = run.try_set_person(|m| {
            seen.set(m.asset_budget_usd);
            m.asset_budget_usd = 50.0;
            m.name = "Refused name".into();
            Err(ToolError::invalid("refused"))
        });
        assert!(refused.is_err());
        assert_eq!(seen.get(), 1.0, "the check must see the latest budget");
        assert_eq!(run.manifest, before_refusal, "a refusal must not publish the proposed edit in memory");
        assert_eq!(std::fs::read(run.root.join(MANIFEST)).unwrap(), saved_before_refusal, "a refusal must leave the saved manifest untouched");
        // With the project file unreadable there is nothing current to check against: no decision, no write.
        let unreadable = b"not a project file";
        std::fs::write(run.root.join(MANIFEST), unreadable).unwrap();
        let asked = std::cell::Cell::new(false);
        let outcome = run.try_set_person(|_| {
            asked.set(true);
            Ok(())
        });
        assert!(outcome.is_err() && !asked.get());
        assert_eq!(std::fs::read(run.root.join(MANIFEST)).unwrap(), unreadable);
    }

    /// #2881: a run holding an older copy doesn't write it over a project file it can't read (the
    /// person's fields in it aren't known), by `save` or by `set_person`; once the file reads
    /// again the save goes through. A vanished manifest isn't recreated by an old copy;
    /// explicit creation still publishes a new project's first manifest.
    #[test]
    fn a_save_never_writes_over_a_project_file_it_cannot_read() {
        let d = tempfile::tempdir().unwrap();
        let mut run = Workspace::create(d.path(), "Kept", "x", TargetRef::None).unwrap();
        let good = std::fs::read(run.root.join(MANIFEST)).unwrap();
        let damaged = b"{ not a project file";
        std::fs::write(run.root.join(MANIFEST), damaged).unwrap();
        run.manifest.note = "Building".into();
        assert!(run.save().is_err());
        assert_eq!(std::fs::read(run.root.join(MANIFEST)).unwrap(), damaged, "save wrote over it");
        let called = std::cell::Cell::new(false);
        assert!(run.set_person(|_| called.set(true)).is_err());
        assert!(!called.get(), "the change was decided on the older copy");
        assert_eq!(std::fs::read(run.root.join(MANIFEST)).unwrap(), damaged, "set_person wrote over it");
        std::fs::write(run.root.join(MANIFEST), &good).unwrap();
        run.save().unwrap();
        assert_eq!(Workspace::open(&run.root).unwrap().manifest.note, "Building");
        std::fs::remove_file(run.root.join(MANIFEST)).unwrap();
        assert_eq!(run.save().unwrap_err().code, ErrorCode::NotFound);
        assert_eq!(run.set_person(|_| called.set(true)).unwrap_err().code, ErrorCode::NotFound);
        assert!(!called.get(), "a missing manifest cannot authorize an edit to the older copy");
        assert!(!run.root.join(MANIFEST).exists(), "an old copy cannot recreate a vanished project file");

        let fresh_root = d.path().join("new-project");
        assert!(!fresh_root.exists());
        let fresh = Workspace::create_at(&fresh_root, "New project", "x", TargetRef::None, None).unwrap();
        assert_eq!(Workspace::open(&fresh.root).unwrap().manifest, fresh.manifest, "explicit creation publishes the first manifest");
    }

    #[test]
    fn a_failed_person_edit_keeps_memory_and_external_manifest_changes() {
        for fallible in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let mut ws = Workspace::create(dir.path(), "Original name", "Keep my settings", TargetRef::None).unwrap();
            let before = ws.manifest.clone();
            let path = ws.root.join(MANIFEST);
            let mut other = Workspace::open(&ws.root).unwrap();
            other.set_person(|manifest| manifest.builder = Some("The other window's builder".into())).unwrap();
            let latest = other.manifest;
            let latest_bytes = std::fs::read(&path).unwrap();
            let mut replacement = latest.clone();
            replacement.generation = Some(lifecycle::generation().unwrap());
            let replacement_bytes = serde_json::to_vec_pretty(&replacement).unwrap();

            let edit = |manifest: &mut Manifest| {
                manifest.name = "Unsaved name".into();
                manifest.builder = Some("Unsaved builder".into());
                // Change the real file after the edit was prepared. The final guard must
                // refuse this incarnation change on every platform, including privileged runners.
                std::fs::write(&path, &replacement_bytes).unwrap();
            };
            let error = if fallible {
                ws.try_set_person(|manifest| {
                    edit(manifest);
                    Ok(())
                })
            } else {
                ws.set_person(edit)
            }
            .unwrap_err();
            assert_eq!(error.code, ErrorCode::FileChanged);
            assert_eq!(std::fs::read(&path).unwrap(), replacement_bytes, "a failed edit must leave the replacement on disk unchanged");
            assert_eq!(ws.manifest, before, "a failed edit must not publish unsaved values in memory");

            // Once the original incarnation is restored, retry from its latest saved fields,
            // not from the stale memory retained after the refusal.
            std::fs::write(&path, latest_bytes).unwrap();
            ws.rename("Saved name").unwrap();
            let mut expected = latest;
            expected.name = "Saved name".into();
            assert_eq!(Workspace::open(&ws.root).unwrap().manifest, expected);
            assert_eq!(ws.manifest, expected);
        }
    }

    #[test]
    fn slugs_and_names() {
        assert_eq!(slug("  My Cool Site!! "), "my-cool-site");
        assert_eq!(slug("***"), "project");
        assert!(slug(&"a".repeat(100)).len() <= 40);
        assert_eq!(suggest_name("x", &TargetRef::Website { url: "https://www.example.com/a?b".into() }), "example.com");
        assert_eq!(suggest_name("Make a snake game in Rust please", &TargetRef::None), "Make a snake game in");
        // Thai keeps its words, tone marks and all, instead of becoming "project".
        assert_eq!(slug("เว็บร้านกาแฟ ของฉัน"), "เว็บร้านกาแฟ-ของฉัน");
        assert_eq!(slug("Café Ünïcode"), "café-ünïcode");
        // 40 characters, the tone marks (not counted) kept with their letters.
        assert_eq!(slug(&"น้ำ".repeat(30)), "น้ำ".repeat(20));
        // A request without spaces is cut at 40 characters, not taken whole.
        let request = "ช่วยสร้างเว็บไซต์ขายกาแฟที่มีระบบสั่งซื้อออนไลน์และชำระเงินผ่านคิวอาร์โค้ดให้หน่อย";
        let name = suggest_name(request, &TargetRef::None);
        assert!(request.starts_with(&name) && name.chars().count() < request.chars().count(), "{name}");
        // A folder name is limited in bytes: forty Thai clusters (three bytes a letter, six with
        // both marks) are cut between clusters, whole.
        let long = slug(&"ที่".repeat(40));
        assert!(long.len() <= SLUG_BYTES && !long.is_empty(), "{}", long.len());
        assert!(long.chars().count().is_multiple_of(3) && "ที่".repeat(40).starts_with(&long), "cut inside a cluster");
        assert_eq!(slug("น้ำ"), "น้ำ", "a short name is unchanged");
        // A decomposed Japanese voiced mark stays with its letter at the 40-character cut.
        let name = suggest_name(&format!("{}か\u{3099}", "a".repeat(39)), &TargetRef::None);
        assert!(name.ends_with('\u{3099}'), "{name}");
    }

    #[test]
    fn targets_parse() {
        assert_eq!(TargetRef::parse(" https://a.com "), TargetRef::Website { url: "https://a.com".into() });
        assert_eq!(TargetRef::parse("just words"), TargetRef::None);
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(TargetRef::parse(&dir.path().display().to_string()), TargetRef::Local { path: dir.path().to_path_buf() });
    }

    #[test]
    fn pictures_of_the_original_are_copied_numbered_and_kept_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::create(dir.path(), "Game", "Copy it", TargetRef::None).unwrap();
        let src = dir.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        for f in ["a.webp", "b.PNG", "notes.txt"] {
            std::fs::write(src.join(f), "x").unwrap();
        }
        assert_eq!(ws.add_references(&[src.join("a.webp"), src.join("notes.txt"), src.join("missing.png")]).unwrap(), 1);
        assert_eq!(ws.add_references(&[src.join("b.PNG")]).unwrap(), 1);
        let names: Vec<_> = ws.references().iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["picture-1.webp", "picture-2.png"]);
        // A message's pictures go to attachments/, numbered on their own.
        let got = ws.add_attachments(&[src.join("b.PNG"), src.join("notes.txt")]).unwrap();
        assert_eq!(got, vec![ws.attachments_dir().join("picture-1.png")]);
        assert_eq!(ws.references().len(), 2, "attachments aren't pictures of the original");
    }

    #[test]
    fn create_list_reload() {
        let dir = tempfile::tempdir().unwrap();
        let a = Workspace::create(dir.path(), "Example", "Clone it", TargetRef::Website { url: "https://example.com".into() }).unwrap();
        let mut b = Workspace::create(dir.path(), "Example", "Again", TargetRef::None).unwrap();
        assert_ne!(a.root, b.root, "same name gets a fresh folder");
        assert!(b.root.ends_with("example-2"));
        std::thread::sleep(std::time::Duration::from_millis(5));
        b.set_status(Status::Building, "Writing the page").unwrap();
        let all = Workspace::list(dir.path());
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].root, b.root, "most recently updated first");
        let mut a2 = a.clone();
        a2.reload().unwrap();
        assert_eq!(a2.manifest.request, "Clone it");
        std::fs::create_dir(dir.path().join("junk")).unwrap();
        assert_eq!(Workspace::list(dir.path()).len(), 2, "folders without a manifest are skipped");
    }

    #[test]
    fn automatic_creation_reuses_only_empty_terminal_shells() {
        let dir = tempfile::tempdir().unwrap();
        let first = Workspace::create(dir.path(), "Notes", "First project", TargetRef::None).unwrap();
        let lock = same_file::Handle::from_path(first.inbox_dir().join(lifecycle::LOCK)).unwrap();
        let mut previous = first.clone();
        for _ in 0..3 {
            previous.clone().delete().unwrap();
            let next = Workspace::create(dir.path(), "Notes", "Next project", TargetRef::None).unwrap();
            assert_eq!(next.root, first.root, "deleting an empty project frees its automatic name");
            assert_ne!(next.manifest.generation, previous.manifest.generation);
            assert_eq!(same_file::Handle::from_path(next.inbox_dir().join(lifecycle::LOCK)).unwrap(), lock);
            assert_eq!(previous.save().unwrap_err().code, ErrorCode::FileChanged);
            previous = next;
        }
        let personal = previous;
        std::fs::write(personal.root.join("personal.txt"), b"keep my notes").unwrap();
        personal.clone().delete().unwrap();
        let incomplete = dir.path().join("notes-2");
        std::fs::create_dir(&incomplete).unwrap();
        let manifest = Manifest::new("Interrupted", "Not published", TargetRef::None).unwrap();
        drop(ProjectGuard::prepare(&incomplete, &manifest).unwrap());
        let record = std::fs::read(incomplete.join("inbox").join(lifecycle::RECORD)).unwrap();
        let next = Workspace::create(dir.path(), "Notes", "Next project", TargetRef::None).unwrap();
        assert!(next.root.ends_with("notes-3"));
        assert_eq!(std::fs::read(personal.root.join("personal.txt")).unwrap(), b"keep my notes");
        assert!(!personal.root.join(MANIFEST).exists() && !incomplete.join(MANIFEST).exists());
        assert_eq!(std::fs::read(incomplete.join("inbox").join(lifecycle::RECORD)).unwrap(), record);
    }

    #[test]
    fn folder_inspection_reports_a_busy_copy_destination_without_claiming_personal_inboxes() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = Manifest::new("Copy", "Not published yet", TargetRef::None).unwrap();
        let reservation = ProjectGuard::prepare(dir.path(), &manifest).unwrap();
        let record = std::fs::read(dir.path().join("inbox").join(lifecycle::RECORD)).unwrap();
        assert_eq!(folder_state(dir.path()).unwrap_err().code, ErrorCode::TimedOut);
        assert_eq!(clashes(dir.path(), ExistingFiles::Edit).unwrap_err().code, ErrorCode::TimedOut);
        assert_eq!(std::fs::read(dir.path().join("inbox").join(lifecycle::RECORD)).unwrap(), record);
        let ws = Workspace::publish(dir.path().to_path_buf(), manifest, reservation).unwrap();
        assert_eq!(folder_state(dir.path()).unwrap(), FolderState::Project);
        ws.delete().unwrap();
        assert_eq!(folder_state(dir.path()).unwrap(), FolderState::Empty);
        assert!(clashes(dir.path(), ExistingFiles::Edit).unwrap().is_empty());

        let personal = tempfile::tempdir().unwrap();
        std::fs::create_dir(personal.path().join("inbox")).unwrap();
        let lock = craft_anything_platform::fs::open_lock_file(&personal.path().join("inbox").join(lifecycle::LOCK), true).unwrap();
        lock.try_lock().unwrap();
        assert!(matches!(folder_state(personal.path()).unwrap(), FolderState::HasFiles { .. }));
        assert_eq!(clashes(personal.path(), ExistingFiles::Edit).unwrap(), ["inbox"]);
        assert!(!personal.path().join("inbox").join(lifecycle::RECORD).exists());
    }

    #[cfg(unix)]
    #[test]
    fn inspecting_an_unknown_inbox_does_not_change_its_lock_permissions() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let inbox = dir.path().join("inbox");
        std::fs::create_dir(&inbox).unwrap();
        let lock = inbox.join(lifecycle::LOCK);
        std::fs::write(&lock, b"a personal file").unwrap();
        std::fs::set_permissions(&lock, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(matches!(folder_state(dir.path()).unwrap(), FolderState::HasFiles { .. }));
        assert_eq!(std::fs::metadata(&lock).unwrap().permissions().mode() & 0o777, 0o644);
        assert!(clashes(dir.path(), ExistingFiles::Edit).unwrap().contains(&"inbox"));
        assert!(Workspace::create_at(dir.path(), "Refused", "Keep the existing inbox", TargetRef::None, Some(ExistingFiles::Edit)).is_err());
        assert_eq!(std::fs::metadata(&lock).unwrap().permissions().mode() & 0o777, 0o644);
        assert_eq!(std::fs::read(&lock).unwrap(), b"a personal file");
        assert!(!inbox.join(lifecycle::RECORD).exists() && !dir.path().join(MANIFEST).exists());
    }

    #[test]
    fn project_copies_keep_runtime_obj_folders() {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::create(dir.path(), "Models", "a model viewer", TargetRef::None).unwrap();
        let app = ws.app_dir();
        std::fs::create_dir_all(app.join("assets/obj")).unwrap();
        std::fs::write(app.join("assets/obj/hero.obj"), "v 0 0 0\n").unwrap();
        std::fs::create_dir_all(app.join("managed/obj")).unwrap();
        std::fs::write(app.join("managed/Viewer.csproj"), "<Project />").unwrap();
        std::fs::write(app.join("managed/obj/intermediate.bin"), [7; 256]).unwrap();
        let copy = ws.duplicate("Models copy").unwrap().app_dir();
        assert!(copy.join("assets/obj/hero.obj").is_file(), "a project copy keeps its runtime model");
        assert_eq!(std::fs::read_to_string(copy.join("assets/obj/hero.obj")).unwrap(), "v 0 0 0\n");
        assert!(copy.join("managed/Viewer.csproj").is_file());
        assert!(!copy.join("managed/obj").exists());
    }

    /// Older check records are judged by the fields they have.
    #[test]
    fn checks_from_older_projects_are_judged_as_they_were() {
        let old = |json: &str| serde_json::from_str::<CheckResult>(json).unwrap();
        let built = old(r#"{"round":1,"similarity":null,"note":"Build succeeded.","at_ms":5}"#);
        assert!(built.passed && !built.skipped && built.check == CheckResult::BUILD && built.artifacts.is_empty());
        let failed = old(r#"{"round":2,"similarity":null,"note":"Build failed: error[E0308]","at_ms":5}"#);
        assert!(!failed.passed);
        let compared = old(r#"{"round":1,"similarity":71.0,"note":"1440 px: 71% alike","at_ms":5}"#);
        assert!(compared.passed && compared.check == CheckResult::WEB_VISUAL);
        // Written back with every field, and read the same.
        let again: CheckResult = serde_json::from_str(&serde_json::to_string(&compared).unwrap()).unwrap();
        assert_eq!(again, compared);
        assert!(compared.pages.is_empty() && !serde_json::to_string(&compared).unwrap().contains("pages"));
        let page = PageLikeness { name: "/about".into(), dir: "routes/about".into(), similarity: 80.0 };
        let multi = CheckResult { pages: vec![page], ..compared };
        let again: CheckResult = serde_json::from_str(&serde_json::to_string(&multi).unwrap()).unwrap();
        assert_eq!(again, multi, "each page's likeness is kept");
    }

    /// A craft.json as written before versions existed (and before checks were structured).
    const MANIFEST_V0: &str = r#"{
  "name": "Example",
  "request": "Clone it",
  "target": { "kind": "website", "url": "https://example.com" },
  "stack": "React + TypeScript (Vite)",
  "status": "ready",
  "note": "",
  "created_ms": 1700000000000,
  "updated_ms": 1700000005000,
  "checks": [ { "round": 1, "similarity": 71.0, "note": "1440 px: 71% alike", "at_ms": 1700000004000 } ],
  "agent_session": "abc",
  "allowed_actions": ["bash:npm"],
  "last_reply": "Done."
}"#;

    /// A version-0 manifest opens as current, with its legacy session counting as Deep.
    #[test]
    fn manifests_from_before_versions_open_and_are_saved_as_current() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(MANIFEST), MANIFEST_V0).unwrap();
        let ws = Workspace::open(dir.path()).unwrap();
        assert_eq!(ws.manifest.version, MANIFEST_VERSION);
        assert_eq!(ws.manifest.agent_session_deep, Some(true), "a session from before the mode was kept counts as Deep");
        assert_eq!(ws.manifest.capture_deep, Some(true), "a capture from before the mode was kept counts as Deep");
        assert_eq!(ws.manifest.agent_session_for_mode("claude-code", false), None);
        assert_eq!(ws.manifest.status, Status::Ready);
        assert_eq!(ws.manifest.asset_budget_usd, ASSET_BUDGET_USD);
        assert!(!ws.manifest.generate_assets, "assets are generated only once the person turns it on");
        assert!(ws.manifest.checks[0].passed && !ws.is_read_only());
        ws.save().unwrap();
        let saved: Value = serde_json::from_slice(&std::fs::read(dir.path().join(MANIFEST)).unwrap()).unwrap();
        assert_eq!(saved["version"], MANIFEST_VERSION);
        assert_eq!(Workspace::open(dir.path()).unwrap().manifest, ws.manifest);
    }

    /// Approval choices survive an old manifest, a stale save and a copy.
    #[test]
    fn approval_choices_survive_an_old_manifest_a_stale_save_and_a_copy() {
        // A version-2 craft.json (before approvals) opens with none chosen and is saved as current.
        let dir = tempfile::tempdir().unwrap();
        let v2 = MANIFEST_V0.replacen('{', r#"{ "version": 2,"#, 1);
        std::fs::write(dir.path().join(MANIFEST), &v2).unwrap();
        let mut run = Workspace::open(dir.path()).unwrap();
        assert_eq!((run.manifest.version, run.manifest.approvals.is_empty(), run.is_read_only()), (MANIFEST_VERSION, true, false));
        run.save().unwrap();
        let saved: Value = serde_json::from_slice(&std::fs::read(dir.path().join(MANIFEST)).unwrap()).unwrap();
        assert_eq!(saved["version"], MANIFEST_VERSION);
        assert!(saved.get("approvals").is_none(), "nothing chosen, nothing written");
        // The person chooses while a run holds an older copy; the run's save keeps the choice.
        Workspace::open(dir.path())
            .unwrap()
            .set_person(|m| {
                m.approvals.insert(ActionKind::Publish, Approval::Ask);
                m.approvals.insert(ActionKind::Commands, Approval::Refuse);
            })
            .unwrap();
        run.manifest.note = "Building".into();
        run.save().unwrap();
        let disk = Workspace::open(dir.path()).unwrap().manifest;
        assert_eq!(disk.approvals.get(&ActionKind::Publish), Some(&Approval::Ask));
        assert_eq!(disk.approval(ActionKind::Commands, true), Approval::Refuse);
        let saved: Value = serde_json::from_slice(&std::fs::read(dir.path().join(MANIFEST)).unwrap()).unwrap();
        assert_eq!(saved["approvals"], serde_json::json!({"commands": "refuse", "publish": "ask"}));
        // A copy keeps them.
        let copy = Workspace::open(dir.path()).unwrap().duplicate("Example copy").unwrap();
        assert_eq!(Workspace::open(&copy.root).unwrap().manifest.approvals, disk.approvals);
        // An unknown kind isn't read as something else.
        let unknown = MANIFEST_V0.replacen('{', r#"{ "version": 3, "approvals": {"everything": "allow"},"#, 1);
        assert!(read_manifest(unknown.as_bytes()).is_err());
    }

    #[test]
    fn newer_manifests_open_read_only_and_are_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let newer = MANIFEST_V0.replacen('{', r#"{ "version": 99, "a_field_from_the_future": [1, 2],"#, 1);
        std::fs::write(dir.path().join(MANIFEST), &newer).unwrap();
        let mut ws = Workspace::open(dir.path()).unwrap();
        assert!(ws.is_read_only());
        assert_eq!(ws.manifest.name, "Example");
        let err = ws.set_status(Status::Building, "x").unwrap_err();
        assert_eq!(err.code, ErrorCode::NotSupported);
        assert!(err.message.contains("newer") && err.remediation.is_some());
        assert_eq!(std::fs::read_to_string(dir.path().join(MANIFEST)).unwrap(), newer, "the file is untouched");
        assert_eq!(Workspace::list(dir.path().parent().unwrap()).iter().filter(|w| w.root == dir.path()).count(), 1, "still listed");

        // A newer manifest whose shape this build can't read at all is refused, in plain words.
        let unreadable = serde_json::json!({"version": MANIFEST_VERSION + 1, "name": {"parts": []}});
        std::fs::write(dir.path().join(MANIFEST), serde_json::to_vec(&unreadable).unwrap()).unwrap();
        let err = Workspace::open(dir.path()).unwrap_err();
        assert_eq!(err.code, ErrorCode::NotSupported);
        assert!(err.message.contains("newer Craft Anything") && err.remediation.is_some());
    }

    #[cfg(unix)]
    #[test]
    fn opening_a_project_refuses_a_named_pipe_manifest_without_waiting() {
        use std::os::unix::fs::FileTypeExt as _;
        use std::time::Duration;
        const FIXTURE: &str = "CRAFT_TEST_OPEN_MANIFEST_FIFO_ROOT";
        if let Some(root) = std::env::var_os(FIXTURE) {
            let root = Path::new(&root);
            let path = root.join(MANIFEST);
            let original = root.join("original-craft.json");
            std::fs::rename(&path, &original).unwrap();
            let before = std::fs::read(&original).unwrap();
            craft_anything_platform::Process::new("mkfifo").args([path.as_os_str()]).timeout(Duration::from_secs(2)).run_checked().unwrap();

            assert_eq!(Workspace::open(root).unwrap_err().code, ErrorCode::BadInput);
            assert!(std::fs::symlink_metadata(&path).unwrap().file_type().is_fifo());
            assert_eq!(std::fs::read(&original).unwrap(), before);
            return;
        }
        let directory = tempfile::tempdir().unwrap();
        let ws = Workspace::create(directory.path(), "Project", "A website", TargetRef::None).unwrap();
        craft_anything_platform::Process::new(std::env::current_exe().unwrap())
            .args(["--exact", "workspace::tests::opening_a_project_refuses_a_named_pipe_manifest_without_waiting", "--test-threads=1"])
            .env(FIXTURE, &ws.root)
            .timeout(Duration::from_secs(5))
            .stdout_cap(64 * 1024)
            .stderr_cap(64 * 1024)
            .run_checked()
            .expect("opening a project must not block on a pipe replacing craft.json");
    }

    #[test]
    fn broken_versions_are_unreadable_not_crashes() {
        for bad in [r#"{"version": "one"}"#, r#"{"version": -1}"#, r#"{"version": 5000000000}"#, "[1, 2]", "", "{"] {
            assert!(read_manifest(bad.as_bytes()).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_published_schema_is_current() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/schemas/craft.schema.json");
        let published = std::fs::read_to_string(path).unwrap_or_default().replace("\r\n", "\n");
        assert!(published == manifest_schema(), "docs/schemas/craft.schema.json is stale: run `cargo xtask schemas`");
        let schema: Value = serde_json::from_str(&published).unwrap();
        assert!(schema["properties"]["version"].is_object() && schema["properties"]["checks"].is_object());
    }

    #[test]
    fn good_means_working_and_alike_enough() {
        let web = |s: f64| CheckResult { similarity: Some(s), ..CheckResult::new(CheckResult::WEB_VISUAL, 1, true, "") };
        assert!(web(92.0).good(90.0));
        assert!(!web(80.0).good(90.0));
        assert!(CheckResult::new(CheckResult::BUILD, 1, true, "Build succeeded.").good(90.0), "nothing to compare: working is enough");
        assert!(!CheckResult::new(CheckResult::BUILD, 1, false, "Build failed").good(0.0));
        // A check with its own bar (likeness to the person's pictures) uses it instead.
        let pics = CheckResult { similarity: Some(70.0), good_enough: Some(60.0), ..CheckResult::new("app-screenshot", 1, true, "") };
        assert!(pics.good(90.0), "70% clears its own 60% bar");
        assert!(!CheckResult { good_enough: Some(80.0), ..pics.clone() }.good(0.0));
        assert!(!CheckResult { unknowns: vec!["/about couldn't be pictured".into()], ..pics.clone() }.good(0.0), "missing evidence is never good enough");
        let held = Claim::new("No sideways scroll at 390 px", true, "it's 512 px wide");
        assert!(held.detail.is_empty(), "a claim that holds has nothing to explain");
        let broken = Claim::new("Every file loads", false, "/logo.png (404)");
        assert!(CheckResult { claims: vec![held.clone()], ..pics.clone() }.good(0.0));
        let c = CheckResult { claims: vec![held, broken], ..pics };
        assert!(!c.good(0.0), "a failed claim never rolls up into a pass");
        assert_eq!(c.failed_claims().map(|c| c.detail.as_str()).collect::<Vec<_>>(), ["/logo.png (404)"]);
    }

    #[test]
    fn a_project_starts_in_a_picked_folder_that_is_missing_or_empty() {
        let d = tempfile::tempdir().unwrap();
        for folder in [d.path().join("new"), d.path().join("empty")] {
            if folder.ends_with("empty") {
                std::fs::create_dir(&folder).unwrap();
            }
            assert_eq!(folder_state(&folder).unwrap(), FolderState::Empty);
            let ws = Workspace::create_at(&folder, "Notes", "A notes app", TargetRef::None, None).unwrap();
            assert_eq!(ws.root, folder, "the folder itself, not a new one inside it");
            assert_eq!(ws.app_dir(), folder.join("app"));
            assert!(ws.manifest.start_files.is_empty() && !ws.manifest.app_in_root);
            assert_eq!(folder_state(&folder).unwrap(), FolderState::Project);
            let again = Workspace::create_at(&folder, "Notes", "x", TargetRef::None, None).unwrap_err();
            assert!(again.message.contains("already a project"), "{}", again.message);
        }
    }

    #[test]
    fn an_activation_failure_keeps_the_project_inspectable_and_explains_recovery() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let manifest = Manifest::new("Interrupted", "Keep this project", TargetRef::None).unwrap();
        let guard = ProjectGuard::prepare(root, &manifest).unwrap();
        let record = root.join("inbox").join(lifecycle::RECORD);
        let prepared = std::fs::read(&record).unwrap();
        std::fs::remove_file(&record).unwrap();
        std::fs::create_dir(&record).unwrap();

        let error = Workspace::publish(root.to_path_buf(), manifest, guard).unwrap_err();
        assert!(error.remediation.as_deref().is_some_and(|guide| guide.contains("delete")), "the failed creator must explain recovery: {error:?}");
        let published = std::fs::read(root.join(MANIFEST)).unwrap();
        let retry = Workspace::create_at(root, "Retry", "Try again", TargetRef::None, None).unwrap_err();
        assert!(retry.remediation.as_deref().is_some_and(|guide| guide.contains("delete")), "a later retry must explain recovery too: {retry:?}");
        assert_eq!(std::fs::read(root.join(MANIFEST)).unwrap(), published, "retrying does not overwrite the incomplete project");

        std::fs::remove_dir(&record).unwrap();
        std::fs::write(&record, prepared).unwrap();
        let unfinished = Workspace::open(root).unwrap();
        assert!(unfinished.save().is_err(), "the readable manifest must not bypass Preparing");
        unfinished.delete().unwrap();
        Workspace::create_at(root, "Recovered", "Use the same folder", TargetRef::None, None).unwrap().save().unwrap();
    }

    #[test]
    fn a_folder_with_files_says_what_they_are_and_keeps_them() {
        let d = tempfile::tempdir().unwrap();
        let mine = |name: &str| {
            let f = d.path().join(name);
            std::fs::create_dir_all(f.join("src")).unwrap();
            std::fs::write(f.join("Cargo.toml"), "[package]").unwrap();
            std::fs::write(f.join("src/main.rs"), "fn main() {}").unwrap();
            f
        };
        let edit = mine("edit");
        assert_eq!(folder_state(&edit).unwrap(), FolderState::HasFiles { names: vec!["Cargo.toml".into(), "src".into()], count: 2 });
        let e = Workspace::create_at(&edit, "Mine", "Add tabs", TargetRef::None, None).unwrap_err();
        assert!(e.remediation.unwrap_or_default().contains("existing: edit"), "it says how to answer");
        assert!(!edit.join(MANIFEST).exists(), "nothing written until it's answered");

        let ws = Workspace::create_at(&edit, "Mine", "Add tabs", TargetRef::None, Some(ExistingFiles::Edit)).unwrap();
        assert!(ws.manifest.app_in_root);
        assert_eq!(ws.app_dir(), edit, "their files are the app");
        assert_eq!(ws.manifest.start_files, ["Cargo.toml", "src"]);
        assert_eq!(std::fs::read_to_string(edit.join("src/main.rs")).unwrap(), "fn main() {}", "their files are left as they were");
        let reopened = Workspace::open(&edit).unwrap();
        assert_eq!(reopened.app_dir(), edit, "it's saved");

        let start = mine("start");
        let ws = Workspace::create_at(&start, "Mine", "Add tabs", TargetRef::None, Some(ExistingFiles::StartFrom)).unwrap();
        assert!(!ws.manifest.app_in_root);
        assert_eq!(ws.app_dir(), start.join("app"), "the app goes beside them");
        assert_eq!(ws.manifest.start_files, ["Cargo.toml", "src"]);
    }

    #[test]
    fn a_folder_with_names_craft_anything_uses_is_refused() {
        let d = tempfile::tempdir().unwrap();
        let checks = d.path().join("checks-here");
        std::fs::create_dir_all(checks.join("checks")).unwrap();
        for how in [ExistingFiles::Edit, ExistingFiles::StartFrom] {
            assert_eq!(clashes(&checks, how).unwrap(), ["checks"]);
            let e = Workspace::create_at(&checks, "x", "x", TargetRef::None, Some(how)).unwrap_err();
            assert!(e.message.contains("checks"), "{}", e.message);
        }
        // Their own app/ is only in the way when the app would be built in app/.
        let app = d.path().join("app-here");
        std::fs::create_dir_all(app.join("app")).unwrap();
        assert_eq!(clashes(&app, ExistingFiles::StartFrom).unwrap(), ["app"]);
        assert!(clashes(&app, ExistingFiles::Edit).unwrap().is_empty());
        assert!(Workspace::create_at(&app, "x", "x", TargetRef::None, Some(ExistingFiles::Edit)).is_ok());
        assert!(!checks.join(MANIFEST).exists());
        let locked = d.path().join("their-lock");
        std::fs::create_dir_all(locked.join("inbox")).unwrap();
        let lock = locked.join(crate::feed::FEED_LOCK);
        std::fs::write(&lock, b"Their existing file").unwrap();
        for how in [ExistingFiles::Edit, ExistingFiles::StartFrom] {
            assert_eq!(clashes(&locked, how).unwrap(), ["inbox"]);
            let error = Workspace::create_at(&locked, "x", "x", TargetRef::None, Some(how)).unwrap_err();
            assert!(error.message.contains("inbox"));
            assert_eq!(std::fs::read(&lock).unwrap(), b"Their existing file");
            assert!(!locked.join(MANIFEST).exists());
        }
    }

    #[test]
    fn projects_are_listed_from_every_location_once() {
        let d = tempfile::tempdir().unwrap();
        let (many, own) = (d.path().join("many"), d.path().join("elsewhere").join("mine"));
        let a = Workspace::create(&many, "Alpha", "x", TargetRef::None).unwrap();
        let b = Workspace::create(&many, "Beta", "x", TargetRef::None).unwrap();
        let c = Workspace::create_at(&own, "Mine", "x", TargetRef::None, None).unwrap();
        let roots = |locs: &[PathBuf]| {
            let mut v: Vec<PathBuf> = Workspace::list_in(locs).into_iter().map(|w| w.root).collect();
            v.sort();
            v
        };
        let mut all = vec![a.root.clone(), b.root.clone(), c.root.clone()];
        all.sort();
        // A folder of projects, a project itself, the same project again and a folder that's gone.
        assert_eq!(roots(&[many.clone(), own.clone(), a.root.clone(), d.path().join("gone")]), all);
        assert_eq!(roots(std::slice::from_ref(&many)), [a.root.clone(), b.root.clone()]);
        assert_eq!(Workspace::list(&many).len(), 2);
    }

    #[test]
    fn main_toolchains_and_early_language_records_survive_the_appended_migration() {
        for recorded in [false, true] {
            let mut old: Value = serde_json::from_slice(MANIFEST_V0.as_bytes()).unwrap();
            old["version"] = 6.into();
            old["toolchain"] = "Gradle".into();
            if recorded {
                old["website_language"] = serde_json::json!({"kind": "requested", "tag": "fr"});
            }
            let manifest = read_manifest(&serde_json::to_vec(&old).unwrap()).unwrap();
            assert_eq!(manifest.version, MANIFEST_VERSION);
            assert_eq!(manifest.toolchain.as_deref(), Some("Gradle"));
            assert_eq!(manifest.website_language, recorded.then(|| WebsiteLanguage::Requested { tag: "fr".into() }));
        }
    }

    /// #399: a project from before the build spending limit opens with none, as it had none then,
    /// and keeps its other fields; a limit set later is saved at the new version, so an older
    /// build (which would drop it) opens the project read-only.
    #[test]
    fn a_version_7_project_opens_with_no_build_limit_and_its_fields_intact() {
        let mut old: Value = serde_json::from_slice(MANIFEST_V0.as_bytes()).unwrap();
        old["version"] = 7.into();
        old["asset_budget_usd"] = 12.0.into();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(MANIFEST), serde_json::to_vec(&old).unwrap()).unwrap();
        let mut ws = Workspace::open(dir.path()).unwrap();
        let m = &ws.manifest;
        assert_eq!(m.build_budget(), None, "no limit appears unseen");
        assert_eq!((m.asset_budget_usd, m.agent_session.as_deref(), m.allowed_actions.as_slice()), (12.0, Some("abc"), &["bash:npm".to_string()][..]));
        ws.set_person(|m| m.build_budget_usd = Some(3.0)).unwrap();
        let saved: Value = serde_json::from_slice(&std::fs::read(dir.path().join(MANIFEST)).unwrap()).unwrap();
        assert!(saved["version"].as_u64() > Some(7), "{saved}");
        assert_eq!(saved["build_budget_usd"], 3.0);
        // A damaged amount is never read as no limit.
        ws.manifest.build_budget_usd = Some(-1.0);
        assert!(ws.manifest.build_budget().is_some_and(|b| b >= 0.0));
    }

    /// #2429: a project from before its own command limit opens with none, so it goes on using
    /// the one in Settings, and keeps its other fields; one set later is saved at the new version
    /// (an older build would drop it) and read back.
    #[test]
    fn a_version_8_project_opens_with_no_command_limit_of_its_own_and_its_fields_intact() {
        let mut old: Value = serde_json::from_slice(MANIFEST_V0.as_bytes()).unwrap();
        old["version"] = 8.into();
        old["build_budget_usd"] = 4.0.into();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(MANIFEST), serde_json::to_vec(&old).unwrap()).unwrap();
        let mut ws = Workspace::open(dir.path()).unwrap();
        let m = &ws.manifest;
        assert_eq!(m.command_limit_minutes, None, "the Settings value goes on applying");
        assert_eq!((m.build_budget(), m.agent_session.as_deref(), m.allowed_actions.as_slice()), (Some(4.0), Some("abc"), &["bash:npm".to_string()][..]));
        ws.set_person(|m| m.command_limit_minutes = Some(30)).unwrap();
        let saved: Value = serde_json::from_slice(&std::fs::read(dir.path().join(MANIFEST)).unwrap()).unwrap();
        assert!(saved["version"].as_u64() > Some(8), "{saved}");
        assert_eq!(Workspace::open(dir.path()).unwrap().manifest.command_limit_minutes, Some(30));
    }

    /// R5.3: a project from before version 10 opens owing the card that says its limits changed,
    /// with its other fields intact; telling it is saved and stays told. A project made now owes
    /// nothing unless its maker says it is new.
    #[test]
    fn a_version_9_project_opens_owing_the_changed_limits_card_and_its_fields_intact() {
        let mut old: Value = serde_json::from_slice(MANIFEST_V0.as_bytes()).unwrap();
        old["version"] = 9.into();
        old["command_limit_minutes"] = 30.into();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(MANIFEST), serde_json::to_vec(&old).unwrap()).unwrap();
        let mut ws = Workspace::open(dir.path()).unwrap();
        let m = &ws.manifest;
        assert_eq!(m.limits_to_tell, Some(LimitsToTell::Changed));
        assert_eq!((m.command_limit_minutes, m.agent_session.as_deref(), m.allowed_actions.as_slice()), (Some(30), Some("abc"), &["bash:npm".to_string()][..]));
        ws.set_person(|m| m.limits_to_tell = None).unwrap();
        assert_eq!(Workspace::open(dir.path()).unwrap().manifest.limits_to_tell, None, "told once");
        let made = Workspace::create(dir.path(), "New", "x", TargetRef::None).unwrap();
        assert_eq!(Workspace::open(&made.root).unwrap().manifest.limits_to_tell, None);
    }

    /// A new project's first save keeps what `create_with` filled in and takes the lock, which
    /// creates the inbox inside the new project.
    #[test]
    fn a_new_projects_first_save_keeps_its_fields_under_the_lock() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create_with(d.path(), "New", "x", TargetRef::None, |m| {
            m.stack = "Godot".into();
            m.asset_budget_usd = 7.5;
        })
        .unwrap();
        assert_eq!((ws.manifest.stack.as_str(), ws.manifest.asset_budget_usd), ("Godot", 7.5));
        assert!(ws.root.join(MANIFEST_LOCK).is_file(), "the first save leaves its lock in the inbox");
        let disk = Workspace::open(&ws.root).unwrap().manifest;
        assert_eq!((disk.stack.as_str(), disk.asset_budget_usd, disk.version), ("Godot", 7.5, MANIFEST_VERSION));
    }

    #[test]
    fn a_version_1_manifest_reads_as_a_usual_project_and_new_fields_are_saved_only_when_set() {
        let v1 = br#"{"version":1,"name":"Old","request":"x","target":{"kind":"none"},"created_ms":1,"updated_ms":1}"#;
        let m = read_manifest(v1).unwrap();
        assert_eq!(m.version, MANIFEST_VERSION, "brought forward");
        assert!(!m.app_in_root && m.start_files.is_empty());
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "New", "x", TargetRef::None).unwrap();
        let saved: Value = serde_json::from_slice(&std::fs::read(ws.root.join(MANIFEST)).unwrap()).unwrap();
        assert!(saved.get("app_in_root").is_none() && saved.get("start_files").is_none(), "a usual project's craft.json is unchanged");
    }

    /// A project's own records are recognized even when the app is the folder.
    #[test]
    fn craft_anythings_records_are_its_own_even_when_the_app_is_the_folder() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("index.html"), "<p>hi</p>").unwrap();
        let ws = Workspace::create_at(d.path(), "Site", "x", TargetRef::None, Some(ExistingFiles::Edit)).unwrap();
        for own in ["craft.json", MANIFEST_LOCK, "feed.json", crate::feed::FEED_LOCK, "inbox/a.json", "reference/picture-1.png", "investigation.cany/x"] {
            assert!(ws.is_own_record(&ws.root.join(own)), "{own}");
        }
        for theirs in ["index.html", "src/main.rs", "checks/round-1/notes.md", "craft.json.bak", "feed.lock", "craft.lock"] {
            assert!(!ws.is_own_record(&ws.root.join(theirs)), "{theirs}");
        }
        if cfg!(windows) {
            assert!(ws.is_own_record(&ws.root.join("CRAFT.JSON")), "paths on Windows ignore case");
        }
    }

    /// R2.9: version 3 predates the saved session's mode; a session is migrated as Deep, while a
    /// mode an early build of the change already wrote is kept.
    #[test]
    fn a_version_3_session_is_migrated_as_deep_without_overwriting_a_recorded_mode() {
        let v3 = MANIFEST_V0.replacen('{', r#"{ "version": 3,"#, 1);
        assert_session_migrated(&v3, Some(true));
        let recorded = v3.replace(r#""agent_session": "abc","#, r#""agent_session": "abc", "agent_session_deep": false,"#);
        assert_session_migrated(&recorded, Some(false));
    }

    /// R2.9: version 4 predates the capture's mode. A capture it left is recorded as Deep (the
    /// legacy case), and a mode an early build of the change already wrote is kept.
    #[test]
    fn a_version_4_capture_mode_is_kept_and_an_older_one_migrates_as_deep() {
        let v4 = MANIFEST_V0.replacen('{', r#"{ "version": 4,"#, 1);
        assert_eq!(read_manifest(v4.as_bytes()).unwrap().capture_deep, Some(true), "a capture from before the field counts as Deep");
        let recorded = v4.replace(r#""agent_session": "abc","#, r#""agent_session": "abc", "capture_deep": false,"#);
        assert_eq!(read_manifest(recorded.as_bytes()).unwrap().capture_deep, Some(false), "a recorded mode is kept");

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(MANIFEST), &v4).unwrap();
        let mut ws = Workspace::open(dir.path()).unwrap();
        assert_eq!((ws.manifest.version, ws.manifest.capture_deep), (MANIFEST_VERSION, Some(true)));
        ws.save().unwrap();
        let saved: Value = serde_json::from_slice(&std::fs::read(dir.path().join(MANIFEST)).unwrap()).unwrap();
        assert_eq!(saved["version"], MANIFEST_VERSION);
        assert_eq!(saved["capture_deep"], true, "the legacy capture is recorded as Deep");
        ws.manifest.capture_deep = Some(false);
        ws.save().unwrap();
        let saved: Value = serde_json::from_slice(&std::fs::read(dir.path().join(MANIFEST)).unwrap()).unwrap();
        assert_eq!(saved["capture_deep"], false);
    }

    /// Read a literal `craft.json` sample, check both modes and the saved document.
    fn assert_session_migrated(doc: &str, want: Option<bool>) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(MANIFEST), doc).unwrap();
        let ws = Workspace::open(dir.path()).unwrap();
        assert_eq!((ws.manifest.version, ws.manifest.agent_session_deep), (MANIFEST_VERSION, want));
        let deep = ws.manifest.agent_session_for_mode("claude-code", true);
        let clean = ws.manifest.agent_session_for_mode("claude-code", false);
        assert_eq!((deep, clean), if want == Some(false) { (None, Some("abc")) } else { (Some("abc"), None) });
        ws.save().unwrap();
        let saved: Value = serde_json::from_slice(&std::fs::read(dir.path().join(MANIFEST)).unwrap()).unwrap();
        assert_eq!(saved["version"], MANIFEST_VERSION);
        assert_eq!(saved["agent_session_deep"], want == Some(true));
    }

    /// Review of #2099: a version-5 build can't save over a recorded toolchain, and a version-5
    /// manifest opens here unchanged but for its number.
    #[test]
    fn a_recorded_toolchain_is_kept_from_older_builds() {
        let d = tempfile::tempdir().unwrap();
        let mut ws = Workspace::create(d.path(), "Game", "a game", TargetRef::None).unwrap();
        ws.manifest.toolchain = Some("Gradle".into());
        ws.save().unwrap();
        let saved: Value = serde_json::from_slice(&std::fs::read(ws.root.join("craft.json")).unwrap()).unwrap();
        assert_eq!((saved["version"].as_u64(), saved["toolchain"].as_str()), (Some(u64::from(MANIFEST_VERSION)), Some("Gradle")));
        // A version-5 build reads up to 5, so it opens this one read-only (newer_manifests_open_read_only_and_are_never_overwritten).
        let mut old = saved.clone();
        old["version"] = 5.into();
        old.as_object_mut().unwrap().remove("toolchain");
        let m = read_manifest(&serde_json::to_vec(&old).unwrap()).unwrap();
        assert_eq!((m.version, m.toolchain), (MANIFEST_VERSION, None), "brought forward with no toolchain");
    }

    /// Review of #2099: a build holding a copy read before a newer build brought the file forward
    /// (both running at once) doesn't save over it, by any of the ways it saves.
    #[test]
    fn a_copy_read_before_a_newer_build_saved_doesnt_overwrite_it() {
        let d = tempfile::tempdir().unwrap();
        let mut ws = Workspace::create(d.path(), "Game", "a game", TargetRef::None).unwrap();
        let current = std::fs::read(ws.root.join(MANIFEST)).unwrap();
        let mut newer: Value = serde_json::from_slice(&current).unwrap();
        newer["version"] = (MANIFEST_VERSION + 1).into();
        newer["a_field_from_the_future"] = "kept".into();
        let newer = serde_json::to_string_pretty(&newer).unwrap();
        std::fs::write(ws.root.join(MANIFEST), &newer).unwrap();
        assert!(!ws.is_read_only(), "this copy was read before");
        let err = ws.set_status(Status::Building, "x").unwrap_err();
        assert_eq!(err.code, ErrorCode::NotSupported);
        assert!(err.message.contains(&format!("version {}", MANIFEST_VERSION + 1)), "{}", err.message);
        assert_eq!(ws.save().unwrap_err().code, ErrorCode::NotSupported);
        assert_eq!(ws.set_person(|m| m.note = "x".into()).unwrap_err().code, ErrorCode::NotSupported);
        assert_eq!(std::fs::read_to_string(ws.root.join(MANIFEST)).unwrap(), newer, "the file is untouched");
        // Its own version on disk still saves (a file it can't read is never written over, #2881).
        std::fs::write(ws.root.join(MANIFEST), &current).unwrap();
        ws.save().unwrap();
        // Malformed bytes are also preserved; losing the manifest is not authority to recreate it.
        std::fs::write(ws.root.join(MANIFEST), b"not json").unwrap();
        assert!(ws.save().is_err(), "an unreadable manifest does not authorize replacing the project");
        assert_eq!(std::fs::read(ws.root.join(MANIFEST)).unwrap(), b"not json");
    }

    /// #469: a saved session is only for the agent that saved it.
    #[test]
    fn a_session_is_only_for_the_agent_that_saved_it() {
        let mut m = Manifest::new("x", "A thing", TargetRef::None).unwrap();
        assert_eq!(m.agent_session_for("codex"), None);
        m.agent_session = Some("s1".into());
        assert_eq!(m.agent_session_for("codex"), Some("s1"), "one saved before the agent was kept counts");
        m.agent_session_by = Some("claude-code".into());
        assert_eq!(m.agent_session_for("claude-code"), Some("s1"));
        assert_eq!(m.agent_session_for("codex"), None);
        assert_eq!(m.agent_session_for_mode("claude-code", true), Some("s1"), "one saved before the mode was kept counts as Deep");
        assert_eq!(m.agent_session_for_mode("claude-code", false), None, "Deep may have read the original, so Clean room starts fresh");
        m.agent_session_deep = Some(false);
        assert_eq!(m.agent_session_for_mode("claude-code", false), Some("s1"));
        assert_eq!(m.agent_session_for_mode("claude-code", true), None);
        m.agent_session_deep = Some(true);
        assert_eq!(m.agent_session_for_mode("claude-code", true), Some("s1"));
        m.agent_session_deep = None;
        let text = serde_json::to_string(&m).unwrap();
        let back: Manifest = serde_json::from_str(&text).unwrap();
        assert_eq!((back.agent_session_by.as_deref(), back.agent_session_deep), (Some("claude-code"), None));
    }

    /// A saved session is history only in the mode it ran in; one from before the mode was kept
    /// counts as Deep.
    #[test]
    fn a_saved_session_counts_as_history_only_in_its_mode() {
        let d = tempfile::tempdir().unwrap();
        let mut ws = Workspace::create(d.path(), "x", "A thing", TargetRef::None).unwrap();
        assert!(!ws.builder_session_in(true) && !ws.builder_session_in(false), "nothing saved yet");
        ws.manifest.agent_session = Some("s1".into());
        assert!(ws.builder_session_in(true), "one saved before the mode was kept counts as Deep");
        assert!(!ws.builder_session_in(false), "Deep may have read the original");
        ws.manifest.agent_session_deep = Some(false);
        assert!(!ws.builder_session_in(true));
        assert!(ws.builder_session_in(false));
    }

    /// A rename survives a stale save, a copy takes the build but not the conversation (nor its
    /// kept session), and a delete leaves the person's own files.
    #[test]
    fn a_project_is_renamed_duplicated_and_deleted_without_touching_the_persons_files() {
        let d = tempfile::tempdir().unwrap();
        let mut ws = Workspace::create(d.path(), "Snake", "A snake game", TargetRef::None).unwrap();
        std::fs::create_dir_all(ws.app_dir().join("src")).unwrap();
        std::fs::write(ws.app_dir().join("src/main.rs"), "fn main() {}").unwrap();
        std::fs::create_dir_all(ws.app_dir().join("target/debug")).unwrap();
        std::fs::write(ws.app_dir().join("target/debug/big.bin"), "x").unwrap();
        std::fs::create_dir_all(ws.reference_dir()).unwrap();
        std::fs::write(ws.reference_dir().join("picture-1.png"), "x").unwrap();
        ws.manifest.agent_session = Some("old".into());
        ws.save().unwrap();
        std::fs::write(ws.agent_session_path(), "{}\n").unwrap();
        crate::feed::save(&ws.root, &mut crate::feed::load_for_write(&ws)).unwrap();
        assert!(ws.root.join(crate::feed::FEED_LOCK).is_file());

        ws.rename("  Snake II ").unwrap();
        assert_eq!(Workspace::open(&ws.root).unwrap().manifest.name, "Snake II");
        assert!(ws.rename(" ").is_err());
        // A run saving its own copy keeps the person's new name.
        let mut stale = ws.clone();
        stale.manifest.name = "Snake".into();
        stale.save().unwrap();
        assert_eq!(Workspace::open(&ws.root).unwrap().manifest.name, "Snake II");

        let copy = ws.duplicate("Snake III").unwrap();
        assert_ne!(copy.root, ws.root);
        assert_eq!(std::fs::read_to_string(copy.app_dir().join("src/main.rs")).unwrap(), "fn main() {}");
        assert!(copy.reference_dir().join("picture-1.png").is_file());
        assert!(!copy.app_dir().join("target").exists(), "compiler output is made again, not copied");
        assert!(copy.manifest.agent_session.is_none(), "a copy has its own conversation");
        assert!(!copy.agent_session_path().exists(), "and doesn't carry the original's");
        assert!(!copy.root.join(crate::feed::FEED_LOCK).exists(), "a copy does not share the original's feed lock");

        ws.delete().unwrap();
        assert!(!d.path().join("snake").join(MANIFEST).exists(), "the deleted project is no longer listed");
        assert!(d.path().join("snake/inbox").join(lifecycle::LOCK).is_file(), "the terminal shell keeps the coordination inode");
        assert!(!d.path().join("snake/app").exists(), "generated files are removed");

        // An app edited in place: Craft Anything's records go, the person's files stay.
        let mine = d.path().join("mine");
        std::fs::create_dir_all(&mine).unwrap();
        std::fs::write(mine.join("index.html"), "<p>hi</p>").unwrap();
        // Older in-place projects never reserved this root name. It stays app content
        // even after saving a conversation creates our lock in the reserved inbox.
        let personal_lock = b"The app's own lock record";
        std::fs::write(mine.join("feed.lock"), personal_lock).unwrap();
        let ws = Workspace::create_at(&mine, "Site", "x", TargetRef::None, Some(ExistingFiles::Edit))
            .expect("an existing root feed.lock must remain the person's app content");
        assert!(!ws.is_own_record(&mine.join("feed.lock")), "the older app filename remains unowned");
        std::fs::create_dir_all(ws.inbox_dir()).unwrap();
        std::fs::write(ws.agent_session_path(), "{}\n").unwrap();
        crate::feed::save(&ws.root, &mut crate::feed::load_for_write(&ws)).unwrap();
        assert!(mine.join(crate::feed::FEED_LOCK).is_file());
        let copy = ws.duplicate("Site copy").unwrap();
        assert!(copy.app_dir().join("index.html").is_file() && !copy.manifest.app_in_root, "the copy's app is in its app/");
        assert!(!copy.app_dir().join(MANIFEST).exists(), "without the original's records");
        assert!(!copy.app_dir().join(crate::feed::FEED_LOCK).exists(), "the lock is an owned record, not app content");
        assert_eq!(std::fs::read(mine.join("feed.lock")).unwrap(), personal_lock);
        assert_eq!(std::fs::read(copy.app_dir().join("feed.lock")).unwrap(), personal_lock, "a root app lock is copied as app content");
        ws.delete().unwrap();
        assert_eq!(std::fs::read_to_string(mine.join("index.html")).unwrap(), "<p>hi</p>");
        assert_eq!(std::fs::read(mine.join("feed.lock")).unwrap(), personal_lock, "ordinary deletion preserves the app's root lock");
        assert!(!mine.join(MANIFEST).exists() && !mine.join(AGENT_SESSION_FILE).exists());
        assert!(mine.join("inbox").join(lifecycle::LOCK).is_file() && mine.join("inbox").join(lifecycle::RECORD).is_file());
        assert!(!mine.join(crate::feed::FEED_LOCK).exists(), "an ordinary delete removes the owned lock record");
        assert!(clashes(&mine, ExistingFiles::Edit).unwrap().is_empty(), "a verified terminal reservation is reusable, not a personal-file clash");
        let reused = Workspace::create_at(&mine, "Next site", "Keep the personal app", TargetRef::None, Some(ExistingFiles::Edit)).unwrap();
        assert!(reused.manifest.app_in_root);
        assert_eq!(std::fs::read(mine.join("feed.lock")).unwrap(), personal_lock);
    }

    /// A `craft.lock` a person already had at the project root is their app file, not our lock:
    /// saving uses the inbox lock, and duplicating and deleting a project leave their file or
    /// folder (and its permissions) alone.
    #[test]
    fn a_legacy_root_craft_lock_is_the_persons_file() {
        use std::collections::BTreeSet;

        fn file(root: &Path) {
            std::fs::write(root.join("craft.lock"), b"the person's file").unwrap();
        }
        fn directory(root: &Path) {
            std::fs::create_dir(root.join("craft.lock")).unwrap();
            std::fs::write(root.join("craft.lock/keep.txt"), b"keep").unwrap();
        }
        fn check_file(root: &Path) {
            assert_eq!(std::fs::read(root.join("craft.lock")).unwrap(), b"the person's file");
        }
        fn check_directory(root: &Path) {
            assert_eq!(std::fs::read(root.join("craft.lock/keep.txt")).unwrap(), b"keep");
        }
        let d = tempfile::tempdir().unwrap();
        type Shape = (&'static str, fn(&Path), fn(&Path));
        let shapes: [Shape; 2] = [("file", file, check_file), ("folder", directory, check_directory)];
        for (name, make, check) in shapes {
            let root = d.path().join(name);
            std::fs::create_dir_all(&root).unwrap();
            std::fs::write(root.join("index.html"), "<p>hi</p>").unwrap();
            make(&root);
            let mut ws = Workspace::create_at(&root, name, "x", TargetRef::None, Some(ExistingFiles::Edit)).unwrap();
            #[cfg(unix)]
            let before = std::fs::metadata(root.join("craft.lock")).unwrap();
            ws.set_person(|m| m.asset_budget_usd = 42.0).unwrap();
            ws.save().unwrap();
            #[cfg(unix)]
            let after = std::fs::metadata(root.join("craft.lock")).unwrap();
            check(&root);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(before.permissions().mode() & 0o777, after.permissions().mode() & 0o777, "{name}: permissions unchanged");
                assert_eq!(
                    std::fs::metadata(ws.root.join(MANIFEST_LOCK)).unwrap().permissions().mode() & 0o777,
                    0o600,
                    "{name}: the lock is owner-only on Unix"
                );
            }
            assert!(ws.root.join(MANIFEST_LOCK).is_file(), "{name}: the save lock is in the inbox");
            assert!(!ws.is_own_record(&root.join("craft.lock")), "{name}: the root file is the person's");

            let copy = ws.duplicate(&format!("{name} copy")).unwrap();
            check(&copy.app_dir());
            assert!(copy.root.join(MANIFEST_LOCK).is_file(), "{name}: the copy has its own lock");
            check(&root);

            let stale = ws.clone();
            ws.delete().unwrap();
            check(&root);
            assert!(!root.join(MANIFEST).exists(), "{name}: the manifest is gone");
            let entries = std::fs::read_dir(root.join("inbox")).unwrap().map(|entry| entry.unwrap().file_name()).collect::<BTreeSet<_>>();
            let expected = [lifecycle::LOCK, lifecycle::RECORD].map(std::ffi::OsString::from).into_iter().collect::<BTreeSet<_>>();
            assert_eq!(entries, expected, "{name}: only terminal coordination records remain, without the save lock or request payloads");
            // This also validates the terminal state and removal of every other owned record.
            let terminal = ProjectGuard::terminal_shell(&root).unwrap();
            drop(terminal);
            assert_eq!(stale.save().unwrap_err().code, ErrorCode::NotFound, "{name}: a deleted owner cannot recreate its manifest");
            assert!(!root.join(MANIFEST).exists(), "{name}: the refused stale save leaves the manifest absent");
        }
    }

    #[test]
    fn duplicating_a_website_keeps_its_latest_language_choice() {
        for language in [None, Some(WebsiteLanguage::Requested { tag: "de".into() }), Some(WebsiteLanguage::Original)] {
            let d = tempfile::tempdir().unwrap();
            let mut ws = Workspace::create(d.path(), "Site", "Rebuild this website in French", TargetRef::None).unwrap();
            ws.set_person(|m| m.website_language = Some(WebsiteLanguage::Requested { tag: "fr".into() })).unwrap();
            let mut other = Workspace::open(&ws.root).unwrap();
            other.set_person(|m| m.website_language = language.clone()).unwrap();
            ws.save().unwrap();
            assert_eq!(ws.manifest.website_language, Some(WebsiteLanguage::Requested { tag: "fr".into() }), "the copying handle is still stale");
            let copy = ws.duplicate("Site copy").unwrap();
            assert_eq!(copy.manifest.website_language, language);
            assert_eq!(Workspace::open(&copy.root).unwrap().manifest.website_language, language, "the copy persists the current choice");
        }
    }

    #[test]
    fn normalized_resolves_dot_and_parent_components() {
        let root = std::env::current_dir().unwrap();
        assert_eq!(normalized(&root.join("a/../b/./c")), root.join("b/c"));
    }
}
