//! Websites: captured in a private browser, checked by serving the build and comparing
//! screenshots with the original's.

use super::*;
use craft_anything_engine::workspace::{Claim, PageLikeness};
use serde::{Deserialize, Serialize};

pub struct WebsiteKind;

impl WebsiteKind {
    pub const ID: &'static str = "website";
}

/// Other pages of the site studied and checked besides the one the person gave, at most (the
/// setting `build.max_pages` chooses how many up to this).
pub const MAX_ROUTES: usize = 12;
/// Where the other pages are listed in the capture folder.
pub const ROUTES_FILE: &str = "routes.json";
/// Where the start page's opened menus, pop-ups and tabs are kept in the capture folder, at the
/// desktop width; [`phone_states_dir`] holds them at the phone width (a menu button often only
/// shows there).
pub const STATES_DIR: &str = "states";
/// These small inventories list the studied pages and controls, not the captured page bodies.
const MAX_INVENTORY_BYTES: u64 = 1 << 20;
/// What a new site's builder is told to leave for running it outside Craft Anything.
pub const HOW_TO_RUN: &str = "Craft Anything serves your built folder itself, so the site needs no dev or start script here. For anyone running it without Craft Anything, write app/README.md saying how: the commands that build it (such as `npm install` and `npm run build`, or none for plain files) and the folder to serve with any static web server (for example `npx serve dist`), since opening index.html straight from the disk may not work.";

/// The folder for the states opened at a phone `width`: `states-390`.
pub fn phone_states_dir(width: u32) -> String {
    format!("{STATES_DIR}-{width}")
}

/// The phone width among the widths compared (the narrowest under 768 px), if any.
pub fn phone_width(widths: &[u32]) -> Option<u32> {
    widths.iter().copied().filter(|w| *w < 768).min()
}

/// The folders of opened states in a capture folder (`states`, then `states-<width>`).
/// A missing capture folder has no states; an unreadable one is an error.
pub fn state_dirs(capture: &Path) -> Result<Vec<String>, ToolError> {
    if inventory_absent(capture)? {
        return Ok(Vec::new());
    }
    let entries = std::fs::read_dir(capture).map_err(|e| inventory_error(capture, ToolError::io(capture.display(), e)))?;
    let mut dirs = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| inventory_error(capture, ToolError::io(capture.display(), e)))?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if name == STATES_DIR || name.strip_prefix("states-").is_some_and(|w| w.parse::<u32>().is_ok()) {
            dirs.push(name.to_string());
        }
    }
    dirs.sort();
    Ok(dirs)
}

/// The opened states the study pictured, as `states/state-<n>.png (label, kind, width)` (none
/// when there were none). An unreadable inventory is reported, not treated as empty.
pub fn pictured_states(ws: &Workspace) -> Result<Vec<String>, ToolError> {
    let mut out = Vec::new();
    for (dir, v) in state_inventories(ws)? {
        let width = v.get("width").and_then(Value::as_u64).map(|w| format!(", {w} px")).unwrap_or_default();
        out.extend(v.get("states").and_then(Value::as_array).into_iter().flatten().filter_map(|s| {
            let file = s.get("file").and_then(Value::as_str)?;
            let label = s.get("label").and_then(Value::as_str).filter(|l| !l.is_empty()).unwrap_or("a control");
            Some(format!("{dir}/{file} ({label}, {}{width})", s.get("kind").and_then(Value::as_str).unwrap_or("menu")))
        }));
    }
    Ok(out)
}

/// An absent optional record is different from a dangling link or an unreadable record.
fn inventory_absent(path: &Path) -> Result<bool, ToolError> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(false),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(e) => Err(inventory_error(path, ToolError::io(path.display(), e))),
    }
}

fn inventory_error(path: &Path, mut error: ToolError) -> ToolError {
    error.message = format!("Craft Anything can't read the website study at {}: {}", path.display(), error.message);
    error.with_remediation("Keep the recorded files. Restore the named record from a backup, or study the website again before comparing the build.")
}

fn read_inventory<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, ToolError> {
    let bytes = craft_anything_platform::fs::read_file_capped(path, MAX_INVENTORY_BYTES).map_err(|e| inventory_error(path, e))?;
    serde_json::from_slice(&bytes).map_err(|e| inventory_error(path, ToolError::invalid(e.to_string())))
}

/// Read every recorded control inventory before a check opens the preview or replaces results.
fn state_inventories(ws: &Workspace) -> Result<Vec<(String, Value)>, ToolError> {
    let mut inventories = Vec::new();
    for dir in state_dirs(&ws.capture_dir())? {
        let path = ws.capture_dir().join(&dir).join("states.json");
        // Captures are written before the inventory. An interrupted study can leave
        // pictures without a completed record, just as an absent route list can.
        if inventory_absent(&path)? {
            continue;
        }
        let value: Value = read_inventory(&path)?;
        if !value.get("states").and_then(Value::as_array).is_some_and(|states| states.iter().all(Value::is_object)) {
            return Err(inventory_error(&path, ToolError::invalid("Expected a states array containing control records.")));
        }
        inventories.push((dir, value));
    }
    Ok(inventories)
}

/// Another page of the site: its path, the folder name its capture uses, and its address.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Route {
    pub path: String,
    pub slug: String,
    pub url: String,
}

/// Up to `max` other pages of the same site, from the links a capture found (`capture.json`'s
/// `links`): same scheme and host, a page rather than a file, each path once, not the start page.
pub fn pick_routes(capture: &Value, start: &str, max: usize) -> Vec<Route> {
    let origin_and_path = |u: &str| -> Option<(String, String)> {
        let (scheme, rest) = u.split_once("://")?;
        if scheme != "http" && scheme != "https" {
            return None;
        }
        let rest = rest.split(['#', '?']).next().unwrap_or_default();
        let (host, path) = rest.split_once('/').map(|(h, p)| (h, format!("/{p}"))).unwrap_or((rest, "/".into()));
        Some((format!("{scheme}://{}", host.to_ascii_lowercase()), path))
    };
    let Some((origin, start_path)) = origin_and_path(start) else { return Vec::new() };
    let norm = |p: &str| p.trim_end_matches('/').to_string();
    let mut out: Vec<Route> = Vec::new();
    for link in capture.get("links").and_then(Value::as_array).into_iter().flatten() {
        if out.len() >= max {
            break;
        }
        let Some((o, path)) = link.get("href").and_then(Value::as_str).and_then(origin_and_path) else { continue };
        let last = path.rsplit('/').next().unwrap_or_default();
        let file = last.contains('.') && !last.ends_with(".html") && !last.ends_with(".htm");
        if o != origin || file || norm(&path) == norm(&start_path) || out.iter().any(|r| norm(&r.path) == norm(&path)) {
            continue;
        }
        let slug: String = path.trim_matches('/').chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
        let slug = slug.split('-').filter(|s| !s.is_empty()).collect::<Vec<_>>().join("-");
        if slug.is_empty() || out.iter().any(|r| r.slug == slug) {
            continue;
        }
        out.push(Route { url: format!("{origin}{path}"), path, slug });
    }
    out
}

/// The next level: up to `max` pages linked from already captured ones (`captures`, their
/// `capture.json`s) that aren't in `have` yet, same rules as [`pick_routes`].
pub fn pick_deeper_routes(captures: &[Value], start: &str, have: &[Route], max: usize) -> Vec<Route> {
    let norm = |p: &str| p.trim_end_matches('/').to_string();
    let mut out: Vec<Route> = Vec::new();
    for c in captures {
        for r in pick_routes(c, start, MAX_ROUTES) {
            if out.len() >= max {
                return out;
            }
            let taken = |x: &Route| norm(&x.path) == norm(&r.path) || x.slug == r.slug;
            if !have.iter().any(taken) && !out.iter().any(taken) {
                out.push(r);
            }
        }
    }
    out
}

/// The other pages captured for a project (none when only the start page was).
/// Only a missing optional list means no other pages; an unreadable list is an error.
pub fn routes(ws: &Workspace) -> Result<Vec<Route>, ToolError> {
    let path = ws.capture_dir().join(ROUTES_FILE);
    if inventory_absent(&path)? { Ok(Vec::new()) } else { read_inventory(&path) }
}

