//! Finding what a project's build produced: the built site, the program, and what "Play" starts.

use std::path::{Path, PathBuf};

/// Where a built site lives in `app`: a build folder with index.html, else a plain static site.
/// An Electron app's bundled page is its window, not a site.
pub fn site_dir(app: &Path) -> Option<PathBuf> {
    if uses_electron(app) || crate::toolchains::found_in(app).and_then(|t| t.launch(app)).is_some() {
        return None;
    }
    for d in ["dist", "build", "out"] {
        let p = app.join(d);
        if p.join("index.html").is_file() {
            return Some(p);
        }
    }
    (app.join("index.html").is_file() && !app.join("package.json").exists()).then(|| app.to_path_buf())
}

/// The program a Rust build in `app` made, so a finished game or app can be started. A workspace
/// often builds several (the app, its CLI, tools), so the project's own Cargo.toml files decide:
/// its `default-run`, then a program whose package uses a window or game library, then the root
/// package's; the newest build of that program wins (release or debug) across the target
/// directories. Only when the manifests name no programs, or Cargo's list of them is incomplete,
/// is it the newest executable, from the first target directory inside `app` that has one.
/// Build scripts and dependencies live in subfolders and are skipped, and so are stray copies
/// (`app.running-123.exe`) of a declared one.
pub fn built_program(app: &Path) -> Option<PathBuf> {
    built_program_in(app, &CargoEnv::of_process())
}

/// What the environment says about where Cargo builds: `CARGO_TARGET_DIR`,
/// `CARGO_BUILD_TARGET_DIR` and Cargo's home folder (`CARGO_HOME`, else `~/.cargo`), whose
/// `config.toml` (or older `config`) applies when no config closer to the project sets
/// `build.target-dir`. Given separately so a test doesn't depend on the process environment:
/// the default sets nothing, as though none of these were set and Cargo had no home folder.
#[derive(Debug, Clone, Default)]
pub struct CargoEnv {
    pub target_dir: Option<std::ffi::OsString>,
    pub build_target_dir: Option<std::ffi::OsString>,
    /// Cargo's home folder, absolute.
    pub home: Option<PathBuf>,
}

impl CargoEnv {
    pub fn of_process() -> CargoEnv {
        let set = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty());
        CargoEnv {
            target_dir: set("CARGO_TARGET_DIR"),
            build_target_dir: set("CARGO_BUILD_TARGET_DIR"),
            // A relative CARGO_HOME is relative to wherever Cargo runs; it isn't followed, and
            // ~/.cargo isn't read in its place. Unset, Cargo's home is ~/.cargo.
            home: match set("CARGO_HOME") {
                Some(h) => Some(PathBuf::from(h)).filter(|h| h.is_absolute()),
                None => dirs::home_dir().map(|h| h.join(".cargo")),
            },
        }
    }

    #[cfg(test)]
    fn target(dir: impl Into<std::ffi::OsString>) -> CargoEnv {
        CargoEnv { target_dir: Some(dir.into()), ..CargoEnv::default() }
    }
}

/// [`built_program`] with the environment given.
fn built_program_in(app: &Path, env: &CargoEnv) -> Option<PathBuf> {
    if !app.join("Cargo.toml").is_file() {
        return None;
    }
    program_in(app, &cargo_target_dirs(app, env))
}

/// [`built_program`] for the moment a program is about to start or be checked (Play, a pin, the
/// build's run and screenshot checks). Cargo itself is asked where it builds (`cargo metadata`,
/// run from the project), which also covers the cases the files read for [`built_program`] only
/// approximate (see [`cargo_target_dirs`]). Its answer is looked in first, then the same folders
/// as [`built_program`]. It starts a process, so the Project screen's reads, which nobody asked
/// for, use [`built_program`]; a saved Live pin does too, through [`launch`]. Without Cargo it is
/// the same.
pub fn built_program_now(app: &Path) -> Option<PathBuf> {
    if !app.join("Cargo.toml").is_file() {
        return None;
    }
    built_program_from(app, target_dir_of(cargo_metadata(app)), &CargoEnv::of_process())
}

/// [`built_program_now`] with Cargo's answer and the environment given, for tests.
fn built_program_from(app: &Path, asked: Option<PathBuf>, env: &CargoEnv) -> Option<PathBuf> {
    let mut targets: Vec<PathBuf> = asked.into_iter().map(|d| under_app(app, d)).collect();
    for dir in cargo_target_dirs(app, env) {
        if !targets.contains(&dir) {
            targets.push(dir);
        }
    }
    program_in(app, &targets)
}

/// Cargo prints real paths (links resolved, no `\\?\`), so a target folder inside a project
/// opened through a link would look outside it: put it back under the path `app` was given as.
fn under_app(app: &Path, dir: PathBuf) -> PathBuf {
    let normal = crate::workspace::normalized(&dir);
    let (Ok(real_app), Ok(real_dir)) = (app.canonicalize(), dir.canonicalize()) else { return normal };
    match real_dir.strip_prefix(&real_app) {
        Ok(rest) => crate::workspace::normalized(app).join(rest),
        Err(_) => normal,
    }
}

/// `cargo metadata` for `app`, run from it: Cargo reads its configuration from the working
/// directory, so this sees the same settings a `cargo build` there does.
fn cargo_metadata(app: &Path) -> craft_anything_platform::process::Process {
    craft_anything_platform::process::Process::new("cargo")
        .args(["metadata", "--format-version", "1", "--no-deps", "--offline"])
        .cwd(crate::workspace::absolute(app))
        .timeout(std::time::Duration::from_secs(30))
        .label("cargo metadata")
}

/// Where Cargo builds, from a `cargo metadata` run; none when Cargo is missing, fails or times out.
fn target_dir_of(run: craft_anything_platform::process::Process) -> Option<PathBuf> {
    let out = run.run().ok().filter(|o| o.success)?;
    let meta: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    meta.get("target_directory")?.as_str().map(PathBuf::from)
}

/// The program `app`'s manifests name (see [`built_program`]): its newest build in `targets`.
/// A target directory outside `app` (`CARGO_TARGET_DIR`, a shared or parent folder) holds other
/// projects' programs too, so a program there counts only when Cargo's record of its build names
/// `app`'s sources ([`built_from`]). With no name, or with names Cargo may not have listed all of,
/// the newest program in a target directory inside `app`.
fn program_in(app: &Path, targets: &[PathBuf]) -> Option<PathBuf> {
    let built = |target: &Path| -> Vec<PathBuf> {
        ["release", "debug"]
            .iter()
            .filter_map(|d| std::fs::read_dir(target.join(d)).ok())
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_file() && is_program(p))
            .collect()
    };
    let newest = |mut programs: Vec<PathBuf>, name: Option<&str>| -> Option<PathBuf> {
        if let Some(name) = name {
            programs.retain(|p| p.file_stem().and_then(|s| s.to_str()) == Some(name));
        }
        programs.into_iter().max_by_key(|p| p.metadata().and_then(|m| m.modified()).ok())
    };
    let programs = cargo_programs_known(app);
    let found = programs.names.iter().find_map(|name| {
        let named = |p: &PathBuf| p.file_stem().and_then(|s| s.to_str()) == Some(name.as_str());
        // The name first: a shared folder may hold many projects' programs, and only one with
        // this name needs its record read.
        let ours: Vec<PathBuf> = targets
            .iter()
            .flat_map(|target| {
                let inside = inside_app(app, target);
                built(target).into_iter().filter(named).filter(move |p| inside || built_from(app, p))
            })
            .collect();
        newest(ours, Some(name.as_str()))
    });
    // A shared target directory holds other projects' programs: without a name, or with names
    // Cargo may not have listed all of, only the project's own target directories may supply
    // one. A package that turned discovery off names no program, so an old binary there isn't.
    if !programs.no_program && (programs.names.is_empty() || programs.incomplete) {
        return found.or_else(|| targets.iter().filter(|target| inside_app(app, target)).find_map(|target| newest(built(target), None)));
    }
    found
}

/// Cargo's dep-info file beside a program it built (`<target>/<profile>/<name>.d`).
fn dep_info_of(program: &Path) -> Option<PathBuf> {
    let name = if cfg!(windows) { program.file_stem()? } else { program.file_name()? };
    let mut file = name.to_os_string();
    file.push(".d");
    Some(program.with_file_name(file))
}

/// Largest dep-info file read; a big workspace's lists a few hundred KiB of paths.
const MAX_DEP_INFO: u64 = 8 << 20;

