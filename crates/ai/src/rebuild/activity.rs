//! What a run is doing, in more detail than the feed keeps: the action under way in words, the
//! last lines in memory for the screen, and every line in the project's `build-activity.log`.
//!
//! The screen reads only memory; the log is written by the run ([`ActivityFile`], from
//! [`super::feed::FeedLog`]), so a slow drive never holds up drawing. Everything written here went
//! through [`journal::scrubbed_line`]: commands can carry keys, and the log is a file people share.

use super::*;
use craft_anything_engine::journal;
use craft_anything_engine::workspace::{ACTIVITY_LOG, ACTIVITY_LOG_OLD};
use std::collections::VecDeque;
use std::io::Write;
use std::ops::Range;

/// Lines kept in memory for the screen; the log has them all.
const KEPT_LINES: usize = 1000;
/// The longest line kept, in characters: room for a finished tool's action, how long it took and
/// its result all together, so a long command never takes the result's room.
const LONGEST_LINE: usize = LONGEST_WORDS + LONGEST_RESULT + 100;
/// The longest thing an action names, in characters: room for a long command (the details box
/// wraps it or scrolls sideways).
const LONGEST_OBJECT: usize = 500;
/// The longest action in words: its verb or the tool's name, then what it names.
const LONGEST_WORDS: usize = LONGEST_OBJECT + 100;
/// The longest result said after a tool's action. A longer one keeps its start and its end,
/// where an error usually is.
const LONGEST_RESULT: usize = 400;
/// A log this long is set aside as `build-activity.old.log` and a new one started.
const LOG_LIMIT: u64 = 8 << 20;

/// A kind of line, so a screen can colour it and a log can tag it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    /// The workflow moved on to something new.
    Stage,
    /// A tool or program started.
    Started,
    Done,
    Failed,
    /// What the builder said.
    Said,
    Note,
    /// What a program printed that isn't part of the conversation.
    Output,
    Problem,
}

impl LineKind {
    pub fn tag(self) -> &'static str {
        match self {
            LineKind::Stage => "stage",
            LineKind::Started => "start",
            LineKind::Done => "done",
            LineKind::Failed => "FAIL",
            LineKind::Said => "said",
            LineKind::Note => "note",
            LineKind::Output => "out",
            LineKind::Problem => "ERROR",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ActivityLine {
    /// How far into the run.
    pub at: Duration,
    pub kind: LineKind,
    pub text: String,
}

/// One thing the builder does, in parts, so a screen can use the tool's own title.
#[derive(Debug, Clone, PartialEq)]
pub struct Action {
    pub tool: String,
    /// How it reads, when it's a tool we have words for.
    pub verb: Option<&'static str>,
    /// What it's working on: a command, a file, an address.
    pub object: Option<String>,
}

/// How a tool's calls read: the words, and the fields that say what it's working on.
struct ToolWords {
    tools: &'static [&'static str],
    verb: &'static str,
    fields: &'static [&'static str],
}

const TOOL_WORDS: &[ToolWords] = &[
    ToolWords { tools: &["Bash", "PowerShell"], verb: "Running", fields: &["command"] },
    ToolWords { tools: &["Read"], verb: "Reading", fields: &["file_path"] },
    ToolWords { tools: &["Write"], verb: "Writing", fields: &["file_path"] },
    ToolWords { tools: &["Edit", "MultiEdit"], verb: "Editing", fields: &["file_path"] },
    ToolWords { tools: &["NotebookEdit"], verb: "Editing", fields: &["notebook_path"] },
    ToolWords { tools: &["Glob"], verb: "Looking for", fields: &["pattern"] },
    ToolWords { tools: &["Grep"], verb: "Searching for", fields: &["pattern"] },
    ToolWords { tools: &["WebFetch"], verb: "Fetching", fields: &["url"] },
    ToolWords { tools: &["WebSearch"], verb: "Searching the web for", fields: &["query"] },
    ToolWords { tools: &["Task", "Agent"], verb: "Handing off", fields: &["description"] },
];

/// The fields any other tool's input usually names its subject in.
const USUAL_FIELDS: &[&str] = &["path", "file_path", "file", "url", "target", "program", "query", "output_directory"];