impl TargetKind for WebsiteKind {
    fn id(&self) -> &'static str {
        Self::ID
    }

    fn words(&self) -> KindWords {
        KindWords {
            button: "Open the website",
            icon: "external-link",
            ready: "Your website is ready",
            change_hint: "Ask for a change, e.g. \"make the header blue\" or \"add a contact form\"",
        }
    }

    /// A website wins when the target already is one, the request names one, or the chosen stack
    /// builds sites. The generic word "web" is not enough: "a web app" is an app.
    fn detect(&self, cx: &DetectCx) -> Option<u32> {
        if matches!(cx.target, TargetRef::Website { .. }) {
            Some(100)
        } else if cx.says(&[
            " website",
            " web page",
            " webpage",
            " landing page",
            " site ",
            " webseite",
            " internetseite",
            " sitio web",
            " página web",
            " pagina web",
            " sito ",
            " web sitesi",
            " internet sitesi",
            " trang web",
            "เว็บไซต์",
            "หน้าเว็บ",
            "网站",
            "網站",
            "网页",
            "網頁",
        ]) || says_site_in_estonian(cx)
        {
            Some(50)
        } else if matches!(cx.target, TargetRef::None) && stacks::get(cx.stack).is_some_and(|s| s.site) {
            // Built as a site with nothing to recreate: "add a contact form" never says website.
            Some(30)
        } else {
            None
        }
    }

    /// A stack the request doesn't name is the builder's to choose, matching the original's.
    fn default_stack(&self, _cx: &DetectCx) -> &'static str {
        stacks::BUILDERS_CHOICE
    }

    fn goal(&self) -> &'static str {
        "a website that looks and behaves like the original"
    }

    fn self_screenshots(&self) -> bool {
        false
    }

    fn brief_sections(&self, cx: &BriefCx) -> Vec<String> {
        let mut out = super::website_language::brief(cx.ws);
        let routes = routes(cx.ws).unwrap_or_else(|e| {
            out.push(e.for_people());
            Vec::new()
        });
        if !routes.is_empty() {
            let list = routes.iter().map(|r| format!("{} (capture/routes/{}/)", r.path, r.slug)).collect::<Vec<_>>().join(", ");
            out.push(format!(
                "The site has more pages, captured the same way: {list}. Rebuild each at the same path, with the same navigation between them; they're compared with the original too."
            ));
        }
        let states = pictured_states(cx.ws).unwrap_or_else(|e| {
            out.push(e.for_people());
            Vec::new()
        });
        if !states.is_empty() {
            out.push(format!(
                "Its menus, pop-ups and tabs were opened one at a time and photographed in capture/ (on a computer, and on a phone where its controls differ, such as a menu button): {}. Make them open and look the same way at each width.",
                states.join(", ")
            ));
        }
        // Craft Anything serves the built folder itself, so outside it there was nothing to run (#1590).
        if !cx.ws.manifest.own_project() {
            out.push(HOW_TO_RUN.into());
        }
        out
    }

    fn follow_up_sections(&self, cx: &BriefCx) -> Vec<String> {
        super::website_language::brief(cx.ws)
    }

    fn record_requests(&self, ws: &mut Workspace, requests: &[&str]) -> Result<(), ToolError> {
        super::website_language::record(ws, requests)
    }

    fn checks(&self, ws: &Workspace) -> Vec<Box<dyn Check>> {
        // A site made from a request alone has nothing to compare with: it must build.
        if matches!(ws.manifest.target, TargetRef::Website { .. }) { vec![Box::new(WebVisualCheck)] } else { vec![Box::new(BuildCheck)] }
    }

    fn refine(&self, check: &CheckResult, sees_pictures: bool) -> String {
        match check.similarity {
            Some(s) if sees_pictures => format!(
                "Check {}: compared with the original, your build looks {s:.0}% alike ({}). Your screenshots are in checks/round-{}/ (screenshot-<width>.png for each width, and routes/<page>/ for other pages) with the layout measured at each width in its capture.json; the original's are in capture/. Open each pair with the Read tool, fix the biggest visible differences first (layout and section order, spacing, sizes, colours, fonts, missing parts), fix the padding, items per row, sizes, colours and fonts the check names at each width with the exact values it gives, add any missing headings or words it lists, build it again, and reply with 1-2 plain sentences on what you changed.",
                check.round, check.note, check.round
            ),
            // The likeness is measured from the screenshots, but the same measurements are in
            // text: the build's capture.json beside the original's.
            Some(s) => format!(
                "Check {}: compared with the original, your build looks {s:.0}% alike ({}). The check measured your build at each width the same way as the original: compare checks/round-{}/capture.json (and routes/<page>/capture.json for other pages) with capture/capture.json, fix the layout and section order and anything missing first, then the padding, items per row, sizes, colours and fonts the check names at each width with the exact values it gives, add any missing headings or words it lists, build it again, and reply with 1-2 plain sentences on what you changed.",
                check.round, check.note, check.round
            ),
            None => {
                let shots = if sees_pictures && !check.artifacts.is_empty() {
                    format!(" Your screenshots are in checks/round-{}/; the original's are in capture/.", check.round)
                } else {
                    String::new()
                };
                format!(
                    "Check {}: {}{shots}\n\nFix this in app/, build again until it succeeds, and reply with 1-2 plain sentences on what you changed.",
                    check.round, check.note
                )
            }
        }
    }
}

/// How alike two captures' visible text is (`capture.json`'s `text` and `headings`).
#[derive(Debug, Clone, PartialEq)]
pub struct TextLikeness {
    /// Word overlap, 0..=100 (Dice over word counts).
    pub similarity: f64,
    /// The original's headings the build doesn't have, in page order (at most 8).
    pub missing_headings: Vec<String>,
    /// The original's most frequent words the build never uses (at most 12).
    pub missing_words: Vec<String>,
}

pub(crate) fn words(text: &str) -> std::collections::BTreeMap<String, usize> {
    let mut m = std::collections::BTreeMap::new();
    for w in text.split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() >= 2) {
        *m.entry(w.to_lowercase()).or_insert(0) += 1;
    }
    m
}

/// Compare the visible text of the original's capture with the build's. None when the original
/// has no text to compare.
pub fn text_likeness(original: &Value, built: &Value) -> Option<TextLikeness> {
    let text = |v: &Value| v.get("text").and_then(Value::as_str).unwrap_or_default().to_string();
    let (a, b) = (words(&text(original)), words(&text(built)));
    let total_a: usize = a.values().sum();
    if total_a == 0 {
        return None;
    }
    let total_b: usize = b.values().sum();
    let shared: usize = a.iter().map(|(w, n)| (*n).min(b.get(w).copied().unwrap_or(0))).sum();
    let similarity = 200.0 * shared as f64 / (total_a + total_b) as f64;
    let norm = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    let built_headings: std::collections::BTreeSet<String> =
        built.get("headings").and_then(Value::as_array).into_iter().flatten().filter_map(|h| h.get("text").and_then(Value::as_str)).map(norm).collect();
    let missing_headings = original
        .get("headings")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|h| h.get("text").and_then(Value::as_str))
        .filter(|h| !h.trim().is_empty() && !built_headings.contains(&norm(h)))
        .take(8)
        .map(|h| h.trim().to_string())
        .collect();
    let mut missing: Vec<(&String, &usize)> = a.iter().filter(|(w, _)| !b.contains_key(*w)).collect();
    missing.sort_by(|x, y| y.1.cmp(x.1).then_with(|| x.0.cmp(y.0)));
    let missing_words = missing.into_iter().take(12).map(|(w, _)| w.clone()).collect();
    Some(TextLikeness { similarity, missing_headings, missing_words })
}

impl TextLikeness {
    /// One line for the check's note, e.g. `text 72% alike; missing headings: "Pricing"; missing words: faq, plans`.
    pub fn note(&self) -> String {
        let mut s = format!("text {:.0}% alike", self.similarity);
        if !self.missing_headings.is_empty() {
            s.push_str(&format!("; missing headings: {}", self.missing_headings.iter().map(|h| format!("\"{h}\"")).collect::<Vec<_>>().join(", ")));
        }
        if !self.missing_words.is_empty() {
            s.push_str(&format!("; missing words: {}", self.missing_words.join(", ")));
        }
        s
    }
}

/// The parts of a page the structure is compared by, as (element, plain name). Elements with
/// the same name count as one part (`ul` and `ol` are both a list).
const PARTS: &[(&str, &str)] = &[
    ("header", "header"),
    ("nav", "navigation bar"),
    ("main", "main area"),
    ("footer", "footer"),
    ("section", "section"),
    ("article", "article"),
    ("aside", "sidebar"),
    ("form", "form"),
    ("h1", "top heading"),
    ("h2", "subheading"),
    ("h3", "subheading"),
    ("h4", "subheading"),
    ("ul", "list"),
    ("ol", "list"),
    ("img", "image"),
    ("video", "video"),
    ("button", "button"),
    ("input", "form field"),
    ("select", "form field"),
    ("textarea", "form field"),
];

/// The page's parts in document order, from `capture.json`'s outline (a role counts as its element).
fn skeleton(capture: &Value) -> Vec<&'static str> {
    capture
        .get("outline")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let tag = match item.get("role").and_then(Value::as_str) {
                Some("banner") => "header",
                Some("navigation") => "nav",
                Some("main") => "main",
                Some("contentinfo") => "footer",
                Some("complementary") => "aside",
                Some("form" | "search") => "form",
                Some("button") => "button",
                Some("img") => "img",
                _ => item.get("tag").and_then(Value::as_str)?,
            };
            PARTS.iter().find(|(t, _)| *t == tag).map(|(_, name)| *name)
        })
        .collect()
}

/// Length of the longest sequence both have in the same order.
fn common_len(a: &[&str], b: &[&str]) -> usize {
    let mut row = vec![0usize; b.len() + 1];
    for x in a {
        let mut diag = 0;
        for (j, y) in b.iter().enumerate() {
            let up = row[j + 1];
            row[j + 1] = if x == y { diag + 1 } else { up.max(row[j]) };
            diag = up;
        }
    }
    row[b.len()]
}

