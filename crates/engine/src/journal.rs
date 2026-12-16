//! The project journal: an append-only JSONL log under `<project>/journal/YYYY-MM-DD.jsonl`.
//!
//! Every tool call (params, duration, outcome, evidence id), every model turn (backend, tokens,
//! cost, stop reason), consents, errors and user messages land here, so a later turn or another
//! agent can see exactly what happened. Writing is best effort: a journal failure never fails the
//! call that caused it.

use serde_json::{Map, Value, json};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Longest params/payload kept per entry (bytes of JSON). Longer values are replaced by a note.
pub const MAX_FIELD_BYTES: usize = 4096;

pub const AI_REQUEST: &str = "ai_request";

/// Seconds since the Unix epoch and the UTC civil date (`YYYY-MM-DD`) and time (`hh:mm:ss`).
pub fn now_utc() -> (u64, String, String) {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let (date, time) = civil(secs);
    (secs, date, time)
}

fn civil(secs: u64) -> (String, String) {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Howard Hinnant's days-to-civil algorithm.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (format!("{y:04}-{m:02}-{d:02}"), format!("{:02}:{:02}:{:02}", rem / 3600, (rem % 3600) / 60, rem % 60))
}

/// Keep a JSON value small enough for the journal.
pub fn bounded(v: &Value) -> Value {
    let v = redacted(v);
    let text = v.to_string();
    if text.len() <= MAX_FIELD_BYTES { v } else { json!({"omitted": "too large for the journal", "bytes": text.len()}) }
}

/// Field names whose values are secrets and never written to the journal.
const SECRET_FIELDS: &[&str] = &[
    "api_key",
    "apikey",
    "secret",
    "secrets",
    "password",
    "passphrase",
    "token",
    "access_token",
    "refresh_token",
    "authorization",
    "private_key",
    "hidden_values",
];

/// A field name that names a credential: `api_key`, header forms such as `X-Api-Key`,
/// `X-Auth-Token` and `Private-Token`, and env-style names such as `OPENROUTER_API_KEY`.
fn is_secret_field(name: &str) -> bool {
    let name = name.trim().to_ascii_lowercase().replace('-', "_");
    if SECRET_FIELDS.iter().any(|s| name == *s) {
        return true;
    }
    SECRET_NAMES.iter().any(|s| name == *s || name.ends_with(&format!("_{s}")))
}

/// `v` with the value of every secret-named field (at any depth) replaced by `"(redacted)"`.
/// Also redacts the `text` field of typed-input step objects (`{"action": "text", "text": ...}`)
/// so secrets typed into device or walkthrough tools never land in the journal.
pub fn redacted(v: &Value) -> Value {
    match v {
        Value::Object(m) => {
            let is_text_step = m.get("action").and_then(Value::as_str).is_some_and(|a| a.eq_ignore_ascii_case("text"));
            Value::Object(
                m.iter()
                    .map(|(k, val)| {
                        let hide = is_secret_field(k) || (is_text_step && k.eq_ignore_ascii_case("text"));
                        (k.clone(), if hide { json!("(redacted)") } else { redacted(val) })
                    })
                    .collect(),
            )
        }
        Value::Array(a) => Value::Array(a.iter().map(redacted).collect()),
        other => other.clone(),
    }
}

/// Names whose value is a secret when they end a `name=value` or `name: value`.
const SECRET_NAMES: &[&str] = &[
    "token",
    "secret",
    "secrets",
    "password",
    "passwd",
    "passphrase",
    "apikey",
    "api_key",
    "api-key",
    "credential",
    "credentials",
    "authorization",
    "private_key",
];

fn is_secret_name(name: &str) -> bool {
    let name = name.trim_start_matches('-').trim_matches(|c| c == '"' || c == '\'').to_ascii_lowercase();
    SECRET_NAMES.iter().any(|s| name == *s || name.ends_with(&format!("_{s}")) || name.ends_with(&format!("-{s}")) || name.ends_with(&format!(".{s}")))
}

const HIDDEN: &str = "[hidden]";