/// `tool`'s call in parts. `roots` are left out of paths (the project's folders), so a line says
/// what it's working on rather than where the projects are kept.
pub fn describe(tool: &str, input: &Value, roots: &[PathBuf]) -> Action {
    let words = TOOL_WORDS.iter().find(|w| w.tools.contains(&tool));
    let fields = words.map_or(USUAL_FIELDS, |w| w.fields);
    let object = fields.iter().find_map(|f| input.get(*f)?.as_str().filter(|s| !s.trim().is_empty())).map(|s| {
        let mut s = s.lines().next().unwrap_or_default().trim().to_string();
        for root in roots {
            s = s.replace(&format!("{}/", root.display()), "");
        }
        cut(&journal::scrubbed_line(&s), LONGEST_OBJECT)
    });
    Action { tool: tool.to_string(), verb: words.map(|w| w.verb), object }
}

impl Action {
    /// In words, with `title` naming a tool there are no words for.
    pub fn words_with(&self, title: impl Fn(&str) -> Option<String>) -> String {
        let head = self.verb.map(str::to_string).or_else(|| title(&self.tool)).unwrap_or_else(|| self.tool.replace('_', " "));
        match &self.object {
            Some(o) if self.verb.is_some() => format!("{head} {o}"),
            Some(o) => format!("{head}: {o}"),
            None => head,
        }
    }

    pub fn words(&self) -> String {
        self.words_with(|_| None)
    }
}

/// What a run is on now.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ActivityNow {
    /// The latest action still going, and for how long.
    pub current: Option<(Action, Duration)>,
    /// How many others are going beside it.
    pub others: usize,
    /// The last one that finished.
    pub last: Option<Action>,
}

#[derive(Debug)]
struct Going {
    call_id: String,
    action: Action,
    since: Instant,
}

#[derive(Debug, Default)]
struct State {
    lines: VecDeque<ActivityLine>,
    going: Vec<Going>,
    last: Option<Action>,
    /// What the builder has said since the last full line.
    said: String,
}

/// When a run last had anything to say and what it's on, readable while drawing: its one lock is
/// never held over anything slow.
#[derive(Debug)]
pub struct Activity {
    began: Instant,
    last_ms: AtomicU64,
    roots: Vec<PathBuf>,
    state: Mutex<State>,
}

impl Activity {
    pub(super) fn new(roots: Vec<PathBuf>) -> Activity {
        Activity { began: Instant::now(), last_ms: 0.into(), roots, state: Mutex::default() }
    }

