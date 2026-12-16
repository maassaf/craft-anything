//! What an app explorer has already seen, so it explores each window once and doesn't press a
//! control that froze the program again (#2486).
//!
//! An explorer presses a control, reads the UI tree (`runtime_ui_read`'s `nodes`) and explores
//! whatever opened. Many screens open the same small dialogs (an Export or a Date button on
//! several screens), so the same dialog came up again from every screen that had the button.
//! [`ExploreMemory`] gives each window a stable identity from its structure and controls (role,
//! class, automation identifier, nesting), never from titles, values or positions, so a dialog
//! reached from a second screen is known as the one already explored, and the explorer is told
//! where it was first reached instead of exploring it again.
//!
//! A control that froze, hung or closed the program is remembered too, by its window and its
//! place in that window. It isn't pressed again while the program's build is the same; a new
//! build (or `retry_known`) asks again, once per run, because something changed. Everything kept
//! is plain serde data with a version, so a run can save it as it goes and a later run can load it.
//!
//! Pure data, no I/O: callers read the UI tree and save the memory themselves.

use craft_anything_evidence::{ErrorCode, ToolError, sha256_hex};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// The version [`ExploreMemory`] is written with.
pub const EXPLORE_MEMORY_VERSION: u32 = 1;

/// The most nodes of one UI tree looked at; `runtime_ui_read` returns at most what it was asked
/// for, but the tree may come from anywhere.
pub const MAX_NODES: usize = 50_000;
/// The most windows and hazards one memory keeps, so a saved file stays a bounded size.
pub const MAX_WINDOWS: usize = 10_000;
pub const MAX_HAZARDS: usize = 10_000;
/// The longest field kept from a node; a longer one is cut (identities stay stable for the same tree).
const MAX_FIELD: usize = 256;

/// Roles that hold a window of their own: Windows UI Automation's `Window` and macOS's
/// `AXWindow`, `AXSheet` and `AXDialog`.
const WINDOW_ROLES: &[&str] = &["Window", "AXWindow", "AXSheet", "AXDialog"];

/// Roles of a list's or table's rows: how many there are isn't part of a window's identity.
const ROW_ROLES: &[&str] = &["ListItem", "DataItem", "TreeItem", "AXRow", "AXOutlineRow"];

/// Roles an explorer presses (both hosts' names).
const PRESSABLE_ROLES: &[&str] = &[
    "Button",
    "SplitButton",
    "MenuItem",
    "TabItem",
    "Hyperlink",
    "CheckBox",
    "RadioButton",
    "AXButton",
    "AXMenuItem",
    "AXMenuButton",
    "AXPopUpButton",
    "AXRadioButton",
    "AXCheckBox",
    "AXLink",
    "AXTab",
];

/// One node of a UI tree, the fields identity is built from plus what a walkthrough step needs to
/// name it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UiNode {
    pub depth: u64,
    pub role: String,
    pub class: String,
    pub identifier: String,
    /// The node's title; used only to name it in a walkthrough step, never for identity.
    pub title: String,
    pub enabled: bool,
}

impl UiNode {
    /// Reads one node as `runtime_ui_read` writes it; anything missing or of the wrong type is empty.
    pub fn from_value(v: &Value) -> UiNode {
        let text = |k: &str| v.get(k).and_then(Value::as_str).map(cut).unwrap_or_default();
        UiNode {
            depth: v.get("depth").and_then(Value::as_u64).unwrap_or(0),
            role: text("role"),
            class: text("class"),
            identifier: text("identifier"),
            title: text("title"),
            enabled: v.get("enabled").and_then(Value::as_bool).unwrap_or(true),
        }
    }

    /// The node's part of an identity: no title, value or position.
    fn shape(&self) -> String {
        format!("{}\u{1f}{}\u{1f}{}", self.role, self.class, self.identifier)
    }
}

fn cut(s: &str) -> String {
    s.chars().take(MAX_FIELD).collect()
}

/// Reads a tree's nodes from `runtime_ui_read`'s result (an object with `nodes`) or a bare array.
pub fn nodes_of(tree: &Value) -> Vec<UiNode> {
    let list = tree.get("nodes").unwrap_or(tree);
    list.as_array().map(|a| a.iter().take(MAX_NODES).map(UiNode::from_value).collect()).unwrap_or_default()
}