/// Whether `program` was built from `app`: Cargo's dep-info file beside it lists the sources it
/// was built from, by absolute path, and one of them is in `app`. A program with no such file (or
/// one listing another project's sources) isn't taken for `app`'s.
fn built_from(app: &Path, program: &Path) -> bool {
    let Some(file) = dep_info_of(program) else { return false };
    use std::io::Read;
    if !std::fs::metadata(&file).is_ok_and(|m| m.is_file()) {
        return false;
    }
    let mut bytes = Vec::new();
    let read = std::fs::File::open(&file).and_then(|f| f.take(MAX_DEP_INFO + 1).read_to_end(&mut bytes));
    if read.is_err() || bytes.len() as u64 > MAX_DEP_INFO {
        return false;
    }
    let text = String::from_utf8_lossy(&bytes);
    let fold = |s: &str| if cfg!(windows) { s.to_lowercase().replace('/', "\\") } else { s.to_string() };
    let text = fold(&text);
    let mut roots = vec![crate::workspace::normalized(&crate::workspace::absolute(app))];
    if let Ok(real) = app.canonicalize() {
        roots.push(real);
    }
    roots.iter().any(|root| {
        let root = root.display().to_string();
        let root = fold(root.strip_prefix(r"\\?\").unwrap_or(&root));
        let root = root.trim_end_matches(['/', '\\']);
        // Make writes a space in a path as `\ `.
        !root.is_empty()
            && [root.to_string(), root.replace(' ', "\\ ")].iter().any(|r| {
                text.match_indices(r.as_str())
                    .any(|(at, _)| starts_a_path(&text, at) && text.get(at + r.len()..).is_some_and(|rest| rest.starts_with(['/', '\\'])))
            })
    })
}

/// Whether a path in a dep-info file starts at byte `at`: at the start of a line, or after a space
/// that separates paths (not one escaped as `\ ` inside a path).
fn starts_a_path(text: &str, at: usize) -> bool {
    let Some(before) = text.get(..at) else { return false };
    match before.chars().next_back() {
        None | Some('\n' | '\r' | '\t') => true,
        Some(' ') => before.strip_suffix(' ').is_some_and(|b| !b.ends_with('\\')),
        _ => false,
    }
}

/// Whether `path` is inside `app`, after resolving both against the working directory.
fn inside_app(app: &Path, path: &Path) -> bool {
    crate::workspace::normalized(path).starts_with(crate::workspace::normalized(app))
}

/// The directories Cargo may have written the build to, best first, read from files and the
/// environment only (Cargo isn't run):
/// - `CARGO_TARGET_DIR`, then `CARGO_BUILD_TARGET_DIR` (relative to `app`, where Cargo runs);
/// - the closest `.cargo/config.toml` (or `.cargo/config`) with `build.target-dir`, from `app`
///   up; when none sets it, the one in Cargo's home folder. A setting is relative to the folder
///   holding `.cargo` (for Cargo's home, the folder holding that home);
/// - `target/` of the closest folder above `app` whose Cargo.toml has a `[workspace]` table, where
///   Cargo builds a workspace member;
/// - `app/target` last, so a program built before a setting moved is still found.
///
/// This approximates Cargo's own rules: what it misses leaves the program unfound, as before.
/// Every folder outside `app` only supplies a program whose build record names `app`'s sources
/// ([`program_in`]), so an extra folder can't make another project's program count (except one
/// whose record lists a file of `app`'s, as a project depending on `app` by path). Reading the
/// settings starts no program; looking in these folders reads build records too, so callers
/// that read often do it on a worker.
fn cargo_target_dirs(app: &Path, env: &CargoEnv) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut add = |dir: PathBuf| {
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    };
    for dir in [&env.target_dir, &env.build_target_dir].into_iter().flatten().filter(|d| !d.is_empty()) {
        add(resolved(app, PathBuf::from(dir)));
    }
    // A relative app is relative to the working directory; walk from its absolute form so a
    // config file above that directory is still found.
    let root = crate::workspace::absolute(app);
    let configured = root.ancestors().take(32).find_map(|dir| Some(resolved(dir, cargo_config_target(&dir.join(".cargo"))?)));
    let home = || {
        let home = env.home.as_deref()?;
        Some(resolved(home.parent()?, cargo_config_target(home)?))
    };
    if let Some(target) = configured.or_else(home) {
        add(target);
    }
    if let Some(workspace) = root.ancestors().skip(1).take(32).find(|dir| has_workspace_table(&dir.join("Cargo.toml"))) {
        add(crate::workspace::normalized(&workspace.join("target")));
    }
    add(crate::workspace::normalized(&app.join("target")));
    dirs
}

/// Whether a Cargo.toml declares a workspace (`[workspace]`). One that isn't a file, is over
/// 1 MiB, or can't be read or parsed doesn't.
fn has_workspace_table(manifest: &Path) -> bool {
    small_toml(manifest).is_some_and(|m| m.contains_key("workspace"))
}

/// A settings file (Cargo.toml, Cargo's config) as TOML: none when it isn't a file, is over
/// 1 MiB, or can't be read or parsed, so a pipe or a huge file there doesn't block this read.
fn small_toml(file: &Path) -> Option<toml::Table> {
    use std::io::Read;
    const MAX_SETTINGS: u64 = 1 << 20;
    if !std::fs::metadata(file).is_ok_and(|m| m.is_file() && m.len() <= MAX_SETTINGS) {
        return None;
    }
    let mut text = String::new();
    std::fs::File::open(file).and_then(|f| f.take(MAX_SETTINGS).read_to_string(&mut text)).ok()?;
    text.parse().ok()
}

/// A relative Cargo target dir from `base`, with `.` and `..` resolved, or the absolute one as it is.
fn resolved(base: &Path, dir: PathBuf) -> PathBuf {
    let dir = if dir.is_absolute() { dir } else { base.join(dir) };
    crate::workspace::normalized(&dir)
}

/// `build.target-dir` from a folder's Cargo config, when it sets one. Cargo prefers the legacy
/// `config` when both exist; a `config` without the key (or one that can't be read or parsed)
/// doesn't fall through to `config.toml` in the same folder. A file over 1 MiB isn't read.
fn cargo_config_target(cargo_dir: &Path) -> Option<PathBuf> {
    let legacy = cargo_dir.join("config");
    let file = if legacy.is_file() { legacy } else { cargo_dir.join("config.toml") };
    let config = small_toml(&file)?;
    config.get("build")?.get("target-dir")?.as_str().map(PathBuf::from)
}

/// Libraries that put a window on screen: a package using one makes the program to start.
const WINDOW_CRATES: &[&str] = &[
    "eframe",
    "egui",
    "winit",
    "macroquad",
    "bevy",
    "iced",
    "slint",
    "ggez",
    "fltk",
    "gtk",
    "gtk4",
    "tauri",
    "sdl2",
    "minifb",
    "pixels",
    "glium",
    "raylib",
    "notan",
    "fyrox",
    "nannou",
    "druid",
    "xilem",
    "dioxus",
    "floem",
    "piston_window",
    "tetra",
    "comfy",
    "miniquad",
    "softbuffer",
];

/// Most `src/bin` entries examined from one package, failed reads included: a real project has a
/// handful, and a huge or hostile tree cannot make discovery unbounded.
const MAX_SRC_BIN_ENTRIES: usize = 256;

/// What `app`'s Cargo packages build.
struct CargoPrograms {
    /// The declared or discovered program names, best first (see [`built_program`]).
    names: Vec<String>,
    /// Every package is known to have no program: Cargo's automatic bin discovery is off and
    /// no `[[bin]]` is declared.
    no_program: bool,
    /// The packages or their `src/bin` folders could not be read in full: an entry or manifest
    /// failed, or a folder held more entries than were read, so `names` may be missing one.
    incomplete: bool,
}

/// The programs `app`'s Cargo packages declare or Cargo discovers (`src/main.rs`, `src/bin/…`),
/// best first (see [`built_program`]).
#[cfg(test)]
fn cargo_programs(app: &Path) -> Vec<String> {
    cargo_programs_known(app).names
}

/// The programs `app`'s Cargo packages declare or Cargo discovers (`src/main.rs`, `src/bin/…`),
/// best first (see [`built_program`]) and what an empty or partial list means.
fn cargo_programs_known(app: &Path) -> CargoPrograms {
    let read = |dir: &Path| -> Option<toml::Table> { std::fs::read_to_string(dir.join("Cargo.toml")).ok()?.parse().ok() };
    let Some(root) = read(app) else {
        return CargoPrograms { names: Vec::new(), no_program: false, incomplete: false };
    };
    let mut no_program = true;
    let mut incomplete = false;
    let mut packages = 0usize;
    // The packages: the root's (if it has one) first, then the workspace members.
    let mut dirs = vec![app.to_path_buf()];
    let members = root.get("workspace").and_then(|w| w.get("members")).and_then(|m| m.as_array()).cloned().unwrap_or_default();
    for m in members.iter().filter_map(|m| m.as_str()) {
        match m.strip_suffix("/*") {
            Some(parent) => {
                let mut found: Vec<PathBuf> = Vec::new();
                match std::fs::read_dir(app.join(parent)) {
                    Ok(entries) => {
                        for entry in entries {
                            let Ok(entry) = entry else {
                                no_program = false;
                                incomplete = true;
                                continue;
                            };
                            let path = entry.path();
                            if path.join("Cargo.toml").is_file() {
                                found.push(path);
                            }
                        }
                    }
                    Err(_) => {
                        no_program = false;
                        incomplete = true;
                    }
                }
                found.sort();
                dirs.extend(found);
            }
            None if m != "." => dirs.push(app.join(m)),
            None => {}
        }
    }
    let mut default_run = Vec::new();
    let mut windowed = Vec::new();
    let mut root_bins = Vec::new();
    let mut other = Vec::new();
    for (i, dir) in dirs.iter().enumerate() {
        let Some(t) = read(dir) else {
            no_program = false;
            incomplete = true;
            continue;
        };
        let Some(pkg) = t.get("package").and_then(|p| p.as_table()) else { continue };
        packages += 1;
        let mut bins: Vec<String> = t
            .get("bin")
            .and_then(|b| b.as_array())
            .map(|bs| bs.iter().filter_map(|b| b.get("name")?.as_str().map(str::to_string)).collect())
            .unwrap_or_default();
        // Cargo discovers `src/main.rs` and `src/bin/*.rs` / `src/bin/*/main.rs` unless the
        // package turns `autobins` off. Only when the manifest names no bin: a declared one is
        // the package's program, and the discovered ones may be tools.
        let autobins = pkg.get("autobins").and_then(toml::Value::as_bool).unwrap_or(true);
        if bins.is_empty() && autobins {
            if dir.join("src").join("main.rs").is_file()
                && let Some(name) = pkg.get("name").and_then(|n| n.as_str())
            {
                bins.push(name.to_string());
            }
            let bin_dir = dir.join("src").join("bin");
            let entries = std::fs::read_dir(&bin_dir).into_iter().flatten().map(|entry| entry.map(|entry| entry.path()));
            let (discovered, complete) = src_bin_names(entries, &bins);
            incomplete |= !complete;
            bins.extend(discovered);
        }
        if autobins || !bins.is_empty() {
            no_program = false;
        }
        if let Some(d) = pkg.get("default-run").and_then(|d| d.as_str()) {
            default_run.push(d.to_string());
        }
        // [dependencies] and per-platform [target.'cfg(..)'.dependencies].
        let per_target = t.get("target").and_then(|x| x.as_table()).into_iter().flat_map(|ts| ts.values().filter_map(|v| v.get("dependencies")));
        let uses_window =
            t.get("dependencies").into_iter().chain(per_target).filter_map(|d| d.as_table()).any(|d| d.keys().any(|k| WINDOW_CRATES.contains(&k.as_str())));
        if uses_window {
            windowed.extend(bins.iter().cloned());
        }
        if i == 0 { root_bins.extend(bins) } else { other.extend(bins) }
    }
    let mut out: Vec<String> = Vec::new();
    for name in default_run.into_iter().chain(windowed).chain(root_bins).chain(other) {
        if !out.contains(&name) {
            out.push(name);
        }
    }
    CargoPrograms { names: out, no_program: no_program && packages > 0, incomplete }
}

/// The bin names among `src/bin` entry paths, sorted, and whether every entry was read. A failed
/// read or an entry past [`MAX_SRC_BIN_ENTRIES`] leaves it incomplete; a folder that can't be
/// opened is complete. `skip` holds names already chosen, which aren't repeated.
fn src_bin_names(mut entries: impl Iterator<Item = std::io::Result<PathBuf>>, skip: &[String]) -> (Vec<String>, bool) {
    let mut names = Vec::new();
    let mut complete = true;
    for entry in entries.by_ref().take(MAX_SRC_BIN_ENTRIES) {
        let Ok(path) = entry else {
            complete = false;
            continue;
        };
        let name = if path.is_file() && path.extension().and_then(|e| e.to_str()) == Some("rs") {
            path.file_stem().and_then(|s| s.to_str()).map(str::to_string)
        } else if path.is_dir() && path.join("main.rs").is_file() {
            path.file_name().and_then(|s| s.to_str()).map(str::to_string)
        } else {
            None
        };
        if let Some(name) = name.filter(|n| !n.starts_with('.'))
            && !skip.contains(&name)
        {
            names.push(name);
        }
    }
    if entries.next().is_some() {
        complete = false;
    }
    names.sort();
    names.dedup();
    (names, complete)
}

/// The program a child should start when it runs with `app` as its working directory: an
/// app-relative file is made absolute so the working directory is not applied to it twice. A
/// bare command name stays for PATH lookup.
pub fn absolute_program(program: &Path) -> PathBuf {
    if program.is_relative() && program.components().count() > 1 { crate::workspace::absolute(program) } else { program.to_path_buf() }
}

/// What "Play" starts for a finished game or app: (program, arguments), run from app/. A Godot
/// project opens in the Godot it was built with, an Electron app in the Electron it installed.
/// Other toolchains may declare an interpreted/runner launch when no packaged program exists.
pub fn launch(app: &Path, godot: Option<&Path>) -> Option<(PathBuf, Vec<String>)> {
    launch_in(app, godot, &CargoEnv::of_process())
}

/// [`launch`] with the environment given.
pub fn launch_in(app: &Path, godot: Option<&Path>, env: &CargoEnv) -> Option<(PathBuf, Vec<String>)> {
    launch_with(app, godot, |app| built_program_in(app, env))
}

/// [`launch`] for a copy of a build (a pin): a Rust program is looked for only in target
/// directories inside `app`, never in `CARGO_TARGET_DIR` or a Cargo setting above the copy, which
/// name where the project builds now, not what was copied.
pub fn launch_inside(app: &Path, godot: Option<&Path>) -> Option<(PathBuf, Vec<String>)> {
    launch_with(app, godot, built_program_inside)
}

fn built_program_inside(app: &Path) -> Option<PathBuf> {
    if !app.join("Cargo.toml").is_file() {
        return None;
    }
    let targets: Vec<PathBuf> = cargo_target_dirs(app, &CargoEnv::default()).into_iter().filter(|t| inside_app(app, t)).collect();
    program_in(app, &targets)
}

/// [`launch`] for the moment of starting: a Rust build's program is found with
/// [`built_program_now`], which asks Cargo where it builds.
pub fn launch_now(app: &Path, godot: Option<&Path>) -> Option<(PathBuf, Vec<String>)> {
    launch_with(app, godot, built_program_now)
}

fn launch_with(app: &Path, godot: Option<&Path>, rust_program: impl FnOnce(&Path) -> Option<PathBuf>) -> Option<(PathBuf, Vec<String>)> {
    if app.join("project.godot").is_file() {
        let root = std::path::absolute(app).ok()?;
        return godot_launch(&root, godot?);
    }
    if uses_electron(app) {
        let root = std::path::absolute(app).ok()?;
        return electron_program(&root).map(|e| (e, vec![root.display().to_string()]));
    }
    rust_program(app).or_else(|| packaged_program(&app.join("Build"))).map(|p| (p, Vec::new())).or_else(|| crate::toolchains::found_in(app)?.launch(app))
}

// Godot decodes --path as UTF-8. A lossy conversion could open a different project.
fn godot_launch(root: &Path, godot: &Path) -> Option<(PathBuf, Vec<String>)> {
    Some((godot.to_path_buf(), vec!["--path".into(), root.to_str()?.into()]))
}

/// The packages `app`'s package.json depends on (dev dependencies too); none without a readable one.
pub fn npm_dependencies(app: &Path) -> Vec<String> {
    let pkg: Option<serde_json::Value> = std::fs::read(app.join("package.json")).ok().and_then(|b| serde_json::from_slice(&b).ok());
    ["dependencies", "devDependencies"].iter().filter_map(|k| pkg.as_ref()?.get(k)?.as_object()).flat_map(|d| d.keys().cloned()).collect()
}

/// What `app`'s package.json runs for `script`; none without a readable one or that script.
pub fn npm_script(app: &Path, script: &str) -> Option<String> {
    let pkg: serde_json::Value = serde_json::from_slice(&std::fs::read(app.join("package.json")).ok()?).ok()?;
    pkg.get("scripts")?.get(script)?.as_str().map(str::to_string)
}

/// The exact target triple Cargo builds this crate for, from `build.rs`'s `TARGET`. Empty when
/// it wasn't built by Cargo; no literal target table matches then, while `cfg(…)` still works.
const BUILD_TARGET: &str = match option_env!("BUILD_TARGET") {
    Some(target) => target,
    None => "",
};

/// The crates `app`'s Cargo.toml depends on for the target Cargo builds this program for, by
/// package name (`engine = { package = "bevy" }` is bevy): the top-level `[dependencies]` plus
/// every `[target.…dependencies]` table that applies here, whether its key is a `cfg(…)`
/// expression or this build's exact target triple. A table for another target, or one whose
/// `cfg` this code can't read (a feature, say), is left out, so a dependency for a platform this
/// build doesn't target isn't treated as installed. Empty without a readable Cargo.toml.
pub fn cargo_dependencies(app: &Path) -> Vec<String> {
    let manifest: Option<toml::Table> = std::fs::read_to_string(app.join("Cargo.toml")).ok().and_then(|t| t.parse().ok());
    let Some(manifest) = manifest else { return Vec::new() };
    let mut deps = cargo_dependency_names(manifest.get("dependencies"));
    if let Some(targets) = manifest.get("target").and_then(toml::Value::as_table) {
        for (key, table) in targets {
            if cargo_target_matches(key) {
                deps.extend(cargo_dependency_names(table.get("dependencies")));
            }
        }
    }
    deps
}

/// The package names a Cargo dependency table lists, by `package` when it renames one.
fn cargo_dependency_names(table: Option<&toml::Value>) -> Vec<String> {
    table
        .and_then(toml::Value::as_table)
        .into_iter()
        .flat_map(|deps| deps.iter())
        .map(|(key, spec)| spec.get("package").and_then(toml::Value::as_str).unwrap_or(key).to_string())
        .collect()
}

/// Whether a `[target.<key>]` table applies to the build Cargo runs on this computer: a `cfg(…)`
/// expression Rust would select here, or this build's exact target triple. An unreadable
/// predicate doesn't apply, so another target's dependency can't look installed.
fn cargo_target_matches(key: &str) -> bool {
    let key = key.trim();
    if let Some(inner) = key.strip_prefix("cfg(").and_then(|s| s.strip_suffix(')')) {
        return cfg_matches(inner, 0).unwrap_or(false);
    }
    target_triple_matches(key)
}

/// Whether a `cfg(…)` predicate holds on this computer. `None` for a predicate this code doesn't
/// read (a feature, a target feature, one Cargo may add later), so the caller leaves the table out
/// rather than guess. Bounded so a deeply nested manifest can't exhaust the stack.
fn cfg_matches(expr: &str, depth: usize) -> Option<bool> {
    const MAX_DEPTH: usize = 32;
    if depth > MAX_DEPTH {
        return None;
    }
    let expr = expr.trim();
    if let Some(open) = expr.find('(') {
        let name = expr.get(..open).unwrap_or_default().trim();
        let inner = expr.get(open.saturating_add(1)..).and_then(|s| s.strip_suffix(')'))?;
        let op = match name {
            "all" => CfgOp::All,
            "any" => CfgOp::Any,
            "not" => CfgOp::Not,
            _ => return None,
        };
        let args = cfg_args(inner);
        if op == CfgOp::Not {
            let [arg] = args.as_slice() else { return None };
            return cfg_matches(arg, depth + 1).map(|value| !value);
        }
        if args.is_empty() {
            return Some(op == CfgOp::All);
        }
        let mut unknown = false;
        for arg in &args {
            match cfg_matches(arg, depth + 1) {
                Some(false) if op == CfgOp::All => return Some(false),
                Some(true) if op == CfgOp::Any => return Some(true),
                Some(_) => {}
                None => unknown = true,
            }
        }
        return if unknown { None } else { Some(op == CfgOp::All) };
    }
    if let Some((key, value)) = expr.split_once('=') {
        let value = value.trim().strip_prefix('"')?.strip_suffix('"')?;
        return cfg_value(key.trim(), value);
    }
    match expr {
        "windows" => Some(cfg!(windows)),
        "unix" => Some(cfg!(unix)),
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CfgOp {
    All,
    Any,
    Not,
}

/// The top-level arguments of `all(…)`/`any(…)`, split at commas outside nested predicates and
/// quoted values. Empty entries are dropped, so `any()` and `all()` have no arguments.
fn cfg_args(inner: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut quoted = false;
    let mut start = 0usize;
    for (i, c) in inner.char_indices() {
        match c {
            '"' => quoted = !quoted,
            '(' if !quoted => depth = depth.saturating_add(1),
            ')' if !quoted => depth = depth.saturating_sub(1),
            ',' if !quoted && depth == 0 => {
                let arg = inner.get(start..i).unwrap_or_default().trim();
                if !arg.is_empty() {
                    out.push(arg);
                }
                start = i.saturating_add(c.len_utf8());
            }
            _ => {}
        }
    }
    let arg = inner.get(start..).unwrap_or_default().trim();
    if !arg.is_empty() {
        out.push(arg);
    }
    out
}

/// The value of a `key = "value"` predicate on this computer; `None` for a key or value this code
/// doesn't read.
fn cfg_value(key: &str, value: &str) -> Option<bool> {
    match key {
        "target_os" => Some(value == std::env::consts::OS),
        "target_arch" => Some(value == std::env::consts::ARCH),
        "target_family" => Some(match value {
            "unix" => cfg!(unix),
            "windows" => cfg!(windows),
            "wasm" => cfg!(target_family = "wasm"),
            _ => return None,
        }),
        "target_env" => Some(match value {
            "" => cfg!(target_env = ""),
            "gnu" => cfg!(target_env = "gnu"),
            "msvc" => cfg!(target_env = "msvc"),
            "musl" => cfg!(target_env = "musl"),
            "sgx" => cfg!(target_env = "sgx"),
            "uclibc" => cfg!(target_env = "uclibc"),
            "newlib" => cfg!(target_env = "newlib"),
            "macabi" => cfg!(target_env = "macabi"),
            "mlibc" => cfg!(target_env = "mlibc"),
            "nto70" => cfg!(target_env = "nto70"),
            "nto71" => cfg!(target_env = "nto71"),
            "nto71_iosock" => cfg!(target_env = "nto71_iosock"),
            "ohos" => cfg!(target_env = "ohos"),
            "p1" => cfg!(target_env = "p1"),
            "p2" => cfg!(target_env = "p2"),
            "p3" => cfg!(target_env = "p3"),
            "relibc" => cfg!(target_env = "relibc"),
            "sim" => cfg!(target_env = "sim"),
            "v5" => cfg!(target_env = "v5"),
            _ => return None,
        }),
        "target_abi" => Some(match value {
            // Most desktop and server targets have no ABI suffix; embedded and Apple targets
            // name theirs here, and Cargo selects target tables by this key too.
            "" => cfg!(target_abi = ""),
            "abi64" => cfg!(target_abi = "abi64"),
            "abiv2" => cfg!(target_abi = "abiv2"),
            "abiv2hf" => cfg!(target_abi = "abiv2hf"),
            "eabi" => cfg!(target_abi = "eabi"),
            "eabihf" => cfg!(target_abi = "eabihf"),
            "elfv1" => cfg!(target_abi = "elfv1"),
            "elfv2" => cfg!(target_abi = "elfv2"),
            "fortanix" => cfg!(target_abi = "fortanix"),
            "ilp32" => cfg!(target_abi = "ilp32"),
            "ilp32e" => cfg!(target_abi = "ilp32e"),
            "llvm" => cfg!(target_abi = "llvm"),
            "macabi" => cfg!(target_abi = "macabi"),
            "pauthtest" => cfg!(target_abi = "pauthtest"),
            "sim" => cfg!(target_abi = "sim"),
            "softfloat" => cfg!(target_abi = "softfloat"),
            "spe" => cfg!(target_abi = "spe"),
            "uwp" => cfg!(target_abi = "uwp"),
            "x32" => cfg!(target_abi = "x32"),
            _ => return None,
        }),
        "target_vendor" => Some(match value {
            "apple" => cfg!(target_vendor = "apple"),
            "pc" => cfg!(target_vendor = "pc"),
            "unknown" => cfg!(target_vendor = "unknown"),
            "fortanix" => cfg!(target_vendor = "fortanix"),
            "nvidia" => cfg!(target_vendor = "nvidia"),
            "sony" => cfg!(target_vendor = "sony"),
            "sun" => cfg!(target_vendor = "sun"),
            "wrs" => cfg!(target_vendor = "wrs"),
            "amd" => cfg!(target_vendor = "amd"),
            "espressif" => cfg!(target_vendor = "espressif"),
            "ibm" => cfg!(target_vendor = "ibm"),
            "kmc" => cfg!(target_vendor = "kmc"),
            "mti" => cfg!(target_vendor = "mti"),
            "nintendo" => cfg!(target_vendor = "nintendo"),
            "openwrt" => cfg!(target_vendor = "openwrt"),
            "risc0" => cfg!(target_vendor = "risc0"),
            "unikraft" => cfg!(target_vendor = "unikraft"),
            "uwp" => cfg!(target_vendor = "uwp"),
            "vex" => cfg!(target_vendor = "vex"),
            "win7" => cfg!(target_vendor = "win7"),
            _ => return None,
        }),
        "target_pointer_width" => Some(match value {
            "16" => cfg!(target_pointer_width = "16"),
            "32" => cfg!(target_pointer_width = "32"),
            "64" => cfg!(target_pointer_width = "64"),
            _ => return None,
        }),
        "target_endian" => Some(match value {
            "little" => cfg!(target_endian = "little"),
            "big" => cfg!(target_endian = "big"),
            _ => return None,
        }),
        "target_has_atomic" => Some(match value {
            "8" => cfg!(target_has_atomic = "8"),
            "16" => cfg!(target_has_atomic = "16"),
            "32" => cfg!(target_has_atomic = "32"),
            "64" => cfg!(target_has_atomic = "64"),
            "128" => cfg!(target_has_atomic = "128"),
            "ptr" => cfg!(target_has_atomic = "ptr"),
            _ => return None,
        }),
        _ => None,
    }
}

/// Whether a `[target.<key>]` table's literal target triple is the one Cargo builds this program
/// for. The exact triple comes from Cargo's `TARGET` at build time, so a near miss (another
/// environment, OS or architecture) doesn't count.
fn target_triple_matches(triple: &str) -> bool {
    !BUILD_TARGET.is_empty() && triple == BUILD_TARGET
}

#[cfg(test)]
mod cargo_target_tests {
    use super::{BUILD_TARGET, cargo_dependencies, cargo_target_matches, target_triple_matches};

    fn app(manifest: &str) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("Cargo.toml"), manifest).unwrap();
        d
    }

    #[test]
    fn cargo_dependencies_follow_the_build_target() {
        let (active, inactive) = if cfg!(windows) { ("cfg(windows)", "cfg(unix)") } else { ("cfg(unix)", "cfg(windows)") };
        let d = app(&format!(
            "[dependencies]\nserde = \"1\"\n[target.'{active}'.dependencies]\neframe = {{ package = \"eframe\", version = \"0.37\" }}\n[target.'{inactive}'.dependencies]\nbevy = \"0.15\"\n[target.'cfg(target_os = \"none\")'.dependencies]\nnothere = \"1\"\n"
        ));
        let deps = cargo_dependencies(d.path());
        assert!(deps.contains(&"serde".to_string()));
        assert!(deps.contains(&"eframe".to_string()), "the active target's table counts");
        assert!(!deps.contains(&"bevy".to_string()), "another target's table doesn't");
        assert!(!deps.contains(&"nothere".to_string()), "an unreadable cfg doesn't");
    }

    #[test]
    fn cargo_dependencies_follow_empty_target_env_predicates() {
        let d = app(r#"
[target.'cfg(target_env = "")'.dependencies]
bevy = "0.15"
[target.'cfg(not(target_env = ""))'.dependencies]
eframe = "0.37"
"#);
        let expected = if cfg!(target_env = "") { "bevy" } else { "eframe" };
        assert_eq!(cargo_dependencies(d.path()), [expected]);
    }

    /// Cargo selects a target table by the build's ABI as well as by `target_env`; most targets
    /// report an empty ABI, while embedded targets report `eabi`/`eabihf` and Mac Catalyst
    /// `macabi`. The empty value is a known ABI, not an unreadable predicate.
    #[test]
    fn cargo_dependencies_follow_target_abi_predicates() {
        let d = app(r#"
[target.'cfg(target_abi = "")'.dependencies]
bevy = "0.15"
[target.'cfg(not(target_abi = ""))'.dependencies]
eframe = "0.37"
"#);
        let expected = if cfg!(target_abi = "") { "bevy" } else { "eframe" };
        assert_eq!(cargo_dependencies(d.path()), [expected]);
    }

    #[test]
    fn cfg_target_tables_follow_rusts_predicates() {
        assert_eq!(cargo_target_matches("cfg(windows)"), cfg!(windows));
        assert_eq!(cargo_target_matches("cfg(unix)"), cfg!(unix));
        assert!(cargo_target_matches("cfg(any(windows, unix))"));
        assert_eq!(cargo_target_matches("cfg(not(windows))"), !cfg!(windows));
        assert_eq!(cargo_target_matches("cfg(not (windows))"), !cfg!(windows), "a space before the parenthesis");
        assert_eq!(cargo_target_matches("cfg(all(windows, target_env = \"msvc\"))"), cfg!(all(windows, target_env = "msvc")));
        assert_eq!(cargo_target_matches("cfg(target_abi = \"\")"), cfg!(target_abi = ""));
        assert_eq!(cargo_target_matches("cfg(not(target_abi = \"\"))"), !cfg!(target_abi = ""));
        assert_eq!(cargo_target_matches("cfg(target_abi = \"eabihf\")"), cfg!(target_abi = "eabihf"));
        assert!(!cargo_target_matches("cfg(target_abi = \"future-abi\")"), "an ABI this code can't read stays out");
        assert_eq!(cargo_target_matches("cfg(target_env = \"ohos\")"), cfg!(target_env = "ohos"));
        assert_eq!(cargo_target_matches("cfg(not(target_env = \"ohos\"))"), !cfg!(target_env = "ohos"));
        assert_eq!(cargo_target_matches("cfg(not(target_env = \"p2\"))"), !cfg!(target_env = "p2"));
        assert_eq!(cargo_target_matches("cfg(target_vendor = \"espressif\")"), cfg!(target_vendor = "espressif"));
        assert_eq!(cargo_target_matches("cfg(not(target_vendor = \"espressif\"))"), !cfg!(target_vendor = "espressif"));
        assert_eq!(cargo_target_matches("cfg(not(target_vendor = \"win7\"))"), !cfg!(target_vendor = "win7"));
        assert!(!cargo_target_matches("cfg(target_os = \"none\")"));
        assert!(!cargo_target_matches("cfg(feature = \"x\")"));
        assert!(!cargo_target_matches("cfg(target_feature = \"sse2\")"));
        let os = format!("cfg(target_os = \"{}\")", std::env::consts::OS);
        assert!(cargo_target_matches(&os), "{os}");
    }

    #[test]
    fn a_target_triple_for_this_computer_counts_and_another_does_not() {
        assert!(!BUILD_TARGET.is_empty(), "Cargo's target is known");
        assert!(target_triple_matches(BUILD_TARGET), "{BUILD_TARGET}");
        let other = if cfg!(windows) { "x86_64-unknown-linux-gnu" } else { "x86_64-pc-windows-msvc" };
        assert!(!target_triple_matches(other), "{other}");
        // The old matcher treated `gnu` followed by `eabi` (`gnueabi`, `gnueabihf`) as this
        // host's environment, so a table for another target counted here. Cargo selects only the
        // exact triple.
        let near = format!("{BUILD_TARGET}eabi");
        assert!(!target_triple_matches(&near), "the exact triple is required: {near}");
        let d = app(&format!(
            "[target.'{BUILD_TARGET}'.dependencies]\neframe = \"0.37\"\n[target.'{other}'.dependencies]\nbevy = \"0.15\"\n[target.'{near}'.dependencies]\nnothere = \"1\"\n"
        ));
        let deps = cargo_dependencies(d.path());
        assert!(deps.contains(&"eframe".to_string()), "{BUILD_TARGET}");
        assert!(!deps.contains(&"bevy".to_string()), "{other}");
        assert!(!deps.contains(&"nothere".to_string()), "{near}");
    }
}

fn uses_electron(app: &Path) -> bool {
    npm_dependencies(app).iter().any(|d| d == "electron")
}

/// The Electron that `npm install` put in `app`'s node_modules.
fn electron_program(app: &Path) -> Option<PathBuf> {
    let dist = app.join("node_modules").join("electron").join("dist");
    let program = if cfg!(windows) {
        dist.join("electron.exe")
    } else if cfg!(target_os = "macos") {
        dist.join("Electron.app").join("Contents").join("MacOS").join("Electron")
    } else {
        dist.join("electron")
    };
    program.is_file().then_some(program)
}

/// The game a Unity or Unreal build packaged into `dir` (newest; crash reporters skipped).
pub fn packaged_program(dir: &Path) -> Option<PathBuf> {
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    let mut stack = vec![(dir.to_path_buf(), 0)];
    while let Some((d, depth)) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                if depth < 4 {
                    stack.push((p, depth + 1));
                }
                continue;
            }
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_ascii_lowercase();
            let helper = ["crashreport", "crashhandler", "crashpad", "-cmd", "unrealpak", "shadercompile"].iter().any(|s| name.contains(s));
            let at = e.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
            if is_program(&p) && !helper && best.as_ref().is_none_or(|(b, _)| at > *b) {
                best = Some((at, p));
            }
        }
    }
    best.map(|(_, p)| p)
}