/// A word with its secrets hidden: `name=value` pairs with a secret's name, and anything that is
/// a credential by its form, including inside a URL or a quoted string.
fn scrubbed_word(word: &str) -> String {
    let is_break = |c: char| "?&,;\"'()[]{}<>".contains(c);
    let mut out = String::with_capacity(word.len());
    let mut rest = word;
    while !rest.is_empty() {
        let end = rest.find(is_break).unwrap_or(rest.len());
        let (part, after) = rest.split_at(end);
        out.push_str(&scrubbed_part(part));
        let mut chars = after.chars();
        if let Some(c) = chars.next() {
            out.push(c);
        }
        rest = chars.as_str();
    }
    out
}

fn scrubbed_part(part: &str) -> String {
    if let Some(at) = part.find(['=', ':']) {
        let (name, value) = part.split_at(at);
        if value.len() > 1 && is_secret_name(name) {
            return format!("{name}{}{HIDDEN}", value.get(..1).unwrap_or_default());
        }
    }
    // A credential after a separator: `ref=sk-…`, `https://user:ghp_…@host`.
    let mut out = String::with_capacity(part.len());
    let mut token = String::new();
    for c in part.chars() {
        if "=:/@".contains(c) {
            out.push_str(if craft_anything_analysis::standin::looks_secret(&token) { HIDDEN } else { &token });
            token.clear();
            out.push(c);
        } else {
            token.push(c);
        }
    }
    out.push_str(if craft_anything_analysis::standin::looks_secret(&token) { HIDDEN } else { &token });
    out
}

/// One line of text (a command, a program's output) with what looks like a secret hidden, for
/// logs and status lines. Whitespace is kept. Ordinary words survive, "tokens: 12" and
/// "Basic Membership" among them: a key's name hides only the value it names.
pub fn scrubbed_line(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut hide_next = false;
    let mut rest = line;
    while !rest.is_empty() {
        let word_start = rest.find(|c: char| !c.is_whitespace()).unwrap_or(rest.len());
        out.push_str(rest.get(..word_start).unwrap_or_default());
        rest = rest.get(word_start..).unwrap_or_default();
        if rest.is_empty() {
            break;
        }
        let word_end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let (word, after) = rest.split_at(word_end);
        rest = after;
        if std::mem::take(&mut hide_next) {
            // "Authorization: Bearer abc": the scheme is a word, and the value comes next.
            if word.trim_matches(|c| c == '"' || c == '\'').eq_ignore_ascii_case("bearer") {
                out.push_str(word);
                hide_next = true;
                continue;
            }
            // Keep what closes the quote around it, so a line stays readable.
            let closing: String = word.chars().rev().take_while(|c| "\"'".contains(*c)).collect();
            out.push_str(HIDDEN);
            out.push_str(&closing);
            continue;
        }
        out.push_str(&scrubbed_word(word));
        let bare = word.trim_matches(|c| c == '"' || c == '\'');
        let names_a_secret = bare.strip_suffix(':').or_else(|| bare.strip_suffix('=')).is_some_and(is_secret_name);
        let secret_flag = bare.starts_with('-') && !bare.contains('=') && is_secret_name(bare);
        hide_next = names_a_secret || secret_flag || bare.eq_ignore_ascii_case("bearer");
    }
    out
}

pub fn journal_dir(project_root: &Path) -> PathBuf {
    project_root.join("journal")
}

/// Append one entry (an object) to today's journal file. Adds `ts` and `time` fields.
pub fn append(project_root: &Path, kind: &str, entry: Value) {
    let (secs, date, time) = now_utc();
    let mut map = match entry {
        Value::Object(m) => m,
        other => {
            let mut m = Map::new();
            m.insert("value".into(), other);
            m
        }
    };
    map.insert("ts".into(), json!(secs));
    map.insert("time".into(), json!(format!("{date}T{time}Z")));
    map.insert("kind".into(), json!(kind));
    let dir = journal_dir(project_root);
    let mut line = match serde_json::to_string(&Value::Object(map)) {
        Ok(l) => l,
        Err(_) => return,
    };
    // `write_all` can split a record into several writes, so every writer and reader takes the day
    // file's lock; another process appending at the same time waits for the whole record. A file
    // system without locks still gets the record.
    line.push('\n');
    let result = std::fs::create_dir_all(&dir).and_then(|_| {
        let mut f = std::fs::OpenOptions::new().create(true).read(true).append(true).open(dir.join(format!("{date}.jsonl")))?;
        if let Err(e) = f.lock() {
            log::debug!("journal lock unavailable: {e}");
        }
        f.write_all(line.as_bytes())
    });
    if let Err(e) = result {
        log::warn!("journal write failed: {e}");
    }
}