/// A window's identity: the hash of its structure and controls.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WindowId(pub String);

/// A control's identity: its window and its structural place in it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ControlId {
    pub window: WindowId,
    /// The path of shapes from the window to the control, each with its index among siblings of
    /// the same shape.
    pub path: String,
}

/// A control an explorer could press.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Control {
    pub id: ControlId,
    pub role: String,
    /// What a walkthrough step names it by: its identifier, else its title (may be empty).
    pub element: String,
    pub enabled: bool,
}

/// One window of a tree, with its identity and its pressable controls in tree order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Window {
    pub id: WindowId,
    pub title: String,
    pub controls: Vec<Control>,
}

/// Splits a tree into its windows: each shallowest node with a window role starts one, and its
/// subtree is the window. Nodes outside every window are left out; a tree with no window role at
/// all is taken as one window.
pub fn windows_of(nodes: &[UiNode]) -> Vec<Window> {
    let mut spans: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    while i < nodes.len() {
        let Some(n) = nodes.get(i) else { break };
        if WINDOW_ROLES.contains(&n.role.as_str()) {
            let end = subtree_end(nodes, i);
            spans.push((i, end));
            i = end;
        } else {
            i += 1;
        }
    }
    if spans.is_empty() && !nodes.is_empty() {
        spans.push((0, nodes.len()));
    }
    spans.into_iter().filter_map(|(a, b)| nodes.get(a..b)).map(window).collect()
}

/// The index after the subtree that starts at `start`.
fn subtree_end(nodes: &[UiNode], start: usize) -> usize {
    let depth = nodes.get(start).map_or(0, |n| n.depth);
    nodes.iter().skip(start + 1).position(|n| n.depth <= depth).map_or(nodes.len(), |p| start + 1 + p)
}

fn window(nodes: &[UiNode]) -> Window {
    // Each node's place in the window: the path of (shape, index among same-shaped siblings) from
    // the window down. The identity is the set of those places, with a row's index left out, so a
    // list with more rows is the same window; a row's controls still get their own index in the
    // control's path.
    struct Level {
        depth: u64,
        path: String,
        place: String,
        seen: BTreeMap<String, usize>,
    }
    let mut stack: Vec<Level> = Vec::new();
    let mut identity = std::collections::BTreeSet::new();
    let mut controls = Vec::new();
    let base = nodes.first().map_or(0, |n| n.depth);
    for n in nodes {
        let rel = n.depth.saturating_sub(base);
        while stack.last().is_some_and(|l| l.depth >= rel) {
            stack.pop();
        }
        let shape = n.shape();
        let index = match stack.last_mut() {
            Some(l) => {
                let slot = l.seen.entry(shape.clone()).or_insert(0);
                let i = *slot;
                *slot = slot.saturating_add(1);
                i
            }
            None => 0,
        };
        let (parent_path, parent_place) = stack.last().map_or(("", ""), |l| (l.path.as_str(), l.place.as_str()));
        let path = format!("{parent_path}/{shape}#{index}");
        let place = if ROW_ROLES.contains(&n.role.as_str()) { format!("{parent_place}/{shape}#*") } else { format!("{parent_place}/{shape}#{index}") };
        identity.insert(place.clone());
        if PRESSABLE_ROLES.contains(&n.role.as_str()) {
            let element = if n.identifier.is_empty() { n.title.clone() } else { n.identifier.clone() };
            controls.push((path.clone(), n.role.clone(), element, n.enabled));
        }
        stack.push(Level { depth: rel, path, place, seen: BTreeMap::new() });
    }
    let joined: Vec<&str> = identity.iter().map(String::as_str).collect();
    let id = WindowId(sha256_hex(joined.join("\n").as_bytes()));
    let title = nodes.first().map(|n| n.title.clone()).unwrap_or_default();
    let controls =
        controls.into_iter().map(|(path, role, element, enabled)| Control { id: ControlId { window: id.clone(), path }, role, element, enabled }).collect();
    Window { id, title, controls }
}

/// The build of the program being explored, as the caller tells it (the program's sha256, say).
/// `None` means it isn't known, so nothing can show that it changed.
pub type Build = Option<String>;