/// How alike two captures' page structure is: their landmarks, headings, lists, media and
/// controls, in order.
#[derive(Debug, Clone, PartialEq)]
pub struct StructureLikeness {
    /// 0..=100: the parts both have in the same order, over all parts of both.
    pub similarity: f64,
    /// Parts the original has more of, as (plain name, how many more), most first (at most 6).
    pub missing: Vec<(&'static str, usize)>,
}

/// Compare the original's page structure with the build's. None when the original's outline has
/// none of the parts.
pub fn structure_likeness(original: &Value, built: &Value) -> Option<StructureLikeness> {
    let (a, b) = (skeleton(original), skeleton(built));
    if a.is_empty() {
        return None;
    }
    let similarity = 200.0 * common_len(&a, &b) as f64 / (a.len() + b.len()) as f64;
    let count = |s: &[&str], name: &str| s.iter().filter(|p| **p == name).count();
    let mut missing: Vec<(&'static str, usize)> = Vec::new();
    for (_, name) in PARTS {
        if !missing.iter().any(|(n, _)| n == name) {
            let more = count(&a, name).saturating_sub(count(&b, name));
            if more > 0 {
                missing.push((name, more));
            }
        }
    }
    missing.sort_by_key(|m| std::cmp::Reverse(m.1));
    missing.truncate(6);
    Some(StructureLikeness { similarity, missing })
}

impl StructureLikeness {
    /// One line for the check's note, e.g. `structure 80% alike; missing parts: 2 lists, a form`.
    pub fn note(&self) -> String {
        let mut s = format!("structure {:.0}% alike", self.similarity);
        if !self.missing.is_empty() {
            let parts = self.missing.iter().map(|(name, n)| if *n == 1 { format!("a {name}") } else { format!("{n} {name}s") }).collect::<Vec<_>>();
            s.push_str(&format!("; missing parts: {}", parts.join(", ")));
        }
        s
    }
}

/// What the build gets wrong that the original doesn't, from both captures' `health` and `a11y`:
/// script and console errors, requests that fail (compared by path, since the build is served
/// from elsewhere), and controls without a name, pictures without alt text or a missing page
/// language. Problems the original has too aren't the build's to fix (the accessibility floor,
/// [`super::a11y_floor`], is how the person holds the build to more).
pub fn health_notes(original: &Value, built: &Value) -> Vec<String> {
    health_notes_with_language(original, built, true)
}

fn health_notes_with_language(original: &Value, built: &Value, compare_language: bool) -> Vec<String> {
    let mut out = Vec::new();
    let new_errors = new_errors(original, built);
    if !new_errors.is_empty() {
        let shown: Vec<String> = new_errors.iter().take(3).map(|t| format!("\"{t}\"")).collect();
        out.push(format!("the build logs {} error(s) the original doesn't: {}", new_errors.len(), shown.join("; ")));
    }
    let failing = new_failures(original, built);
    if !failing.is_empty() {
        out.push(format!("{} request(s) fail in the build: {}", failing.len(), failing.iter().take(5).cloned().collect::<Vec<_>>().join(", ")));
    }
    let n = |v: &Value, k: &str| v.pointer(&format!("/a11y/{k}")).and_then(Value::as_u64).unwrap_or(0);
    if built.get("a11y").is_some() {
        for (k, what) in [("unnamed_controls", "controls without a name"), ("images_without_alt", "pictures without alt text")] {
            if n(built, k) > n(original, k) {
                out.push(format!("{} {what} (the original has {})", n(built, k), n(original, k)));
            }
        }
        let lang = |v: &Value| v.pointer("/a11y/lang").and_then(Value::as_str).unwrap_or_default().to_string();
        if compare_language && lang(built).is_empty() && !lang(original).is_empty() {
            out.push(format!("the page language isn't set (the original's is {})", lang(original)));
        }
    }
    out
}

fn health_list(v: &Value, p: &str) -> Vec<Value> {
    v.pointer(p).and_then(Value::as_array).cloned().unwrap_or_default()
}

/// The build's error texts the original doesn't log.
fn new_errors(original: &Value, built: &Value) -> Vec<String> {
    let text = |e: &Value| e.get("text").and_then(Value::as_str).unwrap_or_default().to_string();
    let theirs: Vec<String> = health_list(original, "/health/errors").iter().map(text).collect();
    health_list(built, "/health/errors").iter().map(text).filter(|t| !t.is_empty() && !theirs.contains(t)).collect()
}

/// The build's failing requests the original doesn't have, by path, as `/logo.png (404)`.
fn new_failures(original: &Value, built: &Value) -> Vec<String> {
    let path = |f: &Value| {
        let url = f.get("url").and_then(Value::as_str).unwrap_or_default();
        let rest = url.split_once("://").map_or(url, |(_, r)| r);
        rest.find('/').map_or("/".to_string(), |i| rest.get(i..).unwrap_or("/").to_string())
    };
    let theirs: Vec<String> = health_list(original, "/health/failed_requests").iter().map(path).collect();
    health_list(built, "/health/failed_requests")
        .iter()
        .filter(|f| !theirs.contains(&path(f)))
        .map(|f| {
            let why = f
                .get("status")
                .and_then(Value::as_u64)
                .map(|s| s.to_string())
                .or_else(|| f.get("error").and_then(Value::as_str).map(String::from))
                .unwrap_or_default();
            format!("{} ({why})", path(f))
        })
        .collect()
}

/// What `page` of the build must do, each judged on its own from the two captures: not scroll
/// sideways at any width where the original doesn't, log no errors and fail no requests the
/// original doesn't, and have the original's landmarks. A claim is made only when both captures
/// hold what it needs (older captures make none).
pub fn page_claims(page: &str, original: &Value, built: &Value) -> Vec<Claim> {
    let mut out = Vec::new();
    let n = |v: &Value, k: &str| v.get(k).and_then(Value::as_u64).unwrap_or(0);
    let built_layouts = built.get("layouts").and_then(Value::as_array).cloned().unwrap_or_default();
    for theirs in original.get("layouts").and_then(Value::as_array).into_iter().flatten() {
        let w = n(theirs, "width");
        if n(theirs, "page_w") > w + 1 {
            continue;
        }
        if let Some(ours) = built_layouts.iter().find(|l| n(l, "width") == w) {
            let pw = n(ours, "page_w");
            out.push(Claim::new(format!("{page} doesn't scroll sideways at {w} px"), pw <= w + 1, format!("it's {pw} px wide")));
        }
    }
    if original.get("health").is_some() && built.get("health").is_some() {
        let errors = new_errors(original, built);
        out.push(Claim::new(format!("{page} logs no errors the original doesn't"), errors.is_empty(), errors.first().cloned().unwrap_or_default()));
        let failing = new_failures(original, built);
        out.push(Claim::new(
            format!("{page} loads every file it asks for"),
            failing.is_empty(),
            failing.iter().take(5).cloned().collect::<Vec<_>>().join(", "),
        ));
    }
    let landmarks =
        |v: &Value| -> Vec<String> { v.pointer("/a11y/landmarks").and_then(Value::as_object).map(|m| m.keys().cloned().collect()).unwrap_or_default() };
    if built.get("a11y").is_some() && !landmarks(original).is_empty() {
        let ours = landmarks(built);
        let missing: Vec<String> = landmarks(original).into_iter().filter(|l| !ours.contains(l)).collect();
        out.push(Claim::new(format!("{page} has the original's landmarks"), missing.is_empty(), format!("missing: {}", missing.join(", "))));
    }
    out
}

/// A `#rrggbb` or `#rrggbbaa` colour as (r, g, b, a).
fn rgba(c: &str) -> Option<[u8; 4]> {
    let h = c.strip_prefix('#')?;
    let byte = |i: usize| h.get(i..i + 2).filter(|x| x.bytes().all(|b| b.is_ascii_hexdigit())).and_then(|x| u8::from_str_radix(x, 16).ok());
    match h.len() {
        6 => Some([byte(0)?, byte(2)?, byte(4)?, 255]),
        8 => Some([byte(0)?, byte(2)?, byte(4)?, byte(6)?]),
        _ => None,
    }
}

/// Whether the request names a website in Estonian. `DetectCx::words` turns punctuation and
/// newlines into spaces, so a cue after them still counts.
fn says_site_in_estonian(cx: &DetectCx) -> bool {
    cx.words.split_whitespace().any(is_site_word)
}

/// The same colour to the eye: each channel within 3 (rounding in the browser), or the same text.
fn same_colour(a: &str, b: &str) -> bool {
    match (rgba(a), rgba(b)) {
        (Some(x), Some(y)) => x.iter().zip(y).all(|(p, q)| p.abs_diff(q) <= 3),
        _ => a.eq_ignore_ascii_case(b),
    }
}

/// The first family of a CSS font stack, as a person names it: `"__Figtree_a1b2c3", sans-serif`
/// (how next/font renames a font) reads `Figtree`.
fn family(stack: &str) -> String {
    let first = stack.split(',').next().unwrap_or_default().trim().trim_matches(['"', '\'']);
    first.trim_start_matches('_').split('_').next().unwrap_or(first).to_string()
}

/// The values of a `design` list (`[{value, count}]`), most used first.
fn design_values<'a>(capture: &'a Value, key: &str) -> Vec<&'a str> {
    capture.pointer(&format!("/design/{key}")).and_then(Value::as_array).into_iter().flatten().filter_map(|x| x.get("value").and_then(Value::as_str)).collect()
}