    fn touch(&self) {
        let ms = u64::try_from(self.began.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.last_ms.store(ms, Ordering::Relaxed);
    }

    /// How long it has been since the last event.
    pub(super) fn quiet_for(&self) -> Duration {
        self.began.elapsed().saturating_sub(Duration::from_millis(self.last_ms.load(Ordering::Relaxed)))
    }

    /// Take in one event. Returns the lines it added, for the log.
    pub(super) fn record(&self, e: &RunEvent) -> Vec<ActivityLine> {
        // A usage save is bookkeeping beside the run, not something the run did: it doesn't end
        // what the builder was saying, add a line, or make the run look busy. A turn's save
        // result is the same bookkeeping.
        if matches!(e, RunEvent::UsageSaved { .. } | RunEvent::TurnUsage { .. }) {
            return Vec::new();
        }
        self.touch();
        let at = self.began.elapsed();
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let mut new: Vec<(LineKind, String)> = Vec::new();
        if let RunEvent::Agent(AgentEvent::TextDelta { text }) = e {
            state.said.push_str(text);
            take_full_lines(&mut state.said, &mut new);
        } else if !matches!(e, RunEvent::Agent(AgentEvent::Output { .. } | AgentEvent::Raw { .. })) {
            // Anything else ends what it was saying.
            let rest = std::mem::take(&mut state.said);
            let rest = rest.trim();
            if !rest.is_empty() {
                new.push((LineKind::Said, rest.to_string()));
            }
        }
        self.lines_for(e, &mut state, &mut new);
        let lines: Vec<ActivityLine> = new.into_iter().map(|(kind, text)| ActivityLine { at, kind, text: logged(&text) }).collect();
        for l in &lines {
            if state.lines.len() >= KEPT_LINES {
                state.lines.pop_front();
            }
            state.lines.push_back(l.clone());
        }
        lines
    }

    fn lines_for(&self, e: &RunEvent, state: &mut State, new: &mut Vec<(LineKind, String)>) {
        match e {
            RunEvent::Step { text, .. } => new.push((LineKind::Stage, text.clone())),
            RunEvent::Agent(a) => match a {
                // The raw stream's own text (#547): not a line of the activity log.
                AgentEvent::TextDelta { .. } | AgentEvent::Raw { .. } => {}
                AgentEvent::Status { .. } | AgentEvent::Output { .. } => new.extend(agent_line(a)),
                AgentEvent::PlanUpdated { .. } => new.push((LineKind::Note, "Updated its checklist".into())),
                AgentEvent::ToolStarted { tool, .. } if tool == "TodoWrite" => new.push((LineKind::Note, "Updated its checklist".into())),
                AgentEvent::ToolStarted { tool, .. } if tool == "build_checklist" => {}
                AgentEvent::ToolStarted { call_id, tool, input } => {
                    let action = describe(tool, input, &self.roots);
                    new.push((LineKind::Started, action.words()));
                    state.going.push(Going { call_id: call_id.clone(), action, since: Instant::now() });
                }
                AgentEvent::ToolFinished { tool, .. } if is_checklist(tool) => {}
                AgentEvent::ToolFinished { call_id, tool, ok, summary, .. } => {
                    let found = state.going.iter().rposition(|g| g.call_id == *call_id).map(|i| state.going.remove(i));
                    let took = found.as_ref().map(|g| g.since.elapsed()).filter(|d| *d >= Duration::from_secs(1));
                    let action = found.map_or_else(|| Action { tool: tool.clone(), verb: None, object: None }, |g| g.action);
                    // The action and its result are each cut to their own length, so the line as
                    // a whole is never cut and a long command leaves the result whole.
                    let mut line = cut(&action.words(), LONGEST_WORDS);
                    if let Some(d) = took {
                        line.push_str(&format!(" ({} s)", d.as_secs()));
                    }
                    let summary = one_line(summary);
                    if !summary.is_empty() {
                        line.push_str(&format!(": {}", cut_middle(&journal::scrubbed_line(&summary), LONGEST_RESULT)));
                    }
                    new.push((if *ok { LineKind::Done } else { LineKind::Failed }, line));
                    state.last = Some(action);
                }
                AgentEvent::ConsentNeeded { title, .. } => new.push((LineKind::Note, format!("Asking permission: {title}"))),
                AgentEvent::TurnDone { .. } => {
                    state.going.clear();
                    new.extend(agent_line(a));
                }
                AgentEvent::Error { message, remediation, log } => {
                    new.push((LineKind::Problem, message.clone()));
                    if let Some(r) = remediation {
                        new.push((LineKind::Problem, r.clone()));
                    }
                    if let Some(l) = log {
                        new.push((LineKind::Problem, format!("Details: {}", l.display())));
                    }
                }
            },
            RunEvent::Note { shown, .. } => new.push((LineKind::Note, format!("You added: {shown}"))),
            RunEvent::Ask(r) => new.push((LineKind::Note, format!("Waiting for your answer: {}", r.title))),
            RunEvent::Checked(c) => {
                let result = if c.passed { LineKind::Done } else { LineKind::Failed };
                new.push((result, format!("Check {}: {}", c.check, c.note)));
            }
            RunEvent::Preview(url) => new.push((LineKind::Note, format!("Preview at {url}"))),
            RunEvent::UsageSaved { .. } | RunEvent::TurnUsage { .. } => {}
            RunEvent::Finished { ok, message, paused } => {
                state.going.clear();
                new.push((if *ok || *paused { LineKind::Stage } else { LineKind::Problem }, message.clone()));
            }
        }
    }

    /// Note something about the log itself, for whoever is reading the lines.
    pub(super) fn problem(&self, text: String) {
        let at = self.began.elapsed();
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.lines.push_back(ActivityLine { at, kind: LineKind::Problem, text });
    }

    pub(super) fn now(&self) -> ActivityNow {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        ActivityNow {
            current: state.going.last().map(|g| (g.action.clone(), g.since.elapsed())),
            others: state.going.len().saturating_sub(1),
            last: state.last.clone(),
        }
    }

    pub(super) fn len(&self) -> usize {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).lines.len()
    }

