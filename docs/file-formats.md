# File formats

The table below lists the files that carry a Craft Anything format version and how older and newer
versions are handled. When a file has migration steps, Craft Anything parses it into raw JSON or
TOML, runs the steps up to the current version, then decodes it into Rust types. The step runner
is `crates/engine/src/versioned.rs`.

| File | Owner | Current version | Older files | Newer files |
|---|---|---|---|---|
| `<project>/craft.json` | `engine::workspace` (`Manifest`) | `MANIFEST_VERSION` = 10 (`version`; missing = 0; 3 adds `approvals`, 4 adds the saved builder session's mode `agent_session_deep`, 5 adds the current capture's mode `capture_deep`, 6 adds the toolchain a move to another language was confirmed with, `toolchain`, 7 adds the optional website-language choice `website_language`, 8 adds the build spending limit `build_budget_usd` (none for an older project), 9 adds the project's own command time limit `command_limit_minutes` (none for an older project, which uses the one in Settings), 10 adds what the next build first tells about the build limits `limits_to_tell` (`new` for a project made by the app, CLI or MCP; an older project migrates as `changed`, so its next build says once that the limits changed); a version-3 session and a version-4 capture migrate as Deep) | brought forward, saved as current | opened read-only: saving is refused, also by a build that read the file before a newer one brought it forward (builds before version 6 don't check this, so close them before running a newer one on the same project) |
| `<project>/inbox/build-progress.json` | `engine::workspace::progress` (`BuildProgress`; written only by the rebuild run) | `BUILD_PROGRESS_VERSION` = 2 (`version`; missing = 0; 2 adds `checked`, the round kept while nothing it looked at changes) | brought forward; an absent file starts with no counted turns | the build stops and the record is left unchanged |
| `<project>/inbox/queued-request.json` | `ai::rebuild::queued_request` (`QueuedRequest`; written before a run joins the queue) | 3 (`version`, required; `message` and original request time `asked`, optional `shown`, `shown_pictures` and `carried_notes` defaulting to empty lists; carried notes record their id and original text, shown text, pictures and known time; schema derived from the record type) | version 1 has no carried-note identities, so separately waiting notes are preserved; versions 1 and 2 have no request time and migrate with the Unix epoch; an absent file means no queued request | the start stops and the record is left unchanged |
| `config.toml` (`settings::config_dir()`) | `engine::settings` (`Settings`) | `SETTINGS_VERSION` = 3 (`version`; missing = 0; 2 moved `[engines.ghidra] enabled` to `deep_mode`, 3 added `project_folders` and `existing_files`) | brought forward | loaded, never saved over |
| `<name>.cany/project.toml` | `engine::project` (`ProjectMeta`) | `FORMAT_VERSION` = 1 (`format_version`, required) | brought forward | refused, with "update Craft Anything" |
| `<project>/transcript.json` | `ai::context` (the API builder's conversation) | `TRANSCRIPT_VERSION` = 2 (`{version, deep, history}`; a version-1 transcript counts as Deep) | read as before; one without `deep` is resumed only in Deep | skipped when resuming (see [Newer files](#newer-files)) |
| `<project>/app/mechanics.json` | `engine::mechanics` (written by the builder, read by `MechanicsCheck`) | `MECHANICS_VERSION` = 1 (`version`; missing = 1) | — | the check fails and says so |
| `<project>/checks/round-N/self-test.json` | `engine::self_test` (written by the built game's `--self-test`, read by `SelfTestCheck`) | 1 (`version`; missing = 1) | — | the check fails and says so |
| `<project>/usage.json` | `engine::workspace` (`ProjectUsage`; written by builds and questions) | `USAGE_VERSION` = 4 (`version`; missing = 0; 4 adds the build attempt a `last_run` tally belongs to (`last_run.attempt`) and `last_attempt`, so a build that reads up to 3 refuses it instead of saving the tally without its attempt; 3 adds `last_run`, the latest build run's tally, so a build that reads up to 2 refuses it instead of saving it without the run; 2 adds `restarted`, so a build that reads up to 1 refuses a restarted record instead of saving it without the mark) | brought forward, saved as current; a version-1 record without `restarted` migrates as `false`, one that has it keeps it; an older record has no `last_run`, and one from before version 4 has attempt id 0, which no live run matches; absent `tokens_incomplete` means no missing token counts were recorded | read as far as its fields are known, never written over |
| `<project>/inbox/spending-holds.json` | `ai::rebuild::ledger` (written only under the OS lock on `<project>/inbox/spending.lock`, by builds' own agent loops) | `LEDGER_VERSION` = 1 (`{version, holds}`; each hold has `id`, `owner` (the build run), `pid`, `at_ms`, `usd`, `settled` and `unknown`) | — (an absent file holds nothing) | unreadable, malformed and newer ledgers are left as they are, and a build with a spending limit stops and asks before its next request |
| `<project>/questions.json` | `engine::questions` (`AskedQuestion`, written by `rebuild_question_ask`) | `QUESTIONS_VERSION` = 1 (`{version, items}`) | read as before | read as far as its fields are known |
| `<project>/pinned/<n>/pin.json` | `engine::pins` (`Pin`) | `PIN_VERSION` = 3 (`version`; missing = 1, any other value that is not a whole number is refused; 2 records the selected program for a copied direct launch; 3 marks a website's pin, `site`) | brought forward | read as far as its fields are known, never written over (renaming is refused) |
| `<project>/pinned/<n>/site-address.json` | `engine::pins::site_address` | 1 (`version`, `port`, `owner`, all required) | an absent file takes and saves an address on first open, including for existing website pins | opening is refused; the file and address are left unchanged |
| `<config>/pin-sites/ports.json` | `engine::pins::site_address` | 1 (`version`, `owners`, all required; port to owner identity) | an absent file starts the configuration's address history | opening is refused; the history is left unchanged |
| `<folder>/standin.json` | `engine::tools::standin_tools` (`analysis::standin::StandIn`; written only by `web_standin_build`) | `STANDIN_VERSION` = 2 (`version`, required; 2 adds each sample's place in the recording, `order`, and `write` for an answer to a write; a version-1 file has neither: its answers replay in turn, and a write gets each one once) | brought forward | refused, with "update Craft Anything", and never written over |
| `<folder>/craft-pseudocode-export.json` | `engine::tools::program_facts_tools` (`ExportState`; written by `native_source_folder_write`) | `EXPORT_STATE_VERSION` = 2 (`version`, required; 2 records the source of each function) | version 1 records migrate as built-in code, preserving completed files | refused and never written over |
| `<project>/feed.json` | `engine::feed` (written by the run and answer clients) | `FEED_VERSION` = 6 (`{version, items}`; a bare list = 0; 4 adds `PlanDismissed`; 5 stops open steps at a run's end; 6 adds optional `Ask.submission` delivery identity) | older answers retain their legacy meaning with no submission identity; saved as current | never written over; the conversation is rebuilt from the project for display |
| `<project>/inbox/<id>.delivery.json` | `engine::inbox::delivery` (written while holding the request's sidecar OS lock) | `format = "craft-anything-inbox-delivery"`, `version = 1`; request id, submission hash, answer hash and `staged`/`delivered` state | absent means no receipt, not proof of delivery | unsupported, malformed, linked, non-regular and oversized records are preserved and the submission is refused |

A saved `User` message with pictures is `{text, pictures: [paths]}`, where the pictures are the
copies in the project's `attachments/`; one without pictures stays the plain string earlier
versions wrote.

Other JSON in a project (`assets.json`, `inbox/` except `build-progress.json`, `queued-request.json`, `spending-holds.json` and `*.delivery.json`, `checks/`,
evidence records) has no version yet; add one the first time its shape changes.

## Pinned website addresses

A website pin saves its first loopback port separately from `pin.json`, so renaming it keeps its
address. Opening it again binds exactly that port. An occupied port is reported as unavailable;
the pin never silently changes origin. A stopped pin releases its listener. On Unix, finished
HTTP connections do not prevent an immediate reopen; other platforms keep their normal socket
binding rules and may need to wait for connections to close.

The configuration's port history prevents another pin from inheriting an older pin's browser
storage, including after that pin is deleted. It retains a small owner identity for each allocated
port, not a socket or the pin's files. Exhaustion is an error, not permission to reuse an origin.
Each saved record must be a regular file of at most 8 MiB, with a supported whole-number version,
nonzero ports and 64-digit hexadecimal owner identities. Unreadable, malformed, linked or newer
records are left unchanged and opening fails.

An OS file lock at `pinned/.site-locks/<n>.lock` covers a website pin's serving lifetime and deletion;
the listener closes before the lock is released. A separate `<config>/pin-sites/ports.lock`
serializes address allocation. These lock files remain in place so concurrent sessions share one
lock identity. The registry and pin record are atomically replaced before requests are served.
A failed pin-record save rolls back its unused allocation when possible. A process interrupted
between the two writes, or a failed rollback, can leave a conservative unused reservation; it does
not hand that origin to another pin. This is not a transaction across both files.

The queued request keeps the person's words, attachment paths and original request time, not a
builder choice, mode, run budget or queue position. The next manual start restores it when no
new message was supplied. Version 3 requires the original `asked` time, including its subsecond
precision. Versions 1 and 2 lacked it and conservatively use the Unix epoch, so restarting cannot
make an old request clear a later timestamped Ghidra stop. A new explicit message keeps its own
request time. The file is capped at 16 MiB; malformed, oversized, unreadable and newer records are
never treated as an absent request or overwritten. Reading does not consume it. Starting a
worker removes the matching saved record; a failed start or a pause leaves it for retry. This
backup does not provide exactly-once delivery across a crash after the worker has started.

## Stand-in cached responses

Version 1 stand-in files retain a recorded 304 when no usable cached body was saved. Those samples
remain in the file for diagnostics, but replay skips them within the best matching path, query and
operation group. If that group has no usable answer, it reports `cached_body_unavailable` instead
of sending a bare 304 to a fresh client. A usable cached body is still stored and replayed as a 200
with `was_not_modified: true`. This interpretation also applies to existing v1 files; the persisted
shape and version are unchanged.

## Resumable pseudo-C exports

Version 2 records each function's `source`: its decompiler (`engine`), the returned function's
`entry` in the built-in address space, and `engine_entry` when Ghidra loaded the program elsewhere.
The engine version and selected language are kept when known. The map key and file name use the
requested entry, so a returned containing function cannot change the resume key. `structured` is
null when the decompiler does not report that property.

Version 1 used only the built-in lifter. Its migration records that source for each function and
keeps its `structured` flag. Existing code files are left alone: later runs can finish the same
folder with Ghidra, with each old and new file still attributed to the engine that wrote it.
The state records what was written; completion and source counts check which files still exist.
A missing file counts as unfinished even when a call's writing budget is zero.

The state must be a regular file of at most 256 MiB. Broken, unrecognised and newer states are
refused before files are written. The generated schema is
[`pseudocode-export.schema.json`](schemas/pseudocode-export.schema.json).

## Damaged project conversations

`feed.json` reads accept regular files up to 64 MiB. Missing files use the project's manifest
history. An unreadable, oversized or newer file stays untouched: the writer keeps that failed
read and cannot save fallback history over it, even if the file becomes readable during a run.
Reopening the project starts a new read.

Readable bytes that are not a supported feed use the manifest history with a notice. Before
replacing them, a save creates a new file in the project's `feed-recovery/` folder, writes the
exact original bytes and syncs the copy (and, on Unix, its parent folders). It neither replaces
nor deletes existing recovery files. The saved notice names the complete copy; a failed copy
leaves `feed.json` unchanged and reports the failure. If those damaged bytes changed since the
writer loaded them, saving asks the person to reopen instead. Ordinary later saves do not make
new copies. Damaged-byte preservation itself does not change the item shape; version 6 adds the
separate reply-delivery identity described below.

## Inbox reply delivery

A recorded reply opens its existing `<id>.request.json` and reserves `<id>.request.lock` with
an OS file lock, writes a `staged` receipt, saves the shown words and submission identity in
`feed.json`, then publishes `<id>.answer.json`. A failed save returns before publication. A
failure that leaves no published answer keeps the saved words and pending question; a later
changed reply can replace that pending submission. If the answer write succeeds but the
following inbox sync fails, the answer is already visible: an exact retry retries the sync,
and a changed reply is refused.
The identity is SHA-256 of the JSON tuple `(request id, complete Answer, shown words)`, and a
separate SHA-256 binds the canonical serialized `Answer`. Equal shown words with different
approval choices therefore remain different submissions. Receipt reads are capped at 4 KiB;
request writes and bounded reads are capped at 1 MiB. Answer reads and
serialization are capped at 64 MiB; oversized answers fail before staging or persistence.
Submission hashes stream the canonical JSON without allocating another copy of a reply.
An observer that does not hold the reservation pairs an answer only with a receipt identity
that agrees before and after its read. A changing identity is retried a bounded number of
times, so a changed retry cannot borrow an older staged submission's identity.

The waiter takes the same sidecar lock before either consuming an answer or withdrawing the
question. An accepted save finishes before cancellation: a published answer wins, while a
failed save lets cancellation withdraw the request. Answer/receipt identity mismatches,
invalid receipt content or file shape, unsupported receipt versions and size-limit failures
end the wait immediately. Potentially transient file-access failures (`FileError` or `NoPermission`,
including Windows sharing violations) get a separate two-second consecutive retry budget,
bounded also by cancellation and the ask deadline. A healthy pending read clears that short
budget, not the ask deadline. When an unreadable wait ends, the request is withdrawn before
the error returns; its answer and receipt bytes are preserved for recovery. A failed
withdrawal is reported as such, with no claim that the request ended.

The receipt's `delivered` state is retained proof of publication, not acknowledgement that an
agent received the answer. A readable matching answer already supplies that proof while its
receipt is still `staged`. Before handing the answer to its caller, the waiter confirms and
syncs the receipt, then removes or tombstones the request. Potentially transient finalization
access failures get a separate two-second budget inside that same active wait, bounded also
by cancellation and the ask deadline. Between attempts the waiter releases the reservation
and re-reads the answer and receipt; a successful read does not reset this finalization budget.
The question and approval tools do not need to issue a second wait for a transient failure.
A permanent failure, or an exhausted finalization budget, returns an error without handing
out an answer. Publication evidence is retained, and the error identifies the original inbox
ID. If the request remains live, an inbox caller can retry that same ID after access is
restored; asking the question or approval tool again creates a new request and does not
resume this saved answer. Changed replies remain refused. The request is not retired ahead
of confirmation, because a failed
confirmation would otherwise leave no live request for that recovery. If withdrawal reports
an error after making the request absent or empty (for example, a tombstone sync failure),
the waiter checks that terminal state again while holding its reservation, logs the failure,
and returns the answer once; a later wait cannot recover it from the ended request.
This guarantees the runtime handoff; it does not establish crash-atomic acknowledgement or
durability for a failed sync.
A successful wait removes or tombstones its request before returning the answer, so later waits
cannot hand out that answer again even if answer-file cleanup fails. On Unix, receipt
publication and saved-feed replacement sync their parent directories. A retry of the exact
published submission succeeds without repeating persistence, including after consumption.
A different payload is refused once published.

The request data stays readable while the separate coordination file is locked, including
on Windows. Listing requests never acquires that lock, so persistence can call back into
feed loading without waiting on its own reservation. Older pending requests acquire a
sidecar on first use. Every holder rechecks the immutable request after acquiring the lock.
Terminal cleanup removes or tombstones the request before removing its sidecar; request IDs
are never reused, so neither a previously opened handle nor a recreated sidecar can revive
an ended question. A failed cleanup may leave an unused sidecar, which the owned inbox keeps.

Confirmed receipts are deliberately retained as delivery tombstones after consumption: their
identity and answer hash distinguish an exact retry from a changed reply after both request
and answer files are gone. Expiring them on a timer would break that retry guarantee. Each
receipt is capped at 4 KiB and contains no copy of the reply text. They remain with this
project's history and are removed with its owned inbox when the project is deleted; there is
no age-based background cleanup. Unknown or malformed receipt files are left unchanged.
Staged receipts referenced by saved feed rows are retained too: their current submission
identity lets a stale writer distinguish its older reply from a later saved, unpublished
reply. Removing that evidence on withdrawal would break the merge decision and could leave
the newer words unprotected. Both states follow the owned inbox's project lifetime.

Display readers project a clone of saved or live writer data on a worker. A receipt-bound row
is shown answered only when its identity matches the readable answer or confirmed receipt.
Otherwise its words remain visible with pending-delivery guidance and a still-waiting question
remains answerable. Version 5 and earlier rows have no identity and keep their legacy meaning.
Only an absent request entry or an empty withdrawal tombstone proves that a question ended;
an unreadable request is not treated as withdrawal. Before projecting a terminal request as
withdrawn, the reader rechecks its delivery receipt to preserve concurrent confirmation.
Projection notices are translated by the UI before literal question and reply values are
inserted; CLI and MCP keep their English wording. They are not written back into the conversation. UI reply writes also run on a
worker; a failed submission keeps the typed draft.

Every save of `<project>/craft.json` holds `<project>/inbox/craft.lock` from its reread of the
file to its write, so no other save that takes the lock can land between them. The lock is
owner-only on Unix; on Windows it inherits the permissions of the inbox it lives in. A save that
cannot take the lock within two seconds reports that another writer is saving the project and
writes nothing. The lock is a leaf: no feed or request lock is taken while it is held. It lives
inside the project's already-reserved `inbox/`, not at the root, so a save never opens or locks a
file the person already has named `craft.lock` (a copy still carries it as app content); an
existing project gets the inbox and the lock on its next save. A file system that cannot lock
files fails the save with its file-system error, as the feed lock does, so a project on such a
drive can't be saved at all; that is a recorded choice, not a fallback to an unlocked write.
Saving does not remove the lock file; copies exclude the inbox and
ordinary deletion removes it with the other records, while a root-level `craft.lock` stays the
person's file. Stable lock identity is guaranteed during normal saves only; coordinating
concurrent project deletion, recreation and copying with these identities remains the separate
project-lifecycle change.

Every feed save holds the permanent regular `<project>/inbox/feed.lock` (owner-only on Unix; on
Windows it inherits the inbox's permissions), rereads the latest feed, and keeps receipt-bound
replies and error notices (a failed "always" save) that other writers saved. A live run doesn't
reload those error notices; they appear when the conversation is next read (live refresh is a
separate UI change). Lock ordering is
request then feed; saving never takes a request lock. Competing submitters or feed writers
report a busy error after two seconds. An absent inbox is created only under an existing
project root, without creating ancestors; a linked or non-directory inbox is refused. Saving
does not remove the lock file. The inbox was already reserved by older project versions:
copies exclude it, and ordinary deletion removes it with the other records. A root-level
`feed.lock` remains the person's app content, including during copying and deletion. Stable
lock identity is guaranteed during normal feed operations only;
coordinating concurrent project deletion, recreation and copying with these identities remains
the separate project-lifecycle change.

Every save of `usage.json` takes the OS lock on `inbox/usage.lock` (waiting up to two seconds,
as `craft.json`'s save does) across its read, change and replacement. The lock serializes
individual saves, so a writer in another process that takes the same lock can't lose the change
it makes. It doesn't protect who owns the latest run's tally: when the lock is free, another
attempt using the same lock can clear or replace `last_run` — a direct start clears it before it
can be refused, and a new run replaces it with its first turn — and the next save follows what is
there. Coordinating which process owns a project's run is the separate R2.9 build lock. The
guarantee also holds only when every writer participates: an older Craft Anything, or another
program that replaces the file without this lock, can still lose a concurrent change, so stop
older instances before relying on it. A question's reported cost is saved the same way, with up
to three tries at the lock; when it still can't be saved, the answer is returned with
`usage_not_kept` saying why, so a short total is known rather than silently wrong.

A reset that sets an unreadable record aside starts the new record's attempt id at the highest
of the ids the old record and its set-aside predecessor showed and the current time, so a live
tally from before the reset normally can't match a new attempt. The time is a fallback, not a
uniqueness guarantee: an unreadable old record gives no ids back, and a clock that moves
backwards can reuse an earlier id, in which case the UI can keep an earlier live tally when the
project is reopened.

### The spending ledger

`inbox/spending-holds.json` holds what requests under way have reserved against the project's
spending limit (R5.3). Before Craft Anything's own agent loop sends a request billed to an API key
(a builder step, a summary that makes room, a retry), it takes the lock on `inbox/spending.lock`
(waiting up to two seconds, as the feed's lock does), reads `usage.json` and the ledger, and
reserves the request's worst case: its estimated input at the dearer of the input and cache-write
prices plus every output token it may write. A request that could take what API keys were billed
and what is reserved past the limit isn't sent. A reservation is then settled one of two ways.
At a known cost: what the answer cost, or nothing for a request the service turned away with an
error status (a rate limit, a refused key, a server error; not a 408 or 504, after which the model
may still have run) or never got (no connection made); it leaves the ledger, under the same lock,
once the turn's cost is saved in `usage.json` (when the saved report carries no cost, because
another of the turn's requests had no price, it is kept, `unknown` set, as below). At its worst
case, with `unknown` set, when what it cost can't be known (an answer cut off, a wait that ran out
after the request was sent, a stop): no turn's report includes that cost, so it stays until the
build run that made it ends. A request is held at the output bound it is sent with; on a service
that refuses both of the OpenAI-compatible bound fields (`max_tokens`, `max_completion_tokens`),
or silently ignores the one it is sent, a longer answer can go over what was held by the
difference, which is counted when it is settled. A coding agent that
takes a cap of its own (Claude Code) is given what is left, and that is held here for its turn
the same way, settled at the cost the turn reports (kept, `unknown` set, when it reports none).
A build run that ends takes all its reservations with it. A process's own reservations count while its
run is alive there; another process's count for two hours after that process last changed the
ledger (each change confirms its live runs' reservations), so one a process that ended left
behind lapses then. The file and its lock live in the owned inbox, so copies exclude them and
deleting a project removes them, and a builder's shell command that names either is judged as a
change to the project's records.

## Newer files

Craft Anything does not migrate newer files backward when reading them. What happens when saving
depends on the format. `craft.json` and `config.toml` are still read as far as their fields are known,
so the person can see their project or keep their settings; every save returns a `ToolError` that
says to update Craft Anything. A newer `craft.json` whose fields can't be read at all is refused the
same way, and a newer `config.toml` that can't be read gives defaults without touching the file.
A newer `.cany` is refused outright: its evidence layout may have changed in ways we can't
see.

The API builder skips newer transcripts when resuming and leaves the file in place. If a fresh
build later saves a transcript to the same path, it replaces the existing file.

A file that can't be parsed is not "newer": `config.toml` is set aside as `config.toml.broken` and
defaults are used; an unreadable `craft.json` gives a plain-English error when opened and is left
out of the project list. A save from a copy read earlier (a running build's) is refused while the
file can't be read, so it is never written over; a project with no `craft.json` yet is written.

## Adding a migration step

1. Bump the version constant (`MANIFEST_VERSION`, `SETTINGS_VERSION` or `FORMAT_VERSION`).
2. Append one function to the matching steps list (`MANIFEST_STEPS`, `SETTINGS_STEPS`,
   `FORMAT_STEPS`). It takes the raw document from version n to n + 1: rename, move or fill keys.
   Return `Err` with a plain-English reason when it can't. A compile-time assertion fails if the
   list and the constant disagree.
3. Add a test that reads a literal sample of the old file (keep the existing samples; old files
   must keep loading forever).
4. For `craft.json`, `inbox/build-progress.json`, `mechanics.json`, `self-test.json` and `craft-pseudocode-export.json`, run `cargo xtask schemas` and commit `docs/schemas/`.
   `cargo xtask schemas --check` (and an engine test) fail when the published schema is stale.