/// What a person sees differ between the original's capture and the build's, for the builder:
/// colours, the main font, text sizes and spacing the build doesn't use, and at each width a
/// page that scrolls sideways, heading sizes, and sections whose padding, items per row or
/// content column differ (sections are paired by tag and heading, in order). Both are
/// `capture.json` documents; empty when nothing differs or there's nothing to compare.
pub fn design_notes(original: &Value, built: &Value) -> Vec<String> {
    let mut out = Vec::new();
    let mut colours = Vec::new();
    for (key, what) in [("backgrounds", "background"), ("text_colors", "text")] {
        let ours = design_values(built, key);
        colours.extend(design_values(original, key).into_iter().take(6).filter(|c| !ours.iter().any(|o| same_colour(c, o))).map(|c| format!("{c} ({what})")));
    }
    if !colours.is_empty() {
        out.push(format!("colours the original uses that the build doesn't: {}", colours.join(", ")));
    }
    if let (Some(a), Some(b)) = (design_values(original, "fonts").first(), design_values(built, "fonts").first())
        && !family(a).eq_ignore_ascii_case(&family(b))
    {
        out.push(format!("main font: {} in the original, {} in the build", family(a), family(b)));
    }
    for (key, what) in [("font_sizes", "text sizes"), ("spacing", "spacing")] {
        let ours = design_values(built, key);
        let missing: Vec<&str> = design_values(original, key).into_iter().take(8).filter(|v| !ours.contains(v)).collect();
        if !missing.is_empty() {
            out.push(format!("{what} the original uses that the build doesn't: {}", missing.join(", ")));
        }
    }
    let n = |v: &Value, k: &str| v.get(k).and_then(Value::as_u64).unwrap_or(0);
    let layouts = |v: &Value| v.get("layouts").and_then(Value::as_array).cloned().unwrap_or_default();
    let built_layouts = layouts(built);
    for theirs in layouts(original) {
        let w = n(&theirs, "width");
        let Some(ours) = built_layouts.iter().find(|l| n(l, "width") == w) else { continue };
        let mut diffs = Vec::new();
        if n(ours, "page_w") > w + 1 && n(&theirs, "page_w") <= w + 1 {
            diffs.push(format!("the page scrolls sideways ({} px wide)", n(ours, "page_w")));
        }
        for (k, name) in [("h1", "top heading"), ("h2", "subheadings"), ("body", "body text")] {
            let size = |l: &Value| l.pointer(&format!("/type/{k}")).and_then(Value::as_u64).unwrap_or(0);
            let (a, b) = (size(&theirs), size(ours));
            if a > 0 && b > 0 && a.abs_diff(b) > 2 {
                diffs.push(format!("{name} {b} px, the original's {a} px"));
            }
        }
        diffs.extend(block_diffs(&theirs, ours).into_iter().take(4));
        if !diffs.is_empty() {
            out.push(format!("at {w} px: {}", diffs.join("; ")));
        }
    }
    out
}

/// The sections of one width whose padding, items per row or content column differ. Sections are
/// paired first by tag and heading in order (the n-th `section "Plans"` with the n-th), then,
/// because the builder writes its own words, the rest of each tag in page order (the original's
/// "Why people switch" with the build's "Why people like it"). Items per row is a grid's measure,
/// so it isn't compared for a `nav` or `header` (a row of links, checked by the pictures).
fn block_diffs(original: &Value, built: &Value) -> Vec<String> {
    let blocks = |v: &Value| v.get("blocks").and_then(Value::as_array).cloned().unwrap_or_default();
    let key = |b: &Value| {
        let heading = b.get("heading").and_then(Value::as_str).unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
        (b.get("tag").and_then(Value::as_str).unwrap_or_default().to_string(), heading)
    };
    let nums = |b: &Value, k: &str| -> Vec<u64> { b.get(k).and_then(Value::as_array).into_iter().flatten().map(|x| x.as_u64().unwrap_or(0)).collect() };
    let n = |v: &Value, k: &str| v.get(k).and_then(Value::as_u64).unwrap_or(0);
    let column = |b: &Value, k: &str| b.get("column").map(|c| n(c, k));
    let (theirs, ours) = (blocks(original), blocks(built));
    // The build's block paired with each of the original's, if any.
    let mut partner: Vec<Option<usize>> = vec![None; theirs.len()];
    let mut taken = vec![false; ours.len()];
    let mut pair = |same: &dyn Fn(&Value, &Value) -> bool, partner: &mut Vec<Option<usize>>| {
        for (i, a) in theirs.iter().enumerate() {
            if partner[i].is_some() {
                continue;
            }
            if let Some(j) = ours.iter().enumerate().position(|(j, b)| !taken[j] && same(a, b)) {
                taken[j] = true;
                partner[i] = Some(j);
            }
        }
    };
    pair(&|a, b| key(a) == key(b), &mut partner);
    pair(&|a, b| key(a).0 == key(b).0, &mut partner);
    let mut out = Vec::new();
    for (i, a) in theirs.iter().enumerate() {
        let k = key(a);
        let Some(b) = partner[i].and_then(|j| ours.get(j)) else { continue };
        let mut what = Vec::new();
        let (pa, pb) = (nums(a, "pad"), nums(b, "pad"));
        if pa.len() == pb.len() && pa.iter().zip(&pb).any(|(x, y)| x.abs_diff(*y) > 4) {
            let show = |p: &[u64]| p.iter().map(u64::to_string).collect::<Vec<_>>().join(" ");
            what.push(format!("padding {} vs the original's {}", show(&pb), show(&pa)));
        }
        let grid = !matches!(k.0.as_str(), "nav" | "header");
        if grid && n(a, "per_row") != n(b, "per_row") {
            what.push(format!("{} per row vs {}", n(b, "per_row"), n(a, "per_row")));
        }
        if let (Some(x), Some(y)) = (column(a, "max_w"), column(b, "max_w"))
            && x.abs_diff(y) > 8
        {
            what.push(format!("content column {y} px vs {x} px"));
        } else if column(a, "max_w").is_some() && column(b, "max_w").is_none() {
            what.push(format!("no content column (the original's is {} px)", column(a, "max_w").unwrap_or(0)));
        }
        if !what.is_empty() {
            let name = if k.1.is_empty() {
                format!("the {}", k.0)
            } else {
                format!("the \"{}\" {}", a.get("heading").and_then(Value::as_str).unwrap_or_default(), k.0)
            };
            out.push(format!("{name}: {}", what.join(", ")));
        }
    }
    out
}

/// Pair each state the study pictured with the build's: the same kind of control with the same
/// label, ignoring case and spacing. The build's half is None when it has no such control or
/// couldn't picture it. Both are `states.json` documents.
pub fn pair_states<'a>(original: &'a Value, built: &'a Value) -> Vec<(&'a Value, Option<&'a Value>)> {
    let rows = |v: &'a Value| v.get("states").and_then(Value::as_array).into_iter().flatten().filter(|s| s.get("file").is_some());
    let key = |s: &Value| {
        let label = s.get("label").and_then(Value::as_str).unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
        (s.get("kind").and_then(Value::as_str).unwrap_or_default().to_string(), label)
    };
    rows(original).map(|o| (o, rows(built).find(|b| key(b) == key(o)))).collect()
}

/// The study used a saved profile and detected no password page (`capture.json`'s typed
/// `signed_in` and `sign_in_page`, #1178). This does not establish authentication: a rejected
/// session may lead to a public page or a passwordless sign-in step instead.
pub fn captured_signed_in(ws: &Workspace) -> bool {
    let Some(c) = read_json(&ws.capture_dir().join("capture.json")) else { return false };
    let yes = |k: &str| c.get(k).and_then(Value::as_bool).unwrap_or(false);
    yes("signed_in") && !yes("sign_in_page")
}

/// Read a JSON file, or None.
fn read_json(path: &Path) -> Option<Value> {
    std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok())
}

/// One screenshot pair compared by `web_pixels_compare`: the likeness score in percent (the mean
/// of layout and detail, unchanged), the two heights in px, each picture's foreground tile share
/// over their shared area (`0..=1`), and whether the build is blank against a non-blank original.
#[derive(Debug, Clone, PartialEq)]
struct PictureLikeness {
    score: f64,
    layout: f64,
    detail: f64,
    before_height: u64,
    after_height: u64,
    before_foreground: Option<f64>,
    after_foreground: Option<f64>,
    blank: bool,
}

/// Derive a typed [`PictureLikeness`] from a `web_pixels_compare` result. Leaves the likeness
/// score unchanged (`(layout + detail) * 50`) and reads blankness as its own typed fact.
fn likeness_from_compare(res: &Value) -> Option<PictureLikeness> {
    let layout = res.get("layout_similarity").and_then(Value::as_f64)?;
    // Layout alone is generous to mostly empty pages; detail (SSIM) sees text and edges.
    let detail = res.get("perceptual_similarity").and_then(Value::as_f64).unwrap_or(layout);
    let h = |k: &str| res.pointer(&format!("/sizes/{k}/height")).and_then(Value::as_u64).unwrap_or(0);
    let fg = |k: &str| res.pointer(&format!("/foreground/{k}")).and_then(Value::as_f64);
    let (before_foreground, after_foreground) = (fg("before"), fg("after"));
    let blank = res.get("after_blank").and_then(Value::as_bool).unwrap_or_else(
        || matches!((before_foreground, after_foreground), (Some(b), Some(a)) if craft_anything_engine::tools::web_common::after_is_blank(b, a)),
    );
    Some(PictureLikeness {
        score: (layout + detail) * 50.0,
        layout: layout * 100.0,
        detail: detail * 100.0,
        before_height: h("before"),
        after_height: h("after"),
        before_foreground,
        after_foreground,
        blank,
    })
}

fn fmt_foreground(share: f64) -> String {
    if share > 0.0 && share < 0.005 { "<1%".to_string() } else { format!("{:.0}%", share * 100.0) }
}

/// Claim that `page` is not blank when the original has foreground content at any compared width.
/// Returns `None` when the original has no measurable foreground content (or legacy compare
/// results omit foreground measurements).
fn blank_page_claim(page: &str, per_width: &[(u32, PictureLikeness)]) -> Option<Claim> {
    use craft_anything_engine::tools::web_common::ORIGINAL_FOREGROUND_MIN;
    let original_has_content = per_width.iter().any(|(_, p)| p.blank || p.before_foreground.is_some_and(|fg| fg >= ORIGINAL_FOREGROUND_MIN));
    if !original_has_content {
        return None;
    }
    let blank_widths: Vec<String> = per_width
        .iter()
        .filter(|(_, p)| p.blank)
        .map(|(w, p)| match (p.after_foreground, p.before_foreground) {
            (Some(after), Some(before)) => format!("{w} px ({} foreground vs {} in the original)", fmt_foreground(after), fmt_foreground(before)),
            _ => format!("{w} px"),
        })
        .collect();
    let detail = if blank_widths.is_empty() { String::new() } else { format!("the page is blank at {}", blank_widths.join(", ")) };
    Some(Claim::new(format!("{page} isn't blank"), blank_widths.is_empty(), detail))
}