/// How a press went wrong.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HazardKind {
    /// The program stopped answering (no new UI tree within the time limit).
    Froze,
    /// The press itself didn't return within its time limit.
    Hung,
    /// The program closed or crashed.
    Closed,
}

/// A control that went wrong when pressed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hazard {
    pub control: ControlId,
    pub kind: HazardKind,
    pub build: Build,
    /// How many times it went wrong on that build.
    pub times: u32,
}

/// How a window was first reached.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reached {
    /// The window's title when first seen, to name it in a report (not part of its identity).
    pub title: String,
    /// The control pressed to reach it, if any (`None` for a window open at the start).
    pub via: Option<ControlId>,
    pub build: Build,
}

/// What the explorer should do with a window it sees.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowVisit {
    /// Not explored on this build: explore it.
    New,
    /// Already explored on this build: say "same window as …" and move on.
    Seen(Reached),
}

/// Whether to press a control.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PressDecision {
    Press,
    /// It went wrong on this build: report it as a known problem, not retried.
    KnownHazard(Hazard),
}

/// What an explorer remembers across presses and runs. Plain serde data with a version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExploreMemory {
    pub version: u32,
    /// The build this run explores.
    #[serde(default)]
    pub build: Build,
    /// Ask everything again: explored windows and known hazards are ignored (both are kept).
    #[serde(default)]
    pub retry_known: bool,
    #[serde(default)]
    pub windows: BTreeMap<WindowId, Reached>,
    #[serde(default)]
    pub hazards: Vec<Hazard>,
    /// Windows or hazards not kept because a limit was reached.
    #[serde(default)]
    pub dropped: u64,
    /// What this run has asked again under `retry_known`. Run-local: never saved, and cleared by
    /// [`ExploreMemory::begin_run`], so each retry run asks every window and hazard once.
    #[serde(skip)]
    pub rechecked: Rechecked,
}

/// What a `retry_known` run has already asked again, so it asks each window and hazard once and
/// then uses the answer it got for the rest of the run, as a run on a new build does.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rechecked {
    /// Windows explored again in this run, with how this run first reached each.
    pub windows: BTreeMap<WindowId, Reached>,
    /// Controls that went wrong again in this run.
    pub hazards: BTreeSet<ControlId>,
}

impl Default for ExploreMemory {
    fn default() -> Self {
        ExploreMemory {
            version: EXPLORE_MEMORY_VERSION,
            build: None,
            retry_known: false,
            windows: BTreeMap::new(),
            hazards: Vec::new(),
            dropped: 0,
            rechecked: Rechecked::default(),
        }
    }
}

impl ExploreMemory {
    /// Starts a run on `build`. What earlier builds found is kept, but only this build's answers
    /// are trusted. With `retry_known`, each window and hazard is asked again once in this run.
    pub fn begin_run(&mut self, build: Build, retry_known: bool) {
        self.build = build;
        self.retry_known = retry_known;
        self.rechecked = Rechecked::default();
    }

    /// Records the windows of a tree read after pressing `via` (or at the start), and says for
    /// each whether it's new on this build.
    pub fn visit(&mut self, tree: &[UiNode], via: Option<&ControlId>) -> Vec<(Window, WindowVisit)> {
        windows_of(tree)
            .into_iter()
            .map(|w| {
                let visit = if self.retry_known {
                    match self.rechecked.windows.get(&w.id) {
                        Some(r) => WindowVisit::Seen(r.clone()),
                        None => WindowVisit::New,
                    }
                } else {
                    match self.windows.get(&w.id) {
                        Some(r) if r.build == self.build => WindowVisit::Seen(r.clone()),
                        _ => WindowVisit::New,
                    }
                };
                if visit == WindowVisit::New {
                    let fresh = Reached { title: w.title.clone(), via: via.cloned(), build: self.build.clone() };
                    if self.retry_known {
                        if self.rechecked.windows.len() < MAX_WINDOWS {
                            self.rechecked.windows.insert(w.id.clone(), fresh.clone());
                        } else {
                            self.dropped = self.dropped.saturating_add(1);
                        }
                    }
                    // A window re-explored on a retry keeps how it was first reached on this build.
                    let keep = self.windows.get(&w.id).is_some_and(|r| r.build == self.build);
                    if !keep {
                        if self.windows.contains_key(&w.id) || self.windows.len() < MAX_WINDOWS {
                            self.windows.insert(w.id.clone(), fresh);
                        } else {
                            self.dropped = self.dropped.saturating_add(1);
                        }
                    }
                }
                (w, visit)
            })
            .collect()
    }

