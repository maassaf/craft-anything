//! Starting a project from a request: the target, the folder, the stack the person asked for, the
//! asset budget from settings and whether assets may be generated. Shared by the CLI's `rebuild` and the `rebuild_start` tool.

use super::*;
use craft_anything_engine::Settings;
use craft_anything_engine::workspace::{ExistingFiles, Manifest, suggest_name};

/// Where a new project goes.
#[derive(Debug, Clone, Copy, Default)]
pub enum Place<'a> {
    /// A new folder in the projects folder from settings.
    #[default]
    Projects,
    /// A new folder inside this one.
    In(&'a Path),
    /// This folder itself ([`Workspace::create_at`]), with what its files are if it has any.
    At(&'a Path, Option<ExistingFiles>),
}

/// A stack picked by name for `--build-with` / `build_with` (an engine id or a stack's full name).
/// An engine id is its game default, except that a request about `target` asking for a console
/// program or an app gets that stack of the same toolchain: `rust` makes them "Rust (console)" and
/// "Rust + egui (eframe)" (#2920). A request that names no kind keeps the game default.
pub fn build_with(name: &str, request: &str, target: &TargetRef) -> Result<&'static stacks::Stack, ToolError> {
    let stack = stacks::resolve(name).ok_or_else(|| {
        let known = stacks::catalogue().iter().map(|s| s.engine.clone().unwrap_or_else(|| s.name.clone())).collect::<Vec<_>>().join(", ");
        ToolError::invalid(format!("Unknown build-with {name:?}.")).with_remediation(format!("Use one of: {known}."))
    })?;
    if stack.name.eq_ignore_ascii_case(name.trim()) {
        return Ok(stack);
    }
    let Some((kind, chosen)) = KindRegistry::built_in().choose(request, target, false) else { return Ok(stack) };
    // The app kind is also the fallback for a request that names no kind, so it needs the word.
    let says_app = kind.id() == "app" && [" app ", " apps ", " application ", " desktop "].iter().any(|w| stacks::words(request).contains(w));
    let asked = stacks::get(chosen).filter(|s| stacks::is_console(&s.name) || says_app);
    // Unity, Unreal and Godot list no toolchain, so an empty list never matches.
    Ok(asked.filter(|s| !stack.toolchains.is_empty() && s.toolchains == stack.toolchains).unwrap_or(stack))
}

/// The stack a project starts with. One edited in place keeps what its files are built with,
/// unless its request names another; any other goes by its request and target.
pub(super) fn first_stack(kinds: &KindRegistry, ws: &Workspace, deep: bool) -> Option<&'static str> {
    let m = &ws.manifest;
    let own = m.app_in_root && kinds.named(&m.request, &m.target).is_none();
    let found = own.then(|| stacks::found_in(&ws.app_dir())).flatten();
    found.map(|s| s.name.as_str()).or_else(|| kinds.choose(&m.request, &m.target, deep).map(|(_, stack)| stack))
}

/// Whether `folder` already holds a project (its `craft.json` is there).
pub fn has_project(folder: &Path) -> bool {
    folder.join(craft_anything_engine::workspace::MANIFEST).is_file()
}

/// What a run says after opening a folder: a request typed for one that already held a project
/// is a follow-up, not a new project's request.
pub fn attached_request(attached: bool, request: &str) -> Option<String> {
    attached.then(|| request.to_string())
}

/// What a created project starts with: its stack, the asset budget and build spending limit from
/// settings, whether its pictures and models may be generated, and its builder. They go into the
/// project's first save ([`Workspace::create_with`]), so a project on disk never lacks them. A
/// folder that already held a project is opened instead and keeps what the person set there.
pub struct NewProjectFields<'a> {
    pub stack: Option<&'a str>,
    pub budget: f64,
    pub build_budget: Option<f64>,
    pub generate_assets: bool,
    pub builder: Option<&'a str>,
}

impl NewProjectFields<'_> {
    pub fn fill(&self, m: &mut Manifest) {
        if let Some(name) = self.stack {
            m.stack = name.to_string();
        }
        m.asset_budget_usd = self.budget;
        m.build_budget_usd = self.build_budget;
        m.generate_assets = self.generate_assets;
        m.builder = self.builder.map(str::to_string);
        // Its first build names the limits it will use first (R5.3).
        m.limits_to_tell = Some(craft_anything_engine::workspace::LimitsToTell::New);
    }
}

/// A new project for `request` about `target` (a web address, an absolute path, or `-` for none),
/// at `place`, with the stack the person
/// picked (`build_with`), the asset budget from settings, and `generate_assets`: the person lets the
/// builder generate pictures and 3D models.
pub fn new_project(
    settings: &Settings,
    target: &str,
    request: &str,
    place: Place,
    build_with: Option<&str>,
    generate_assets: bool,
    builder: Option<&str>,
) -> Result<Workspace, ToolError> {
    let target_ref = if target.trim() == "-" { TargetRef::None } else { TargetRef::parse(target) };
    if target_ref == TargetRef::None && target.trim() != "-" {
        // A device target that doesn't parse says exactly what's wrong with it.
        if TargetRef::looks_like_device(target) {
            return Err(TargetRef::parse_device(target.trim().trim_matches('"').trim_start_matches(TargetRef::DEVICE_PREFIX))
                .err()
                .unwrap_or_else(|| ToolError::invalid(format!("{target:?} isn't an app on a device"))));
        }
        return Err(ToolError::invalid(format!("{target:?} is neither a web address, an app on a device nor an existing absolute path"))
            .with_remediation("Pass https://… for a website, adb:<serial>/<package> for an app on a phone or TV, a full path for a program, or - for none."));
    }
    let stack = build_with.map(|name| self::build_with(name, request, &target_ref)).transpose()?;
    let name = suggest_name(request, &target_ref);
    // A folder that already holds a project is attached, not recreated: its saved stack and the
    // fields the person owns stay as they are.
    let attached = matches!(&place, Place::At(folder, _) if has_project(folder));
    let fields = NewProjectFields {
        stack: stack.map(|s| s.name.as_str()),
        budget: settings.assets.budget(),
        build_budget: settings.build.spending_limit(),
        generate_assets,
        builder,
    };
    let fill = |m: &mut Manifest| fields.fill(m);
    Ok(match place {
        Place::Projects => Workspace::create_with(&settings.projects_dir(), &name, request, target_ref, fill)?,
        Place::In(dir) => Workspace::create_with(dir, &name, request, target_ref, fill)?,
        Place::At(folder, _) if attached => Workspace::open(folder)?,
        Place::At(folder, existing) => Workspace::create_at_with(folder, &name, request, target_ref, existing, fill)?,
    })
}