    pub(super) fn lines_in(&self, range: Range<usize>) -> Vec<ActivityLine> {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.lines.iter().skip(range.start).take(range.len()).cloned().collect()
    }
}

/// The log's words for a builder event that is neither what it said nor a tool it used: a status,
/// a line a program printed on its own (its stderr), or the end of a turn. `None` for the rest. The
/// CLI prints these too, through [`logged`], so a run reads the same in a terminal as in the log.
pub fn agent_line(e: &AgentEvent) -> Option<(LineKind, String)> {
    match e {
        AgentEvent::Status { text } => Some((LineKind::Note, text.clone())),
        AgentEvent::Output { text } => Some((LineKind::Output, text.clone())),
        // A cost isn't said here: a resumed agent's figure can't be tied to one turn.
        AgentEvent::TurnDone { input_tokens, output_tokens, tokens_unknown, .. } => {
            let usage = if *tokens_unknown { "token count unknown".into() } else { format!("{input_tokens} tokens in, {output_tokens} out") };
            Some((LineKind::Note, format!("The builder's turn ended ({usage})")))
        }
        _ => None,
    }
}

/// A line as the log writes it: one line however many it came as, keys taken out, and cut to the
/// longest line kept.
pub fn logged(text: &str) -> String {
    cut(&journal::scrubbed_line(&one_line(text)), LONGEST_LINE)
}

pub(super) fn is_checklist(tool: &str) -> bool {
    tool == "TodoWrite" || tool == "build_checklist"
}

/// Move the full lines out of what the builder has said so far.
fn take_full_lines(said: &mut String, new: &mut Vec<(LineKind, String)>) {
    while let Some(end) = said.find('\n') {
        let rest = said.split_off(end + 1);
        let line = std::mem::replace(said, rest);
        if !line.trim().is_empty() {
            new.push((LineKind::Said, line.trim().to_string()));
        }
    }
}

/// One line of text, however many it came as.
fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn cut(s: &str, most: usize) -> String {
    match s.char_indices().nth(most) {
        Some((end, _)) => format!("{}…", s.get(..end).unwrap_or_default()),
        None => s.to_string(),
    }
}

/// `s` cut to `most` characters by taking out its middle: its start and its end stay, with a mark
/// where the rest was.
fn cut_middle(s: &str, most: usize) -> String {
    let count = s.chars().count();
    if count <= most {
        return s.to_string();
    }
    let head = most / 2;
    let tail = most.saturating_sub(head);
    let start: String = s.chars().take(head).collect();
    let end: String = s.chars().skip(count.saturating_sub(tail)).collect();
    format!("{start} … {end}")
}

/// The run's side of `build-activity.log`, appended to as it goes. Readable only by its owner: it
/// names the commands the builder ran.
#[derive(Debug)]
pub(super) struct ActivityFile {
    root: PathBuf,
    owner: Option<Result<craft_anything_engine::workspace::ProjectIdentity, ToolError>>,
    file: Option<std::fs::File>,
    written: u64,
    /// A write failed and that was said: the run isn't told again for each line.
    told: bool,
}

impl ActivityFile {
    pub(super) fn for_project(ws: &Workspace) -> ActivityFile {
        ActivityFile { root: ws.root.clone(), owner: Some(ws.identity().cloned()), file: None, written: 0, told: false }
    }

    #[cfg(test)]
    fn new(root: &Path) -> ActivityFile {
        ActivityFile { root: root.to_path_buf(), owner: None, file: None, written: 0, told: false }
    }