/// Journal days available, oldest first (`YYYY-MM-DD`).
pub fn days(project_root: &Path) -> Vec<String> {
    list_days(project_root).0
}

/// Whether `day` is written as a journal day, `YYYY-MM-DD`.
pub fn is_day(day: &str) -> bool {
    day.len() == 10 && day.bytes().enumerate().all(|(at, b)| if at == 4 || at == 7 { b == b'-' } else { b.is_ascii_digit() })
}

/// [`days`], with how many reads of the journal folder or of its entries failed.
pub fn list_days(project_root: &Path) -> (Vec<String>, u64) {
    let (mut out, mut failed) = (Vec::new(), 0u64);
    match std::fs::read_dir(journal_dir(project_root)) {
        Ok(entries) => {
            for entry in entries {
                let Ok(entry) = entry else {
                    failed = failed.saturating_add(1);
                    continue;
                };
                let day = entry.file_name().to_str().and_then(|n| n.strip_suffix(".jsonl")).map(str::to_string);
                out.extend(day.filter(|day| is_day(day)));
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => failed = 1,
    }
    out.sort();
    (out, failed)
}

/// Read entries of one day (unparseable lines are skipped).
pub fn read_day(project_root: &Path, day: &str) -> Vec<Value> {
    if !is_day(day) {
        return Vec::new();
    }
    let text = read_day_bytes(project_root, day).ok().and_then(|b| String::from_utf8(b).ok()).unwrap_or_default();
    text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
}

/// One day's file, read under a shared lock so that no record is read while [`append`] writes it.
pub fn read_day_bytes(project_root: &Path, day: &str) -> std::io::Result<Vec<u8>> {
    let mut f = std::fs::File::open(journal_dir(project_root).join(format!("{day}.jsonl")))?;
    if let Err(e) = f.lock_shared() {
        log::debug!("journal lock unavailable: {e}");
    }
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut f, &mut bytes)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::scrubbed_line as scrub;

    #[test]
    fn a_line_loses_its_secrets_and_keeps_its_words() {
        for (line, gone) in [
            ("curl -H \"Authorization: Bearer abc123def\" https://x.test", "abc123def"),
            ("curl -H \"x-api-key: hunter2hunter2\" https://x.test", "hunter2hunter2"),
            ("GITHUB_TOKEN=abc123 cargo publish", "abc123"),
            ("tool --password hunter2 --verbose", "hunter2"),
            ("tool --api-key=hunter2", "hunter2"),
            ("fetch https://x.test/a?api_key=abc123&page=2", "abc123"),
            ("git clone https://me:ghp_abcdefghijklmnop@github.com/x/y", "ghp_abcdefghijklmnop"),
            ("ref=sk-ant-abcdefghijklmnop", "sk-ant-abcdefghijklmnop"),
            ("found sk_live_abcdefgh in the file", "sk_live_abcdefgh"),
            ("Password: hunter2", "hunter2"),
        ] {
            let out = scrub(line);
            assert!(!out.contains(gone), "{line} -> {out}");
            assert!(out.contains("[hidden]"), "{line} -> {out}");
        }
        for line in [
            "cargo test --quiet",
            "Basic Membership",
            "tokens: 12 used",
            "max_tokens=100",
            "npm run build && node dist/a.js",
            "http://127.0.0.1:8080/legs.html?page=2",
            "Reading src/token.rs",
            "  indented   with spaces",
            "",
        ] {
            assert_eq!(scrub(line), line);
        }
        assert_eq!(scrub("--token abc --next"), "--token [hidden] --next");
    }

    #[test]
    fn secrets_never_reach_the_journal() {
        let v = json!({"api_key": "sk-123", "nested": {"Token": "t"}, "list": [{"password": "p"}], "key": "auto_mode", "value": 1});
        let r = bounded(&v);
        assert_eq!(r["api_key"], "(redacted)");
        assert_eq!(r["nested"]["Token"], "(redacted)");
        assert_eq!(r["list"][0]["password"], "(redacted)");
        assert_eq!(r["key"], "auto_mode", "a setting's name isn't a secret");
        assert!(!r.to_string().contains("sk-123"));
        let named = bounded(&json!({"path": "a.har", "hidden_values": ["pat@example.test", "tok-fake"]}));
        assert_eq!(named["hidden_values"], "(redacted)", "values a caller asks to hide");
        assert_eq!(named["path"], "a.har");
        // Plugin headers and env values use header-style and env-style names.
        let headers = bounded(&json!({"headers": {"X-Api-Key": "a", "X-Auth-Token": "b", "Private-Token": "c"}}));
        for key in ["X-Api-Key", "X-Auth-Token", "Private-Token"] {
            assert_eq!(headers["headers"][key], "(redacted)", "{key}");
        }
        let env = bounded(&json!({"env": {"OPENROUTER_API_KEY": "k", "MAX_TOKENS": "100"}}));
        assert_eq!(env["env"]["OPENROUTER_API_KEY"], "(redacted)");
        assert_eq!(env["env"]["MAX_TOKENS"], "100", "a count is not a credential");
        let walk = bounded(&json!({
            "serial": "emulator-5554",
            "secrets": ["hunter2", "pin-9999"],
            "steps": [
                {"action": "tap", "x": 10, "y": 20},
                {"action": "text", "text": "my-secret-pass", "secret": true},
                {"action": "text", "text": "maybe-a-password"}
            ]
        }));
        assert_eq!(walk["secrets"], "(redacted)");
        assert_eq!(walk["steps"][1]["text"], "(redacted)");
        assert_eq!(walk["steps"][2]["text"], "(redacted)");
        assert_eq!(walk["steps"][0]["x"], 10);
        assert!(!walk.to_string().contains("hunter2"));
        assert!(!walk.to_string().contains("my-secret-pass"));
        assert!(!walk.to_string().contains("maybe-a-password"));
    }

    use super::*;

    #[test]
    fn civil_dates() {
        assert_eq!(civil(0).0, "1970-01-01");
        assert_eq!(civil(951_782_400).0, "2000-02-29");
        assert_eq!(civil(1_791_763_200).0, "2026-10-12");
    }

    #[test]
    fn a_record_waits_for_the_lock_another_writer_holds() {
        let dir = tempfile::tempdir().unwrap();
        let (_, date, _) = now_utc();
        std::fs::create_dir_all(journal_dir(dir.path())).unwrap();
        let path = journal_dir(dir.path()).join(format!("{date}.jsonl"));
        let held = std::fs::OpenOptions::new().create(true).read(true).append(true).open(&path).unwrap();
        held.lock().unwrap();
        let root = dir.path().to_path_buf();
        let writer = std::thread::spawn(move || append(&root, "note", json!("late")));
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 0, "the record went past the lock");
        held.unlock().unwrap();
        writer.join().unwrap();
        assert_eq!(read_day(dir.path(), &date).len(), 1);
    }

    #[test]
    fn append_and_read() {
        let dir = tempfile::tempdir().unwrap();
        append(dir.path(), "tool_call", json!({"tool": "x"}));
        append(dir.path(), "note", json!("hi"));
        let days = days(dir.path());
        assert_eq!(days.len(), 1);
        let entries = read_day(dir.path(), &days[0]);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0]["tool"], "x");
        assert_eq!(entries[1]["value"], "hi");
        assert!(bounded(&json!("a".repeat(10_000)))["omitted"].is_string());
        assert!(read_day(dir.path(), "../../etc").is_empty());
    }
}
