//! Rename, duplicate and delete a project, from its row in the sidebar (right-click) or its page.
//! Each goes through its tool (project_rename, project_duplicate, project_delete), as the CLI and
//! MCP clients do; deleting asks first and says what stays.

use crate::i18n::{tr, trf};
use crate::state::{Modal, Screen};
use crate::theme::{self, Tokens};
use crate::{CraftApp, Done, icons, widgets};
use craft_anything_engine::evidence::ToolError;
use craft_anything_engine::workspace::{ProjectIdentity, Workspace};
use craft_anything_engine::{CallOptions, Caller, Consent};
use egui::{RichText, Ui, Vec2};
use serde_json::{Value, json};
use std::path::Path;

impl CraftApp {
    pub fn rename_project(&mut self, root: &Path, name: &str) {
        self.act("project_rename", json!({"project": root, "name": name}), tr("Rename the project"));
    }

    pub fn duplicate_project(&mut self, root: &Path) {
        self.act("project_duplicate", json!({"project": root}), tr("Duplicate the project"));
    }

    /// Delete a project (after the person confirmed). Never one that's building.
    pub fn delete_project(&mut self, root: &Path, project: &ProjectIdentity) {
        if project_busy(self, project) {
            return self.toast(tr("Pause the build first, then delete the project."), true);
        }
        let engine = self.engine.clone();
        let project = project.clone();
        let params = json!({"project": root, "confirm": true});
        self.jobs.spawn(tr("Delete the project"), false, move |j| {
            let progress = j.reporter();
            let opts = CallOptions::new(Caller::Ui)
                .with_consent(Consent::Granted)
                .with_cancel(j.cancel.clone())
                .with_progress(&progress)
                .with_expected_project(project.clone());
            let result = engine.call("project_delete", params.clone(), opts).map(|o| o.to_json().get("result").cloned().unwrap_or(Value::Null));
            Ok(Done::ProjectDeleted { project, result })
        });
    }

    /// A rename, duplicate or delete finished.
    pub(crate) fn managed(&mut self, tool: &str, result: Result<Value, ToolError>, deleted: Option<&ProjectIdentity>) {
        let v = match result {
            Ok(v) => v,
            Err(e) => return self.toast(e.for_people(), true),
        };
        let root = v.get("project").or_else(|| v.get("deleted")).and_then(Value::as_str).map(std::path::PathBuf::from);
        match tool {
            "project_rename" => {
                if let Some(ws) = self.workspace.as_mut().filter(|w| Some(&w.root) == root.as_ref()) {
                    let _ = ws.reload();
                }
            }
            "project_duplicate" => {
                let name = v.get("name").and_then(Value::as_str).unwrap_or_default();
                self.toast(trf("Made a copy: {name}", &[("name", name)]), false);
            }
            _ => {
                if let Some(project) = deleted {
                    self.deleted_projects.insert(crate::ProjectKey::from(project));
                    if self.workspace.as_ref().is_some_and(|ws| ws.identity().is_ok_and(|owner| owner == project)) {
                        self.workspace = None;
                        self.state.project_input.clear();
                        self.state.project_attachments.clear();
                        self.state.feed.clear();
                        self.state.screen = Screen::Home;
                    }
                    let roots: Vec<_> = self.project_draft_roots.values().filter(|(owner, _)| owner == project).map(|(_, root)| root.clone()).collect();
                    self.project_draft_roots.retain(|_, (owner, _)| owner != project);
                    for root in roots {
                        if !self.project_draft_roots.values().any(|(_, kept)| kept == &root) {
                            self.state.unsent.remove(&root);
                        }
                    }
                    self.restored_project_drafts.retain(|draft| !draft.belongs_to(project));
                    self.failed_messages.retain(|message| &message.project != project);
                    self.restored_failed_messages.retain(|message| !message.belongs_to(project));
                    self.usage.remove(&crate::ProjectKey::from(project));
                    self.last_run.remove(&crate::ProjectKey::from(project));
                    self.usage_attempt.remove(&crate::ProjectKey::from(project));
                    self.start_refused.remove(&crate::ProjectKey::from(project));
                    self.pending_attach_checks.remove(&crate::ProjectKey::from(project));
                    self.send_after_checks.remove(&crate::ProjectKey::from(project));
                }
                let kept = v.get("your_files_kept").and_then(Value::as_bool).unwrap_or(false);
                self.toast(tr(if kept { "Deleted. Your own files are still in the folder." } else { "Deleted." }), false);
            }
        }
        self.refresh_projects();
    }
}

