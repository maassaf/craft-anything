//! The Raw tab of the Advanced console (#547): each agent's raw stream (what it was sent, what
//! it sent back, its tool calls and their results) as it happens, one tab per agent. The record
//! is `craft_anything_ai::raw`; this screen only reads it from memory.

use crate::i18n::{tr, trf};
use crate::theme::{self, Tokens};
use crate::{CraftApp, ProjectKey, icons, widgets};
use craft_anything_ai::AgentEvent;
use craft_anything_ai::raw::{RawEntry, RawFilter, RawKind, RawStreams};
use craft_anything_ai::rebuild::{ProjectEvent, RunEvent};
use egui::{RichText, Ui};
use std::collections::HashMap;
use std::path::Path;

/// Newest entries drawn at once; older ones stay in the record (the CLI prints them all).
pub const SHOWN_ENTRIES: usize = 300;
/// Longest text drawn for one entry (bytes); Copy takes the whole entry.
pub const SHOWN_BYTES: usize = 8 * 1024;

/// The filters, in the order they're drawn, with their names.
const FILTERS: [(RawFilter, &str); 3] = [(RawFilter::Messages, "Messages"), (RawFilter::ToolCalls, "Tool calls"), (RawFilter::Results, "Results")];

/// The raw stream's name for the console's AI.
pub fn console_agent(backend: Option<&str>) -> String {
    backend.unwrap_or("AI").to_string()
}

/// The raw stream's name for a project's build.
pub fn build_agent(root: &Path) -> String {
    let name = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| root.display().to_string());
    format!("Build: {name}")
}

/// Keep each captured project's raw history separate, including generations at one path.
/// Names remain readable, with a suffix only when another retained stream has the same name.
pub fn record_runs(raw: &mut RawStreams, projects: &mut HashMap<ProjectKey, String>, events: &[ProjectEvent]) {
    let mut batch = Vec::new();
    let mut batch_name: Option<String> = None;
    let flush = |raw: &mut RawStreams, name: Option<&str>, batch: &mut Vec<AgentEvent>| {
        if let Some(name) = name {
            raw.record(name, batch);
        }
        batch.clear();
    };
    for update in events {
        let Some(project) = &update.project else { continue };
        if !matches!(&update.event, RunEvent::Agent(_) | RunEvent::Note { .. }) {
            continue;
        }
        let key = ProjectKey::from(project);
        let name = if let Some(name) = projects.get(&key) {
            name.clone()
        } else {
            let base = build_agent(project.root());
            let mut name = base.clone();
            let mut suffix = 2;
            while raw.get(&name).is_some() || projects.values().any(|used| used == &name) {
                name = format!("{base} ({suffix})");
                suffix += 1;
            }
            projects.insert(key, name.clone());
            name
        };
        if batch_name.as_ref() != Some(&name) {
            flush(raw, batch_name.as_deref(), &mut batch);
            batch_name = Some(name.clone());
        }
        match &update.event {
            RunEvent::Agent(event) => batch.push(event.clone()),
            RunEvent::Note { shown, .. } => {
                flush(raw, batch_name.as_deref(), &mut batch);
                raw.record_sent(&name, shown);
            }
            _ => {}
        }
    }
    flush(raw, batch_name.as_deref(), &mut batch);
    // RawStreams bounds the retained histories; their identity handles follow that lifetime.
    projects.retain(|_, name| raw.get(name).is_some());
}

fn short(text: &str, max: usize) -> (&str, bool) {
    if text.len() <= max {
        return (text, false);
    }
    let mut end = max;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    (text.get(..end).unwrap_or_default(), true)
}

pub fn show(app: &mut CraftApp, ui: &mut Ui) {
    let t = Tokens::get(ui.ctx());
    if app.raw.is_empty() {
        widgets::empty_state(
            ui,
            "braces",
            "Nothing recorded yet",
            "What an AI is sent and sends back shows here as it happens: messages, tool calls with their JSON, tool results and summaries. Secrets are hidden. It stays on this computer.",
        );
        return;
    }
    let agents: Vec<String> = app.raw.agents().map(str::to_string).collect();
    let current = app.state.raw_agent.clone().filter(|a| agents.contains(a)).or_else(|| agents.last().cloned()).unwrap_or_default();
    ui.horizontal_wrapped(|ui| {
        if agents.len() > 1 {
            let names: Vec<&str> = agents.iter().map(String::as_str).collect();
            let sel = agents.iter().position(|a| *a == current).unwrap_or(0);
            if let Some(i) = widgets::segmented(ui, &names, sel, theme::ControlSize::Small) {
                app.state.raw_agent = agents.get(i).cloned();
            }
            ui.add_space(theme::space::SM);
        }
        for (filter, name) in FILTERS {
            let mut on = !app.state.raw_hidden.contains(&filter);
            if ui.checkbox(&mut on, tr(name)).changed() {
                if on {
                    app.state.raw_hidden.remove(&filter);
                } else {
                    app.state.raw_hidden.insert(filter);
                }
            }
        }
    });
    let Some(log) = app.raw.get(&current) else { return };
    let hidden = &app.state.raw_hidden;
    let shown: Vec<&RawEntry> = log.entries().filter(|e| !hidden.contains(&e.kind.filter())).collect();
    let skip = shown.len().saturating_sub(SHOWN_ENTRIES);
    let mut about = trf("{n} entries, {kb} KB kept", &[("n", &log.entries().len().to_string()), ("kb", &(log.bytes() / 1024).to_string())]);
    if log.dropped() > 0 {
        about.push_str(" · ");
        about.push_str(&trf("{n} older ones let go", &[("n", &log.dropped().to_string())]));
    }
    if skip > 0 {
        about.push_str(" · ");
        about.push_str(&trf("showing the newest {n}", &[("n", &SHOWN_ENTRIES.to_string())]));
    }
    ui.label(RichText::new(about).color(t.text_faint).size(theme::CAPTION));
    ui.add_space(theme::space::XS);
    egui::ScrollArea::vertical().id_salt(("raw", &current)).auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| {
        if shown.is_empty() {
            ui.label(RichText::new(tr("Nothing here with these filters.")).color(t.text_faint));
        }
        for e in shown.iter().skip(skip) {
            entry(ui, &t, e, log.open() == Some(e.seq));
        }
    });
}