    /// Whether to press `control` on this build.
    pub fn decide(&self, control: &ControlId) -> PressDecision {
        // A retry run trusts only what went wrong again in this run.
        if self.retry_known && !self.rechecked.hazards.contains(control) {
            return PressDecision::Press;
        }
        match self.hazards.iter().find(|h| &h.control == control && h.build == self.build) {
            Some(h) => PressDecision::KnownHazard(h.clone()),
            None => PressDecision::Press,
        }
    }

    /// Records that pressing `control` went wrong on this build.
    pub fn record_hazard(&mut self, control: &ControlId, kind: HazardKind) {
        let build = self.build.clone();
        let kept = if let Some(h) = self.hazards.iter_mut().find(|h| &h.control == control && h.build == build && h.kind == kind) {
            h.times = h.times.saturating_add(1);
            true
        } else if self.hazards.len() < MAX_HAZARDS {
            self.hazards.push(Hazard { control: control.clone(), kind, build, times: 1 });
            true
        } else {
            self.dropped = self.dropped.saturating_add(1);
            false
        };
        // At most one entry per kept hazard, so this stays within MAX_HAZARDS.
        if kept && self.retry_known {
            self.rechecked.hazards.insert(control.clone());
        }
    }

    /// The memory as JSON to save.
    pub fn to_json(&self) -> Result<String, ToolError> {
        serde_json::to_string_pretty(self).map_err(|e| ToolError::new(ErrorCode::Internal, format!("Couldn't write the explore memory: {e}")))
    }