/// The right-click menu on a project in the sidebar.
pub fn menu(app: &mut CraftApp, ui: &mut Ui, ws: &Workspace) {
    if widgets::menu_item(ui, false, tr("Rename…")).clicked() {
        ask_rename(app, ws);
        ui.close();
    }
    if widgets::menu_item(ui, false, tr("Duplicate")).clicked() {
        app.duplicate_project(&ws.root);
        ui.close();
    }
    ui.separator();
    if ui
        .add_enabled_ui(!ws.identity().is_ok_and(|project| project_busy(app, project)), |ui| widgets::menu_item(ui, false, tr("Delete…")))
        .inner
        .on_disabled_hover_text(tr("Pause the build first."))
        .clicked()
    {
        ask_delete(app, ws);
        ui.close();
    }
}

/// The same, as quiet links on the project's page.
pub fn rows(app: &mut CraftApp, ui: &mut Ui, ws: &Workspace) {
    if widgets::action_row(ui, "file", "Rename", false).clicked() {
        ask_rename(app, ws);
    }
    if widgets::action_row(ui, "copy", "Duplicate", false).on_hover_text(tr("A copy to try something else from here.")).clicked() {
        app.duplicate_project(&ws.root);
    }
}

/// The row that deletes the project: last in its list, and not there while it builds.
pub fn delete_row(app: &mut CraftApp, ui: &mut Ui, ws: &Workspace) {
    if !ws.identity().is_ok_and(|project| project_busy(app, project)) && widgets::action_row(ui, "trash-2", "Delete the project", true).clicked() {
        ask_delete(app, ws);
    }
}

fn ask_rename(app: &mut CraftApp, ws: &Workspace) {
    app.state.rename_input = ws.manifest.name.clone();
    app.state.modal = Some(Modal::Rename(ws.root.clone()));
}

fn ask_delete(app: &mut CraftApp, ws: &Workspace) {
    match ws.identity() {
        Ok(project) => {
            app.state.modal = Some(Modal::Delete { root: ws.root.clone(), name: ws.manifest.name.clone(), project: Some(project.clone()) });
        }
        Err(error) => app.toast(error.for_people(), true),
    }
}

pub(crate) fn project_busy(app: &CraftApp, project: &ProjectIdentity) -> bool {
    app.runs.get_for_project(project).is_some_and(craft_anything_ai::rebuild::RebuildRun::is_running)
        || app.runs.queued_workspace(project.root()).is_some_and(|queued| queued.identity().is_ok_and(|waiting| waiting == project))
}

pub fn rename_modal(app: &mut CraftApp, ui: &mut Ui, root: &Path, close: &mut bool) {
    let t = Tokens::get(ui.ctx());
    ui.label(theme::heading(tr("Rename the project"), theme::SECTION));
    ui.add_space(theme::space::SM);
    let r = ui.add(egui::TextEdit::singleline(&mut app.state.rename_input).desired_width(f32::INFINITY).frame(widgets::text_field_frame(&t)));
    widgets::named(r.clone(), "Project name");
    if !r.has_focus() && !r.lost_focus() {
        r.request_focus();
    }
    let ok = !app.state.rename_input.trim().is_empty();
    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    ui.add(
        egui::Label::new(
            RichText::new(tr("Only its name changes; its folder stays where it is."))
                .color(t.text_faint)
                .size(theme::SMALL)
                .line_height(Some(theme::leading(theme::SMALL))),
        )
        .wrap(),
    );
    ui.add_space(theme::space::MD);
    ui.horizontal(|ui| {
        if (widgets::primary_icon(ui, None, "Rename", ok).clicked() || enter) && ok {
            let name = app.state.rename_input.trim().to_string();
            app.rename_project(root, &name);
            *close = true;
        }
        if widgets::secondary(ui, None, "Cancel").clicked() {
            *close = true;
        }
    });
}

