//! Questions asked about a project's build and their answers, kept in the project folder
//! (`questions.json`) to read again later. They stay apart from `feed.json`: they aren't part of
//! the build's conversation, and a run owns that file. `rebuild_question_ask` adds to it, and a run
//! marks what it told the builder.

use crate::inbox::now_ms;
use crate::workspace::{ProjectGuard, Workspace};
use craft_anything_evidence::{ErrorCode, ToolError};
use craft_anything_platform::sync::Mutex;
use serde::{Deserialize, Serialize};
use std::sync::PoisonError;

/// Where they're kept in the project folder.
pub const QUESTIONS_FILE: &str = "questions.json";
/// The format written today.
pub const QUESTIONS_VERSION: u32 = 1;
/// How many a project keeps; the oldest go first.
const KEPT: usize = 200;

/// One question and its answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AskedQuestion {
    pub question: String,
    pub answer: String,
    /// From a copy of the builder's own session (it remembers the build).
    pub from_session: bool,
    pub backend: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    /// How many items the project's feed held when it was asked: where it shows in the conversation.
    pub after: usize,
    pub at_ms: u64,
    /// Asked in Deep mode, so the answer may hold what's inside the original. Ones kept before this
    /// was recorded count as Deep: a Clean room builder must not be told them.
    #[serde(default = "asked_in_deep")]
    pub deep: bool,
    /// The builder has been told about it, so it isn't told again (#857).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub told: bool,
}

fn asked_in_deep() -> bool {
    true
}

impl AskedQuestion {
    pub fn new(question: String, answer: String, from_session: bool, backend: String, cost_usd: Option<f64>, after: usize) -> Self {
        Self { question, answer, from_session, backend, cost_usd, after, at_ms: now_ms(), deep: asked_in_deep(), told: false }
    }
}

/// The questions the builder hasn't been told about, oldest first, that one in this mode may be
/// told. One it may not be told stays waiting for a run that may.
pub fn untold(ws: &Workspace, deep: bool) -> Vec<AskedQuestion> {
    load(ws).into_iter().filter(|q| !q.told && (deep || !q.deep)).collect()
}

/// Questions can finish at once, so each read and write of the file happens alone.
static WRITING: Mutex<()> = Mutex::new(());

fn save(ws: &Workspace, items: Vec<AskedQuestion>) -> Result<(), ToolError> {
    let json = serde_json::to_vec_pretty(&File { version: QUESTIONS_VERSION, items }).map_err(|e| ToolError::internal(e.to_string()))?;
    crate::project::write_atomic(&ws.root.join(QUESTIONS_FILE), &json)
}

/// Remember that the builder was told these. Nothing is written when none of them is there, so a
/// file that couldn't be read isn't replaced.
pub fn mark_told(ws: &Workspace, told: &[AskedQuestion]) -> Result<(), ToolError> {
    set_told(ws, told, true)
}

/// A delivery transaction already owns its project reservation.
pub fn mark_told_reserved(ws: &Workspace, told: &[AskedQuestion], guard: &ProjectGuard) -> Result<(), ToolError> {
    set_told_reserved(ws, told, true, guard)
}

/// Forget that the builder was told these: the conversation that was told them is gone, so the
/// next run tells them again.
pub fn mark_untold(ws: &Workspace, these: &[AskedQuestion]) -> Result<(), ToolError> {
    set_told(ws, these, false)
}

fn set_told(ws: &Workspace, these: &[AskedQuestion], told: bool) -> Result<(), ToolError> {
    let project = ws.reserve()?;
    set_told_reserved(ws, these, told, &project)
}

fn set_told_reserved(ws: &Workspace, these: &[AskedQuestion], told: bool, guard: &ProjectGuard) -> Result<(), ToolError> {
    ws.identity()?.check_directory(&ws.root)?;
    guard.check(ws.identity()?)?;
    let _alone = WRITING.lock().unwrap_or_else(PoisonError::into_inner);
    let mut items = load_checked(ws)?;
    let mut changed = false;
    for item in items.iter_mut().filter(|q| these.iter().any(|t| t.at_ms == q.at_ms && t.question == q.question)) {
        item.told = told;
        changed = true;
    }
    if changed { save(ws, items) } else { Ok(()) }
}

#[derive(Serialize, Deserialize)]
struct File {
    #[serde(default)]
    version: u32,
    items: Vec<AskedQuestion>,
}