#[cfg(all(test, unix))]
mod tests {
    use super::packaged_program;
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, UNIX_EPOCH};

    #[test]
    fn packaged_program_finds_executable_with_crash_in_name() {
        let build = tempfile::tempdir().unwrap();
        let reporter = build.path().join("CrashReportClient");
        let game = build.path().join("CrashSample");
        std::fs::write(&reporter, b"reporter").unwrap();
        std::fs::write(&game, b"game").unwrap();
        for path in [&reporter, &game] {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::fs::File::open(&reporter).unwrap().set_times(std::fs::FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(1))).unwrap();
        std::fs::File::open(&game).unwrap().set_times(std::fs::FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(2))).unwrap();

        assert_eq!(packaged_program(build.path()), Some(game));
    }

    #[test]
    fn packaged_program_finds_a_linux_player_named_x86_64() {
        let build = tempfile::tempdir().unwrap();
        let player = build.path().join("Game.x86_64");
        let data = build.path().join("Game.pck");
        for path in [&player, &data] {
            std::fs::write(path, b"x").unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        assert_eq!(packaged_program(build.path()), Some(player));
    }
}

/// Whether `p` is a program this computer can start.
#[cfg(windows)]
pub fn is_program(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe"))
}

#[cfg(unix)]
pub fn is_program(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    // Unity and Godot name a Linux player `Game.x86_64` (#2898).
    p.extension().is_none_or(|e| e.eq_ignore_ascii_case("x86_64")) && p.metadata().is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
}