fn entry(ui: &mut Ui, t: &Tokens, e: &RawEntry, open: bool) {
    let colour = match e.kind {
        RawKind::Sent => t.accent,
        RawKind::Received => t.success,
        RawKind::ToolCall | RawKind::ToolResult => t.text,
        RawKind::Summary => t.warning,
        RawKind::Note => t.text_dim,
        RawKind::Error => t.danger,
    };
    ui.horizontal(|ui| {
        ui.label(RichText::new(format!("{:>8.2}", e.at_ms as f64 / 1000.0)).font(theme::mono(theme::TINY)).color(t.text_faint));
        ui.label(RichText::new(tr(e.kind.label())).font(theme::medium(theme::CAPTION)).color(colour));
        if let Some(tool) = &e.tool {
            ui.label(RichText::new(tool).font(theme::mono(theme::TINY)).color(t.text_dim));
        }
        match e.ok {
            // In words, not an icon alone, so a screen reader says it too.
            Some(true) => {
                icons::show(ui, "check", theme::icon::SM, t.success);
                ui.label(RichText::new(tr("succeeded")).color(t.success).size(theme::TINY));
            }
            Some(false) => {
                icons::show(ui, "triangle-alert", theme::icon::SM, t.danger);
                ui.label(RichText::new(tr("failed")).color(t.danger).size(theme::TINY));
            }
            None => {}
        }
        if open {
            ui.label(RichText::new(tr("streaming")).color(t.text_faint).size(theme::TINY));
        }
        if e.cut {
            ui.label(RichText::new(tr("cut to fit")).color(t.text_faint).size(theme::TINY));
        }
        if icons::button(ui, "copy", theme::ControlSize::Small, false, "Copy this entry").clicked() {
            ui.ctx().copy_text(e.text.clone());
        }
    });
    let (text, more) = short(&e.text, SHOWN_BYTES);
    if !text.is_empty() {
        ui.add(egui::Label::new(RichText::new(text).font(theme::mono(theme::TINY)).color(t.text_dim)).wrap());
    }
    if more {
        ui.label(RichText::new(tr("Longer than shown here: Copy takes all of it.")).color(t.text_faint).size(theme::TINY));
    }
    ui.add_space(theme::space::XS);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_running_at_once_each_get_their_own_stream() {
        use craft_anything_engine::workspace::{TargetRef, Workspace};
        let directory = tempfile::tempdir().unwrap();
        let a = Workspace::create(directory.path(), "Snake", "Make a game", TargetRef::None).unwrap();
        let b = Workspace::create(directory.path(), "Notes", "Make notes", TargetRef::None).unwrap();
        let mut raw = RawStreams::default();
        let mut projects = HashMap::new();
        let delta = |t: &str| RunEvent::Agent(AgentEvent::TextDelta { text: t.into() });
        let event = |ws: &Workspace, event| ProjectEvent {
            root: ws.root.clone(),
            project: Some(ws.identity().unwrap().clone()),
            run_started: None,
            from_queue: false,
            event,
        };
        record_runs(
            &mut raw,
            &mut projects,
            &[
                event(&a, RunEvent::Note { shown: "make it faster".into(), pictures: Vec::new() }),
                event(&a, delta("Snake ")),
                event(&b, delta("Notes ")),
                event(&a, delta("game.")),
                event(&b, delta("app.")),
            ],
        );
        let texts = |ws: &Workspace| {
            raw.get(&projects[&ProjectKey::from(ws.identity().unwrap())])
                .map(|l| l.entries().map(|e| (e.kind, e.text.clone())).collect::<Vec<_>>())
                .unwrap_or_default()
        };
        assert_eq!(texts(&a), vec![(RawKind::Sent, "make it faster".into()), (RawKind::Received, "Snake game.".into())]);
        assert_eq!(texts(&b), vec![(RawKind::Received, "Notes app.".into())]);
    }

    #[test]
    fn a_long_entry_is_drawn_short_at_a_character_boundary() {
        let text = "é".repeat(SHOWN_BYTES);
        let (s, more) = short(&text, SHOWN_BYTES);
        assert!(more && s.len() <= SHOWN_BYTES && !s.is_empty());
        assert_eq!(short("abc", 10), ("abc", false));
    }
}
