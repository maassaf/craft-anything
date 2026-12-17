//! A builder's own hands, for coding agents that don't bring their own (an API-key model driven
//! by our agent loop): list, read, write and edit files in the project it's building, and run its
//! build commands. They work in the session's workspace (the one a rebuild run attached), paths
//! relative to its folder. Writes and commands go through the same approval policy as Claude
//! Code's (`interaction_tools::approve`): edits inside app/ and the usual build commands go ahead,
//! dev servers are refused, anything else asks the person (or goes ahead in Auto mode, except
//! what's never done unasked). Ids follow docs/tool-ids.md.

use super::interaction_tools::{CommandShell, approve, approve_in, command_deletes_outside, inbox, inside, really_inside, resolve, workspace_of};
use crate::tool::{Ctx, Effects, Requires, ToolOutput, ToolSpec, Toolset, parse_params, schema_of};
use crate::workspace::Workspace;
use craft_anything_evidence::{ErrorCode, ToolError};
use craft_anything_platform::process::Process;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Largest file one read returns (the rest is paged with offset/limit).
const MAX_READ: usize = 256 * 1024;
/// Largest project file a read holds in memory at once (16 MiB); larger files are refused.
const MAX_READ_FILE: u64 = 16 * 1024 * 1024;
/// Largest file a write may create.
const MAX_WRITE: usize = 8 * 1024 * 1024;
/// Most entries one listing returns.
const MAX_ENTRIES: usize = 2_000;
/// Output kept from a command (its tail, where errors are).
const OUTPUT_TAIL: usize = 24 * 1024;
/// Folders of build output and dependencies that listings and searches don't go into.
const SKIP: [&str; 9] = ["node_modules", "target", "vendor", "dist", "build", ".git", "Library", "Temp", "Intermediate"];
/// Most folder entries one search reads (skipped and failed ones too).
const MAX_SEARCHED: usize = 20_000;
/// Longest piece of a matching line a search returns.
const MATCH_LINE: usize = 300;