#[cfg(test)]
mod launch_tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn godot_does_not_open_a_different_project_after_lossy_conversion() {
        use std::os::unix::ffi::OsStrExt;

        let dir = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
        let app = dir.path().join(std::ffi::OsStr::from_bytes(b"game-\xff"));
        let other = dir.path().join("game-\u{fffd}");
        std::fs::create_dir(&other).unwrap();
        std::fs::write(other.join("project.godot"), "").unwrap();
        let godot = Path::new("godot");
        assert_eq!(launch(&other, Some(godot)), Some((godot.into(), vec!["--path".into(), other.to_str().unwrap().into()])));
        assert_eq!(godot_launch(&app, godot), None);
    }

    /// The child runs inside the project, so an app path passed to it must survive that cwd change.
    #[test]
    fn godot_and_electron_receive_the_full_project_path() {
        let cwd = std::env::current_dir().unwrap();
        let dir = tempfile::tempdir_in(&cwd).unwrap();
        let relative = dir.path().strip_prefix(&cwd).unwrap();
        let root = dir.path().display().to_string();
        let marker = relative.join("project.godot");
        std::fs::write(&marker, "").unwrap();
        let godot = Path::new("godot");
        assert_eq!(launch(relative, Some(godot)), Some((godot.into(), vec!["--path".into(), root.clone()])));
        std::fs::remove_file(marker).unwrap();

        std::fs::write(relative.join("package.json"), r#"{"devDependencies":{"electron":"1"}}"#).unwrap();
        let dist = relative.join("node_modules/electron/dist");
        let executable = if cfg!(windows) {
            "electron.exe"
        } else if cfg!(target_os = "macos") {
            "Electron.app/Contents/MacOS/Electron"
        } else {
            "electron"
        };
        let binary = dist.join(executable);
        std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
        std::fs::write(&binary, "").unwrap();
        assert_eq!(launch(relative, None), Some((cwd.join(binary), vec![root])));
    }
}