    /// Reads saved memory, moving an older version forward. A newer version than this program
    /// knows is refused rather than read as something it isn't.
    pub fn from_json(text: &str) -> Result<ExploreMemory, ToolError> {
        let value: Value = serde_json::from_str(text).map_err(|e| ToolError::invalid(format!("The explore memory isn't valid JSON: {e}")))?;
        let version = value.get("version").and_then(Value::as_u64).ok_or_else(|| ToolError::invalid("The explore memory has no version."))?;
        match version {
            1 => serde_json::from_value(value).map_err(|e| ToolError::invalid(format!("The explore memory couldn't be read: {e}"))),
            v => {
                Err(ToolError::unsupported(format!("The explore memory is version {v}; this version of Craft Anything reads up to {EXPLORE_MEMORY_VERSION}."))
                    .with_remediation("Update Craft Anything, or start the exploration again with a new memory."))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A stand-in tree as `runtime_ui_read` on Windows writes it: the main window and, when given,
    /// a dialog. `screen` and `title` only change titles and the main window's own controls.
    fn tree(screen: &str, extra_button: bool, dialog: Option<&str>) -> Vec<UiNode> {
        let mut nodes = vec![
            json!({"depth": 0, "role": "Window", "class": "WindowsForms10.Window", "identifier": "MainForm", "title": screen}),
            json!({"depth": 1, "role": "Pane", "class": "WindowsForms10.Window", "identifier": "toolbar"}),
            json!({"depth": 2, "role": "Button", "identifier": "btnExport", "title": "Export"}),
            json!({"depth": 2, "role": "Button", "identifier": "btnDate", "title": "Date"}),
        ];
        if extra_button {
            nodes.push(json!({"depth": 2, "role": "Button", "identifier": "btnLoyalty", "title": "Loyalty Cards"}));
        }
        if let Some(title) = dialog {
            nodes.extend([
                json!({"depth": 0, "role": "Window", "class": "#32770", "title": title}),
                json!({"depth": 1, "role": "Edit", "class": "Edit", "identifier": "1148", "value": "report.csv"}),
                json!({"depth": 1, "role": "Button", "class": "Button", "identifier": "1", "title": "Save"}),
                json!({"depth": 1, "role": "Button", "class": "Button", "identifier": "2", "title": "Cancel"}),
            ]);
        }
        nodes.iter().map(UiNode::from_value).collect()
    }

    fn export(nodes: &[UiNode]) -> ControlId {
        windows_of(nodes)[0].controls.iter().find(|c| c.element == "btnExport").unwrap().id.clone()
    }

    #[test]
    fn a_dialog_reached_from_a_second_screen_is_known_as_the_one_already_explored() {
        let mut memory = ExploreMemory::default();
        memory.begin_run(Some("build-a".into()), false);
        let sales = tree("Sales", false, None);
        memory.visit(&sales, None);
        let via_sales = export(&sales);
        let first = memory.visit(&tree("Sales", false, Some("Save as CSV file")), Some(&via_sales));
        assert_eq!(first[1].1, WindowVisit::New, "the dialog is new the first time");

        let reports = tree("Reports", true, None);
        assert_eq!(memory.visit(&reports, None)[0].1, WindowVisit::New, "a screen with other controls is another window");
        // The same dialog, with another title and file name, opened from the other screen.
        let again = memory.visit(&tree("Reports", true, Some("Save report as")), Some(&export(&reports)));
        match &again[1].1 {
            WindowVisit::Seen(r) => assert_eq!(r.via.as_ref(), Some(&via_sales), "it says where the dialog was first reached"),
            other => panic!("the same dialog was explored again: {other:?}"),
        }
    }

    #[test]
    fn a_window_is_identified_by_its_controls_not_its_text() {
        let a = windows_of(&tree("Sales", false, None));
        let b = windows_of(&tree("Ventas", false, None));
        let c = windows_of(&tree("Sales", true, None));
        assert_eq!(a[0].id, b[0].id, "titles don't change the identity");
        assert_ne!(a[0].id, c[0].id, "another control does");
    }

    #[test]
    fn a_list_with_more_rows_is_the_same_window() {
        let rows = |n: usize| {
            let mut v = vec![json!({"depth": 0, "role": "Window", "identifier": "Orders"}), json!({"depth": 1, "role": "List", "identifier": "orders"})];
            for i in 0..n {
                v.push(json!({"depth": 2, "role": "ListItem", "title": format!("Order {i}")}));
                v.push(json!({"depth": 3, "role": "Button", "identifier": "open", "title": "Open"}));
            }
            v.iter().map(UiNode::from_value).collect::<Vec<_>>()
        };
        let two = windows_of(&rows(2));
        let five = windows_of(&rows(5));
        assert_eq!(two[0].id, five[0].id);
        assert_eq!(five[0].controls.len(), 5, "each row's button is still its own control");
        assert_ne!(five[0].controls[0].id, five[0].controls[1].id);
    }

    #[test]
    fn a_control_that_froze_the_program_is_not_pressed_again_until_the_build_changes() {
        let mut memory = ExploreMemory::default();
        memory.begin_run(Some("build-a".into()), false);
        let control = export(&tree("Sales", false, None));
        assert_eq!(memory.decide(&control), PressDecision::Press);
        memory.record_hazard(&control, HazardKind::Froze);

        // A later run on the same build, loaded from what the first saved.
        let mut later = ExploreMemory::from_json(&memory.to_json().unwrap()).unwrap();
        later.begin_run(Some("build-a".into()), false);
        let same = export(&tree("Sales (2)", false, None));
        assert!(matches!(later.decide(&same), PressDecision::KnownHazard(Hazard { kind: HazardKind::Froze, .. })));

        later.begin_run(Some("build-b".into()), false);
        assert_eq!(later.decide(&same), PressDecision::Press, "a new build is pressed again");
        later.begin_run(Some("build-a".into()), true);
        assert_eq!(later.decide(&same), PressDecision::Press, "retry_known presses it again");
        assert_eq!(later.hazards.len(), 1, "the old answer is kept for comparison");
    }

    #[test]
    fn retry_known_explores_a_shared_dialog_once_per_run() {
        let mut memory = ExploreMemory::default();
        memory.begin_run(Some("build-a".into()), false);
        let sales = tree("Sales", false, None);
        memory.visit(&sales, None);
        memory.visit(&tree("Sales", false, Some("Save as CSV file")), Some(&export(&sales)));

        // A later run on the same build that asks everything again.
        let mut retry = ExploreMemory::from_json(&memory.to_json().unwrap()).unwrap();
        retry.begin_run(Some("build-a".into()), true);
        assert_eq!(retry.visit(&sales, None)[0].1, WindowVisit::New, "retry_known asks the screen again");
        let via_sales = export(&sales);
        let first = retry.visit(&tree("Sales", false, Some("Save as CSV file")), Some(&via_sales));
        assert_eq!(first[1].1, WindowVisit::New, "retry_known asks the dialog again");
        assert!(matches!(retry.visit(&sales, None)[0].1, WindowVisit::Seen(_)), "the screen isn't asked twice in one run");

        let reports = tree("Reports", true, None);
        retry.visit(&reports, None);
        let again = retry.visit(&tree("Reports", true, Some("Save report as")), Some(&export(&reports)));
        match &again[1].1 {
            WindowVisit::Seen(r) => assert_eq!(r.via.as_ref(), Some(&via_sales), "it says where this run reached the dialog"),
            other => panic!("the shared dialog was explored again in the same retry run: {other:?}"),
        }

        // The next retry run asks again.
        retry.begin_run(Some("build-a".into()), true);
        assert_eq!(retry.visit(&sales, None)[0].1, WindowVisit::New);
    }

    #[test]
    fn retry_known_presses_a_control_that_froze_again_only_once_per_run() {
        let mut memory = ExploreMemory::default();
        memory.begin_run(Some("build-a".into()), false);
        let control = export(&tree("Sales", false, None));
        memory.record_hazard(&control, HazardKind::Froze);

        let mut retry = ExploreMemory::from_json(&memory.to_json().unwrap()).unwrap();
        retry.begin_run(Some("build-a".into()), true);
        let date = windows_of(&tree("Sales", false, None))[0].controls.iter().find(|c| c.element == "btnDate").unwrap().id.clone();
        assert_eq!(retry.decide(&control), PressDecision::Press, "retry_known asks the hazard again");
        retry.record_hazard(&control, HazardKind::Froze);
        match retry.decide(&control) {
            PressDecision::KnownHazard(h) => assert_eq!((h.kind, h.times), (HazardKind::Froze, 2)),
            other => panic!("a control that froze again was pressed a second time in the same run: {other:?}"),
        }
        assert_eq!(retry.decide(&date), PressDecision::Press, "other controls are still pressed");

        // A control that didn't go wrong on the retry stays pressable, and the next retry asks again.
        retry.begin_run(Some("build-a".into()), true);
        assert_eq!(retry.decide(&control), PressDecision::Press);
        assert_eq!(retry.hazards.len(), 1);
    }

    #[test]
    fn a_new_build_explores_windows_again() {
        let mut memory = ExploreMemory::default();
        memory.begin_run(Some("build-a".into()), false);
        let sales = tree("Sales", false, None);
        memory.visit(&sales, None);
        assert!(matches!(memory.visit(&sales, None)[0].1, WindowVisit::Seen(_)));
        memory.begin_run(Some("build-b".into()), false);
        assert_eq!(memory.visit(&sales, None)[0].1, WindowVisit::New);
        assert!(matches!(memory.visit(&sales, None)[0].1, WindowVisit::Seen(_)));
    }

    #[test]
    fn a_newer_memory_version_is_refused_and_a_missing_one_too() {
        let mut v = serde_json::to_value(ExploreMemory::default()).unwrap();
        v["version"] = json!(EXPLORE_MEMORY_VERSION + 1);
        assert_eq!(ExploreMemory::from_json(&v.to_string()).unwrap_err().code, ErrorCode::NotSupported);
        assert_eq!(ExploreMemory::from_json("{}").unwrap_err().code, ErrorCode::BadInput);
    }

    #[test]
    fn hostile_trees_never_panic() {
        for t in [
            json!(null),
            json!({"nodes": 5}),
            json!([1, "x", null, {"depth": -1}, {"depth": u64::MAX, "role": "Window"}, {"depth": 0, "role": "Button"}]),
            json!([{"depth": 3, "role": "Button"}, {"depth": 0, "role": "Button"}, {"depth": 9, "role": "Window"}]),
            json!([{"role": "x".repeat(100_000)}]),
        ] {
            let nodes = nodes_of(&t);
            let mut memory = ExploreMemory::default();
            for (w, _) in memory.visit(&nodes, None) {
                for c in &w.controls {
                    memory.record_hazard(&c.id, HazardKind::Hung);
                }
            }
        }
    }
}