/// Compare the build's picture with the original's. None when either picture is missing or they
/// couldn't be compared.
fn picture_likeness(cx: &CheckCx, original: &Path, built: &Path) -> Result<Option<PictureLikeness>, ToolError> {
    if !(original.is_file() && built.is_file()) {
        return Ok(None);
    }
    let mut params =
        json!({"before": {"path": original.display().to_string()}, "after": {"path": built.display().to_string()}, "common_area": true, "tolerance": 24});
    // The parts of the original that change by themselves (Study's noise-<width>.png) aren't compared.
    let noise =
        original.file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_prefix("screenshot-")).map(|w| original.with_file_name(format!("noise-{w}")));
    if let Some(mask) = noise.filter(|m| m.is_file()) {
        params["ignore"] = json!({"path": mask.display().to_string()});
    }
    let r = cx.call("web_pixels_compare", params)?;
    let v = r.to_json();
    let res = v.get("result").cloned().unwrap_or(Value::Null);
    Ok(likeness_from_compare(&res))
}

/// Open the build's menus, pop-ups and tabs the way the study opened the original's in `dir`
/// (`states` or `states-<width>`), at the same width, and compare each pair of pictures. None
/// when the study pictured none there.
fn states_note(
    cx: &CheckCx,
    base: &str,
    out: &Path,
    dir: &str,
    original: &Value,
    unknowns: &mut Vec<String>,
    claims: &mut Vec<Claim>,
) -> Result<Option<String>, ToolError> {
    let theirs = cx.ws.capture_dir().join(dir);
    if pair_states(original, &Value::Null).is_empty() {
        return Ok(None);
    }
    let ours = out.join(dir);
    cx.call("web_site_open", json!({"url": base, "settle_ms": 1200, "signed_in": false}))?;
    // More than the study opened, so the same controls are found even when the build orders them differently.
    let width = original.get("width").and_then(Value::as_u64).unwrap_or(1440);
    if let Err(e) = cx.call("web_page_states_capture", json!({"output_directory": ours.display().to_string(), "max_states": 8, "width": width})) {
        unknowns.push(format!("menus and pop-ups at {width} px couldn't be opened"));
        return Ok(Some(format!("menus and pop-ups couldn't be opened: {}", e.message)));
    }
    let built = read_json(&ours.join("states.json")).unwrap_or(Value::Null);
    let capture = read_json(&cx.ws.capture_dir().join("capture.json"));
    let translated = super::website_language::translation_requested(cx.ws.manifest.website_language.as_ref(), capture.as_ref());
    let mut parts = Vec::new();
    for (o, b) in pair_states(original, &built) {
        let s = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
        let name = match s(o, "label") {
            l if l.is_empty() => format!("a {}", s(o, "kind")),
            l => format!("the \"{l}\" {}", s(o, "kind")),
        };
        let likeness = match b {
            Some(b) => picture_likeness(cx, &theirs.join(s(o, "file")), &ours.join(s(b, "file")))?,
            None => None,
        };
        match super::website_language::state_claim(&name, width, b.is_some(), translated) {
            Ok(claim) => claims.push(claim),
            Err(unknown) => {
                unknowns.push(unknown.clone());
                parts.push(unknown);
                continue;
            }
        }
        parts.push(match (b, likeness) {
            (_, Some(p)) => format!("{name} {:.0}% alike", p.score),
            (Some(_), None) => {
                unknowns.push(format!("{name} at {width} px couldn't be compared"));
                format!("{name} couldn't be compared")
            }
            (None, _) => format!("{name} doesn't open in the build"),
        });
    }
    Ok(Some(format!("opened menus and pop-ups at {width} px: {}", parts.join(", "))))
}

/// One page's comparison inputs for [`VisualSummary::record_page`].
struct ComparedPage<'a> {
    name: &'a str,
    dir: &'a str,
    page: &'a str,
    multi_page: bool,
    per_width: &'a [(u32, PictureLikeness)],
    original_capture: Option<&'a Value>,
    built_capture: Option<&'a Value>,
    website_language: Option<&'a craft_anything_engine::workspace::WebsiteLanguage>,
}

/// Accumulates per-page screenshot comparisons, claims and unknowns for [`WebVisualCheck`].
#[derive(Default)]
struct VisualSummary {
    scores: Vec<f64>,
    likeness: Vec<PageLikeness>,
    notes: Vec<String>,
    claims: Vec<Claim>,
    unknowns: Vec<String>,
    blank_pages: Vec<String>,
}

impl VisualSummary {
    fn record_page(&mut self, compared: &ComparedPage<'_>) {
        // Language is measured by the capture, even when the original has no screenshots
        // at these widths. Every studied route must still satisfy the requested language.
        let content = super::website_language::content_check(compared.page, compared.website_language, compared.original_capture, compared.built_capture);
        self.claims.extend(content.claim);
        self.unknowns.extend(content.unknown);
        let mut text = content.note.map(|n| format!("; {n}")).unwrap_or_default();
        if compared.per_width.is_empty() {
            self.notes.push(format!("{}: couldn't be compared{text}", compared.name));
            return;
        }
        let score = compared.per_width.iter().map(|(_, p)| p.score).sum::<f64>() / compared.per_width.len() as f64;
        self.scores.push(score);
        self.likeness.push(PageLikeness { name: compared.name.to_string(), dir: compared.dir.to_string(), similarity: score });
        if let Some(claim) = blank_page_claim(compared.page, compared.per_width) {
            if !claim.passed {
                self.blank_pages.push(format!("{}: {}", compared.page, claim.detail));
            }
            self.claims.push(claim);
        }
        let widths = compared
            .per_width
            .iter()
            .map(|(w, p)| {
                let blank = if p.blank { "; the page is blank" } else { "" };
                format!(
                    "{w} px: {:.0}% alike (layout {:.0}%, detail {:.0}%; page height {} vs {} px{blank})",
                    p.score, p.layout, p.detail, p.before_height, p.after_height
                )
            })
            .collect::<Vec<_>>()
            .join("; ");
        // The page's words, parts and measured design too: a build can look alike and still
        // miss words, or get the padding, colours and fonts wrong at some width.
        text.push_str(&match (compared.original_capture, compared.built_capture) {
            (Some(o), Some(b)) => {
                self.claims.extend(page_claims(compared.page, o, b));
                [structure_likeness(o, b).map(|s| s.note())]
                    .into_iter()
                    .flatten()
                    .chain(design_notes(o, b))
                    .chain(health_notes_with_language(o, b, !super::website_language::translation_requested(compared.website_language, Some(o))))
                    .map(|n| format!("; {n}"))
                    .collect::<String>()
            }
            _ => String::new(),
        });
        self.notes.push(if !compared.multi_page { format!("{widths}{text}") } else { format!("{}: {score:.0}% ({widths}{text})", compared.name) });
    }

    fn finish(mut self, id: &str, round: u32, artifacts: Vec<PathBuf>) -> CheckResult {
        if self.scores.is_empty() {
            let note = if self.notes.is_empty() {
                "The build couldn't be compared with the original.".to_string()
            } else {
                format!("The build couldn't be compared with the original. {}", self.notes.join(" | "))
            };
            return CheckResult { unknowns: self.unknowns, claims: self.claims, ..CheckResult::new(id, round, false, note) };
        }
        let failed: Vec<String> = self.claims.iter().filter(|c| !c.passed).map(|c| format!("{} ({})", c.title, c.detail)).collect();
        if !failed.is_empty() {
            self.notes.push(format!("{} of {} claims don't hold yet: {}", failed.len(), self.claims.len(), failed.join("; ")));
        }
        if !self.unknowns.is_empty() {
            self.notes.push(format!("not compared, so this can't pass yet: {}", self.unknowns.join(", ")));
        }
        if !self.blank_pages.is_empty() {
            self.notes.insert(0, format!("{}.", self.blank_pages.join("; ")));
        }
        let passed = self.blank_pages.is_empty();
        let avg = self.scores.iter().sum::<f64>() / self.scores.len() as f64;
        // A blank page fails with its own reason instead of scoring as a likeness.
        let similarity = passed.then_some(avg);
        // One page needs no list; with several, each one's likeness is kept for the project page.
        let pages = if passed && self.likeness.len() > 1 { self.likeness } else { Vec::new() };
        CheckResult {
            similarity,
            artifacts,
            pages,
            unknowns: self.unknowns,
            claims: self.claims,
            ..CheckResult::new(id, round, passed, self.notes.join(" | "))
        }
    }
}

/// Serve the built site on loopback, capture it like the original, and compare screenshots at
/// each width. The likeness is the mean of layout (tile colours) and detail (SSIM of brightness).
/// A page whose build has next to no foreground content against a non-blank original fails the
/// check with a blank-page claim and reason, whatever the score says. The note adds the text, the
/// page structure and the opened menus and pop-ups; they guide the builder but don't change the
/// score.
pub struct WebVisualCheck;

/// What the check says when there is no site to look at: the places `site_dir` accepts, in the
/// place the app really is ("app/" or "the project folder", #494).
/// When `app/` holds no files at all, the note says so first: the builder may claim it built the
/// site while nothing was written (#736), and a site can't be found in a folder with no project.
fn missing_site_note(place: &str, empty: bool) -> String {
    let start = if empty { format!("{place} has no files yet, so the builder hasn't written the project. ") } else { String::new() };
    format!(
        "{start}No built site found in {place} yet. Expected an index.html in its dist/, build/ or out/ folder, or an index.html straight in {place} when there is no package.json."
    )
}