/// Deepest folder level searched for a built APK.
const APK_MAX_DEPTH: usize = 10;
/// Most folder entries looked at while searching for a built APK.
const APK_MAX_ENTRIES: usize = 50_000;

/// Outcome of searching `app` for a built debug APK.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApkScan {
    /// Newest matching debug APK seen before finishing (or hitting the entry cap).
    pub apk: Option<PathBuf>,
    /// True when the scan hit `APK_MAX_ENTRIES` before checking every folder, so a newer APK may
    /// have been missed.
    pub truncated: bool,
    /// True when reading one or more folders under `app` failed, so a debug APK may have been missed.
    pub read_failed: bool,
}

/// Search `app` for the newest debug APK (`…/build/outputs/…/debug/*.apk`, Flutter's
/// `flutter-apk/app-debug.apk` or `app-profile.apk`, or .NET MAUI's `bin/Debug/…/*-Signed.apk`),
/// without following links and with limits. Reports whether the entry cap or directory read
/// failures cut the search short.
pub fn find_debug_apk(app: &Path) -> ApkScan {
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    let mut stack = vec![(app.to_path_buf(), 0usize)];
    let mut seen = 0usize;
    let mut read_failed = false;
    while let Some((dir, depth)) = stack.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => {
                read_failed = true;
                continue;
            }
        };
        for entry in entries {
            let Ok(e) = entry else {
                read_failed = true;
                continue;
            };
            seen += 1;
            if seen > APK_MAX_ENTRIES {
                return ApkScan { apk: best.map(|b| b.1), truncated: true, read_failed };
            }
            let Ok(kind) = e.file_type() else {
                read_failed = true;
                continue;
            };
            let path = e.path();
            let name = e.file_name().to_string_lossy().to_ascii_lowercase();
            if kind.is_dir() && depth < APK_MAX_DEPTH && !matches!(name.as_str(), ".git" | ".gradle" | "node_modules" | ".dart_tool" | "intermediates" | "tmp")
            {
                stack.push((path, depth + 1));
            } else if kind.is_file() && name.ends_with(".apk") {
                // Classify using the path relative to `app` so a parent folder name like
                // `/work/outputs/debug/` cannot turn a release APK into a debug build.
                let inside = path.strip_prefix(app).unwrap_or(&path).to_string_lossy().replace('\\', "/").to_ascii_lowercase();
                let rel = format!("/{inside}");
                if rel.contains("/androidtest/") || name.ends_with("-androidtest.apk") {
                    continue;
                }
                // Match the debug build variant directory or exact supported output pattern rather
                // than any filename substring containing "debug" (so `release/debug-tools-release.apk`
                // is never selected as a debug build).
                let is_flutter_apk = rel.contains("/outputs/flutter-apk/")
                    && (name == "app-debug.apk" || name == "app-profile.apk" || name.ends_with("-debug.apk") || name.ends_with("-profile.apk"));
                let is_gradle_debug = rel.contains("/outputs/") && rel.contains("/debug/") && !rel.contains("/release/");
                let debug = is_gradle_debug || is_flutter_apk;
                // .NET (MAUI) writes bin/Debug/<framework>/<id>-Signed.apk, with an unsigned copy
                // beside it that no device installs: only the signed one counts.
                let dotnet = rel.contains("/bin/debug/") && name.ends_with("-signed.apk");
                if debug || dotnet {
                    let at = e.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
                    if best.as_ref().is_none_or(|(t, _)| at > *t) {
                        best = Some((at, path));
                    }
                }
            }
        }
    }
    ApkScan { apk: best.map(|b| b.1), truncated: false, read_failed }
}

/// The newest debug APK a build left under `app`, when the search completes within its bounds.
pub fn debug_apk(app: &Path) -> Option<PathBuf> {
    find_debug_apk(app).apk
}

/// The package name an APK's manifest gives.
pub fn apk_package(apk: &[u8]) -> Option<String> {
    use craft_anything_formats::{axml, zip};
    let z = zip::parse(apk, 200_000).ok()?;
    let m = z.entries.iter().find(|e| e.name == "AndroidManifest.xml")?;
    let doc = axml::parse(&zip::read_entry(apk, m, 16 << 20).ok()?).ok()?;
    axml::manifest(&doc).package.filter(|p| !p.is_empty())
}

#[cfg(test)]
mod apk_tests {
    use super::*;

    #[test]
    fn the_built_apk_is_found_where_builds_put_it() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(debug_apk(d.path()), None);
        let put = |rel: &str| {
            let p = d.path().join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, b"apk").unwrap();
            p
        };
        put("app/build/intermediates/apk/debug/app-debug.apk");
        put("app/build/outputs/apk/release/app-release.apk");
        put("debug-tools/build/outputs/apk/release/debug-tools-release.apk");
        put("libs/other.apk");
        assert_eq!(debug_apk(d.path()), None, "only a build's debug output counts");
        let want = put("app/build/outputs/apk/debug/app-debug.apk");
        assert_eq!(debug_apk(d.path()), Some(want));
        let flutter = tempfile::tempdir().unwrap();
        let p = flutter.path().join("build/app/outputs/flutter-apk/app-debug.apk");
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, b"apk").unwrap();
        assert_eq!(debug_apk(flutter.path()), Some(p));
    }

    /// A .NET debug build's signed APK is found, whatever framework version it names; its unsigned
    /// copy, a release build and a parent folder named like a debug build are not.
    #[test]
    fn a_dotnet_debug_apk_is_found_by_its_signed_name() {
        for framework in ["net9.0-android", "net10.0-android", "net11.0-android"] {
            let d = tempfile::tempdir().unwrap();
            let put = |rel: String| {
                let p = d.path().join(rel);
                std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                std::fs::write(&p, b"apk").unwrap();
                p
            };
            put(format!("bin/Debug/{framework}/com.example.maui.apk"));
            put(format!("bin/Release/{framework}/com.example.maui-Signed.apk"));
            assert_eq!(debug_apk(d.path()), None, "{framework}: neither unsigned nor release");
            let want = put(format!("bin/Debug/{framework}/com.example.maui-Signed.apk"));
            assert_eq!(debug_apk(d.path()), Some(want), "{framework}");
        }
        let d = tempfile::tempdir().unwrap();
        let outer = d.path().join("bin/Debug/work");
        let release = outer.join("bin/Release/net10.0-android/x-Signed.apk");
        std::fs::create_dir_all(release.parent().unwrap()).unwrap();
        std::fs::write(&release, b"apk").unwrap();
        assert_eq!(debug_apk(&outer), None, "a parent folder's name doesn't make a release a debug build");
    }

    #[test]
    fn an_apks_package_is_read_from_its_manifest() {
        let apk = craft_anything_testkit::android::notes_apk();
        assert!(apk_package(&apk).is_some_and(|p| p.contains('.')));
        assert_eq!(apk_package(b"not an apk"), None);
    }
}

#[cfg(test)]
mod target_dir_tests {
    use super::*;
    use std::ffi::OsStr;

    fn config(dir: &Path, body: &str) {
        std::fs::create_dir_all(dir.join(".cargo")).unwrap();
        std::fs::write(dir.join(".cargo/config.toml"), body).unwrap();
    }

    fn legacy_config(dir: &Path, body: &str) {
        std::fs::create_dir_all(dir.join(".cargo")).unwrap();
        std::fs::write(dir.join(".cargo/config"), body).unwrap();
    }