pub fn delete_modal(app: &mut CraftApp, ui: &mut Ui, root: &Path, name: &str, project: Option<&ProjectIdentity>, close: &mut bool) {
    let t = Tokens::get(ui.ctx());
    let Some(project) = project else {
        *close = true;
        return;
    };
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(40.0), egui::Sense::hover());
        ui.painter().rect_filled(rect, t.radius, t.raised);
        icons::paint(ui, rect, "trash-2", theme::icon::LG, t.danger);
        ui.label(theme::heading(trf("Delete {name}?", &[("name", name)]), theme::SECTION));
    });
    ui.add_space(theme::space::SM);
    // What goes and what stays, in so many words: it can't be undone.
    let what = tr("Craft Anything's records, checks and anything it built in app/ are deleted. Your own files in the folder stay as they are.");
    ui.add(egui::Label::new(RichText::new(what).color(t.text_dim)).wrap());
    ui.add(egui::Label::new(RichText::new(crate::short_path(root)).font(theme::mono(theme::CODE)).color(t.text_faint)).truncate());
    ui.add_space(theme::space::XS);
    ui.label(RichText::new(tr("This can't be undone.")).color(t.danger).size(theme::SMALL));
    ui.add_space(theme::space::MD);
    ui.horizontal(|ui| {
        if widgets::danger(ui, Some("trash-2"), "Delete it").clicked() {
            app.delete_project(root, project);
            *close = true;
        }
        if widgets::primary(ui, "Keep it").clicked() {
            *close = true;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_anything_engine::evidence::ErrorCode;
    use craft_anything_engine::workspace::{MANIFEST, TargetRef};

    fn finish_delete(app: &mut CraftApp, job: u64) -> (ProjectIdentity, Result<Value, ToolError>) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            for done in app.jobs.poll() {
                if done.job == job {
                    let Done::ProjectDeleted { project, result } = done.result.unwrap() else { panic!("the deletion worker retained its original owner") };
                    return (project, result);
                }
                app.handle_done(done);
            }
            assert!(std::time::Instant::now() < deadline, "the deletion worker finished");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    fn replaced_delete_confirmation(enqueued: bool) {
        let directory = tempfile::tempdir().unwrap();
        let original = Workspace::create(directory.path(), "Original", "Selected project", TargetRef::None).unwrap();
        let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
        app.workspace = Some(original.clone());
        ask_delete(&mut app, &original);
        let Modal::Delete { root, name, project: Some(project) } = app.state.modal.take().unwrap() else { panic!("a deletion captures its confirmation") };
        assert_eq!(name, "Original");
        assert_eq!(&project, original.identity().unwrap());
        // The real engine worker waits on its session, so replacement after enqueue is
        // deterministic without sleeps or a test-only deletion path.
        let engine = app.engine.clone();
        let held = engine.session();
        let job = app.jobs.next_id();
        if enqueued {
            app.delete_project(&root, &project);
        }
        original.delete().unwrap();
        let replacement = Workspace::create_at(&root, "Replacement", "Never confirmed", TargetRef::None, None).unwrap();
        std::fs::create_dir_all(replacement.app_dir()).unwrap();
        let output = replacement.app_dir().join("keep.txt");
        std::fs::write(&output, b"replacement output").unwrap();
        let manifest = std::fs::read(root.join(MANIFEST)).unwrap();
        app.workspace = Some(replacement.clone());
        app.projects = vec![replacement.clone()];
        if !enqueued {
            app.delete_project(&root, &project);
        }
        drop(held);
        let (owner, result) = finish_delete(&mut app, job);
        assert_eq!(owner, project);
        assert_eq!(std::fs::read(&output).unwrap(), b"replacement output", "the old dialog cannot delete the current project");
        assert_eq!(std::fs::read(root.join(MANIFEST)).unwrap(), manifest);
        assert_eq!(result.unwrap_err().code, ErrorCode::FileChanged);
        assert!(replacement.reserve().is_ok());
    }

    #[test]
    fn delete_confirmation_keeps_its_project_identity_before_confirm() {
        replaced_delete_confirmation(false);
    }

    #[test]
    fn delete_confirmation_keeps_its_project_identity_while_worker_waits() {
        replaced_delete_confirmation(true);
    }

    #[test]
    fn delete_confirmation_deletes_its_original_project_and_keeps_personal_files() {
        for alias in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let canonical = Workspace::create(directory.path(), "Original", "Selected project", TargetRef::None).unwrap();
            let original = if alias {
                let bridge = directory.path().join("bridge");
                std::fs::create_dir(&bridge).unwrap();
                Workspace::open(&bridge.join("..").join(canonical.root.strip_prefix(directory.path()).unwrap())).unwrap()
            } else {
                canonical
            };
            let personal = original.root.join("my-notes.txt");
            std::fs::write(&personal, b"personal notes").unwrap();
            std::fs::create_dir_all(original.app_dir()).unwrap();
            std::fs::write(original.app_dir().join("built.txt"), b"built output").unwrap();
            let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
            app.workspace = Some(original.clone());
            ask_delete(&mut app, &original);
            let Modal::Delete { root, project: Some(project), .. } = app.state.modal.take().unwrap() else {
                panic!("the dialog captures the original project")
            };
            let job = app.jobs.next_id();
            app.delete_project(&root, &project);
            let (owner, result) = finish_delete(&mut app, job);
            let result = result.unwrap();
            assert_eq!(result["deleted"], json!(root));
            assert!(!original.root.join(MANIFEST).exists());
            assert!(!original.app_dir().exists());
            assert_eq!(std::fs::read(personal).unwrap(), b"personal notes");
            app.managed("project_delete", Ok(result), Some(&owner));
            assert!(app.workspace.is_none(), "the deleted page closes for either spelling of the original path");
        }
    }

    #[test]
    fn deletion_completion_closes_only_the_captured_project() {
        for replacement in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let original = Workspace::create(directory.path(), "Original", "Selected project", TargetRef::None).unwrap();
            let bridge = directory.path().join("bridge");
            std::fs::create_dir(&bridge).unwrap();
            let alias = Workspace::open(&bridge.join("..").join(original.root.file_name().unwrap())).unwrap();
            let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
            app.set_workspace(original.clone());
            app.state.screen = Screen::Project;
            app.state.project_input = "Original draft".into();
            let job = app.jobs.next_id();
            app.delete_project(&original.root, original.identity().unwrap());
            let (owner, result) = finish_delete(&mut app, job);
            assert!(result.is_ok(), "the original project was successfully deleted before this UI result is delivered");
            let selected = if replacement { Workspace::create_at(&original.root, "Replacement", "New project", TargetRef::None, None).unwrap() } else { alias };
            app.set_workspace(selected.clone());
            app.state.project_input = "The selected project's own draft".into();
            let picture = directory.path().join("selected.png");
            app.state.project_attachments = vec![picture.clone()];
            app.state.feed = vec![crate::state::FeedItem::User(crate::state::UserItem::Text("Selected history".into()))];
            let selected_key = crate::ProjectKey::from(selected.identity().unwrap());
            app.usage.insert(selected_key.clone(), crate::usage::ProjectClock::default());
            app.handle_done(crate::jobs::Finished { job, result: Ok(Done::ProjectDeleted { project: owner, result }) });
            if replacement {
                assert_eq!(app.workspace.as_ref().unwrap().identity().unwrap(), selected.identity().unwrap(), "a late deletion cannot close the replacement");
                assert_eq!(app.state.screen, Screen::Project);
                assert_eq!(app.state.project_input, "The selected project's own draft");
                assert_eq!(app.state.project_attachments, [picture]);
                assert!(app.state.feed.iter().any(|item| matches!(item, crate::state::FeedItem::User(user) if user.text() == "Selected history")));
                assert!(app.usage.contains_key(&selected_key), "only the deleted owner's clock is cleared");
                let prefs = app.prefs();
                assert_eq!(prefs.unsent.get(&selected.root).map(String::as_str), Some("The selected project's own draft"));
            } else {
                assert!(app.workspace.is_none(), "the deleted owner closes even when it was reopened through another path spelling");
                assert_eq!(app.state.screen, Screen::Home);
                assert!(app.state.project_input.is_empty() && app.state.project_attachments.is_empty());
                assert!(!app.usage.contains_key(&selected_key));
            }
        }
    }

    #[test]
    fn restored_delete_dialog_requires_a_new_confirmation() {
        let directory = tempfile::tempdir().unwrap();
        let original = Workspace::create(directory.path(), "Original", "Selected project", TargetRef::None).unwrap();
        let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
        ask_delete(&mut app, &original);
        let saved = serde_json::to_string(&app.state.modal).unwrap();
        let restored: Modal = serde_json::from_str(&saved).unwrap();
        let Modal::Delete { root, name, project } = restored else { panic!("the saved dialog retains its display information") };
        assert!(project.is_none(), "serialized display state cannot recreate deletion authority");
        let next_job = app.jobs.next_id();
        let mut close = false;
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(Default::default(), |ui| delete_modal(&mut app, ui, &root, &name, project.as_ref(), &mut close));
        output.textures_delta.clear();
        assert!(close, "the restored dialog closes so the person must confirm the current project afresh");
        assert_eq!(app.jobs.next_id(), next_job);
        assert!(original.root.join(MANIFEST).is_file());
    }
}