impl Check for WebVisualCheck {
    fn id(&self) -> &'static str {
        CheckResult::WEB_VISUAL
    }

    fn run(&self, cx: &mut CheckCx) -> Result<CheckResult, ToolError> {
        self.run_with_capture(cx, |cx, url, built, widths| {
            cx.call("web_site_open", json!({"url": url, "settle_ms": 1200, "signed_in": false}))?;
            cx.call("web_site_capture", json!({"output_directory": built.display().to_string(), "include_html": false, "widths": widths}))?;
            Ok(())
        })
    }
}

impl WebVisualCheck {
    fn run_with_capture(
        &self,
        cx: &mut CheckCx,
        mut capture: impl FnMut(&CheckCx, &str, &Path, &[u32]) -> Result<(), ToolError>,
    ) -> Result<CheckResult, ToolError> {
        let (ws, round) = (cx.ws, cx.round);
        let recorded_routes = routes(ws)?;
        let recorded_states = state_inventories(ws)?;
        let settings = cx.build_settings();
        let widths = settings.widths();
        let Some(site) = site_dir(&ws.app_dir()) else {
            return Ok(CheckResult::new(self.id(), round, false, missing_site_note(ws.app_place(), app_is_empty(ws))));
        };
        let base = cx.serve_preview(&site)?;
        let out = ws.checks_dir().join(format!("round-{round}"));
        if out.exists() {
            let _ = std::fs::remove_dir_all(&out);
        }
        std::fs::create_dir_all(ws.checks_dir()).map_err(|e| ToolError::io(ws.checks_dir().display(), e))?;
        // The start page, then every other page studied: the same path on the build.
        let mut pages = vec![("start page".to_string(), String::new(), base.clone())];
        for r in recorded_routes {
            let url = format!("{}{}", base.trim_end_matches('/'), r.path);
            pages.push((r.path.clone(), format!("routes/{}", r.slug), url));
        }
        let mut summary = VisualSummary::default();
        let mut artifacts = Vec::new();
        for (name, dir, url) in &pages {
            let (original, built) = if dir.is_empty() { (ws.capture_dir(), out.clone()) } else { (ws.capture_dir().join(dir), out.join(dir)) };
            // web_site_capture creates the page's own folder (it must not exist yet) inside one
            // that does.
            if let Some(parent) = built.parent() {
                std::fs::create_dir_all(parent).map_err(|e| ToolError::io(parent.display(), e))?;
            }
            capture(cx, url, &built, &widths)?;
            // The floor judges the build alone, so it holds even where the original can't be compared.
            let page = if dir.is_empty() { "The start page".to_string() } else { name.clone() };
            let built_capture = read_json(&built.join("capture.json"));
            summary.claims.extend(built_capture.as_ref().and_then(|b| super::a11y_floor::floor_claim(&page, b, &settings)));
            let mut per_width = Vec::new();
            for &w in &widths {
                let (a, b) = (original.join(format!("screenshot-{w}.png")), built.join(format!("screenshot-{w}.png")));
                match picture_likeness(cx, &a, &b)? {
                    Some(p) => {
                        per_width.push((w, p));
                        artifacts.extend(b.strip_prefix(&ws.root).ok().map(Path::to_path_buf));
                    }
                    // A width the original was never pictured at is outside what was studied;
                    // one it was, that the build's picture can't be compared with, is unknown.
                    None if a.is_file() => summary.unknowns.push(format!("{name} at {w} px couldn't be compared")),
                    None => {}
                }
            }
            let original_capture = read_json(&original.join("capture.json"));
            summary.record_page(&ComparedPage {
                name,
                dir,
                page: &page,
                multi_page: pages.len() > 1,
                per_width: &per_width,
                original_capture: original_capture.as_ref(),
                built_capture: built_capture.as_ref(),
                website_language: ws.manifest.website_language.as_ref(),
            });
        }
        if summary.scores.is_empty() {
            return Ok(summary.finish(self.id(), round, artifacts));
        }
        for (dir, original) in recorded_states {
            summary.notes.extend(states_note(cx, &base, &out, &dir, &original, &mut summary.unknowns, &mut summary.claims)?);
        }
        Ok(summary.finish(self.id(), round, artifacts))
    }
}