pub fn specs() -> Vec<ToolSpec> {
    let spec = |id, title, summary, beginner, effects, schema, run| ToolSpec {
        id,
        title,
        summary,
        beginner,
        toolset: Toolset::Build,
        effects,
        requires: Requires::Nothing,
        input_schema: schema,
        run,
    };
    vec![
        spec(
            "build_files_list",
            "List project files",
            "List files and folders in the app: app/ usually, or the project folder when the app is edited in place. A few levels deep; paths are relative to the project folder; build output and dependencies (node_modules, target, vendor, dist…) are skipped.",
            "Shows the files being built.",
            Effects::READ_ONLY,
            schema_of::<ListParams>,
            build_files_list,
        ),
        spec(
            "build_file_read",
            "Read a project file",
            "Read a text file in the project (app/, capture/, reference/…), paged by lines with offset/limit for big files.",
            "Reads one of the project's files.",
            Effects::READ_ONLY,
            schema_of::<ReadParams>,
            build_file_read,
        ),
        spec(
            "build_files_search",
            "Search project files",
            "Find text in the project's files (app/ by default, or a folder or file you name): each match's path, its line as build_file_read's offset, and the line itself. Exact, case-sensitive text; build output and dependencies are skipped.",
            "Finds text in the files being built.",
            Effects::READ_ONLY,
            schema_of::<SearchParams>,
            build_files_search,
        ),
        spec(
            "build_file_write",
            "Write a project file",
            "Create or replace a text file. Inside app/ this goes ahead; anywhere else asks the person.",
            "Writes one of the project's files.",
            Effects::WRITES_FILESYSTEM,
            schema_of::<WriteParams>,
            build_file_write,
        ),
        spec(
            "build_file_edit",
            "Edit a project file",
            "Replace exact text in a file: old_text must appear exactly once (or set replace_all). Inside app/ this goes ahead; anywhere else asks the person.",
            "Changes part of one of the project's files.",
            Effects::WRITES_FILESYSTEM,
            schema_of::<EditParams>,
            build_file_edit,
        ),
        spec(
            "build_checklist",
            "Update the checklist",
            "Show the person your plan as a short checklist and keep it current: todos with content (a plain step), activeForm (\"Drawing the map\") and status (pending, in_progress or completed). Call it again whenever a step changes; the app pins it above the prompt box.",
            "Shows the builder's plan as a checklist.",
            Effects::CHANGES_UI_STATE,
            schema_of::<ChecklistParams>,
            build_checklist,
        ),
        spec(
            "build_command_run",
            "Run a build command",
            "Run a command in app/ (npm install, npm run build, cargo build, the game engine's build…) and return its exit code and the end of its output. Common build commands go ahead; dev servers and watchers are refused (they never exit); anything else asks the person. A command that names no time limit stops after 20 minutes; timeout_secs asks for longer, up to the ceiling the person sets (build.command_limit_minutes, 2 hours unless they changed it).",
            "Runs a build step.",
            Effects::LAUNCHES_PROCESS.union(Effects::WRITES_FILESYSTEM).union(Effects::EXECUTES_FOREIGN_CODE),
            schema_of::<CommandParams>,
            build_command_run,
        ),
    ]
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListParams {
    /// A folder relative to the project (default: the app folder; for a project edited in
    /// place, the project folder itself).
    #[serde(default)]
    pub path: Option<String>,
    /// How many levels down (default 4, at most 8).
    #[serde(default)]
    pub depth: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReadParams {
    /// A file relative to the project, e.g. `app/src/main.rs` or `capture/README.md`.
    pub path: String,
    /// First line to return (0-based).
    #[serde(default)]
    pub offset: Option<usize>,
    /// How many lines (default: up to 256 KB).
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SearchParams {
    /// The exact text to find (case-sensitive).
    pub text: String,
    /// A folder or file relative to the project (default: the app folder; for a project edited
    /// in place, the project folder itself).
    #[serde(default)]
    pub path: Option<String>,
    /// Most matches to return (default 50, at most 200).
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WriteParams {
    /// A file relative to the project, e.g. `app/src/main.rs`.
    pub path: String,
    /// The whole new contents.
    pub content: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditParams {
    /// A file relative to the project.
    pub path: String,
    /// The exact text to replace.
    pub old_text: String,
    /// What replaces it.
    pub new_text: String,
    /// Replace every occurrence instead of exactly one.
    #[serde(default)]
    pub replace_all: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ChecklistParams {
    /// The steps, in order.
    pub todos: Vec<Todo>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct Todo {
    /// The step, in plain words.
    pub content: String,
    /// What it says while doing it ("Drawing the map").
    #[serde(default, rename = "activeForm")]
    pub active_form: Option<String>,
    /// `pending`, `in_progress` or `completed`.
    pub status: String,
}

/// The checklist is shown from the call itself (the run folds it into the project's feed); this
/// only checks it and says how far along it is.
fn build_checklist(_ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: ChecklistParams = parse_params(params)?;
    if p.todos.is_empty() || p.todos.len() > 30 {
        return Err(ToolError::invalid("Give 1 to 30 steps."));
    }
    if let Some(bad) = p.todos.iter().find(|t| !["pending", "in_progress", "completed"].contains(&t.status.as_str())) {
        return Err(ToolError::invalid(format!("status {:?} must be pending, in_progress or completed", bad.status)));
    }
    let done = p.todos.iter().filter(|t| t.status == "completed").count();
    Ok(ToolOutput::Value(json!({"steps": p.todos.len(), "done": done})))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CommandParams {
    /// The command, run in app/ (`&&` joins steps).
    pub command: String,
    /// Time limit in seconds (default 1200, or the person's ceiling if it is lower; at most that
    /// ceiling, 7200 unless they changed it).
    #[serde(default)]
    pub timeout_secs: Option<u64>,
}

/// The workspace this session is building, from the inbox a rebuild run attached.
fn workspace(ctx: &Ctx<'_>) -> Result<Workspace, ToolError> {
    inbox(ctx).as_ref().and_then(workspace_of).ok_or_else(|| {
        ToolError::new(ErrorCode::FeatureMissing, "These tools work only while a project is being built.")
            .with_remediation("Start a build (rebuild_start or the app), then use them from the builder.")
    })
}

/// `rel` inside the project folder, or an error (no escaping with `..`, an absolute path or a
/// link that leads out of the project).
/// Models often write the project's folders from the root (`/app/src/main.rs`): a path like that
/// whose first folder the project has is read inside the project, where it was meant (#24).
fn in_project(ws: &Workspace, rel: &str) -> Result<PathBuf, ToolError> {
    let from_root = rel.trim_start_matches(['/', '\\']);
    let names_a_folder = from_root != rel
        && from_root.split(['/', '\\']).next().is_some_and(|first| !first.is_empty() && (ws.root.join(first).is_dir() || ws.root.join(first) == ws.app_dir()));
    [Some(rel), names_a_folder.then_some(from_root)].into_iter().flatten().find_map(|r| resolve(&ws.root, r).filter(|p| really_inside(&ws.root, p))).ok_or_else(
        || ToolError::invalid(format!("{rel} is outside the project.")).with_remediation("Use a path relative to the project folder, like app/src/main.rs."),
    )
}

/// Resolve `rel` inside `ws`, falling back to `ws.app_dir()` when `rel` is missing at `ws.root`
/// and doesn't already start with `app/`. Commands via `build_command_run` execute inside `app/`,
/// so compiler diagnostics report paths relative to `app/` rather than the workspace root.
fn in_project_or_app(ws: &Workspace, rel: &str, for_write: bool) -> Result<PathBuf, ToolError> {
    let path = in_project(ws, rel)?;
    if ws.manifest.app_in_root || path.exists() || rel.starts_with(['/', '\\']) {
        return Ok(path);
    }
    let starts_with_app = inside(&ws.app_dir(), &path) || rel.split(['/', '\\']).find(|c| !c.is_empty() && *c != ".").is_none_or(|first| first == "app");
    if starts_with_app {
        return Ok(path);
    }
    let Some(app_path) = resolve(&ws.app_dir(), rel).filter(|p| really_inside(&ws.app_dir(), p) && really_inside(&ws.root, p)) else {
        return Ok(path);
    };
    if app_path.exists() {
        return Ok(app_path);
    }
    if for_write {
        let app_parent_exists = app_path.parent().is_some_and(|parent| parent != ws.app_dir() && parent.is_dir());
        let root_parent_exists = path.parent().is_some_and(|parent| parent != ws.root && parent.is_dir());
        if app_parent_exists && !root_parent_exists {
            return Ok(app_path);
        }
    }
    Ok(path)
}

fn shown(ws: &Workspace, p: &Path) -> String {
    let root = resolve(&ws.root, ".").unwrap_or_else(|| ws.root.clone());
    let rel = p.strip_prefix(&root).unwrap_or(p);
    if rel.as_os_str().is_empty() { ".".to_string() } else { rel.to_string_lossy().replace('\\', "/") }
}

fn refused(why: String) -> ToolError {
    ToolError::new(ErrorCode::ConsentRequired, why)
}

fn build_files_list(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: ListParams = parse_params(params)?;
    let ws = workspace(ctx)?;
    let default = if ws.manifest.app_in_root { "." } else { "app" };
    let root = in_project_or_app(&ws, p.path.as_deref().unwrap_or(default), false)?;
    // Our records are hidden from a listing of the project, but a listing of one of them (the
    // builder is told to read capture/ and reference/) shows what is in it.
    let listing_own = ws.is_own_record(&root);
    let depth = p.depth.unwrap_or(4).min(8);
    let mut entries = Vec::new();
    let mut stack = vec![(root.clone(), 0usize)];
    let mut truncated = false;
    while let Some((dir, d)) = stack.pop() {
        let mut items: Vec<_> = std::fs::read_dir(&dir).into_iter().flatten().flatten().collect();
        items.sort_by_key(|e| e.file_name());
        for e in items {
            if entries.len() >= MAX_ENTRIES {
                truncated = true;
                break;
            }
            let path = e.path();
            // Craft Anything's own records are not the app, even when the app is the project
            // folder; the brief names them and the builder must leave them alone.
            if !listing_own && ws.is_own_record(&path) {
                continue;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            // A link is listed but never followed: it may lead out of the project.
            if e.file_type().is_ok_and(|t| t.is_symlink()) {
                entries.push(json!({"path": shown(&ws, &path), "link": true}));
            } else if path.is_dir() {
                entries.push(json!({"path": format!("{}/", shown(&ws, &path))}));
                if d + 1 < depth && !SKIP.contains(&name.as_str()) {
                    stack.push((path, d + 1));
                }
            } else {
                entries.push(json!({"path": shown(&ws, &path), "bytes": e.metadata().map(|m| m.len()).unwrap_or(0)}));
            }
        }
    }
    Ok(ToolOutput::Value(json!({"root": shown(&ws, &root), "entries": entries, "truncated": truncated})))
}

/// Without this a builder searched its project with `native_bytes_find`, which gives byte offsets,
/// not lines, and reread the same page of a file until it ran out of steps (#2251).
fn build_files_search(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: SearchParams = parse_params(params)?;
    if p.text.is_empty() || p.text.contains('\n') {
        return Err(ToolError::invalid("Give the text to find, on one line."));
    }
    let ws = workspace(ctx)?;
    let default = if ws.manifest.app_in_root { "." } else { "app" };
    let root = in_project_or_app(&ws, p.path.as_deref().unwrap_or(default), false)?;
    if !root.exists() {
        return Err(
            ToolError::invalid(format!("{} isn't in the project.", shown(&ws, &root))).with_remediation("List the project's files with build_files_list.")
        );
    }
    let searching_own = ws.is_own_record(&root);
    let limit = p.limit.unwrap_or(50).clamp(1, 200);
    let mut matches = Vec::new();
    let mut more = false;
    let mut left = MAX_SEARCHED;
    // Folders that couldn't be listed in full: the search didn't see what's in them.
    let mut unreadable = Vec::new();
    let mut stack = vec![root.clone()];
    'walk: while let Some(path) = stack.pop() {
        if path.is_dir() {
            // Out of budget: a queued folder isn't opened, only said to be unsearched.
            if left == 0 {
                more = true;
                continue;
            }
            let Ok(dir) = std::fs::read_dir(&path) else {
                unreadable.push(shown(&ws, &path));
                continue;
            };
            let (mut items, failed, cut) = take_entries(dir, &mut left);
            if failed {
                unreadable.push(shown(&ws, &path));
            }
            more |= cut;
            // Popped from the end, so reversed to search in name order (a cut folder keeps the
            // entries the system listed first).
            items.sort_by_key(|e| std::cmp::Reverse(e.file_name()));
            for e in items {
                let name = e.file_name();
                // A link is never followed: it may lead out of the project.
                let skip = e.file_type().map_or(true, |t| t.is_symlink() || (t.is_dir() && SKIP.contains(&name.to_string_lossy().as_ref())));
                if !skip && (searching_own || !ws.is_own_record(&e.path())) {
                    stack.push(e.path());
                }
            }
            continue;
        }
        // Too big for a builder to read, or binary: not text it can edit.
        let Ok(bytes) = craft_anything_platform::fs::read_file_capped(&path, MAX_READ_FILE) else { continue };
        if bytes.iter().take(8000).any(|b| *b == 0) {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        for (offset, line) in text.lines().enumerate().filter(|(_, l)| l.contains(&p.text)) {
            if matches.len() == limit {
                more = true;
                break 'walk;
            }
            let line = line.trim();
            let at = line.find(&p.text).unwrap_or(0);
            // A minified file's line can be huge: show the part around the match.
            let start = line.floor_char_boundary(at.saturating_sub(MATCH_LINE / 2));
            let shown_line = line.get(start..line.floor_char_boundary(start + MATCH_LINE)).unwrap_or(line);
            matches.push(json!({"path": shown(&ws, &path), "offset": offset, "text": shown_line}));
        }
    }
    let mut v = json!({"root": shown(&ws, &root), "matches": matches, "more": more});
    if !unreadable.is_empty() {
        v["unreadable"] = json!(unreadable);
    }
    Ok(ToolOutput::Value(v))
}

/// Take a folder's entries while `left` allows, each read (a failed one too) counting against it.
/// Returns them, whether any read failed, and whether entries were left unread.
fn take_entries<T>(mut entries: impl Iterator<Item = std::io::Result<T>>, left: &mut usize) -> (Vec<T>, bool, bool) {
    let (mut taken, mut failed) = (Vec::new(), false);
    loop {
        if *left == 0 {
            // One more read says whether there was more.
            return match entries.next() {
                Some(e) => (taken, failed || e.is_err(), true),
                None => (taken, failed, false),
            };
        }
        let Some(e) = entries.next() else { return (taken, failed, false) };
        *left -= 1;
        match e {
            Ok(e) => taken.push(e),
            Err(_) => failed = true,
        }
    }
}

/// Read a project file a builder can hold in memory, with a plain error for one over the cap.
fn read_file_for_builder(path: &Path, shown: &str) -> Result<Vec<u8>, ToolError> {
    capped_for_builder(path, shown, "read", "Read a smaller file, or use a build command to print the part you need.")
}

/// Read a project file as text for an edit, refusing one over the same cap before it is loaded.
fn read_text_for_edit(path: &Path, shown: &str) -> Result<String, ToolError> {
    let bytes = capped_for_builder(path, shown, "edit", "Edit a smaller file, or use a build command to change it.")?;
    String::from_utf8(bytes).map_err(|e| ToolError::io(path.display(), std::io::Error::new(std::io::ErrorKind::InvalidData, e)))
}

/// Read a whole project file with the builder's memory cap, so no path loads an oversized file.
fn capped_for_builder(path: &Path, shown: &str, action: &str, remedy: &str) -> Result<Vec<u8>, ToolError> {
    craft_anything_platform::fs::read_file_capped(path, MAX_READ_FILE).map_err(|e| {
        if e.code == ErrorCode::OverLimit {
            ToolError::new(ErrorCode::OverLimit, format!("{shown} is larger than the {} MB a builder can {action} at once.", MAX_READ_FILE / (1024 * 1024)))
                .with_remediation(remedy)
        } else {
            e
        }
    })
}

fn build_file_read(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: ReadParams = parse_params(params)?;
    let ws = workspace(ctx)?;
    let path = in_project_or_app(&ws, &p.path, false)?;
    let bytes = read_file_for_builder(&path, &p.path)?;
    if bytes.iter().take(8000).any(|b| *b == 0) {
        return Err(ToolError::invalid(format!("{} is a binary file.", p.path)).with_remediation("Read text files; look at pictures with your own viewer."));
    }
    let text = String::from_utf8_lossy(&bytes);
    let lines: Vec<&str> = text.lines().collect();
    let start = p.offset.unwrap_or(0).min(lines.len());
    let mut out = String::new();
    let mut n = 0usize;
    let mut cut = false;
    for line in lines.iter().skip(start) {
        if p.limit.is_some_and(|l| n >= l) || (n > 0 && out.len() + line.len() > MAX_READ) {
            break;
        }
        // A line longer than a page comes cut to one, so reading always moves on (#280).
        let part = line.get(..line.floor_char_boundary(MAX_READ)).unwrap_or(line);
        cut |= part.len() < line.len();
        out.push_str(part);
        out.push('\n');
        n += 1;
    }
    let mut v = json!({"path": shown(&ws, &path), "offset": start, "lines": n, "total_lines": lines.len(), "more": start + n < lines.len(), "text": out});
    if cut {
        v["note"] = json!(format!("Line {} is longer than {} KiB, so only its start is shown.", start + 1, MAX_READ / 1024));
    }
    Ok(ToolOutput::Value(v))
}

fn write_checked(ctx: &mut Ctx<'_>, path: &Path, content: &str) -> Result<(), ToolError> {
    if content.len() > MAX_WRITE {
        return Err(ToolError::invalid("That file is too big to write in one go (8 MB at most)."));
    }
    approve(ctx, "Write", &json!({"file_path": path.display().to_string()}))?.map_err(refused)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| ToolError::io(dir.display(), e))?;
    }
    crate::project::write_atomic(path, content.as_bytes())
}

fn build_file_write(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: WriteParams = parse_params(params)?;
    let ws = workspace(ctx)?;
    let path = in_project_or_app(&ws, &p.path, true)?;
    write_checked(ctx, &path, &p.content)?;
    let mut out = json!({"written": shown(&ws, &path), "bytes": p.content.len()});
    // A model that leaves out `app/` would otherwise build beside the app, where no check looks.
    if !inside(&ws.app_dir(), &path) {
        out["note"] = json!("This file is outside app/: the app's own files go in app/ (paths like app/package.json).");
    }
    Ok(ToolOutput::Value(out))
}

fn build_file_edit(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: EditParams = parse_params(params)?;
    let ws = workspace(ctx)?;
    let path = in_project_or_app(&ws, &p.path, false)?;
    let text = read_text_for_edit(&path, &p.path)?;
    let count = if p.old_text.is_empty() { 0 } else { text.matches(p.old_text.as_str()).count() };
    let new = match (count, p.replace_all) {
        (0, _) => return Err(ToolError::invalid(format!("old_text isn't in {}.", p.path)).with_remediation("Read the file again and copy the text exactly.")),
        (1, _) | (_, true) => text.replace(p.old_text.as_str(), &p.new_text),
        (n, false) => {
            return Err(ToolError::invalid(format!("old_text appears {n} times in {}.", p.path))
                .with_remediation("Include more surrounding text so it appears once, or set replace_all."));
        }
    };
    write_checked(ctx, &path, &new)?;
    Ok(ToolOutput::Value(json!({"edited": shown(&ws, &path), "replaced": if p.replace_all { count } else { 1 }})))
}

fn build_command_run(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    // The operator selects this for the entire process. Neither the project nor a tool call
    // can switch a rejected command back to the host shell. Even an empty value is an opt-in.
    let runner = std::env::var_os("CRAFT_ANYTHING_ISOLATED_BUILD").map(PathBuf::from);
    build_command_with(ctx, params, runner.as_deref())
}

fn build_command_with(ctx: &mut Ctx<'_>, params: Value, runner: Option<&Path>) -> Result<ToolOutput, ToolError> {
    let p: CommandParams = parse_params(params)?;
    let ws = workspace(ctx)?;
    let app = ws.app_dir();
    if runner.is_some() {
        if p.command != "node --run build" || ws.manifest.app_in_root {
            return Err(ToolError::invalid("The isolated build check accepts only `node --run build` in a generated app/ folder."));
        }
    } else {
        std::fs::create_dir_all(&app).map_err(|e| ToolError::io(app.display(), e))?;
    }
    // Asked under the name of the shell that runs it, so a command cmd reads differently isn't
    // judged as Bash would read it. Commands run in app/, so the approval and recheck resolve
    // paths from there too.
    let shell = CommandShell::for_build_commands();
    let deletes_before = command_deletes_outside(&p.command, &ws, &app);
    approve_in(ctx, shell.approval_name(), &json!({"command": p.command}), &app)?.map_err(refused)?;
    if !deletes_before && command_deletes_outside(&p.command, &ws, &app) {
        return Err(ToolError::invalid("This command's delete now reaches outside the project; check the path and run it again."));
    }
    let inner = app.join("app");
    let had_inner = inner.is_dir();
    let cancel = ctx.cancel.clone();
    // Read again: the person may have lowered the project's limit while the command waited for
    // approval. A project that can't be read now doesn't run it.
    let now = Workspace::open(&ws.root)?;
    let ceiling = ctx.session.settings.build.command_limit_for(&now.manifest);
    let limit = command_limit(p.timeout_secs, ceiling);
    ctx.report(None, format!("Running {}", p.command.chars().take(120).collect::<String>()));
    let out = if let Some(path) = runner {
        if now.manifest.app_in_root || !really_inside(&ws.root, &app) {
            return Err(ToolError::invalid("The isolated build check needs a generated app/ folder inside this project."));
        }
        #[cfg(all(windows, target_arch = "aarch64"))]
        {
            craft_anything_platform::isolated_build::check(path, &app, limit, std::sync::Arc::new(move || cancel.is_cancelled()))
        }
        #[cfg(not(all(windows, target_arch = "aarch64")))]
        {
            let _ = path;
            Err(ToolError::new(ErrorCode::FeatureMissing, "The isolated build check requires Windows on ARM64."))
        }
    } else {
        // The same value the approval was asked under: Unknown never comes from here.
        let (program, flag) = if shell == CommandShell::Cmd { ("cmd", "/C") } else { ("sh", "-c") };
        Process::new(program)
            .args([flag, p.command.as_str()])
            .cwd(&app)
            .timeout(limit)
            .stdout_cap(4 * 1024 * 1024)
            .stderr_cap(4 * 1024 * 1024)
            .cancel_when(move || cancel.is_cancelled())
            .label("the build command")
            .run()
    }
    .map_err(|e| explain_time_limit(e, limit, ceiling))?;
    let tail = |s: String| -> String {
        let skip = s.len().saturating_sub(OUTPUT_TAIL);
        let mut start = skip;
        while !s.is_char_boundary(start) {
            start += 1;
        }
        s.get(start..).unwrap_or_default().to_string()
    };
    let mut v = json!({
        "command": p.command,
        "ran_in": ws.app_place(),
        "exit_code": out.code,
        "succeeded": out.success,
        "stdout": tail(out.stdout_text()),
        "stderr": tail(out.stderr_text()),
    });
    if runner.is_some() {
        v["ran_in"] = json!("read-only copy of app/");
        v["isolated"] = json!(true);
        v["note"] = json!("Offline check only. Temporary build output was discarded; no files were installed in the project.");
        return Ok(ToolOutput::Value(v));
    }
    // A model that reads file paths and commands from one base starts with `cd app`, or makes its
    // project with `cargo new app`, from inside app/.
    let first = p.command.split(['&', ';', '\n']).next().unwrap_or_default().trim().replace('\\', "/");
    if ["cd app", "cd app/", "cd ./app", "cd ./app/"].contains(&first.as_str()) && !inner.is_dir() {
        v["note"] = json!(format!("Commands already run in {}: leave out `cd app`.", ws.app_place()));
    } else if !had_inner && app != ws.root && ["Cargo.toml", "package.json"].iter().any(|m| inner.join(m).is_file()) {
        // Only a project: a folder named app is fine there (Next.js keeps its routes in one).
        v["note"] = json!(
            "This made a project in app/app/: commands already run in app/, so the app's project goes in app/ itself (app/Cargo.toml, app/package.json)."
        );
    }
    Ok(ToolOutput::Value(v))
}

/// How long a build command may run: what it asked for, held to the person's ceiling, else the
/// default limit, or the ceiling if that is lower (#2429).
fn command_limit(asked: Option<u64>, ceiling: Duration) -> Duration {
    asked.map_or_else(|| ceiling.min(crate::settings::COMMAND_DEFAULT_LIMIT), |secs| Duration::from_secs(secs.max(1)).min(ceiling))
}

/// A command stopped at its time limit (the process's `wall` deadline) tells the builder how long
/// it ran, how much longer it may ask for, and which commands no limit helps. Other errors pass.
fn explain_time_limit(e: ToolError, limit: Duration, ceiling: Duration) -> ToolError {
    let deadline = e.details.as_ref().and_then(|d| d.get("deadline")).and_then(Value::as_str);
    if e.code != ErrorCode::TimedOut || deadline != Some("wall") {
        return e;
    }
    e.with_remediation(format!(
        "It ran for {} and was stopped. If the work is real and needs longer, run it again with timeout_secs up to {} ({}). A search of the whole disk, a watcher or a server never ends, so no time limit is long enough for them: run something that finishes instead.",
        in_words(limit),
        ceiling.as_secs(),
        in_words(ceiling)
    ))
}

/// A time limit as people say it: whole hours, whole minutes, else seconds.
fn in_words(d: Duration) -> String {
    let secs = d.as_secs();
    let plural = |n: u64, one: &str| if n == 1 { format!("1 {one}") } else { format!("{n} {one}s") };
    if secs >= 3600 && secs.is_multiple_of(3600) {
        plural(secs / 3600, "hour")
    } else if secs >= 60 && secs.is_multiple_of(60) {
        plural(secs / 60, "minute")
    } else {
        plural(secs, "second")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inbox::InboxDir;
    use crate::workspace::{ExistingFiles, TargetRef};
    use crate::{CallOptions, Caller, Consent, Engine};
    use std::sync::Arc;

    fn building() -> (std::path::PathBuf, Workspace, Engine) {
        let mut s = crate::testing::session();
        let dir = s.config_dir();
        let ws = Workspace::create(&dir, "Snake", "A snake game", TargetRef::None).unwrap();
        s.ext.insert(Arc::new(InboxDir(ws.inbox_dir())));
        (dir, ws, Engine::new(s))
    }

    fn call(e: &Engine, id: &str, p: Value) -> Result<Value, ToolError> {
        e.call(id, p, CallOptions::new(Caller::Mcp).with_consent(Consent::Granted)).map(|o| o.to_json()["result"].clone())
    }

    /// A search's folder reads stop at its entry budget, failed reads included.
    #[test]
    fn a_folder_listing_stops_reading_at_the_budget() {
        let reads = std::cell::Cell::new(0);
        let entries = std::iter::repeat_with(|| {
            reads.set(reads.get() + 1);
            Err::<(), _>(std::io::Error::other("unreadable"))
        });
        let mut left = 5;
        let (taken, failed, cut) = take_entries(entries.take(100_000), &mut left);
        assert!(taken.is_empty() && failed && cut && left == 0);
        assert!(reads.get() < 10, "{} reads for a budget of 5", reads.get());
    }

    /// #2251: a builder that can only find byte offsets rereads the same page until it runs out
    /// of steps. A search gives the line, and reading at it shows the match.
    #[test]
    fn a_search_finds_the_line_a_read_then_opens() {
        let (_d, ws, e) = building();
        let body: String =
            (0..500).map(|i| if i == 420 { "ipcMain.handle('form-popup:set-db', setDb);\n".to_string() } else { format!("// line {i}\n") }).collect();
        call(&e, "build_file_write", json!({"path": "app/electron/main.cjs", "content": body})).unwrap();
        std::fs::create_dir_all(ws.app_dir().join("node_modules/dep")).unwrap();
        std::fs::write(ws.app_dir().join("node_modules/dep/index.js"), "form-popup:set-db").unwrap();
        let found = call(&e, "build_files_search", json!({"text": "form-popup:set-db"})).unwrap();
        let m = found["matches"].as_array().unwrap();
        assert_eq!(m.len(), 1, "dependencies aren't searched: {found}");
        assert_eq!(m[0]["path"], "app/electron/main.cjs");
        let page = call(&e, "build_file_read", json!({"path": m[0]["path"], "offset": m[0]["offset"], "limit": 1})).unwrap();
        assert!(page["text"].as_str().unwrap().contains("form-popup:set-db"), "{page}");
        let capped = call(&e, "build_files_search", json!({"text": "// line", "limit": 3})).unwrap();
        assert!(capped["matches"].as_array().unwrap().len() == 3 && capped["more"] == true, "{capped}");
        assert!(call(&e, "build_files_search", json!({"text": "x", "path": "app/missing"})).is_err());
    }

    #[test]
    fn a_builder_reads_writes_and_edits_inside_its_project() {
        let (_d, ws, e) = building();
        call(&e, "build_file_write", json!({"path": "app/src/main.rs", "content": "fn main() {\n    println!(\"hi\");\n}\n"})).unwrap();
        let r = call(&e, "build_file_read", json!({"path": "app/src/main.rs"})).unwrap();
        assert_eq!(r["total_lines"], 3);
        call(&e, "build_file_edit", json!({"path": "app/src/main.rs", "old_text": "\"hi\"", "new_text": "\"hello\""})).unwrap();
        assert!(std::fs::read_to_string(ws.app_dir().join("src/main.rs")).unwrap().contains("hello"));
        let list = call(&e, "build_files_list", json!({})).unwrap();
        assert_eq!(list["root"], "app");
        assert!(list["entries"].to_string().contains("app/src/main.rs"), "{list}");
        let page = call(&e, "build_file_read", json!({"path": "app/src/main.rs", "offset": 1, "limit": 1})).unwrap();
        assert_eq!(page["text"], "    println!(\"hello\");\n");
        assert_eq!(page["more"], true);
        // Not found, ambiguous, outside the project.
        assert!(call(&e, "build_file_edit", json!({"path": "app/src/main.rs", "old_text": "nope", "new_text": "x"})).is_err());
        assert!(call(&e, "build_file_read", json!({"path": "../../etc/passwd"})).is_err());
        assert!(call(&e, "build_file_write", json!({"path": "../outside.txt", "content": "x"})).is_err());
    }

    /// A project file over the read cap is refused instead of being read whole; a file exactly at
    /// the cap still reads, with only its first page returned.
    #[test]
    fn a_file_over_the_read_cap_is_refused() {
        let (_d, ws, e) = building();
        std::fs::create_dir_all(ws.app_dir()).unwrap();
        let cap = MAX_READ_FILE as usize;
        std::fs::write(ws.app_dir().join("over-cap.txt"), "a".repeat(cap + 1)).unwrap();
        let err = call(&e, "build_file_read", json!({"path": "app/over-cap.txt"})).unwrap_err();
        assert_eq!(err.code, ErrorCode::OverLimit);
        assert!(err.message.contains("16 MB"), "{err:?}");
        std::fs::write(ws.app_dir().join("at-cap.txt"), "a".repeat(cap)).unwrap();
        let ok = call(&e, "build_file_read", json!({"path": "app/at-cap.txt"})).unwrap();
        assert_eq!((ok["lines"].as_u64(), ok["text"].as_str().map(str::len)), (Some(1), Some(MAX_READ + 1)));
    }

    /// An edit refuses a project file over the 16 MiB cap before reading it, and changes nothing.
    #[test]
    fn a_file_over_the_edit_cap_is_refused_and_left_unchanged() {
        let (_d, ws, e) = building();
        std::fs::create_dir_all(ws.app_dir()).unwrap();
        let original = format!("old{}", "a".repeat(MAX_READ_FILE as usize));
        let path = ws.app_dir().join("over-cap.txt");
        std::fs::write(&path, &original).unwrap();
        let err = call(&e, "build_file_edit", json!({"path": "app/over-cap.txt", "old_text": "old", "new_text": "new"})).unwrap_err();
        assert_eq!(err.code, ErrorCode::OverLimit);
        assert!(err.message.contains("16 MB"), "{err:?}");
        assert_eq!(std::fs::read(&path).unwrap(), original.as_bytes(), "a refused edit must not change the file");
    }

    /// A file exactly at the edit cap still reads, and an edit that fits the write cap is saved.
    #[test]
    fn a_file_at_the_edit_cap_can_be_edited() {
        let (_d, ws, e) = building();
        std::fs::create_dir_all(ws.app_dir()).unwrap();
        let cap = MAX_READ_FILE as usize;
        let head = "start\n";
        let mut original = String::with_capacity(cap);
        original.push_str(head);
        original.push_str(&"a".repeat(cap - head.len()));
        let path = ws.app_dir().join("at-cap.txt");
        std::fs::write(&path, &original).unwrap();
        // Long enough that replacing it brings the file under the 8 MB a write may hold.
        let old = "a".repeat(9 * 1024 * 1024);
        let out = call(&e, "build_file_edit", json!({"path": "app/at-cap.txt", "old_text": old, "new_text": "b"})).unwrap();
        assert_eq!(out["replaced"], 1);
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.starts_with("start\nb"), "{:.20}", saved);
        assert_eq!(saved.len(), cap - old.len() + 1);
    }

    /// "Work on my project" keeps the app in the project root: the default listing must be that
    /// root, not a missing or nested `app/`, and not Craft Anything's own records.
    #[test]
    fn a_project_edited_in_place_is_listed_from_its_own_folder() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("main.py"), "print('hi')\n").unwrap();
        std::fs::create_dir_all(d.path().join("src")).unwrap();
        std::fs::write(d.path().join("src/app.py"), "x = 1\n").unwrap();
        // A nested app/ would be the wrong default: the app itself is the root.
        std::fs::create_dir_all(d.path().join("app")).unwrap();
        std::fs::write(d.path().join("app/other.txt"), "not the app\n").unwrap();
        let mut s = crate::testing::session();
        let ws = Workspace::create_at(d.path(), "Mine", "Add a page", TargetRef::None, Some(ExistingFiles::Edit)).unwrap();
        // checks/ isn't a Craft Anything record the builder must avoid: it keeps its own notes there.
        std::fs::create_dir_all(d.path().join("checks")).unwrap();
        std::fs::write(d.path().join("checks/notes.md"), "note\n").unwrap();
        // capture/ is an own record in the root listing, but the brief tells the builder to read it.
        std::fs::create_dir_all(d.path().join("capture/pages")).unwrap();
        std::fs::write(d.path().join("capture/README.md"), "evidence\n").unwrap();
        std::fs::write(d.path().join("capture/pages/index.html"), "<p>evidence</p>\n").unwrap();
        // A dependency tree bigger than the entry cap must not crowd out the app's own files.
        std::fs::create_dir_all(d.path().join("vendor")).unwrap();
        for i in 0..MAX_ENTRIES + 10 {
            std::fs::write(d.path().join("vendor").join(format!("f{i:04}.txt")), b"x").unwrap();
        }
        s.ext.insert(Arc::new(InboxDir(ws.inbox_dir())));
        let e = Engine::new(s);

        let list = call(&e, "build_files_list", json!({})).unwrap();
        assert_eq!(list["root"], ".");
        let entries = list["entries"].to_string();
        assert!(entries.contains("main.py") && entries.contains("src/app.py"), "{list}");
        assert!(entries.contains("app/other.txt"), "a real nested folder is still part of the root: {list}");
        assert!(entries.contains("checks/notes.md"), "the builder's own check notes stay visible: {list}");
        assert!(!entries.contains("craft.json"), "Craft Anything's own records are not app files: {list}");
        assert!(!entries.contains("capture/"), "capture stays out of the default root listing: {list}");
        assert!(entries.contains("vendor/"), "the dependency folder is listed but not walked: {list}");
        assert_eq!(list["truncated"], false, "vendor must not consume the entry cap: {list}");

        // The brief tells the builder to read capture/, so an explicit listing is allowed.
        let capture = call(&e, "build_files_list", json!({"path": "capture"})).unwrap();
        assert_eq!(capture["root"], "capture");
        assert!(capture["entries"].to_string().contains("capture/README.md"), "{capture}");
        assert!(capture["entries"].to_string().contains("capture/pages/"), "{capture}");
        let pages = call(&e, "build_files_list", json!({"path": "capture/pages"})).unwrap();
        assert_eq!(pages["root"], "capture/pages");
        assert!(pages["entries"].to_string().contains("capture/pages/index.html"), "{pages}");
        std::fs::create_dir_all(d.path().join("reference")).unwrap();
        std::fs::write(d.path().join("reference/look.png"), "x").unwrap();
        let reference = call(&e, "build_files_list", json!({"path": "reference"})).unwrap();
        assert!(reference["entries"].to_string().contains("reference/look.png"), "{reference}");

        // An explicit nested folder is still listed by that path.
        let nested = call(&e, "build_files_list", json!({"path": "app"})).unwrap();
        assert_eq!(nested["root"], "app");
        assert!(nested["entries"].to_string().contains("app/other.txt"), "{nested}");
    }

    /// A project path with `..` must not make listing paths absolute or hide an explicit capture.
    #[test]
    fn an_explicit_capture_listing_handles_a_project_path_with_dot_dot() {
        let base = tempfile::tempdir().unwrap();
        let project = base.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let dotted = project.join("..").join("project");
        let mut s = crate::testing::session();
        let ws = Workspace::create_at(&dotted, "Mine", "Look at the evidence", TargetRef::None, None).unwrap();
        std::fs::create_dir_all(ws.capture_dir()).unwrap();
        std::fs::write(ws.capture_dir().join("README.md"), "evidence\n").unwrap();
        assert!(ws.is_own_record(&ws.capture_dir().join("README.md")), "capture is an own record");
        s.ext.insert(Arc::new(InboxDir(ws.inbox_dir())));
        let e = Engine::new(s);

        let capture = call(&e, "build_files_list", json!({"path": "capture"})).unwrap();
        assert_eq!(capture["root"], "capture");
        let entries = capture["entries"].to_string();
        assert!(entries.contains("capture/README.md"), "{capture}");
        let absolute = base.path().to_string_lossy().into_owned();
        assert!(!entries.contains(&absolute), "paths stay relative: {capture}");
    }

    /// A link to a folder; false where this system won't let a test make one.
    fn link_dir(target: &Path, link: &Path) -> bool {
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(target, link);
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_dir(target, link);
        made.is_ok()
    }

    #[test]
    fn a_link_in_the_project_cannot_lead_outside_it() {
        let (_d, ws, e) = building();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.txt"), "secret").unwrap();
        std::fs::create_dir_all(ws.app_dir().join("src")).unwrap();
        if !link_dir(outside.path(), &ws.app_dir().join("out")) {
            eprintln!("skipped: this system won't make links for tests");
            return;
        }
        assert!(call(&e, "build_file_read", json!({"path": "app/out/secret.txt"})).is_err());
        assert!(call(&e, "build_file_edit", json!({"path": "app/out/secret.txt", "old_text": "secret", "new_text": "x"})).is_err());
        assert!(call(&e, "build_file_write", json!({"path": "app/out/new.txt", "content": "x"})).is_err());
        assert!(call(&e, "build_file_write", json!({"path": "app/out/deeper/new.txt", "content": "x"})).is_err());
        assert_eq!(std::fs::read_to_string(outside.path().join("secret.txt")).unwrap(), "secret");
        assert!(!outside.path().join("new.txt").exists() && !outside.path().join("deeper").exists());
        // Listing shows the link but doesn't walk into it.
        let list = call(&e, "build_files_list", json!({})).unwrap();
        assert!(list["entries"].as_array().unwrap().iter().any(|x| x["path"] == "app/out" && x["link"] == true), "{list}");
        assert!(!list.to_string().contains("secret.txt"), "{list}");
        assert!(call(&e, "build_files_list", json!({"path": "app/out"})).is_err());
        // A link that stays inside the project still works.
        assert!(link_dir(&ws.app_dir().join("src"), &ws.app_dir().join("alias")));
        call(&e, "build_file_write", json!({"path": "app/alias/lib.rs", "content": "x"})).unwrap();
        assert!(ws.app_dir().join("src/lib.rs").is_file());
    }

    /// #280: a line longer than a page left reading stuck at it, with nothing shown.
    #[test]
    fn a_line_longer_than_a_page_is_shown_cut() {
        let (_d, _ws, e) = building();
        let long = "x".repeat(MAX_READ + 44_000);
        call(&e, "build_file_write", json!({"path": "app/min.js", "content": format!("{long}\nend\n")})).unwrap();
        let first = call(&e, "build_file_read", json!({"path": "app/min.js"})).unwrap();
        assert_eq!((first["lines"].as_u64(), first["more"].as_bool()), (Some(1), Some(true)));
        assert_eq!(first["text"].as_str().map(str::len), Some(MAX_READ + 1));
        assert!(first["note"].as_str().is_some_and(|n| n.contains("Line 1")), "{first}");
        let next = call(&e, "build_file_read", json!({"path": "app/min.js", "offset": 1})).unwrap();
        assert_eq!((next["text"].as_str(), next["more"].as_bool(), next.get("note")), (Some("end\n"), Some(false), None));
    }

    /// #24: a model that writes `/app/…` builds the app, and one that leaves out `app/` is told.
    #[test]
    fn paths_from_the_root_name_the_project_folders() {
        let (_d, ws, e) = building();
        let r = call(&e, "build_file_write", json!({"path": "/app/package.json", "content": "{}"})).unwrap();
        assert_eq!((r["written"].as_str(), r.get("note")), (Some("app/package.json"), None));
        assert!(ws.app_dir().join("package.json").is_file());
        // Backslashes separate folders only on Windows; elsewhere they're part of a name.
        let read = if cfg!(windows) { "\\app\\package.json" } else { "/app/package.json" };
        assert_eq!(call(&e, "build_file_read", json!({"path": read})).unwrap()["text"], "{}\n");
        assert!(call(&e, "build_files_list", json!({"path": "/app"})).unwrap()["entries"].to_string().contains("app/package.json"));
        // A folder the project doesn't have stays outside it.
        assert!(call(&e, "build_file_read", json!({"path": "/etc/passwd"})).is_err());
        assert!(call(&e, "build_file_write", json!({"path": "/nowhere/x.txt", "content": "x"})).is_err());
        assert!(call(&e, "build_file_write", json!({"path": "/../outside.txt", "content": "x"})).is_err());
        let stray = call(&e, "build_file_write", json!({"path": "index.html", "content": "<p>hi</p>"})).unwrap();
        assert!(stray["note"].as_str().unwrap().contains("outside app/"), "{stray}");
    }

    #[test]
    fn writes_outside_app_and_dev_servers_follow_the_policy() {
        let (_d, ws, e) = building();
        // Auto mode is on by default: outside app/ (but inside the project) goes ahead.
        call(&e, "build_file_write", json!({"path": "checks/notes.md", "content": "ok"})).unwrap();
        // The person's own records are never written unasked.
        assert!(call(&e, "build_file_write", json!({"path": "craft.json", "content": "{}"})).is_err());
        assert!(ws.root.join("craft.json").is_file(), "untouched");
        // Dev servers never exit: refused before anything runs.
        let err = call(&e, "build_command_run", json!({"command": "npm run dev"})).unwrap_err();
        assert!(err.message.contains("dev servers"), "{}", err.message);
    }

    fn isolated_command(e: &Engine, runner: &Path, command: &str) -> Result<Value, ToolError> {
        let mut session = e.session();
        let mut ctx = Ctx { tool: "build_command_run", session: &mut session, cancel: crate::CancelToken::default(), progress: &|_| {}, caller: Caller::Mcp };
        build_command_with(&mut ctx, json!({"command": command}), Some(runner)).map(|o| o.to_json()["result"].clone())
    }

    #[test]
    fn requiring_isolation_never_falls_back_to_the_host_shell() {
        let (_d, ws, e) = building();
        let app = ws.app_dir();
        std::fs::create_dir_all(&app).unwrap();
        let runner = ws.root.join("unverified.exe");
        std::fs::write(&runner, b"not the supported runner").unwrap();
        std::fs::write(app.join("package.json"), r#"{"scripts":{"build":"echo built > host-marker"}}"#).unwrap();
        for command in ["echo host > host-marker", "node --run build && echo host > host-marker"] {
            assert_eq!(isolated_command(&e, &runner, command).unwrap_err().code, ErrorCode::BadInput);
        }
        for path in [runner.as_path(), Path::new("")] {
            assert_eq!(isolated_command(&e, path, "node --run build").unwrap_err().code, ErrorCode::FeatureMissing);
        }
        assert!(!app.join("host-marker").exists());
    }

    #[cfg(all(windows, target_arch = "aarch64"))]
    #[test]
    fn isolated_build_keeps_the_project_read_only_and_returns_both_streams() {
        let Some(runner) = std::env::var_os("CRAFT_ANYTHING_TEST_ISOLATED_BUILD") else {
            assert!(
                std::env::var_os("CRAFT_ANYTHING_TEST_ISOLATED_BUILD_REQUIRED").is_none_or(|s| s.is_empty()),
                "The live isolated build needs CRAFT_ANYTHING_TEST_ISOLATED_BUILD."
            );
            eprintln!("skipped: no test runner set in CRAFT_ANYTHING_TEST_ISOLATED_BUILD");
            return;
        };
        let (_d, ws, e) = building();
        let app = ws.app_dir();
        std::fs::create_dir_all(&app).unwrap();
        std::fs::write(app.join("index.html"), "offline marker").unwrap();
        let check = |script: &str| {
            std::fs::write(app.join("package.json"), json!({"scripts":{"build":script}}).to_string()).unwrap();
            isolated_command(&e, Path::new(&runner), "node --run build").unwrap()
        };
        let result = check(r#"type index.html > "%CRAFT_BUILD_OUT%\page" && type "%CRAFT_BUILD_OUT%\page" && echo diagnostic 1>&2"#);
        assert_eq!(result["exit_code"], 0, "{result}");
        assert_eq!(result["succeeded"], true);
        assert_eq!(result["isolated"], true);
        assert!(result["stdout"].as_str().unwrap().contains("offline marker"));
        assert!(result["stderr"].as_str().unwrap().contains("diagnostic"));
        // Node --run reports a failed script as 1, not the nested shell's exit code.
        let denied = check("echo trying && echo changed > index.html");
        assert_eq!(denied["exit_code"], 1, "{denied}");
        assert_eq!(denied["succeeded"], false);
        assert!(denied["stdout"].as_str().unwrap().contains("trying"));
        assert!(!denied["stderr"].as_str().unwrap().is_empty());
        assert_eq!(std::fs::read_to_string(app.join("index.html")).unwrap(), "offline marker");
    }

    /// R5.4: a local model ran `cd app && cargo build` from inside app/, reading file paths and
    /// commands from one base.
    #[test]
    fn a_command_says_where_it_ran() {
        let (_d, _ws, e) = building();
        let ok = call(&e, "build_command_run", json!({"command": "echo built"})).unwrap();
        assert_eq!((ok["ran_in"].as_str(), ok["succeeded"].as_bool(), ok.get("note")), (Some("app/"), Some(true), None));
        let lost = call(&e, "build_command_run", json!({"command": "cd app && echo built"})).unwrap();
        assert_eq!(lost["succeeded"], false, "{lost}");
        assert!(lost["note"].as_str().is_some_and(|n| n.contains("already run in app/")), "{lost}");
        let lines = call(&e, "build_command_run", json!({"command": "cd app\necho built"})).unwrap();
        assert!(lines["note"].as_str().is_some_and(|n| n.contains("already run in app/")), "{lines}");
        // Live, its first command was `cargo new app`, which made a project in app/app/.
        let nested = call(&e, "build_command_run", json!({"command": "mkdir app && cd app && echo [package]> Cargo.toml"})).unwrap();
        assert!(nested["note"].as_str().is_some_and(|n| n.contains("This made a project in app/app/")), "{nested}");
        // Once there, it's a folder of the app's own: going into it is left alone.
        let inner = call(&e, "build_command_run", json!({"command": "cd app && echo built"})).unwrap();
        assert_eq!((inner["succeeded"].as_bool(), inner.get("note")), (Some(true), None));
        // A folder named app with no project in it is fine (Next.js keeps its routes in one).
        let (_d, _ws, e) = building();
        let routes = call(&e, "build_command_run", json!({"command": "mkdir app"})).unwrap();
        assert_eq!(routes.get("note"), None, "{routes}");
    }

    /// Commands run in app/, so a climb into the project's own folder is inside, not outside.
    #[cfg(unix)]
    #[test]
    fn a_build_command_can_remove_its_own_folder_above_app() {
        let (_d, ws, e) = building();
        std::fs::create_dir_all(ws.root.join("reports")).unwrap();
        std::fs::write(ws.root.join("reports/run"), "x").unwrap();
        let r = call(&e, "build_command_run", json!({"command": "rm -r ../reports/run"})).unwrap();
        assert_eq!(r["succeeded"].as_bool(), Some(true), "{r}");
        assert!(!ws.root.join("reports/run").exists());
    }

    /// A build command runs in `app/`, so a bare `builtin cd` (or `command cd`, `eval cd` or an
    /// escaped `cd`) moves the shell before the delete without a leading `cd` to follow. It must
    /// be refused, not resolved from app/ (#2485).
    #[cfg(unix)]
    #[test]
    fn a_build_command_cannot_hide_a_cd_from_the_delete_check() {
        let (_d, _ws, e) = building();
        for command in ["builtin cd && rm -r ../victim", "command cd && rm -r ../victim", "eval cd && rm -r ../victim", "\\cd && rm -r ../victim"] {
            let err = call(&e, "build_command_run", json!({"command": command})).unwrap_err();
            assert!(err.message.contains("never allows deleting anything outside the project"), "{command}: {}", err.message);
        }
    }

    /// #2429: one ceiling for the builder's commands. A command asking for more gets the ceiling;
    /// a lower ceiling lowers the default too, and a higher one lets a command ask for more.
    #[test]
    fn a_build_command_is_held_to_the_persons_ceiling() {
        let ceiling = |command_limit_minutes| crate::settings::BuildSettings { command_limit_minutes, ..Default::default() }.command_limit();
        let low = ceiling(5);
        assert_eq!(command_limit(Some(100_000), low), low, "asking for more than the ceiling gets the ceiling");
        assert!(command_limit(None, low) <= low);
        let four_hours = Some(4 * 3600);
        assert!(command_limit(None, ceiling(480)) < command_limit(four_hours, ceiling(480)), "a command may ask for longer than the default");
        assert!(command_limit(four_hours, ceiling(480)) > command_limit(four_hours, ceiling(120)), "a higher ceiling lets it ask for more");
    }

    /// A command stopped at its limit tells the builder how much longer it may ask for, and that
    /// some commands never end.
    #[test]
    fn a_command_stopped_at_its_limit_says_how_long_it_may_ask_for() {
        let (_d, _ws, e) = building();
        e.session().settings.build.command_limit_minutes = 1;
        let wait = if cfg!(windows) { "ping -n 6 127.0.0.1 > nul" } else { "sleep 5" };
        let err = call(&e, "build_command_run", json!({"command": wait, "timeout_secs": 1})).unwrap_err();
        assert_eq!(err.code, ErrorCode::TimedOut, "{}", err.message);
        let fix = err.remediation.unwrap_or_default();
        assert!(fix.contains("timeout_secs up to 60 (1 minute)") && fix.contains("never ends"), "{fix}");
        // Any other failure keeps its own advice.
        let other = ToolError::new(ErrorCode::TimedOut, "idle").with_details(json!({"deadline": "idle"}));
        assert_eq!(explain_time_limit(other, Duration::from_secs(1), Duration::from_secs(60)).remediation, None);
    }

    /// #2429: a project's own command limit, lower than the one in Settings, is the ceiling its
    /// builder's commands get; a project without one gets the Settings value.
    #[test]
    fn a_projects_own_command_limit_is_its_builders_ceiling() {
        let (_d, ws, e) = building();
        e.session().settings.build.command_limit_minutes = 480;
        let wait = if cfg!(windows) { "ping -n 6 127.0.0.1 > nul" } else { "sleep 5" };
        let ceiling = |e: &Engine| {
            let err = call(e, "build_command_run", json!({"command": wait, "timeout_secs": 1})).unwrap_err();
            err.remediation.unwrap_or_default()
        };
        assert!(ceiling(&e).contains("timeout_secs up to 28800"), "no project value: the Settings one");
        Workspace::open(&ws.root).unwrap().set_person(|m| m.command_limit_minutes = Some(1)).unwrap();
        let fix = ceiling(&e);
        assert!(fix.contains("timeout_secs up to 60 (1 minute)"), "the project's lower one: {fix}");
    }

    #[test]
    fn the_checklist_is_checked() {
        let (_d, _ws, e) = building();
        let ok = call(&e, "build_checklist", json!({"todos": [{"content": "Draw the map", "activeForm": "Drawing the map", "status": "completed"}, {"content": "Add the snake", "status": "in_progress"}]})).unwrap();
        assert_eq!((ok["steps"].as_u64(), ok["done"].as_u64()), (Some(2), Some(1)));
        assert!(call(&e, "build_checklist", json!({"todos": [{"content": "x", "status": "maybe"}]})).is_err());
        assert!(call(&e, "build_checklist", json!({"todos": []})).is_err());
    }

    #[test]
    fn only_while_building() {
        let e = Engine::new(crate::testing::session());
        let err = call(&e, "build_files_list", json!({})).unwrap_err();
        assert_eq!(err.code, ErrorCode::FeatureMissing);
    }

    #[test]
    fn app_relative_paths_fall_back_to_app_dir() {
        let (_d, ws, e) = building();
        call(&e, "build_file_write", json!({"path": "app/crates/example/src/board.rs", "content": "pub struct Board;\n"})).unwrap();

        // Compiler errors from build_command_run emit paths relative to app/ (without app/ prefix).
        let r = call(&e, "build_file_read", json!({"path": "crates/example/src/board.rs"})).unwrap();
        assert_eq!(r["path"], "app/crates/example/src/board.rs");
        assert_eq!(r["text"], "pub struct Board;\n");

        // build_file_edit falls back to the existing file in app/.
        let ed = call(&e, "build_file_edit", json!({"path": "crates/example/src/board.rs", "old_text": "Board", "new_text": "CanvasBoard"})).unwrap();
        assert_eq!(ed["edited"], "app/crates/example/src/board.rs");
        assert!(std::fs::read_to_string(ws.app_dir().join("crates/example/src/board.rs")).unwrap().contains("CanvasBoard"));

        // build_files_list falls back when listing an app-relative subdirectory.
        let list = call(&e, "build_files_list", json!({"path": "crates/example"})).unwrap();
        assert_eq!(list["root"], "app/crates/example");
        assert!(list["entries"].to_string().contains("app/crates/example/src/board.rs"), "{list}");

        // build_file_write writes inside app/ when the parent folder already exists in app/ and not at root.
        let wr = call(&e, "build_file_write", json!({"path": "crates/example/src/new_mod.rs", "content": "pub struct NewMod;\n"})).unwrap();
        assert_eq!((wr["written"].as_str(), wr.get("note")), (Some("app/crates/example/src/new_mod.rs"), None));
        assert!(ws.app_dir().join("crates/example/src/new_mod.rs").is_file());
        assert!(!ws.root.join("crates/example/src/new_mod.rs").exists());

        // Overwriting an existing file via build_file_write without app/ also targets app/.
        let ov = call(&e, "build_file_write", json!({"path": "crates/example/src/board.rs", "content": "pub struct Updated;\n"})).unwrap();
        assert_eq!(ov["written"], "app/crates/example/src/board.rs");

        // Root-level stray file without an app-specific parent still writes to root with the note.
        let stray = call(&e, "build_file_write", json!({"path": "README.md", "content": "hi"})).unwrap();
        assert!(stray["note"].as_str().unwrap().contains("outside app/"), "{stray}");

        // Explicit app/ paths (including ./app/...) must never fall back into a nested app/app/.
        call(&e, "build_file_write", json!({"path": "app/app/page.tsx", "content": "nested"})).unwrap();
        let err_plain = call(&e, "build_file_read", json!({"path": "app/page.tsx"})).unwrap_err();
        let err_dot = call(&e, "build_file_read", json!({"path": "./app/page.tsx"})).unwrap_err();
        assert_eq!(err_plain.code, err_dot.code);
        let written = call(&e, "build_file_write", json!({"path": "./app/page.tsx", "content": "top"})).unwrap();
        assert_eq!(written["written"], "app/page.tsx");
        assert_eq!(std::fs::read_to_string(ws.app_dir().join("app/page.tsx")).unwrap(), "nested");
        assert_eq!(std::fs::read_to_string(ws.app_dir().join("page.tsx")).unwrap(), "top");
    }
}