    fn open(&mut self) -> std::io::Result<&mut std::fs::File> {
        let path = self.root.join(ACTIVITY_LOG);
        if self.file.is_none() {
            let mut options = std::fs::OpenOptions::new();
            options.create(true).append(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            let mut file = options.open(&path)?;
            self.written = file.metadata()?.len();
            let (_, date, time) = journal::now_utc();
            let head = format!("--- Craft Anything {}: a run started {date} {time} UTC ---\n", env!("CARGO_PKG_VERSION"));
            file.write_all(head.as_bytes())?;
            self.file = Some(file);
        }
        self.file.as_mut().ok_or_else(|| std::io::Error::other("the log isn't open"))
    }

    fn write(&mut self, lines: &[ActivityLine]) -> std::io::Result<()> {
        if lines.is_empty() {
            return Ok(());
        }
        let _project = self
            .owner
            .as_ref()
            .map(|owner| {
                owner.as_ref().map_err(|error| std::io::Error::other(error.message.clone()))?.reserve().map_err(|error| std::io::Error::other(error.message))
            })
            .transpose()?;
        if self.written >= LOG_LIMIT {
            self.file = None;
            self.written = 0;
            std::fs::rename(self.root.join(ACTIVITY_LOG), self.root.join(ACTIVITY_LOG_OLD))?;
        }
        let (_, _, time) = journal::now_utc();
        let text: String = lines.iter().map(|l| format!("{time} {:<5} {}\n", l.kind.tag(), l.text)).collect();
        self.open()?.write_all(text.as_bytes())?;
        self.written = self.written.saturating_add(text.len() as u64);
        Ok(())
    }

    /// Write `lines`. A log that can't be written never stops a run; the first failure is said
    /// where the lines are read, and in the app's log.
    pub(super) fn append(&mut self, lines: &[ActivityLine], activity: &Activity) {
        if let Err(e) = self.write(lines)
            && !std::mem::replace(&mut self.told, true)
        {
            log::warn!("couldn't write {ACTIVITY_LOG} in {}: {e}", self.root.display());
            activity.problem(format!("These lines can't be saved to {ACTIVITY_LOG}: {e}"));
        }
    }
}

/// The last lines of a project's log, `skip` lines back from the newest, and how many it holds.
/// Reads at most the last megabytes of it, so a tool never loads a whole long log.
pub(super) fn read_log(root: &Path, skip: usize, limit: usize) -> Result<(Vec<String>, usize), ToolError> {
    use std::io::{Read, Seek, SeekFrom};
    const MOST_READ: u64 = 4 << 20;
    let path = root.join(ACTIVITY_LOG);
    let mut file = match std::fs::File::open(&path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((Vec::new(), 0)),
        Err(e) => return Err(ToolError::io(path.display(), e)),
    };
    let size = file.metadata().map_err(|e| ToolError::io(path.display(), e))?.len();
    let start = size.saturating_sub(MOST_READ);
    file.seek(SeekFrom::Start(start)).map_err(|e| ToolError::io(path.display(), e))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).map_err(|e| ToolError::io(path.display(), e))?;
    let text = String::from_utf8_lossy(&bytes);
    // Reading from the middle of the file starts in the middle of a line.
    let lines: Vec<&str> = text.lines().skip(usize::from(start > 0)).collect();
    let end = lines.len().saturating_sub(skip);
    let from = end.saturating_sub(limit);
    Ok((lines.get(from..end).unwrap_or_default().iter().map(ToString::to_string).collect(), lines.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn started(tool: &str, input: Value) -> RunEvent {
        RunEvent::Agent(AgentEvent::ToolStarted { call_id: format!("id-{tool}"), tool: tool.into(), input })
    }

    fn finished(tool: &str, ok: bool, summary: &str) -> RunEvent {
        RunEvent::Agent(AgentEvent::ToolFinished { call_id: format!("id-{tool}"), tool: tool.into(), ok, summary: summary.into(), evidence_id: None })
    }

    #[test]
    fn an_action_says_what_it_is_working_on() {
        let roots = vec![PathBuf::from("/projects/x/app"), PathBuf::from("/projects/x")];
        assert_eq!(describe("Bash", &json!({"command": "cargo test\nmore"}), &roots).words(), "Running cargo test");
        assert_eq!(describe("Edit", &json!({"file_path": "/projects/x/app/src/main.rs"}), &roots).words(), "Editing src/main.rs");
        assert_eq!(describe("Read", &json!({"file_path": "/projects/x/capture/a.png"}), &roots).words(), "Reading capture/a.png");
        assert_eq!(describe("Grep", &json!({"pattern": "horse"}), &roots).words(), "Searching for horse");
        // A long command stays whole, up to a point.
        let long = format!("cargo build --features {}", "f,".repeat(200));
        assert_eq!(describe("Bash", &json!({"command": long}), &roots).words(), format!("Running {long}"));
        let longer = "x".repeat(LONGEST_OBJECT * 2);
        assert_eq!(describe("Bash", &json!({"command": longer}), &roots).object.unwrap().chars().count(), LONGEST_OBJECT + 1);
        // Tools without words: the tool's own title, when the caller has one.
        let ours = describe("web_site_open", &json!({"url": "http://x.test/"}), &roots);
        assert_eq!(ours.words(), "web site open: http://x.test/");
        assert_eq!(ours.words_with(|_| Some("Open a website".into())), "Open a website: http://x.test/");
        assert_eq!(describe("Read", &Value::Null, &roots).words(), "Reading");
        assert_eq!(describe("rebuild_check", &Value::Null, &roots).words(), "rebuild check");
    }

    #[test]
    fn it_knows_what_is_going_and_what_finished_last() {
        let a = Activity::new(Vec::new());
        assert_eq!(a.now(), ActivityNow::default());
        a.record(&started("Bash", json!({"command": "npm test"})));
        a.record(&started("Read", json!({"file_path": "a.rs"})));
        let now = a.now();
        assert_eq!(now.current.unwrap().0.words(), "Reading a.rs");
        assert_eq!(now.others, 1);
        a.record(&finished("Read", true, "fn main"));
        a.record(&finished("Bash", false, "1 test failed"));
        let now = a.now();
        assert!(now.current.is_none());
        assert_eq!(now.last.unwrap().words(), "Running npm test");
        let lines = a.lines_in(0..10);
        assert_eq!(lines.iter().map(|l| l.kind).collect::<Vec<_>>(), [LineKind::Started, LineKind::Started, LineKind::Done, LineKind::Failed]);
        assert_eq!(lines[3].text, "Running npm test: 1 test failed");
    }

    /// The longest command a line names, and a result the length it often is.
    fn long_command_and_result() -> (String, String) {
        let command: String = format!("cargo test --features {}", "f,".repeat(LONGEST_OBJECT)).chars().take(LONGEST_OBJECT).collect();
        let result = format!("{} error[E0308]: mismatched types", "w".repeat(119));
        assert_eq!((command.chars().count(), result.chars().count()), (LONGEST_OBJECT, 150));
        (command, result)
    }

    #[test]
    fn a_long_command_leaves_its_result_whole_on_the_screen_and_in_the_log() {
        let d = tempfile::tempdir().unwrap();
        let a = Activity::new(Vec::new());
        let mut file = ActivityFile::new(d.path());
        let (command, result) = long_command_and_result();
        let whole = format!("Running {command}: {result}");
        for (ok, kind) in [(true, LineKind::Done), (false, LineKind::Failed)] {
            a.record(&started("Bash", json!({ "command": command })));
            let lines = a.record(&finished("Bash", ok, &result));
            file.append(&lines, &a);
            assert_eq!(lines.iter().map(|l| (l.kind, l.text.as_str())).collect::<Vec<_>>(), [(kind, whole.as_str())]);
        }
        let log = std::fs::read_to_string(d.path().join(ACTIVITY_LOG)).unwrap();
        let done = log.lines().filter(|l| l.contains(" done ") && l.ends_with(&whole)).count();
        let failed = log.lines().filter(|l| l.contains(" FAIL ") && l.ends_with(&whole)).count();
        assert_eq!((done, failed), (1, 1), "{log}");
    }

    #[test]
    fn a_long_result_keeps_its_start_and_its_end() {
        let d = tempfile::tempdir().unwrap();
        let a = Activity::new(Vec::new());
        let mut file = ActivityFile::new(d.path());
        let (command, _) = long_command_and_result();
        // Longer than its room, in characters that take more than one byte.
        let result = format!("Compiling crates {}\nerror: could not compile `app` (bin \"app\")", "é ".repeat(LONGEST_RESULT));
        a.record(&started("Bash", json!({ "command": command })));
        let lines = a.record(&finished("Bash", false, &result));
        file.append(&lines, &a);
        let text = &lines[0].text;
        assert!(text.starts_with(&format!("Running {command}: Compiling crates é")), "{text}");
        assert!(text.ends_with("é error: could not compile `app` (bin \"app\")"), "{text}");
        assert!(text.contains(" … "), "{text}");
        assert!(text.chars().count() < LONGEST_LINE, "the line itself was never cut: {text}");
        let log = std::fs::read_to_string(d.path().join(ACTIVITY_LOG)).unwrap();
        assert!(log.lines().any(|l| l.ends_with(text.as_str())), "{log}");
        // A result within its room is kept as it is.
        assert_eq!(cut_middle("short", 10), "short");
        assert_eq!(cut_middle("abcdefghij", 4), "ab … ij");
    }

    #[test]
    fn a_tool_left_going_ends_with_the_turn() {
        let a = Activity::new(Vec::new());
        a.record(&started("Bash", json!({"command": "sleep 99"})));
        a.record(&RunEvent::Agent(AgentEvent::TurnDone {
            backend: "x".into(),
            input_tokens: 1,
            output_tokens: 2,
            tokens_unknown: false,
            cost_usd: Some(9.0),
            cost_is_estimate: true,
        }));
        assert!(a.now().current.is_none());
        assert!(!a.lines_in(0..9).iter().any(|l| l.text.contains('$') || l.text.contains("9.0")), "no cost it can't attribute");
    }

    #[test]
    fn the_builders_words_become_lines_as_they_arrive() {
        let a = Activity::new(Vec::new());
        a.record(&RunEvent::Agent(AgentEvent::TextDelta { text: "Looking at ".into() }));
        assert_eq!(a.len(), 0);
        a.record(&RunEvent::Agent(AgentEvent::TextDelta { text: "it.\nNext ".into() }));
        assert_eq!(a.lines_in(0..9)[0].text, "Looking at it.");
        // Printed output doesn't break up what it's saying.
        a.record(&RunEvent::Agent(AgentEvent::Output { text: "warning: x".into() }));
        assert_eq!(a.len(), 2);
        a.record(&RunEvent::Step { step: Step::Check, text: "Checking".into() });
        let texts: Vec<String> = a.lines_in(0..9).into_iter().map(|l| l.text).collect();
        assert_eq!(texts, ["Looking at it.", "warning: x", "Next", "Checking"]);
    }

    /// A usage save beside the run doesn't break up what the builder is saying or look like work.
    #[test]
    fn a_usage_save_is_not_activity() {
        let a = Activity::new(Vec::new());
        a.record(&RunEvent::Agent(AgentEvent::TextDelta { text: "Looking at ".into() }));
        std::thread::sleep(Duration::from_millis(20));
        a.record(&RunEvent::UsageSaved { attempt: Some(7) });
        a.record(&RunEvent::TurnUsage { attempt: Some(7) });
        a.record(&RunEvent::TurnUsage { attempt: None });
        assert_eq!(a.len(), 0, "no line is added");
        assert!(a.quiet_for() >= Duration::from_millis(10), "the quiet clock isn't touched");
        a.record(&RunEvent::Agent(AgentEvent::TextDelta { text: "it.\n".into() }));
        assert_eq!(a.lines_in(0..9)[0].text, "Looking at it.", "the half-said line isn't ended early");
    }

    #[test]
    fn the_screen_keeps_the_newest_lines_and_cuts_long_ones() {
        let a = Activity::new(Vec::new());
        for i in 0..KEPT_LINES + 5 {
            a.record(&RunEvent::Agent(AgentEvent::Status { text: format!("line {i}") }));
        }
        assert_eq!(a.len(), KEPT_LINES);
        assert_eq!(a.lines_in(0..1)[0].text, "line 5");
        a.record(&RunEvent::Agent(AgentEvent::Status { text: "é".repeat(LONGEST_LINE * 2) }));
        let last = a.lines_in(KEPT_LINES - 1..KEPT_LINES).remove(0);
        assert_eq!(last.text.chars().count(), LONGEST_LINE + 1);
    }

    #[test]
    fn a_key_in_a_command_never_reaches_the_screen_or_the_log() {
        let d = tempfile::tempdir().unwrap();
        let a = Activity::new(Vec::new());
        let mut file = ActivityFile::new(d.path());
        let key = "sk-ant-abcdefghijklmnop";
        for e in [
            started("Bash", json!({"command": format!("curl -H \"x-api-key: {key}\" https://x.test")})),
            finished("Bash", true, &format!("echoed {key}")),
            RunEvent::Agent(AgentEvent::Output { text: format!("using {key}") }),
            RunEvent::Agent(AgentEvent::TextDelta { text: format!("The key is {key}\n") }),
        ] {
            let lines = a.record(&e);
            file.append(&lines, &a);
        }
        let log = std::fs::read_to_string(d.path().join(ACTIVITY_LOG)).unwrap();
        assert!(log.contains("Running curl"), "{log}");
        assert!(!log.contains(key), "{log}");
        assert!(!a.lines_in(0..9).iter().any(|l| l.text.contains(key)));
    }

    #[test]
    fn the_log_keeps_every_run_and_sets_a_long_one_aside() {
        let d = tempfile::tempdir().unwrap();
        let a = Activity::new(Vec::new());
        let line = |text: &str| ActivityLine { at: Duration::ZERO, kind: LineKind::Note, text: text.into() };
        let mut one = ActivityFile::new(d.path());
        one.append(&[line("first run")], &a);
        drop(one);
        let mut two = ActivityFile::new(d.path());
        two.append(&[line("second run")], &a);
        let (lines, count) = read_log(d.path(), 0, 100).unwrap();
        assert_eq!(count, 4, "{lines:?}");
        assert!(lines[1].ends_with("first run") && lines[3].ends_with("second run"), "{lines:?}");
        assert!(read_log(d.path(), 1, 1).unwrap().0[0].contains("a run started"), "paged from the newest");

        two.written = LOG_LIMIT;
        two.append(&[line("after")], &a);
        assert!(std::fs::read_to_string(d.path().join(ACTIVITY_LOG_OLD)).unwrap().contains("second run"));
        let now = std::fs::read_to_string(d.path().join(ACTIVITY_LOG)).unwrap();
        assert!(now.contains("after") && !now.contains("second run"));
        assert_eq!(read_log(&d.path().join("nowhere"), 0, 10).unwrap().1, 0, "no log yet is no lines");
    }

    #[test]
    fn an_old_activity_file_cannot_append_or_rotate_a_replacements_log() {
        let directory = tempfile::tempdir().unwrap();
        let old = Workspace::create_at(directory.path(), "Old", "Old request", TargetRef::None, None).unwrap();
        let activity = Activity::new(Vec::new());
        let line = ActivityLine { at: Duration::ZERO, kind: LineKind::Note, text: "Old run's line".into() };
        let mut file = ActivityFile::for_project(&old);
        file.append(std::slice::from_ref(&line), &activity);
        old.delete().unwrap();
        let current = Workspace::create_at(directory.path(), "Current", "Current request", TargetRef::None, None).unwrap();
        std::fs::write(current.root.join(ACTIVITY_LOG), b"Current run's log\n").unwrap();
        file.append(std::slice::from_ref(&line), &activity);
        file.written = LOG_LIMIT;
        file.append(&[line], &activity);
        assert_eq!(std::fs::read(current.root.join(ACTIVITY_LOG)).unwrap(), b"Current run's log\n");
        assert!(!current.root.join(ACTIVITY_LOG_OLD).exists(), "stale rotation must not move a replacement project's log");
    }

    #[test]
    fn a_log_that_cannot_be_written_says_so_once_and_the_run_goes_on() {
        let d = tempfile::tempdir().unwrap();
        let a = Activity::new(Vec::new());
        let mut file = ActivityFile::new(&d.path().join("nowhere"));
        let line = ActivityLine { at: Duration::ZERO, kind: LineKind::Note, text: "x".into() };
        file.append(std::slice::from_ref(&line), &a);
        file.append(std::slice::from_ref(&line), &a);
        let problems: Vec<_> = a.lines_in(0..9).into_iter().filter(|l| l.kind == LineKind::Problem).collect();
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].text.contains(ACTIVITY_LOG));
    }
}