#[cfg(test)]
mod inventory_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_routes_language_is_checked_without_reference_screenshots() {
        use craft_anything_engine::tools::web_common::{Image, encode_png};
        use craft_anything_engine::workspace::WebsiteLanguage;
        let d = tempfile::tempdir().unwrap();
        let mut ws = Workspace::create(d.path(), "Site", "Rebuild this website in French", TargetRef::None).unwrap();
        ws.set_person(|m| m.website_language = Some(WebsiteLanguage::Requested { tag: "fr".into() })).unwrap();
        std::fs::create_dir_all(ws.app_dir()).unwrap();
        std::fs::write(ws.app_dir().join("index.html"), "<html lang='fr'></html>").unwrap();
        std::fs::create_dir_all(ws.capture_dir().join("routes/about")).unwrap();
        std::fs::write(ws.capture_dir().join(ROUTES_FILE), r#"[{"path":"/about","slug":"about","url":"https://example.test/about"}]"#).unwrap();
        for dir in [ws.capture_dir(), ws.capture_dir().join("routes/about")] {
            std::fs::write(dir.join("capture.json"), r#"{"a11y":{"lang":"en"}}"#).unwrap();
        }
        let png = encode_png(&Image { width: 64, height: 36, rgba: vec![255; 64 * 36 * 4] }).unwrap();
        let worker = crate::rebuild::tests::check_worker(&ws, false);
        worker.engine.session().settings.build.a11y_floor = true;
        worker.attach(&ws).unwrap();
        let mut cx = CheckCx { worker: &worker, ws: &ws, round: 1, until: None };
        for pictured in [true, false] {
            for width in worker.engine.session().settings.build.widths() {
                let screenshot = ws.capture_dir().join(format!("screenshot-{width}.png"));
                if pictured {
                    std::fs::write(screenshot, &png).unwrap();
                } else {
                    std::fs::remove_file(screenshot).unwrap();
                }
            }
            for lang in [Some("en"), None] {
                let check = WebVisualCheck
                    .run_with_capture(&mut cx, |_, url, built, widths| {
                        std::fs::create_dir_all(built).unwrap();
                        let measured = if url.ends_with("/about") { lang } else { Some("fr") };
                        let unnamed = u32::from(url.ends_with("/about"));
                        std::fs::write(
                            built.join("capture.json"),
                            serde_json::to_vec(&json!({"a11y": {"lang": measured, "unnamed_controls": unnamed}})).unwrap(),
                        )
                        .unwrap();
                        for width in widths {
                            std::fs::write(built.join(format!("screenshot-{width}.png")), &png).unwrap();
                        }
                        Ok(())
                    })
                    .unwrap();
                assert_eq!(check.similarity.is_some(), pictured);
                assert!(
                    check.claims.iter().any(|claim| claim.title.contains("/about") && claim.title.contains("accessibility floor") && !claim.passed),
                    "the accessibility floor still judges a route without reference screenshots: {check:?}"
                );
                if lang.is_some() {
                    assert!(
                        check.claims.iter().any(|claim| claim.title.contains("/about") && claim.title.contains("requested language") && !claim.passed),
                        "{check:?}"
                    );
                } else {
                    assert!(check.unknowns.iter().any(|unknown| unknown.contains("/about") && unknown.contains("language")), "{check:?}");
                }
            }
        }
    }

    #[test]
    fn a_requested_language_does_not_restore_the_original_language_hint() {
        let original = json!({"a11y": {"lang": "en", "unnamed_controls": 0}});
        let built = json!({"a11y": {"lang": "", "unnamed_controls": 2}});
        let notes = health_notes_with_language(&original, &built, false);
        assert_eq!(notes, ["2 controls without a name (the original has 0)"]);
        assert!(health_notes(&original, &built).iter().any(|note| note.contains("the original's is en")));
    }

    #[test]
    fn rgba_rejects_non_hex_digits() {
        for bad in ["#+1+2+3", "#-1-2-3", "#+1+2+3ff", "#12345g"] {
            assert_eq!(rgba(bad), None, "{bad}");
        }
        assert_eq!(rgba("#0a0B0c"), Some([10, 11, 12, 255]));
    }

    /// #736: an empty app/ is said to be empty, so a builder that claims a build can't hide it; a
    /// folder with files, or a project folder (which always holds the workspace's own), isn't.
    #[test]
    fn an_empty_app_folder_is_named_as_empty() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "Site", "Clone it", TargetRef::None).unwrap();
        std::fs::create_dir_all(ws.app_dir()).unwrap();
        assert!(folder_is_empty(&ws.app_dir()), "a new app/ has nothing in it");
        assert!(missing_site_note("app/", true).starts_with("app/ has no files yet"));
        std::fs::write(ws.app_dir().join("package.json"), "{}").unwrap();
        assert!(!folder_is_empty(&ws.app_dir()));
        assert!(!missing_site_note("app/", false).contains("has no files"));
        assert!(folder_is_empty(&d.path().join("never-made")), "a missing folder is empty");
    }

    /// #494: the note names every place `site_dir` accepts, and the place the app really is.
    #[test]
    fn the_missing_site_note_names_what_site_dir_accepts() {
        let note = missing_site_note("app/", false);
        for named in ["dist/", "build/", "out/", "index.html straight in app/", "no package.json"] {
            assert!(note.contains(named), "{named} in {note}");
        }
        assert!(missing_site_note("the project folder", false).contains("index.html straight in the project folder"));
        // What it names is what is accepted, and a manifest turns the plain page down.
        for folder in ["dist", "build", "out"] {
            let d = tempfile::tempdir().unwrap();
            std::fs::create_dir_all(d.path().join(folder)).unwrap();
            std::fs::write(d.path().join(folder).join("index.html"), "<html></html>").unwrap();
            assert_eq!(site_dir(d.path()), Some(d.path().join(folder)), "{folder}");
        }
        let d = tempfile::tempdir().unwrap();
        assert_eq!(site_dir(d.path()), None, "nothing built");
        std::fs::write(d.path().join("index.html"), "<html></html>").unwrap();
        assert_eq!(site_dir(d.path()), Some(d.path().to_path_buf()), "a plain page");
        std::fs::write(d.path().join("package.json"), "{}").unwrap();
        assert_eq!(site_dir(d.path()), None, "a page beside a manifest is not a built site");
    }

    /// #2422: likeness scores keep their meaning across height differences, taller headers and
    /// missing sections, while a blank build fails the website check with a typed claim and reason
    /// whatever its raw likeness score says.
    #[test]
    fn blank_pages_fail_with_typed_claim_while_real_rebuilds_keep_their_likeness_score() {
        use craft_anything_engine::tools::web_common::{Image, encode_png};

        let solid = |w: u32, h: u32, rgb: [u8; 3]| Image {
            width: w,
            height: h,
            rgba: (0..(w as usize * h as usize)).flat_map(|_| [rgb[0], rgb[1], rgb[2], 255]).collect(),
        };
        let fill = |img: &mut Image, x0: u32, y0: u32, rw: u32, rh: u32, rgb: [u8; 3]| {
            for y in y0..(y0 + rh).min(img.height) {
                for x in x0..(x0 + rw).min(img.width) {
                    let o = ((y as usize) * (img.width as usize) + x as usize) * 4;
                    img.rgba[o..o + 4].copy_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
                }
            }
        };

        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "Site", "Clone it", TargetRef::Website { url: "https://example.com".into() }).unwrap();
        let worker = crate::rebuild::tests::check_worker(&ws, false);
        let cx = CheckCx { worker: &worker, ws: &ws, round: 1, until: None };

        let write_png = |name: &str, img: &Image| {
            let p = d.path().join(name);
            std::fs::write(&p, encode_png(img).unwrap()).unwrap();
            p
        };
        let check_one = |per_width: &[(u32, PictureLikeness)]| {
            let mut s = VisualSummary::default();
            s.record_page(&ComparedPage {
                name: "start page",
                dir: "",
                page: "The start page",
                multi_page: false,
                per_width,
                original_capture: None,
                built_capture: None,
                website_language: None,
            });
            s.finish(CheckResult::WEB_VISUAL, 1, vec![PathBuf::from("checks/round-1/screenshot-1440.png")])
        };

        // 1. Sparse light sign-in page (mostly white) vs blank white build: raw likeness is near
        // 90%+, yet the check fails with a typed blank-page claim and does not score as a likeness.
        let mut login = solid(1440, 900, [255, 255, 255]);
        fill(&mut login, 696, 40, 48, 48, [31, 35, 40]);
        fill(&mut login, 566, 140, 308, 240, [246, 248, 250]);
        fill(&mut login, 582, 310, 276, 32, [31, 136, 61]);
        let login_orig = write_png("login-orig.png", &login);
        let blank_white = write_png("blank-white.png", &solid(1440, 900, [255, 255, 255]));
        let blank_cmp = picture_likeness(&cx, &login_orig, &blank_white).unwrap().unwrap();
        assert!(blank_cmp.score > 80.0, "underlying likeness scale is untouched: {}", blank_cmp.score);
        assert!(blank_cmp.blank, "typed blankness fact catches blank white build");

        let blank_res = check_one(&[(1440, blank_cmp)]);
        assert!(!blank_res.passed && !blank_res.good(90.0) && !blank_res.good(0.0), "{blank_res:?}");
        assert_eq!(blank_res.similarity, None, "blank page must not report a likeness score");
        let blank_claim = blank_res.claims.iter().find(|c| c.title == "The start page isn't blank").expect("blankness claim");
        assert!(!blank_claim.passed && blank_claim.detail.contains("the page is blank"), "{blank_claim:?}");
        assert!(blank_res.note.contains("the page is blank"), "{}", blank_res.note);
        let refine_msg = WebsiteKind.refine(&blank_res, true);
        assert!(refine_msg.contains("the page is blank") && !refine_msg.contains("looks") && refine_msg.contains("checks/round-1/"), "{refine_msg}");

        // 2. Tall multi-section page (5800 px) vs real rebuilds:
        //    - faithful shorter build (5000 px): likeness stays near 100%, never capped near 86%.
        //    - taller header (+80 px pushing sections down): not flagged as blank, passes check.
        //    - missing section (4 of 5 sections): not flagged as blank, passes check.
        let make_site = |height: u32, header_h: u32, sections: u32| {
            let mut img = solid(720, height, [255, 255, 255]);
            fill(&mut img, 0, 0, 720, header_h, [20, 26, 38]);
            for i in 0..sections {
                let y = header_h + 60 + i * 520;
                fill(&mut img, 48, y, 624, 340, [238, 242, 248]);
                fill(&mut img, 72, y + 36, 300, 32, [24, 30, 44]);
                fill(&mut img, 72, y + 240, 160, 40, [31, 136, 61]);
            }
            img
        };
        let orig_site = write_png("site-orig.png", &make_site(2900, 64, 5));
        let shorter_site = write_png("site-shorter.png", &make_site(2500, 64, 5));
        let taller_hdr = write_png("site-taller-header.png", &make_site(2980, 144, 5));
        let missing_sec = write_png("site-missing-section.png", &make_site(2380, 64, 4));
        let blank_dark = write_png("site-blank-dark.png", &solid(720, 900, [10, 11, 12]));

        let shorter_cmp = picture_likeness(&cx, &orig_site, &shorter_site).unwrap().unwrap();
        assert!(!shorter_cmp.blank && shorter_cmp.score > 95.0, "shorter faithful build keeps Ready-range likeness: {shorter_cmp:?}");
        let shorter_res = check_one(&[(1440, shorter_cmp)]);
        assert!(shorter_res.passed && shorter_res.good(90.0), "{shorter_res:?}");
        assert!(shorter_res.claims.iter().any(|c| c.title == "The start page isn't blank" && c.passed));

        for (label, path) in [("taller header", &taller_hdr), ("missing section", &missing_sec)] {
            let cmp = picture_likeness(&cx, &orig_site, path).unwrap().unwrap();
            assert!(!cmp.blank, "{label} is a real rebuild, not blank: {cmp:?}");
            let res = check_one(&[(1440, cmp)]);
            assert!(res.passed && res.similarity.is_some(), "{label}: {res:?}");
        }

        // Single-width blank (e.g. broken mobile layout at 390 px while 1440 px renders) fails and names 390 px.
        let ok_desktop = picture_likeness(&cx, &orig_site, &shorter_site).unwrap().unwrap();
        let blank_mobile = picture_likeness(&cx, &orig_site, &blank_dark).unwrap().unwrap();
        let mobile_blank_res = check_one(&[(1440, ok_desktop.clone()), (390, blank_mobile.clone())]);
        assert!(!mobile_blank_res.passed && mobile_blank_res.similarity.is_none());
        let mobile_claim = mobile_blank_res.claims.iter().find(|c| c.title == "The start page isn't blank").unwrap();
        assert!(!mobile_claim.passed && mobile_claim.detail.contains("390 px") && !mobile_claim.detail.contains("1440 px"), "{mobile_claim:?}");

        // Multi-page site where the start page renders fine and /about is blank fails and names /about.
        let mut multi = VisualSummary::default();
        multi.record_page(&ComparedPage {
            name: "start page",
            dir: "",
            page: "The start page",
            multi_page: true,
            per_width: &[(1440, ok_desktop)],
            original_capture: None,
            built_capture: None,
            website_language: None,
        });
        multi.record_page(&ComparedPage {
            name: "/about",
            dir: "routes/about",
            page: "/about",
            multi_page: true,
            per_width: &[(1440, blank_mobile)],
            original_capture: None,
            built_capture: None,
            website_language: None,
        });
        let multi_res = multi.finish(CheckResult::WEB_VISUAL, 1, Vec::new());
        assert!(!multi_res.passed && multi_res.similarity.is_none(), "{multi_res:?}");
        assert!(multi_res.claims.iter().any(|c| c.title == "The start page isn't blank" && c.passed));
        assert!(multi_res.claims.iter().any(|c| c.title == "/about isn't blank" && !c.passed && c.detail.contains("the page is blank")));

        // Dark-themed original (#0a0b0c) vs a blank page of its own dominant colour fails too.
        let mut dark_site = solid(720, 1200, [10, 11, 12]);
        for i in 0..4u32 {
            fill(&mut dark_site, 40, 40 + i * 280, 640, 180, [20, 21, 24]);
            fill(&mut dark_site, 64, 64 + i * 280, 280, 24, [240, 242, 245]);
        }
        let dark_orig = write_png("dark-orig.png", &dark_site);
        let dark_blank_cmp = picture_likeness(&cx, &dark_orig, &blank_dark).unwrap().unwrap();
        assert!(dark_blank_cmp.blank, "dominant dark blank page must be flagged: {dark_blank_cmp:?}");
        let dark_blank_res = check_one(&[(1440, dark_blank_cmp)]);
        assert!(!dark_blank_res.passed && dark_blank_res.similarity.is_none());

        // Blank original never falsely marks a blank build as blank.
        let both_blank = picture_likeness(&cx, &blank_white, &blank_white).unwrap().unwrap();
        assert!(!both_blank.blank);
        let both_blank_res = check_one(&[(1440, both_blank)]);
        assert!(both_blank_res.passed && both_blank_res.claims.is_empty(), "{both_blank_res:?}");

        // Faithful but much taller build: 640x800 original with an 80x80 logo (1.25% foreground)
        // against a 640x5600 build keeping the logo with extra padding below must not fail as
        // blank, while a genuinely blank 640x5600 build still fails with the blank-page claim.
        let mut sparse_logo = solid(640, 800, [255, 255, 255]);
        fill(&mut sparse_logo, 288, 48, 80, 80, [0, 0, 0]);
        let mut tall_padded = solid(640, 5600, [255, 255, 255]);
        fill(&mut tall_padded, 288, 48, 80, 80, [0, 0, 0]);
        let sparse_logo_orig = write_png("sparse-logo-orig.png", &sparse_logo);
        let tall_padded_path = write_png("tall-padded.png", &tall_padded);
        let tall_blank_path = write_png("tall-blank.png", &solid(640, 5600, [255, 255, 255]));

        let tall_padded_cmp = picture_likeness(&cx, &sparse_logo_orig, &tall_padded_path).unwrap().unwrap();
        assert!(!tall_padded_cmp.blank && tall_padded_cmp.score > 99.0, "tall padded faithful build must not be blank: {tall_padded_cmp:?}");
        let tall_padded_res = check_one(&[(1440, tall_padded_cmp)]);
        assert!(tall_padded_res.passed && tall_padded_res.good(90.0) && tall_padded_res.similarity.is_some(), "{tall_padded_res:?}");
        assert!(tall_padded_res.claims.iter().any(|c| c.title == "The start page isn't blank" && c.passed));

        let tall_blank_cmp = picture_likeness(&cx, &sparse_logo_orig, &tall_blank_path).unwrap().unwrap();
        assert!(tall_blank_cmp.blank, "genuinely blank tall build must still fail: {tall_blank_cmp:?}");
        let tall_blank_res = check_one(&[(1440, tall_blank_cmp)]);
        assert!(!tall_blank_res.passed && tall_blank_res.similarity.is_none(), "{tall_blank_res:?}");

        // Legacy compare result without foreground/after_blank still computes (layout + detail) * 50.
        let legacy = json!({"layout_similarity": 0.8, "perceptual_similarity": 0.6, "sizes": {"before": {"height": 1000}, "after": {"height": 1000}}});
        let legacy_cmp = likeness_from_compare(&legacy).unwrap();
        assert!((legacy_cmp.score - 70.0).abs() < 1e-9 && !legacy_cmp.blank, "{legacy_cmp:?}");
    }

    /// Live end-to-end check against real Chromium captures of HTML rebuilds (faithful, taller
    /// header, missing section, and blank page). Needs a Chromium-based browser (`--ignored`).
    #[test]
    #[ignore]
    fn live_web_visual_check_handles_real_rebuilds_and_fails_blank_pages() {
        let html = |header_px: u32, sections: usize| -> String {
            let cards: String = (0..sections)
                .map(|i| {
                    format!(
                        r#"<section style="max-width:960px;margin:32px auto;padding:40px;background:#f3f5f8;border:1px solid #d0d7de;border-radius:8px">
<h2>Section {}</h2><p>Measured product copy and feature explanation for rebuild verification.</p>
<button style="background:#1f883d;color:#fff;border:0;padding:10px 18px;border-radius:6px">Continue</button></section>"#,
                        i + 1
                    )
                })
                .collect();
            format!(
                r#"<!doctype html><html lang="en"><body style="margin:0;background:#fff;color:#1f2328;font-family:sans-serif">
<header style="height:{header_px}px;background:#141a26;color:#fff;display:flex;align-items:center;padding:0 32px"><nav>Home · Pricing · Docs</nav></header>
<main>{cards}</main>
<footer style="padding:32px;background:#141a26;color:#cbd5e1;text-align:center">Footer</footer></body></html>"#
            )
        };

        let capture_site = |dir: &Path, body: &str| {
            let site = dir.join("site");
            std::fs::create_dir_all(&site).unwrap();
            std::fs::write(site.join("index.html"), body).unwrap();
            let server = serve_dir(&site).unwrap();
            let e = Engine::new(craft_anything_engine::testing::live_session());
            let cli = || CallOptions::new(Caller::Cli).with_consent(craft_anything_engine::Consent::Granted);
            e.call("web_site_open", json!({"url": server.url()}), cli()).unwrap();
            let out = dir.join("capture");
            e.call("web_site_capture", json!({"output_directory": out.display().to_string(), "widths": [1440, 390]}), cli()).unwrap();
            let _ = e.call("web_site_close", json!({}), cli());
            out
        };

        let orig_dir = tempfile::tempdir().unwrap();
        let captured = capture_site(orig_dir.path(), &html(64, 5));

        let run_case = |built_html: &str| -> CheckResult {
            let d = tempfile::tempdir().unwrap();
            let ws = Workspace::create(d.path(), "Site", "Clone it", TargetRef::Website { url: "https://example.com".into() }).unwrap();
            std::fs::create_dir_all(ws.capture_dir()).unwrap();
            for entry in std::fs::read_dir(&captured).unwrap().flatten() {
                if entry.file_type().unwrap().is_file() {
                    std::fs::copy(entry.path(), ws.capture_dir().join(entry.file_name())).unwrap();
                }
            }
            std::fs::create_dir_all(ws.app_dir()).unwrap();
            std::fs::write(ws.app_dir().join("index.html"), built_html).unwrap();
            let mut session = craft_anything_engine::testing::live_session();
            session.settings.build.web_widths = vec![1440, 390];
            let engine = Arc::new(Engine::new(session));
            let worker = crate::rebuild::tests::check_worker_with_engine(&ws, engine);
            let mut cx = CheckCx { worker: &worker, ws: &ws, round: 1, until: None };
            WebVisualCheck.run(&mut cx).unwrap()
        };

        let faithful = run_case(&html(64, 5));
        assert!(faithful.passed && faithful.good(90.0), "faithful rebuild reaches Ready: {faithful:?}");

        let taller = run_case(&html(144, 5));
        assert!(taller.passed && taller.similarity.is_some(), "taller header (+80 px) is not blank: {taller:?}");
        assert!(taller.claims.iter().any(|c| c.title == "The start page isn't blank" && c.passed), "{taller:?}");

        let missing = run_case(&html(64, 4));
        assert!(missing.passed && missing.similarity.is_some(), "missing section is not blank: {missing:?}");
        assert!(missing.claims.iter().any(|c| c.title == "The start page isn't blank" && c.passed), "{missing:?}");

        let blank = run_case("<!doctype html><html lang=\"en\"><body style=\"margin:0;background:#fff\"></body></html>");
        assert!(!blank.passed && !blank.good(0.0) && blank.similarity.is_none(), "blank page fails without scoring as likeness: {blank:?}");
        assert!(blank.claims.iter().any(|c| c.title == "The start page isn't blank" && !c.passed && c.detail.contains("the page is blank")), "{blank:?}");

        // Sparse light sign-in page (like github.com/login): a blank white page has high raw
        // likeness, yet fails the website check with the typed blank-page claim.
        let login_html = r#"<!doctype html><html lang="en"><body style="margin:0;background:#fff;font-family:sans-serif;display:flex;flex-direction:column;align-items:center;padding-top:48px">
<div style="width:48px;height:48px;border-radius:24px;background:#1f2328"></div>
<h1 style="font-size:24px;font-weight:400;margin:16px 0">Sign in</h1>
<form style="width:308px;padding:16px;background:#f6f8fa;border:1px solid #d0d7de;border-radius:6px;display:flex;flex-direction:column;gap:12px">
<label>Username<input style="width:100%;height:32px;border:1px solid #d0d7de;border-radius:6px;background:#fff"></label>
<label>Password<input type="password" style="width:100%;height:32px;border:1px solid #d0d7de;border-radius:6px;background:#fff"></label>
<button style="height:34px;background:#1f883d;color:#fff;border:0;border-radius:6px">Sign in</button>
</form></body></html>"#;
        let login_dir = tempfile::tempdir().unwrap();
        let captured_login = capture_site(login_dir.path(), login_html);
        let run_login = |built_html: &str| -> CheckResult {
            let d = tempfile::tempdir().unwrap();
            let ws = Workspace::create(d.path(), "Login", "Clone it", TargetRef::Website { url: "https://example.com/login".into() }).unwrap();
            std::fs::create_dir_all(ws.capture_dir()).unwrap();
            for entry in std::fs::read_dir(&captured_login).unwrap().flatten() {
                if entry.file_type().unwrap().is_file() {
                    std::fs::copy(entry.path(), ws.capture_dir().join(entry.file_name())).unwrap();
                }
            }
            std::fs::create_dir_all(ws.app_dir()).unwrap();
            std::fs::write(ws.app_dir().join("index.html"), built_html).unwrap();
            let mut session = craft_anything_engine::testing::live_session();
            session.settings.build.web_widths = vec![1440, 390];
            let engine = Arc::new(Engine::new(session));
            let worker = crate::rebuild::tests::check_worker_with_engine(&ws, engine);
            let mut cx = CheckCx { worker: &worker, ws: &ws, round: 1, until: None };
            WebVisualCheck.run(&mut cx).unwrap()
        };
        let login_same = run_login(login_html);
        assert!(login_same.passed && login_same.good(90.0), "matching sparse login reaches Ready: {login_same:?}");
        let login_blank = run_login("<!doctype html><html lang=\"en\"><body style=\"margin:0;background:#fff\"></body></html>");
        assert!(!login_blank.passed && login_blank.similarity.is_none(), "blank white against sparse login must fail: {login_blank:?}");
        assert!(
            login_blank.claims.iter().any(|c| c.title == "The start page isn't blank" && !c.passed && c.detail.contains("the page is blank")),
            "{login_blank:?}"
        );
    }
}