    fn exe(name: &str) -> String {
        if cfg!(windows) { format!("{name}.exe") } else { name.to_string() }
    }

    fn make_program(path: &Path) {
        std::fs::write(path, "x").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    #[test]
    fn target_dirs_follow_the_environment_then_the_project_setting() {
        let d = tempfile::tempdir().unwrap();
        let app = d.path().join("app");
        std::fs::create_dir_all(&app).unwrap();
        assert_eq!(cargo_target_dirs(&app, &CargoEnv::default()), vec![app.join("target")], "the default");
        let env = OsStr::new("env-out");
        assert_eq!(cargo_target_dirs(&app, &CargoEnv::target(env)), vec![app.join("env-out"), app.join("target")], "the environment wins");
        let absolute = d.path().join("absolute");
        assert_eq!(cargo_target_dirs(&app, &CargoEnv::target(&absolute)), vec![absolute, app.join("target")], "an absolute environment path stays as it is");
        config(&app, "[build]\ntarget-dir = \"out\"\n");
        assert_eq!(cargo_target_dirs(&app, &CargoEnv::default()), vec![app.join("out"), app.join("target")], "the project's setting");
        assert_eq!(
            cargo_target_dirs(&app, &CargoEnv::target(env)),
            vec![app.join("env-out"), app.join("out"), app.join("target")],
            "the environment comes before the project's setting"
        );
    }

    #[test]
    fn target_dirs_read_an_ancestor_setting_when_the_closer_one_has_none() {
        let d = tempfile::tempdir().unwrap();
        let workspace = d.path().join("workspace");
        let app = workspace.join("app");
        std::fs::create_dir_all(&app).unwrap();
        config(&app, "[build]\nother = 1\n");
        config(&workspace, "[build]\ntarget-dir = \"out\"\n");
        assert_eq!(cargo_target_dirs(&app, &CargoEnv::default()), vec![workspace.join("out"), app.join("target")], "the closest setting wins");
    }

    /// A shared target directory holds other projects' programs; without a name of its own a
    /// project must not take one of them.
    #[test]
    fn unnamed_programs_come_only_from_the_apps_own_target_directories() {
        let d = tempfile::tempdir().unwrap();
        let app = d.path().join("app");
        std::fs::create_dir_all(app.join("target/debug")).unwrap();
        std::fs::write(app.join("Cargo.toml"), "[package]").unwrap();
        let local = app.join("target/debug").join(exe("snake"));
        make_program(&local);
        let shared = d.path().join("shared");
        std::fs::create_dir_all(shared.join("debug")).unwrap();
        make_program(&shared.join("debug").join(exe("other")));
        assert_eq!(built_program_in(&app, &CargoEnv::target(&shared)), Some(local.clone()), "the app's own program");
        std::fs::remove_file(&local).unwrap();
        assert_eq!(built_program_in(&app, &CargoEnv::target(&shared)), None, "another project's program isn't ours");
    }

    /// A named program may live in the environment's shared target directory; it is the project's.
    #[test]
    fn named_programs_may_come_from_a_shared_target_directory() {
        let d = tempfile::tempdir().unwrap();
        let app = d.path().join("app");
        std::fs::create_dir_all(app.join("src")).unwrap();
        std::fs::write(app.join("Cargo.toml"), "[package]\nname = \"cargo-target-probe\"\n").unwrap();
        std::fs::write(app.join("src/main.rs"), "fn main() {}\n").unwrap();
        let shared = d.path().join("shared");
        std::fs::create_dir_all(shared.join("debug")).unwrap();
        let program = shared.join("debug").join(exe("cargo-target-probe"));
        make_program(&program);
        dep_info(&program, &[&app.join("src/main.rs")]);
        assert_eq!(built_program_in(&app, &CargoEnv::target(&shared)), Some(program));
    }

    /// A relative app is relative to the working directory; the walk must still reach a config
    /// above that directory.
    #[test]
    fn target_dirs_reach_a_config_above_a_relative_app() {
        let cwd = std::env::current_dir().unwrap();
        let d = tempfile::tempdir_in(&cwd).unwrap();
        let app = d.path().strip_prefix(&cwd).unwrap().join("app");
        std::fs::create_dir_all(app.join("src")).unwrap();
        std::fs::write(app.join("Cargo.toml"), "[package]\nname = \"cargo-target-probe\"\n").unwrap();
        std::fs::write(app.join("src/main.rs"), "fn main() {}\n").unwrap();
        config(d.path(), "[build]\ntarget-dir = \"out\"\n");
        let debug = d.path().join("out/debug");
        std::fs::create_dir_all(&debug).unwrap();
        let program = debug.join(exe("cargo-target-probe"));
        make_program(&program);
        dep_info(&program, &[&app.join("src/main.rs")]);
        assert_eq!(cargo_target_dirs(&app, &CargoEnv::default()).first(), Some(&d.path().join("out")), "the config above the relative app is found");
        assert_eq!(built_program_in(&app, &CargoEnv::default()), Some(program), "and its program is found");
    }

    /// Cargo prefers the legacy `config` when both files exist.
    #[test]
    fn the_legacy_config_wins_when_both_exist() {
        let d = tempfile::tempdir().unwrap();
        let app = d.path().join("app");
        std::fs::create_dir_all(&app).unwrap();
        legacy_config(&app, "[build]\ntarget-dir = \"legacy\"\n");
        config(&app, "[build]\ntarget-dir = \"toml\"\n");
        assert_eq!(cargo_target_dirs(&app, &CargoEnv::default()), vec![app.join("legacy"), app.join("target")]);
    }

    /// A legacy `config` that has no key, or can't be parsed, doesn't fall through to
    /// `config.toml` in the same folder; the walk goes on to the parent instead.
    #[test]
    fn a_legacy_config_without_the_key_does_not_fall_through_to_config_toml() {
        let d = tempfile::tempdir().unwrap();
        let app = d.path().join("app");
        std::fs::create_dir_all(&app).unwrap();
        legacy_config(&app, "[build]\nother = 1\n");
        config(&app, "[build]\ntarget-dir = \"toml\"\n");
        assert_eq!(cargo_target_dirs(&app, &CargoEnv::default()), vec![app.join("target")], "config.toml in the same folder isn't used");
        legacy_config(&app, "[build\n");
        assert_eq!(cargo_target_dirs(&app, &CargoEnv::default()), vec![app.join("target")], "an unreadable legacy config doesn't fall through either");
    }

    /// Cargo asked as a test needs: without this test run's own target settings or the developer's
    /// `~/.cargo/config.toml` (an empty Cargo home beside `app`, unless `set` names one), plus `set`.
    fn asked(app: &Path, set: &[(&str, &Path)]) -> Option<PathBuf> {
        let empty_home = app.parent().unwrap().join("empty-cargo-home");
        std::fs::create_dir_all(&empty_home).unwrap();
        let mut run = cargo_metadata(app).env_remove("CARGO_TARGET_DIR").env_remove("CARGO_BUILD_TARGET_DIR").env("CARGO_HOME", &empty_home);
        for (key, value) in set {
            run = run.env(key, value);
        }
        target_dir_of(run)
    }

    fn package(dir: &Path, name: &str) {
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("Cargo.toml"), format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n")).unwrap();
        std::fs::write(dir.join("src/main.rs"), "fn main() {}\n").unwrap();
    }

    /// Compared as real paths: Cargo prints them its own way (no `\\?\`, `/private/var` on macOS).
    fn real(p: Option<PathBuf>) -> Option<PathBuf> {
        p.map(|p| p.canonicalize().unwrap())
    }

    /// Where Cargo builds, as the files and the environment say it, compared with Cargo's own
    /// answer (`cargo metadata`) for the cases the file lookup used to miss.
    #[test]
    fn the_files_name_the_target_dirs_cargo_does() {
        let d = tempfile::tempdir().unwrap();
        let app = d.path().join("app");
        package(&app, "snake");
        let first = |env: &CargoEnv| cargo_target_dirs(&app, env).into_iter().next();

        // CARGO_BUILD_TARGET_DIR, absolute and relative (to where Cargo runs: the app).
        let from_env = d.path().join("from-env");
        std::fs::create_dir_all(from_env.join("debug")).unwrap();
        let env = CargoEnv { build_target_dir: Some(from_env.clone().into()), ..CargoEnv::default() };
        assert_eq!(real(asked(&app, &[("CARGO_BUILD_TARGET_DIR", &from_env)])), real(first(&env)));
        let program = from_env.join("debug").join(exe("snake"));
        make_program(&program);
        dep_info(&program, &[&app.join("src/main.rs")]);
        assert_eq!(built_program_in(&app, &env), Some(program.clone()), "the file lookup finds it");
        assert_eq!(built_program_in(&app, &CargoEnv::default()), None, "only through the variable");
        let elsewhere = d.path().join("elsewhere/src/main.rs");
        std::fs::create_dir_all(elsewhere.parent().unwrap()).unwrap();
        std::fs::write(&elsewhere, "fn main() {}\n").unwrap();
        dep_info(&program, &[&elsewhere]);
        assert_eq!(built_program_in(&app, &env), None, "another project's program of that name there (the decoy)");
        dep_info(&program, &[&app.join("src/main.rs")]);
        std::fs::create_dir_all(app.join("rel-env")).unwrap();
        let env = CargoEnv { build_target_dir: Some("rel-env".into()), ..CargoEnv::default() };
        assert_eq!(real(asked(&app, &[("CARGO_BUILD_TARGET_DIR", Path::new("rel-env"))])), real(first(&env)));
        let both = CargoEnv { target_dir: Some(app.join("t").into()), build_target_dir: Some(from_env.clone().into()), ..CargoEnv::default() };
        assert_eq!(cargo_target_dirs(&app, &both)[..2], [app.join("t"), from_env.clone()], "CARGO_TARGET_DIR comes first, as for Cargo");

        // Cargo's home config.toml: absolute, then relative, which Cargo takes from the folder
        // holding the home (here `d`), not from the app.
        let home = d.path().join("cargo-home");
        let from_home = d.path().join("from-home");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&from_home).unwrap();
        let env = CargoEnv { home: Some(home.clone()), ..CargoEnv::default() };
        std::fs::write(home.join("config.toml"), format!("[build]\ntarget-dir = '{}'\n", from_home.display())).unwrap();
        assert_eq!(real(asked(&app, &[("CARGO_HOME", &home)])), real(Some(from_home.clone())));
        assert_eq!(first(&env), Some(from_home.clone()));
        std::fs::write(home.join("config.toml"), "[build]\ntarget-dir = 'home-rel'\n").unwrap();
        std::fs::create_dir_all(d.path().join("home-rel")).unwrap();
        assert_eq!(real(asked(&app, &[("CARGO_HOME", &home)])), real(Some(d.path().join("home-rel"))));
        assert_eq!(first(&env), Some(d.path().join("home-rel")));
        // The older name, `config`, is read too and wins over config.toml, as for a project's.
        std::fs::write(home.join("config"), "[build]\ntarget-dir = 'legacy-rel'\n").unwrap();
        std::fs::create_dir_all(d.path().join("legacy-rel")).unwrap();
        assert_eq!(real(asked(&app, &[("CARGO_HOME", &home)])), real(Some(d.path().join("legacy-rel"))));
        assert_eq!(first(&env), Some(d.path().join("legacy-rel")));
        std::fs::write(home.join("config"), format!("[build]\ntarget-dir = '{}'\n", from_home.display())).unwrap();
        assert_eq!(real(asked(&app, &[("CARGO_HOME", &home)])), real(Some(from_home.clone())));
        assert_eq!(first(&env), Some(from_home.clone()));
        // A program there counts only with a record naming the app's sources (the decoy).
        let decoy = from_home.join("debug").join(exe("snake"));
        std::fs::create_dir_all(decoy.parent().unwrap()).unwrap();
        make_program(&decoy);
        let other = d.path().join("other/src/main.rs");
        std::fs::create_dir_all(other.parent().unwrap()).unwrap();
        std::fs::write(&other, "fn main() {}\n").unwrap();
        dep_info(&decoy, &[&other]);
        assert_eq!(built_program_in(&app, &env), None, "another project's program of the same name");
        dep_info(&decoy, &[&app.join("src/main.rs")]);
        assert_eq!(built_program_in(&app, &env), Some(decoy), "the project's own");

        // A project's own setting comes before the home's, as for Cargo.
        config(&app, "[build]\ntarget-dir = 'own'\n");
        std::fs::create_dir_all(app.join("own")).unwrap();
        assert_eq!(real(asked(&app, &[("CARGO_HOME", &home)])), real(Some(app.join("own"))));
        assert_eq!(first(&env), Some(app.join("own")));
        assert!(!cargo_target_dirs(&app, &env).contains(&from_home), "the home's setting isn't used then");
    }