/// A project's questions, oldest first; none when there are none or the file can't be read.
pub fn load(ws: &Workspace) -> Vec<AskedQuestion> {
    load_checked(ws).unwrap_or_default()
}

/// Mutations must not mistake a failed read or changed project for an empty history. Missing
/// files and, for compatibility, malformed JSON still count as empty; other failures propagate.
fn load_checked(ws: &Workspace) -> Result<Vec<AskedQuestion>, ToolError> {
    let identity = ws.identity()?;
    identity.check_read(&ws.root)?;
    let path = ws.root.join(QUESTIONS_FILE);
    let read = craft_anything_platform::fs::read_file_capped(&path, u64::MAX);
    identity.check_read(&ws.root)?;
    let bytes = match read {
        Ok(bytes) => bytes,
        Err(error) if error.code == ErrorCode::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    match serde_json::from_slice::<File>(&bytes) {
        Ok(f) => Ok(f.items),
        Err(e) => {
            log::warn!("the questions of {} couldn't be read: {e}", ws.root.display());
            Ok(Vec::new())
        }
    }
}

/// Keep one more.
pub fn add(ws: &Workspace, asked: AskedQuestion) -> Result<(), ToolError> {
    let _project = ws.reserve()?;
    let _alone = WRITING.lock().unwrap_or_else(PoisonError::into_inner);
    let mut items = load_checked(ws)?;
    items.push(asked);
    let extra = items.len().saturating_sub(KEPT);
    items.drain(..extra);
    save(ws, items)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::TargetRef;

    fn asked(q: &str, after: usize) -> AskedQuestion {
        AskedQuestion::new(q.into(), "in src".into(), true, "Claude".into(), None, after)
    }

    #[test]
    fn a_clean_room_builder_is_told_only_what_was_asked_in_clean_room() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "Snake", "a snake game", TargetRef::None).unwrap();
        let at = |q: &str, at_ms, deep| AskedQuestion { at_ms, deep, ..asked(q, 0) };
        add(&ws, at("inside", 20, true)).unwrap();
        add(&ws, at("outside", 30, false)).unwrap();
        let names = |deep| untold(&ws, deep).into_iter().map(|q| q.question).collect::<Vec<_>>();
        assert_eq!(names(true), ["inside", "outside"]);
        assert_eq!(names(false), ["outside"]);
        // Telling a Clean room builder the later one leaves the earlier one for a Deep run.
        mark_told(&ws, &untold(&ws, false)).unwrap();
        assert!(names(false).is_empty());
        assert_eq!(names(true), ["inside"]);
        assert_eq!(load(&ws).len(), 2, "they're still kept to read again");
    }

    #[test]
    fn marking_nothing_leaves_a_file_it_could_not_read() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "Snake", "a snake game", TargetRef::None).unwrap();
        std::fs::write(ws.root.join(QUESTIONS_FILE), "not json").unwrap();
        mark_told(&ws, &[asked("q", 0)]).unwrap();
        assert_eq!(std::fs::read_to_string(ws.root.join(QUESTIONS_FILE)).unwrap(), "not json");
    }

    #[cfg(unix)]
    #[test]
    fn a_pipe_history_cannot_hold_a_project_reservation() {
        use std::os::unix::fs::FileTypeExt as _;
        use std::time::Duration;
        const FIXTURE: &str = "CRAFT_TEST_QUESTIONS_FIFO_ROOT";
        if let Some(root) = std::env::var_os(FIXTURE) {
            let ws = Workspace::open(std::path::Path::new(&root)).unwrap();
            let path = ws.root.join(QUESTIONS_FILE);
            craft_anything_platform::Process::new("mkfifo").args([path.as_os_str()]).timeout(Duration::from_secs(2)).run_checked().unwrap();

            assert_eq!(add(&ws, asked("where", 0)).unwrap_err().code, ErrorCode::BadInput);
            assert!(std::fs::symlink_metadata(&path).unwrap().file_type().is_fifo(), "a rejected history must not be overwritten");
            ws.save().unwrap();
            return;
        }
        let directory = tempfile::tempdir().unwrap();
        let ws = Workspace::create(directory.path(), "Project", "A website", TargetRef::None).unwrap();
        craft_anything_platform::Process::new(std::env::current_exe().unwrap())
            .args(["--exact", "questions::tests::a_pipe_history_cannot_hold_a_project_reservation", "--test-threads=1"])
            .env(FIXTURE, &ws.root)
            .timeout(Duration::from_secs(5))
            .stdout_cap(64 * 1024)
            .stderr_cap(64 * 1024)
            .run_checked()
            .expect("a question update must reject a pipe and release its project reservation");
    }

    #[cfg(unix)]
    #[test]
    fn adding_a_question_preserves_history_when_the_file_cannot_be_read() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "Snake", "a snake game", TargetRef::None).unwrap();
        let mut history = vec![asked("where", 0), asked("why", 1)];
        for question in &history {
            add(&ws, question.clone()).unwrap();
        }
        let path = ws.root.join(QUESTIONS_FILE);
        let before = std::fs::read(&path).unwrap();
        let saved = d.path().join("saved-questions");
        std::fs::create_dir(&saved).unwrap();
        let saved_history = saved.join(QUESTIONS_FILE);
        std::fs::rename(&path, &saved_history).unwrap();
        // Reading a directory fails even as root; an atomic write could replace this symlink.
        std::os::unix::fs::symlink(&saved, &path).unwrap();
        let next = asked("what next", 2);
        assert!(add(&ws, next.clone()).is_err(), "adding a question must fail when the existing questions cannot be read");
        assert_eq!(std::fs::read_link(&path).unwrap(), saved);
        assert_eq!(std::fs::read(&saved_history).unwrap(), before);
        assert!(load(&ws).is_empty(), "display remains usable when the questions cannot be read");

        std::fs::remove_file(&path).unwrap();
        std::fs::rename(&saved_history, &path).unwrap();
        assert_eq!(load(&ws), history);
        add(&ws, next.clone()).unwrap();
        history.push(next);
        assert_eq!(load(&ws), history, "retrying keeps every previous answer before the new one");
    }

    #[test]
    fn marking_questions_reports_read_failure_and_preserves_history() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "Snake", "a snake game", TargetRef::None).unwrap();
        let mut history = vec![asked("where", 0), asked("why", 1)];
        for question in &history {
            add(&ws, question.clone()).unwrap();
        }
        let path = ws.root.join(QUESTIONS_FILE);
        let before = std::fs::read(&path).unwrap();
        let saved = d.path().join("saved-questions.json");
        std::fs::rename(&path, &saved).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(mark_told(&ws, &history[..1]).is_err(), "marking a question must fail when the existing questions cannot be read");
        assert!(path.is_dir());
        assert_eq!(std::fs::read(&saved).unwrap(), before);

        std::fs::remove_dir(&path).unwrap();
        std::fs::rename(&saved, &path).unwrap();
        assert_eq!(load(&ws), history, "a failed delivery must leave the original questions untold");
        mark_told(&ws, &history[..1]).unwrap();
        history[0].told = true;
        assert_eq!(load(&ws), history, "retrying marks only the delivered question");
    }

    /// Kept before the mode was recorded: it may have come from inside the original.
    #[test]
    fn a_question_kept_without_its_mode_counts_as_deep() {
        let old: AskedQuestion = serde_json::from_str(r#"{"question":"q","answer":"a","from_session":true,"backend":"Claude","after":0,"at_ms":1}"#).unwrap();
        assert!(old.deep);
    }

    #[test]
    fn questions_are_kept_in_order_and_the_oldest_go_first() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "Snake", "a snake game", TargetRef::None).unwrap();
        assert!(load(&ws).is_empty());
        for n in 0..KEPT + 2 {
            add(&ws, asked(&format!("q{n}"), n)).unwrap();
        }
        let items = load(&ws);
        assert_eq!((items.len(), items[0].question.as_str(), items[KEPT - 1].after), (KEPT, "q2", KEPT + 1));
    }

    #[test]
    fn an_unreadable_file_is_no_questions_and_they_go_with_the_project() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "Snake", "a snake game", TargetRef::None).unwrap();
        std::fs::write(ws.root.join(QUESTIONS_FILE), "{").unwrap();
        assert!(load(&ws).is_empty());
        add(&ws, asked("where", 0)).unwrap();
        assert_eq!(load(&ws).len(), 1);
        let root = ws.root.clone();
        ws.delete().unwrap();
        assert!(!root.join(QUESTIONS_FILE).exists());
    }
}