    #[test]
    fn a_workspace_member_is_found_in_the_workspace_target() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        std::fs::write(root.join("Cargo.toml"), "[workspace]\nmembers = [\"app\", \"tools\"]\nresolver = \"2\"\n").unwrap();
        let app = root.join("app");
        package(&app, "snake");
        package(&root.join("tools"), "tools");
        let debug = root.join("target").join("debug");
        std::fs::create_dir_all(&debug).unwrap();
        assert_eq!(real(asked(&app, &[])), real(Some(root.join("target"))));
        assert!(cargo_target_dirs(&app, &CargoEnv::default()).contains(&crate::workspace::normalized(&root.join("target"))));
        // Another member's build of the same name (the decoy) isn't the app's.
        let program = debug.join(exe("snake"));
        make_program(&program);
        dep_info(&program, &[&root.join("tools/src/main.rs")]);
        assert_eq!(built_program_in(&app, &CargoEnv::default()), None, "another member's program of that name");
        dep_info(&program, &[&app.join("src/main.rs")]);
        assert_eq!(built_program_in(&app, &CargoEnv::default()), Some(crate::workspace::normalized(&program)), "the file lookup finds it");
        assert_eq!(real(built_program_from(&app, asked(&app, &[]), &CargoEnv::default())), real(Some(program)));
    }

    #[test]
    fn only_the_closest_workspace_counts_and_a_broken_manifest_isnt_one() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("Cargo.toml"), "[workspace]\n").unwrap();
        let inner = d.path().join("inner");
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::write(inner.join("Cargo.toml"), "[workspace]\nmembers = [\"app\"]\n").unwrap();
        let app = inner.join("app");
        package(&app, "snake");
        let dirs = cargo_target_dirs(&app, &CargoEnv::default());
        assert_eq!(dirs, vec![inner.join("target"), app.join("target")]);
        std::fs::write(inner.join("Cargo.toml"), "[workspace\n").unwrap();
        assert_eq!(cargo_target_dirs(&app, &CargoEnv::default()), vec![d.path().join("target"), app.join("target")], "an unparsable manifest is skipped");
        std::fs::remove_file(inner.join("Cargo.toml")).unwrap();
        std::fs::create_dir(inner.join("Cargo.toml")).unwrap();
        assert_eq!(cargo_target_dirs(&app, &CargoEnv::default()), vec![d.path().join("target"), app.join("target")], "a folder named Cargo.toml isn't read");
        std::fs::remove_dir(inner.join("Cargo.toml")).unwrap();
        std::fs::write(inner.join("Cargo.toml"), "[package]\nname = 'x'\n").unwrap();
        assert_eq!(cargo_target_dirs(&app, &CargoEnv::default()), vec![d.path().join("target"), app.join("target")], "a package without [workspace] isn't one");
    }

    /// Play asks Cargo (`launch_now`): a program in a folder only Cargo's answer names (here one no
    /// setting the files read points at) is found that way, and only with its record.
    #[test]
    fn cargos_answer_is_looked_in_when_the_files_name_no_such_folder() {
        let d = tempfile::tempdir().unwrap();
        let app = d.path().join("app");
        package(&app, "snake");
        let only_cargo = d.path().join("only-cargo-knows");
        let program = only_cargo.join("debug").join(exe("snake"));
        std::fs::create_dir_all(program.parent().unwrap()).unwrap();
        make_program(&program);
        assert_eq!(built_program_in(&app, &CargoEnv::default()), None, "the files don't name that folder");
        assert_eq!(built_program_from(&app, Some(only_cargo.clone()), &CargoEnv::default()), None, "no record: not the app's");
        dep_info(&program, &[&app.join("src/main.rs")]);
        assert_eq!(built_program_from(&app, Some(only_cargo), &CargoEnv::default()), Some(program), "Cargo's answer is looked in");
    }

    #[test]
    fn cargos_answer_outside_the_project_gives_only_a_named_program() {
        // No program named in the manifest: a shared target directory's newest program belongs to
        // another project, so it is never picked; the project's own build is.
        let d = tempfile::tempdir().unwrap();
        let app = d.path().join("app");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::write(app.join("Cargo.toml"), "[package]").unwrap();
        let shared = d.path().join("shared");
        std::fs::create_dir_all(shared.join("debug")).unwrap();
        make_program(&shared.join("debug").join(exe("other")));
        assert_eq!(built_program_from(&app, Some(shared.clone()), &CargoEnv::default()), None);
        let own = app.join("target").join("debug");
        std::fs::create_dir_all(&own).unwrap();
        make_program(&own.join(exe("mine")));
        assert_eq!(real(built_program_from(&app, Some(shared), &CargoEnv::default())), real(Some(own.join(exe("mine")))));
    }

    #[test]
    fn without_an_answer_from_cargo_it_is_the_file_lookup() {
        assert_eq!(target_dir_of(craft_anything_platform::process::Process::new("no-such-cargo-here")), None, "no Cargo");
        let d = tempfile::tempdir().unwrap();
        let app = d.path().join("app");
        package(&app, "snake");
        config(&app, "[build]\ntarget-dir = \"out\"\n");
        let debug = app.join("out").join("debug");
        std::fs::create_dir_all(&debug).unwrap();
        make_program(&debug.join(exe("snake")));
        assert_eq!(built_program_from(&app, None, &CargoEnv::default()), built_program_in(&app, &CargoEnv::default()));
        assert!(built_program_from(&app, None, &CargoEnv::default()).is_some());
    }

    #[cfg(unix)]
    #[test]
    fn a_project_opened_through_a_link_keeps_its_own_build_inside_it() {
        // Cargo answers with the real path. The program found must still be under the path the
        // project was opened with, or a pin takes the project's own build for an outside one.
        let d = tempfile::tempdir().unwrap();
        let target = d.path().join("real");
        package(&target, "mine");
        std::fs::create_dir_all(target.join("target").join("debug")).unwrap();
        make_program(&target.join("target").join("debug").join(exe("mine")));
        let link = d.path().join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let cargo_says = target.canonicalize().unwrap().join("target");
        assert_eq!(under_app(&link, cargo_says.clone()), crate::workspace::normalized(&link.join("target")));
        assert_eq!(built_program_from(&link, Some(cargo_says), &CargoEnv::default()), Some(crate::workspace::normalized(&link.join("target/debug/mine"))));
    }

    /// What Cargo writes beside a program it builds (`<name>.d`): the program, then its sources.
    fn dep_info(program: &Path, sources: &[&Path]) {
        let list: Vec<String> = sources.iter().map(|s| std::path::absolute(s).unwrap().display().to_string().replace(' ', "\\ ")).collect();
        std::fs::write(program.with_extension("d"), format!("{}: {}\n", program.display(), list.join(" "))).unwrap();
    }

    fn age(path: &Path, secs_ago: u64) {
        let when = std::time::SystemTime::now() - std::time::Duration::from_secs(secs_ago);
        std::fs::File::options().write(true).open(path).unwrap().set_modified(when).unwrap();
    }

    /// A build folder shared by several projects (`CARGO_TARGET_DIR`) holds every project's
    /// programs. One with the project's name counts only when Cargo's record of it names the
    /// project's sources; of the programs that count, the newest is started.
    #[test]
    fn a_shared_target_directory_gives_only_this_projects_program() {
        let d = tempfile::tempdir().unwrap();
        let app = d.path().join("my app");
        package(&app, "snake");
        let own = app.join("target").join("release").join(exe("snake"));
        std::fs::create_dir_all(own.parent().unwrap()).unwrap();
        make_program(&own);
        age(&own, 600);
        let shared = d.path().join("shared");
        std::fs::create_dir_all(shared.join("debug")).unwrap();
        let other = shared.join("debug").join(exe("snake"));
        make_program(&other);
        let env = &CargoEnv::target(&shared);
        assert_eq!(built_program_in(&app, env), Some(own.clone()), "another build of that name, with no record, isn't ours");
        assert_eq!(built_program_from(&app, Some(shared.clone()), &CargoEnv::default()), Some(own.clone()), "nor when Cargo names that folder");
        let elsewhere = d.path().join("my app2");
        package(&elsewhere, "snake");
        dep_info(&other, &[&elsewhere.join("src/main.rs")]);
        assert_eq!(built_program_in(&app, env), Some(own.clone()), "a record of another project's sources");
        // The app's path without its root or drive, so it stays relative on every system.
        let suffix: PathBuf = std::path::absolute(&app).unwrap().components().filter(|c| matches!(c, std::path::Component::Normal(_))).collect();
        let copy_elsewhere = d.path().join("backup").join(suffix).join("src/main.rs");
        dep_info(&other, &[&copy_elsewhere]);
        assert_eq!(built_program_in(&app, env), Some(own.clone()), "the same path under another folder isn't the project");
        dep_info(&other, &[&app.join("src/main.rs")]);
        assert_eq!(built_program_in(&app, env), Some(other.clone()), "the project's own newer build");
        age(&other, 1200);
        assert_eq!(built_program_in(&app, env), Some(own.clone()), "the newer build wins, wherever it is");
        std::fs::remove_file(&own).unwrap();
        assert_eq!(built_program_in(&app, env), Some(other), "an older build of its own is still its own");
    }

    /// Cargo builds `src/bin/*.rs` and `src/bin/*/main.rs` without `[[bin]]`; with a shared
    /// target directory only a named program is found there, so the picker must name them.
    #[test]
    fn auto_discovered_binaries_are_found_in_a_shared_target() {
        let d = tempfile::tempdir().unwrap();
        let app = d.path().join("app");
        std::fs::create_dir_all(app.join("src/bin/viewer")).unwrap();
        std::fs::write(app.join("Cargo.toml"), "[package]\nname = \"app\"\nversion = \"0.1.0\"\n").unwrap();
        std::fs::write(app.join("src/bin/game.rs"), "fn main() {}\n").unwrap();
        std::fs::write(app.join("src/bin/viewer/main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(app.join("src/bin/.hidden.rs"), "fn main() {}\n").unwrap();
        assert_eq!(cargo_programs(&app), ["game", "viewer"], "Cargo's auto-discovered bins, without the dotfile");
        let shared = d.path().join("shared");
        std::fs::create_dir_all(shared.join("debug")).unwrap();
        let program = shared.join("debug").join(exe("game"));
        make_program(&program);
        dep_info(&program, &[&app.join("src/bin/game.rs")]);
        let env = CargoEnv { target_dir: Some(shared.into()), ..CargoEnv::default() };
        assert_eq!(built_program_in(&app, &env), Some(program), "the shared build is the app's");
    }

    /// A `src/bin` folder larger than the read limit can hide the built program's name. With no
    /// discovered name built, the project's own target folder still supplies its program, as
    /// when the names are unknown.
    #[test]
    fn truncated_src_bin_discovery_keeps_the_unnamed_fallback() {
        let d = tempfile::tempdir().unwrap();
        let app = d.path().join("app");
        std::fs::create_dir_all(app.join("src/bin")).unwrap();
        std::fs::write(app.join("Cargo.toml"), "[package]\nname = \"app\"\nversion = \"0.1.0\"\n").unwrap();
        for n in 0..=MAX_SRC_BIN_ENTRIES {
            std::fs::write(app.join("src/bin").join(format!("filler_{n:03}.rs")), "fn main() {}\n").unwrap();
        }
        let program = app.join("target").join("debug").join(exe("built"));
        std::fs::create_dir_all(program.parent().unwrap()).unwrap();
        make_program(&program);
        assert_eq!(built_program_in(&app, &CargoEnv::default()), Some(program), "a program whose name the read skipped");
    }

    /// A complete list of names with no build doesn't fall back to an unrelated binary in the
    /// project's own target folder: the unnamed fallback is for unknown names only.
    #[test]
    fn a_complete_discovery_does_not_fall_back_to_an_unrelated_binary() {
        let d = tempfile::tempdir().unwrap();
        let app = d.path().join("app");
        std::fs::create_dir_all(app.join("src/bin")).unwrap();
        std::fs::write(app.join("Cargo.toml"), "[package]\nname = \"app\"\nversion = \"0.1.0\"\n").unwrap();
        std::fs::write(app.join("src/bin/game.rs"), "fn main() {}\n").unwrap();
        let stale = app.join("target").join("debug").join(exe("old"));
        std::fs::create_dir_all(stale.parent().unwrap()).unwrap();
        make_program(&stale);
        assert_eq!(built_program_in(&app, &CargoEnv::default()), None, "game wasn't built, so an old binary isn't its program");
    }

    /// Exactly the read limit is a complete list: nothing was skipped, so an unrelated binary in
    /// the project's own target folder isn't taken for a program Cargo didn't build.
    #[test]
    fn the_src_bin_read_limit_is_exact() {
        let d = tempfile::tempdir().unwrap();
        let app = d.path().join("app");
        std::fs::create_dir_all(app.join("src/bin")).unwrap();
        std::fs::write(app.join("Cargo.toml"), "[package]\nname = \"app\"\nversion = \"0.1.0\"\n").unwrap();
        for n in 0..MAX_SRC_BIN_ENTRIES {
            std::fs::write(app.join("src/bin").join(format!("filler_{n:03}.rs")), "fn main() {}\n").unwrap();
        }
        let stale = app.join("target").join("debug").join(exe("old"));
        std::fs::create_dir_all(stale.parent().unwrap()).unwrap();
        make_program(&stale);
        assert_eq!(built_program_in(&app, &CargoEnv::default()), None, "the whole list was read, and none was built");
    }

    /// An unreadable `src/bin` entry marks discovery incomplete so the program picker may fall
    /// back; a missing folder is complete.
    #[test]
    fn an_unreadable_src_bin_entry_makes_discovery_incomplete() {
        let d = tempfile::tempdir().unwrap();
        let app = d.path().join("app");
        std::fs::create_dir_all(app.join("src/bin")).unwrap();
        std::fs::write(app.join("src/bin/game.rs"), "fn main() {}\n").unwrap();
        let entries = [Ok(app.join("src/bin/game.rs")), Err(std::io::Error::other("unreadable"))];
        let (names, complete) = src_bin_names(entries.into_iter(), &[]);
        assert_eq!(names, ["game"]);
        assert!(!complete, "a failed entry leaves discovery incomplete");
        let missing = std::fs::read_dir(app.join("src/bin/none")).into_iter().flatten().map(|entry| entry.map(|entry| entry.path()));
        assert_eq!(src_bin_names(missing, &[]), (Vec::new(), true), "a missing folder is complete");
    }

    /// A workspace member glob that can't be read leaves the names incomplete, so a program in
    /// the project's own target folder may still be its own; a readable empty glob stays complete.
    #[test]
    fn an_unreadable_workspace_member_glob_keeps_the_unnamed_fallback() {
        let d = tempfile::tempdir().unwrap();
        let app = d.path().join("app");
        std::fs::create_dir_all(app.join("src")).unwrap();
        std::fs::write(app.join("Cargo.toml"), "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[workspace]\nmembers = [\"members/*\"]\n").unwrap();
        std::fs::write(app.join("src/main.rs"), "fn main() {}\n").unwrap();
        let program = app.join("target").join("debug").join(exe("built"));
        std::fs::create_dir_all(program.parent().unwrap()).unwrap();
        make_program(&program);
        assert_eq!(built_program_in(&app, &CargoEnv::default()), Some(program), "the member list is unknown, so the app's own program stands in");
        std::fs::create_dir_all(app.join("members")).unwrap();
        assert_eq!(built_program_in(&app, &CargoEnv::default()), None, "a readable empty glob keeps the names complete");
    }

    /// A workspace member whose manifest can't be read leaves the names incomplete, so a program
    /// in the project's own target folder may still be its own; a readable member stays complete.
    #[test]
    fn an_unreadable_workspace_member_manifest_keeps_the_unnamed_fallback() {
        let d = tempfile::tempdir().unwrap();
        let app = d.path().join("app");
        std::fs::create_dir_all(app.join("src")).unwrap();
        std::fs::write(app.join("Cargo.toml"), "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[workspace]\nmembers = [\"missing\"]\n").unwrap();
        std::fs::write(app.join("src/main.rs"), "fn main() {}\n").unwrap();
        let program = app.join("target").join("debug").join(exe("built"));
        std::fs::create_dir_all(program.parent().unwrap()).unwrap();
        make_program(&program);
        assert_eq!(built_program_in(&app, &CargoEnv::default()), Some(program), "the member's names are unknown, so the app's own program stands in");
        std::fs::create_dir_all(app.join("missing")).unwrap();
        std::fs::write(app.join("missing/Cargo.toml"), "[package]\nname = \"member\"\nversion = \"0.1.0\"\n").unwrap();
        assert_eq!(built_program_in(&app, &CargoEnv::default()), None, "a readable member list keeps the names complete");
    }

    /// `autobins = false` turns discovery off: a `src/main.rs` Cargo didn't build isn't a bin.
    #[test]
    fn autobins_false_infers_no_binary() {
        let d = tempfile::tempdir().unwrap();
        let app = d.path().join("app");
        std::fs::create_dir_all(app.join("src/bin")).unwrap();
        std::fs::write(app.join("Cargo.toml"), "[package]\nname = \"app\"\nversion = \"0.1.0\"\nautobins = false\n\n[lib]\npath = \"src/lib.rs\"\n").unwrap();
        std::fs::write(app.join("src/lib.rs"), "pub fn f() {}\n").unwrap();
        std::fs::write(app.join("src/main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(app.join("src/bin/game.rs"), "fn main() {}\n").unwrap();
        assert!(cargo_programs(&app).is_empty(), "autobins off names no bin");
        let shared = d.path().join("shared");
        std::fs::create_dir_all(shared.join("debug")).unwrap();
        let program = shared.join("debug").join(exe("app"));
        make_program(&program);
        dep_info(&program, &[&app.join("src/main.rs")]);
        let env = CargoEnv { target_dir: Some(shared.into()), ..CargoEnv::default() };
        assert_eq!(built_program_in(&app, &env), None, "a stale binary Cargo didn't build");
    }

    /// `autobins = false` means Cargo built no program, so a binary left in the project's own
    /// target folder isn't started as though it were one.
    #[test]
    fn autobins_false_does_not_fall_back_to_an_old_binary_inside_the_project() {
        let d = tempfile::tempdir().unwrap();
        let app = d.path().join("app");
        std::fs::create_dir_all(app.join("src/bin")).unwrap();
        std::fs::write(app.join("Cargo.toml"), "[package]\nname = \"app\"\nversion = \"0.1.0\"\nautobins = false\n\n[lib]\npath = \"src/lib.rs\"\n").unwrap();
        std::fs::write(app.join("src/lib.rs"), "pub fn f() {}\n").unwrap();
        std::fs::write(app.join("src/main.rs"), "fn main() {}\n").unwrap();
        assert!(cargo_programs(&app).is_empty(), "autobins off names no bin");
        let stale = app.join("target").join("debug").join(exe("tool"));
        std::fs::create_dir_all(stale.parent().unwrap()).unwrap();
        make_program(&stale);
        assert_eq!(built_program_in(&app, &CargoEnv::default()), None, "an old binary inside the project is still not its program");
    }

    /// When the manifest can't be read, the names are unknown rather than absent, so the
    /// project's own target folder may still supply its program.
    #[test]
    fn an_unreadable_manifest_keeps_the_unnamed_fallback() {
        let d = tempfile::tempdir().unwrap();
        let app = d.path().join("app");
        std::fs::create_dir_all(app.join("target").join("debug")).unwrap();
        std::fs::write(app.join("Cargo.toml"), "not a manifest").unwrap();
        let program = app.join("target").join("debug").join(exe("tool"));
        make_program(&program);
        assert_eq!(built_program_in(&app, &CargoEnv::default()), Some(program), "the only program in the project's own target folder");
    }
}
