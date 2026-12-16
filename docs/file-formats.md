# File formats

The table below lists the files that carry a Craft Anything format version and how older and newer
versions are handled. When a file has migration steps, Craft Anything parses it into raw JSON or
TOML, runs the steps up to the current version, then decodes it into Rust types. The step runner
is `crates/engine/src/versioned.rs`.

| File | Owner | Current version | Older files | Newer files |
|---|---|---|---|---|
| `<project>/craft.json` | `engine::workspace` (`Manifest`) | `MANIFEST_VERSION` = 11 (`version`; missing = 0; 3 adds `approvals`, 4 adds the saved builder session's mode `agent_session_deep`, 5 adds the current capture's mode `capture_deep`, 6 adds the toolchain a move to another language was confirmed with, `toolchain`, 7 adds the optional website-language choice `website_language`, 8 adds the build spending limit `build_budget_usd` (none for an older project), 9 adds the project's own command time limit `command_limit_minutes` (none for an older project, which uses the one in Settings), 10 adds what the next build first tells about the build limits `limits_to_tell` (`new` for a project made by the app, CLI or MCP; an older project migrates as `changed`, so its next build says once that the limits changed), 11 adds the optional immutable project `generation` without changing older fields; a version-3 session and a version-4 capture migrate as Deep) | brought forward, saved as current | opened read-only: saving is refused, also by a build that read the file before a newer one brought it forward (builds before version 6 don't check this, so close them before running a newer one on the same project) |
| `<project>/inbox/project-lifecycle.json` | `engine::workspace::lifecycle` (under the permanent `inbox/project.lock`) | `kind = "craft-anything-project-lifecycle"`, `version = 1`; generation, original creation time, `app_in_root` and `preparing`/`active`/`terminal` state | only a legacy manifest without a generation can initialize a missing record on its first mutation; reads do not create it | unknown, malformed, linked or non-regular records are preserved and writes are refused |
| `<project>/inbox/build-progress.json` | `engine::workspace::progress` (`BuildProgress`; written only by the rebuild run) | `BUILD_PROGRESS_VERSION` = 2 (`version`; missing = 0; 2 adds `checked`, the round kept while nothing it looked at changes) | brought forward; an absent file starts with no counted turns | the build stops and the record is left unchanged |
| `<project>/inbox/queued-request.json` | `ai::rebuild::queued_request` (`QueuedRequest`; written before a run joins the queue) | 5 (`version`, required; `message` and original request time `asked`, optional `shown`, `shown_pictures` and `carried_notes` defaulting to empty lists; optional `feed_display` distinguishes new feed material from instructions already displayed; required nonempty `request_parts` preserves each request or note's time, words, settings display, pictures and feed display; schema derived from the record type) | version 1 has no carried-note identities, so separately waiting notes are preserved; versions 1 and 2 have no request time and migrate with the Unix epoch; versions 1–3 display the original `shown` request; versions 1–4 migrate as one intact legacy part; an absent file means no queued request | the start stops and the record is left unchanged |
| `<project>/inbox/queued-request-starts/<snapshot>.json` | `ai::rebuild::queued_request` (under the permanent `inbox/queued-request.lock`) | 1 (`version` and `snapshot`; SHA-256 of canonical queued-request JSON; a single unchanged legacy part retains the normalized version-4 fingerprint, while new version-5 combinations include their dated parts) | absent means the saved snapshot has not been claimed by this protocol | unsupported, malformed, linked, non-regular and oversized receipts are preserved and the start or replacement is refused |
| `<project>/inbox/notes/<id>*.json` | `ai::rebuild::notes` | 1 (`version`; original `left` request, exact attached `questions` and `delivered` feed flag; optional `original` preserves a restored legacy identity independently of the runtime time; optional `returned` identifies a confirmed lost or empty turn's returned note; the filename records pending, prepared, submitting, accepted or hook-read ownership) | unversioned notes keep their original payload; missing questions and delivery metadata default to empty and false; absent `original` uses `returned` when present; absent `returned` does not establish a confirmed return | recovery stops without changing the files; hooks leave them unclaimed |
| `<project>/inbox/notes/accepted/<identity>.json` | `ai::rebuild::notes` | 1 (`version` and `identity`; SHA-256 of canonical JSON for the complete carried note: numeric id, original text, shown text, pictures and optional original time) | absent means no acceptance evidence at this identity; an existing submitting record still prevents automatic replay; full-payload `<id>.accepted.json` records remain readable | an unsupported, malformed, linked, non-regular or oversized referenced receipt is preserved and recovery or submission is refused |
| `<project>/inbox/notes/withdrawn/<identity>.json` | `ai::rebuild::notes` | 1 (`version` and `identity`; the same complete carried-note fingerprint as acceptance, recording successful withdrawal rather than delivery) | absent means no withdrawal evidence for this identity; a fresh memory-only request remains usable | an unsupported, malformed, linked, non-regular or oversized referenced receipt is preserved and withdrawal, recovery or submission is refused |
| `config.toml` (`settings::config_dir()`) | `engine::settings` (`Settings`) | `SETTINGS_VERSION` = 3 (`version`; missing = 0; 2 moved `[engines.ghidra] enabled` to `deep_mode`, 3 added `project_folders` and `existing_files`) | brought forward | loaded, never saved over |
| `<name>.cany/project.toml` | `engine::project` (`ProjectMeta`) | `FORMAT_VERSION` = 1 (`format_version`, required) | brought forward | refused, with "update Craft Anything" |
| `<project>/transcript.json` | `ai::context` (the API builder's conversation) | `TRANSCRIPT_VERSION` = 2 (`{version, deep, history}`; a version-1 transcript counts as Deep) | read as before; one without `deep` is resumed only in Deep | skipped when resuming (see [Newer files](#newer-files)) |
| `<project>/app/mechanics.json` | `engine::mechanics` (written by the builder, read by `MechanicsCheck`) | `MECHANICS_VERSION` = 1 (`version`; missing = 1) | — | the check fails and says so |
| `<project>/checks/round-N/self-test.json` | `engine::self_test` (written by the built game's `--self-test`, read by `SelfTestCheck`) | 1 (`version`; missing = 1) | — | the check fails and says so |
| `<project>/usage.json` | `engine::workspace` (`ProjectUsage`; written by builds and questions) | `USAGE_VERSION` = 4 (`version`; missing = 0; 4 adds the build attempt a `last_run` tally belongs to (`last_run.attempt`) and `last_attempt`, so a build that reads up to 3 refuses it instead of saving the tally without its attempt; 3 adds `last_run`, the latest build run's tally, so a build that reads up to 2 refuses it instead of saving it without the run; 2 adds `restarted`, so a build that reads up to 1 refuses a restarted record instead of saving it without the mark) | brought forward, saved as current; a version-1 record without `restarted` migrates as `false`, one that has it keeps it; an older record has no `last_run`, and one from before version 4 has attempt id 0, which no live run matches; absent `tokens_incomplete` means no missing token counts were recorded | read as far as its fields are known, never written over |
| `<project>/inbox/spending-holds.json` | `ai::rebuild::ledger` (written only under the OS lock on `<project>/inbox/spending.lock`, by builds' own agent loops) | `LEDGER_VERSION` = 1 (`{version, holds}`; each hold has `id`, `owner` (the build run), `pid`, `at_ms`, `usd`, `settled` and `unknown`) | — (an absent file holds nothing) | unreadable, malformed and newer ledgers are left as they are, and a build with a spending limit stops and asks before its next request |
| `<project>/questions.json` | `engine::questions` (`AskedQuestion`, written by `rebuild_question_ask`) | `QUESTIONS_VERSION` = 1 (`{version, items}`) | read as before | read as far as its fields are known |
| `<project>/pinned/<n>/pin.json` | `engine::pins` (`Pin`) | `PIN_VERSION` = 3 (`version`; missing = 1, any other value that is not a whole number is refused; 2 records the selected program for a copied direct launch; 3 marks a website's pin, `site`) | brought forward | read as far as its fields are known, never written over (renaming is refused) |
| `<folder>/standin.json` | `engine::tools::standin_tools` (`analysis::standin::StandIn`; written only by `web_standin_build`) | `STANDIN_VERSION` = 2 (`version`, required; 2 adds each sample's place in the recording, `order`, and `write` for an answer to a write; a version-1 file has neither: its answers replay in turn, and a write gets each one once) | brought forward | refused, with "update Craft Anything", and never written over |
| `<folder>/craft-pseudocode-export.json` | `engine::tools::program_facts_tools` (`ExportState`; written by `native_source_folder_write`) | `EXPORT_STATE_VERSION` = 2 (`version`, required; 2 records the source of each function) | version 1 records migrate as built-in code, preserving completed files | refused and never written over |
| `<project>/feed.json` | `engine::feed` (written by the run and answer clients) | `FEED_VERSION` = 6 (`{version, items}`; a bare list = 0; 4 adds `PlanDismissed`; 5 stops open steps at a run's end; 6 adds optional `Ask.submission` delivery identity) | older answers retain their legacy meaning with no submission identity; saved as current | never written over; the conversation is rebuilt from the project for display |
| `<project>/inbox/<id>.delivery.json` | `engine::inbox::delivery` (written while holding the request's sidecar OS lock) | `format = "craft-anything-inbox-delivery"`, `version = 1`; request id, submission hash, answer hash and `staged`/`delivered` state | absent means no receipt, not proof of delivery | unsupported, malformed, linked, non-regular and oversized records are preserved and the submission is refused |

A saved `User` message with pictures is `{text, pictures: [paths]}`, where the pictures are the
copies in the project's `attachments/`; one without pictures stays the plain string earlier
versions wrote.

Other JSON in a project (`assets.json`, `inbox/` except `build-progress.json`, `queued-request.json`, `queued-request-starts/`, `project-lifecycle.json`, `notes/`, `spending-holds.json` and `*.delivery.json`, `checks/`,
evidence records) has no version yet; add one the first time its shape changes.

The queued request keeps the person's words, attachment paths and original request time, not a
builder choice, mode, run budget or queue position. The next manual start restores it when no
new message was supplied. Version 3 requires the original `asked` time, including its subsecond
precision. Versions 1 and 2 lacked it and conservatively use the Unix epoch, so restarting cannot
make an old request clear a later timestamped Ghidra stop. A new explicit message keeps its own
request time. The file is capped at 16 MiB; malformed, oversized, unreadable and newer records are
never treated as an absent request or overwritten. Reading does not consume it. A paused queue
keeps its backup for retry. Starting a saved snapshot first records its durable start receipt,
then calls the worker starter. A successful start removes only the matching backup. The receipt
remains even after that cleanup: a second window that already read the same snapshot cannot
start it again, and a copy delaying cleanup cannot make the residual backup replayable. A newer
saved request has a different snapshot and is preserved when the older run starts or finishes.
A confirmed starter error removes its receipt so the backup can be retried. If that rollback
cannot be saved, the error explains that the marker remains and automatic replay is blocked.
Receipt and backup changes hold the captured project's lifecycle reservation and a separate
stable queue lock, which serializes cooperating windows; neither lock file is removed or replaced.
Before Continue saves or immediately starts a request, it compares the complete unstarted backup
with the request it restored under that same lock. A removed or replaced request, including
equal words with different saved metadata, is left unchanged and Continue reports the conflict
before joining the queue, recording a start receipt or invoking the starter. A receipt is written
before the starter runs, so a residual backup beside it cannot prove whether the worker started.
An implicit Continue reports that unresolved claim and preserves both records without launching
another build or silently omitting the saved instructions. A genuinely new explicit message can
intentionally replace the backup while preserving the earlier receipt's replay barrier.
An already committed queue entry keeps its own snapshot and may start while preserving a newer backup.
The version-1 receipt fingerprint keeps the normalized version-4 record for a single unchanged
legacy part, including its original request time. It omits `request_parts` and fixes `version`
to 4 for that projection, including after the same request is saved in version 5. New version-5
requests and combinations use their complete normalized version-5 record, so distinct original
part times and display decisions remain part of their identity. Future queued-request migrations
must preserve or migrate those fingerprint mappings, so an old residual backup cannot acquire
a new identity and replay. This protocol prevents local
restarts of a saved snapshot; it does not establish provider delivery or exactly-once execution
across a process crash after claiming the snapshot.
Version 4 keeps an optional `feed_display` object with `shown` and `pictures`. An absent object
uses the original display; an object whose `shown` is null adds no new feed row. Retained notes
that were already displayed still reach the builder and project-settings logic, while a new
explicit request keeps its own row even if its words match a prior note.
Version 5 retains a nonempty `request_parts` list. Each part has `kind` (`request`, `note` or
`legacy`), its original `asked`, optional `message` and `shown`, `shown_pictures` (default empty)
and `feed_display` (default null). Parts render in their saved order. Continue inserts new notes
using their original times while retaining the precedence of an earlier explicit request;
a new explicit request follows all notes it adopts. The aggregate message, settings and feed
metadata must agree with the parts, or loading stops without changing the file. Versions 1–4
preserve their whole aggregate as one legacy part: already lost boundaries and timestamps are
not inferred from the text. The 16 MiB limit covers the complete record, including its parts.
Requeueing an unchanged, valid legacy request reuses its original file after validating the
current backup and start receipts under the request lock. Migration alone need not rewrite
that file with duplicated aggregate and part text. New or changed records still obey the
complete-record limit.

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
person's file. The lifecycle reservation is taken before this manifest lock, so deletion and replacement cannot change its owner during a save.

Every feed save holds the permanent owner-only regular `<project>/inbox/feed.lock`, rereads the
latest feed, and keeps receipt-bound replies saved by other request writers. Lock ordering is
project lifecycle reservation, request, then feed; saving never takes a request lock. A live
reply takes its in-memory feed mutex before those locks. Compound operations pass their
existing reservation into feed reads and saves rather than acquiring it again. Competing
submitters or feed writers report a busy error after two seconds. A linked or non-directory
inbox is refused. Saving does not remove the lock file. Copies exclude the inbox, and deletion
removes its payload while retaining the project reservation described below. A root-level
`feed.lock` remains the person's app content, including during copying and deletion.

## Project creation, copying and deletion

New projects have a random 128-bit hexadecimal `generation` in version-11 `craft.json`. A copy
gets its own generation and publishes its manifest only after copying app, reference and
capture payloads. Activation of the separate reservation record follows the manifest write.
An interrupted copy without a manifest remains an unpublished `preparing` reservation; a
later creator refuses to take over those partial files. If publication stops after writing
the manifest but before activation, the project remains readable and can be deleted, but
normal writes are refused.

The OS lock is the permanent regular `inbox/project.lock`; the lifecycle JSON is a separate
file so Windows readers never reopen locked data to read its contents. Creation, copying,
manifest mutations and deletion hold the lock exclusively. Short feed, inbox, note, activity,
transcript and attachment operations hold it shared. Normal acquisition is bounded by two
seconds. An active question waiter retries this temporary contention while checking its
cancellation and actual question deadline. A short copy-lock timeout does not end the wait.
If cancellation or the question deadline prevents acquiring the reservation to withdraw the
question, it returns an explicit error without handing out an answer or changing the request.
An already accepted answer holds a shared reservation, so the waiter can still reach its
request lock and let that acceptance finish before withdrawing.

An operation on a nested project first reserves existing project ancestors shared, in
root-to-leaf order. Before changing its terminal record or payloads, a deletion also reserves
existing descendant projects in the paths it will remove. This covers a child operation that
started before an ancestor became a project. A blocked descendant leaves the parent's
record and payloads unchanged. The checks do not reserve a future descendant that has not
yet published a project manifest or coordination metadata, or an external process's namespace
changes. An unrelated `inbox/project.lock` alone does not make an app directory a project;
recognized project metadata or a lifecycle record is required.

Discovering a legacy descendant without coordination files does not create an inbox, lock
file or active record. The scan locks its existing `craft.json` exclusively; a first legacy
writer holds that manifest shared until it has acquired the permanent project lock. If the
scan finds that the writer has established the permanent lock, it releases the manifest
before waiting on that lock, so the writer can continue reading its manifest on Windows.

Deletion then marks the original generation terminal, cleans owned payloads, and
removes `craft.json` after successful cleanup. A cleanup error keeps the manifest readable;
only deletion of that same incarnation may continue. Successful deletion deliberately leaves
the small `inbox/project.lock` and `inbox/project-lifecycle.json` shell. Recreating in that
folder reuses the same lock inode only after validating a terminal record, absence of the
old manifest and owned payloads, and no extra inbox entries. Unknown inboxes and unfinished
creations are not empty destinations. Personal app files, including an existing root
`feed.lock`, are preserved; reusing a folder containing them still requires choosing Edit
or Start from. Ancestor coordination reuses each existing project's inbox lock, with the
existing manifest coordinating the first legacy reservation. No additional directory-wide
or per-user global lock file is created.

A Workspace retains its original directory handle as well as its generation. Loaded feeds,
inboxes, activity writers, usage clocks, queued notes and API conversations carry that
original identity; saving does not reopen the path to claim whichever project is there now.
An attached investigation's evidence, unknowns and annotations use its captured project
owner through the whole write. An unrelated inbox's identity error does not prevent a
standalone investigation from saving, including another `.cany` store inside the same
workspace. Implicit inbox ownership covers only its `investigation.cany` store and aliases;
callers can still explicitly bind an investigation to its captured owner.
Local MCP commands and notes hooks also carry the expected generation, so a command prepared
by an old run cannot attach to a cooperating replacement created before the command starts.
Legacy manifests keep `generation = None` on ordinary saves. Their held directory identity
and original creation time remain bound; a new creation always has a new generation.
Read/display paths validate the same identity before and after reading and create no
reservation metadata, including in a legacy folder that can only be read.
Live conversation delivery projection uses the captured workspace and canonical inbox,
even when its display alias disappears or changes target. It projects onto a temporary
copy and replaces the displayed items only after the original identity still checks out;
a replacement discovered during the read leaves the prior live snapshot intact. Taking a
builder self-check briefly reserves that same original project for its `.taken` marker,
then releases the reservation before running the potentially long check.
Within a run set, a new generation at the same canonical path has its own queue entry.
An obsolete running owner is asked to stop and retained while it drains; its completion
events, preview and unsent notes remain attached to that original identity. It continues
to count toward the parallel limit until it finishes. An obsolete queued owner reports
a failure under its captured identity without changing the replacement's records or
consuming the original saved request. Reads for a captured owner can still find its
retained run after the main path entry belongs to the replacement.
Live events also retain their run's start identity. A delayed completion from an earlier
run of the same project cannot stop a newer run's clock or collect its draft and notes.
Delayed usage still contributes to the window's session total. Queue failures retain the
displayed run context present when they occurred and are not treated as worker completions.

This coordinates processes implementing this protocol on filesystems that support these OS
locks. A process without access to the shared reservation fails rather than choosing another
lock. It does not make arbitrary external renames or file edits atomic, stop an older Craft
binary or an external builder from writing, or provide a crash-atomic filesystem transaction.
Target-tool I/O, whole-build ownership and attaching to another process's
running build remain separate concerns; the latter are tracked in
[PR #1972](https://github.com/storytold/craft-anything/pull/1972).

### Saved UI drafts

UI preferences retain the existing `unsent` map from project path to text. The optional
`unsent_identities` map records each draft's original canonical project root and nonempty
generation. After restart, only a matching generation may restore the text into an empty
prompt. Opening a replacement does not relabel an older saved draft with the new generation.
Drafts from older preferences, and legacy projects without a generation, keep their saved
text but are not restored automatically across a restart because their identity cannot be
proved. Same-session legacy drafts continue to use their retained live identity.
An optional `retained_project_drafts` array preserves additional drafts when different owners
share the same saved path. Each record keeps the path, text and optional durable identity;
the existing maps remain readable. Saving a replacement's text cannot displace the prior
generation's draft from the serialized preferences. Live owner handles and attached pictures
remain session-only and are not serialized into those retained records.

An optional `failed_project_messages` array separately retains the text of failed sends,
including when a newer draft occupies the same owner's prompt. Each record has the same
identity binding as a saved draft and restores only into that owner's empty prompt. Saving
the newer draft does not replace these recovery entries; consuming a recovered message
removes only that entry. Attachments retain their existing same-session lifetime.

### Pending notes during a run

A prepared follow-up prompt retains its note batch until the adapter accepts its submission.
Preparation, progress-save, preflight errors and local submission refusals restore that batch
ahead of later arrivals. Two confirmed empty builder attempts return their unreceived notes;
an empty attempt followed by a locally refused retry also returns them. An accepted retry
does not duplicate their delivery event.
Notes carried in a successor's initial request keep their prepared payload too, including a
payload retained only in the preceding run's memory. Their separate acceptance batch adds
neither duplicate words nor another feed row. A preflight failure or refused first submission
returns that batch before completion is published; an earlier extraction turn cannot consume
the builder's batch. If a hook already claimed a carried note, startup preserves its receipt and
refuses the stale combined request instead of recreating the note as a missing payload.
When a lost session requires a fresh conversation, the initial carried notes already present
in its message are not appended again. Later notes are appended normally; the complete batch
still participates in acceptance and recovery. If that fresh turn is empty, its retry keeps the
actual submitted prompt, including the later hook notes, and cannot reuse the consumed
fresh-session fallback. Without a fresh start, the original prompt is retried unchanged.
A failed batch submission attempts every
prepared-note rollback and reports all restoration failures together with the original error.
The local prompt moves `<id>.json` to `<id>.prompt.json`, then to `<id>.sending.json` before
calling the adapter. A confirmed local refusal restores the prepared record. Acceptance first
saves a version-1 receipt under `accepted/`, then moves the submitting record to
`<id>.accepted.json` before payload cleanup. The retained receipt identifies the complete
request, so reusing a numeric id for different words does not claim that new note was accepted.
Legacy carried notes without a time retain evidence for their original identity as well as
their runtime identity. The optional `original` field carries that provenance through later
restarts even for a note never submitted; it does not authorize retiring acceptance. The
separate `returned` field is preserved only from a confirmed return. Future migrations must
preserve that canonical fingerprint mapping.
The permanent sibling `inbox/notes.submission.lock` serializes short prompt ownership
transitions across workers holding shared project reservations. Checking acceptance and
claiming the submitting record happen under one OS lock; a second holder cannot submit an
already claimed or accepted note. Recovery, restaging and receipt transitions use the same
lock, so an older prepared snapshot cannot retire a new acceptance. The lock file is never
removed or replaced by note cleanup and is released before the adapter is invoked.
Pending-note publication, hook claiming, withdrawal and cleanup also hold this lock. Before
a confirmed return publishes or removes any payload, every existing pending, prepared, read
and submitting record must name that note's complete runtime or original identity. A different
or unreadable owner leaves all records untouched and keeps the failed return for reconciliation.
Ordinary note restaging cannot overwrite another identity's slot or retire its prepared record.
The receipt is capped at 4 KiB. Ordinary note cleanup retains these receipts. A later saved
request carrying an accepted identity is kept intact and refused, rather than extracting or
repeating words from its combined message. If an acceptance receipt cannot be written,
the submitting record remains, and recovery stops for reconciliation rather than replaying a
possibly accepted prompt. Every submission, including one without notes, holds the original
project's reservation through local acceptance and releases it before polling the turn.
A regular `*.read.json` marker proves delivery only when its complete `left` identity matches
the waiting note's runtime identity or its known original identity. A different note reusing
the numeric id does not remove the waiting note, publish its feed entry or apply its settings.
The matching receipt and its exact saved identity remain together through delayed bookkeeping;
the request does not return to the unsent queue or a finished run's next message.
Bookkeeping uses the answers stored in that receipt, even if another window attached them
after this window cached the same request. Only answers actually delivered are marked told.
The final no-prompt check still acknowledges claimed notes, including request settings and
Just-ask answers, before removing their markers. Busy acknowledgements remain separate from
unsent requests and can retry without repeating the prompt. A paused run keeps those receipts
and their exact answer identities; a later run finishes them before applying a newer request.
Before removing a completed hook acknowledgement, the original `left` identity is recorded
under `accepted/`; a missing original time stays missing. A legacy read marker without a
recoverable `left` identity stays in place instead of fabricating one from runtime data.
Acknowledgement compares the live receipt with the identity captured when delivery was
observed, under the same short submission lock used by a confirmed return. It records acceptance
and retires the marker only when those identities still match. A reused slot stays untouched.
An undated legacy receipt retains its missing time even when its in-memory display note uses
a runtime time; the display fallback cannot become the receipt's acceptance identity.
An explicitly lost or confirmed empty conversation saves returned notes as prepared records
with `delivered: true` and their original `returned` identity before retiring the corresponding
acceptance receipts, so they survive restart without a second feed row. Recovery can finish
that retirement if it was interrupted. Restaging preserves the original `returned` identity,
including a missing timestamp, until acceptance records both it and the runtime identity;
this also applies when no queued request supplied a carried identity. The display flag alone never establishes that an
accepted note was returned. They remain prepared, outside the hook's pending-file scan.
Recovery checks the complete carried batch for terminal states before moving any pending note.
A legitimate confirmed return keeps its existing authority to retire the corresponding
acceptance. If a later move fails, recovery attempts to restore every earlier pending-only
note's hook eligibility and reports any restoration failures while retaining their payloads.
Notes already prepared before that batch keep their prepared ownership.
A withdrawal checks its complete identity, lasting acceptance receipts and current ownership
under the same lock. A hook acknowledgement that already removed its read marker still proves
delivery through its receipt, so an absent payload alone cannot establish a successful withdrawal.
A successful withdrawal first saves version-1 evidence under `withdrawn/` for both the runtime
and any original legacy identity, then removes the matching waiting payload under the same
lock. This also covers a memory-only request already cached by another worker. A cached copy
cannot recreate a withdrawn request through a prepared prompt, queued recovery, restaging or
a later confirmed return. Withdrawal evidence is distinct from acceptance, is never retired
by confirmed-return cleanup, and is retained by ordinary note cleanup and failed legacy
recovery. Its 4 KiB limit and regular-file checks match acceptance receipts. Reusing a numeric
id with different words or a different original time creates a different identity and remains
allowed. Handover, prompt claims, confirmed returns and restaging validate that identity before
changing its payload or receipt.
Note payloads retain the earlier format's lack of a fixed size ceiling, including existing
large records and JSON escape expansion. Each ownership read is bounded by the opened regular
file's length and refuses a file that changes size while being read; the separate acceptance
and withdrawal proofs retain their 4 KiB limit.
Recovery also handles a withdrawal interrupted after the proof was saved but before the matching
waiting payload was removed. It verifies the slot owner and finishes that withdrawal without
blocking unrelated waiting notes. A queued snapshot carrying the withdrawn identity is still
refused, and the lasting withdrawal proof remains.
A command hook enumerates and validates its candidate notes before claiming any of them. A
missing notes directory means an empty inbox; directory, payload and ownership errors remain
errors. A matching prepared copy keeps ownership of the note, so the hook does not claim its
duplicate pending copy. A note with only a pending copy remains eligible for normal delivery.
Question metadata is decoded during this preflight: an omitted list means no answers, while
an invalid list leaves every candidate unclaimed. An acknowledgement compares the whole saved
read receipt, including its rendered text and answers, before changing settings or retiring it;
the comparison and those effects share the submission lock. A later delivery of the same note
therefore cannot be acknowledged by an earlier worker's snapshot.
Carried recovery leaves an identical pending/prepared pair intact until actual submission or
restaging consolidates it. Copies with different bytes are retained for reconciliation; neither
can overwrite the other, including when a later member of the carried batch fails.
Restaging a prepared record first removes only its identical redundant pending copy, then
atomically rewrites the prepared payload and renames that complete record to the pending name.
An interruption cannot leave different legacy and runtime timestamps in two competing copies.
Ignored historical blank payloads still reserve their numeric slots; new blank notes are not
published as durable handoffs.
If no note has been claimed, a lock or claim failure is reported on stderr with exit code 2,
so the PostToolUse host receives the error and the waiting payloads remain available. If a later
claim fails after earlier claims succeeded, the hook returns those already claimed texts as
normal context together with an explicit partial-delivery error. It exits successfully so the
host can consume that context; unclaimed notes remain pending for retry. An error must never
discard texts whose files have already become read receipts.
A failed withdrawal retains the in-memory note and reports the storage error. If the original project or its read markers cannot be verified at finished-run
handoff, or the returned payload cannot be saved, the queue stays in that run's memory and the
failure is reported. Unsaved memory-only notes do not survive process exit.
After a failed return save, ordinary restaging cannot retire an existing acceptance receipt;
the request stays retained and the unresolved delivery error remains visible. Every eligible
confirmed return is attempted, and all failures are reported. The retained run keeps each
failed return's original identity and its explicit return authority. It retries those pending
returns before handing the notes to a successor or preparing another prompt; successful
returns are not repeated. Completion makes one more bounded return attempt after terminal
status handling; it reports any remaining failure before `Finished`, including when Pause's
status save waited for a copy. After a prepared return was successfully published, a cleanup retry
only completes that same matching record while it remains prepared. If another worker has
claimed or accepted it, the stale retry keeps its in-memory request for reconciliation and
cannot recreate the payload or retire the successor's receipt. Closing before return writes
succeed still loses memory-only data.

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
`usage_not_kept` saying why, so a short total is known rather than silently wrong. A busy project
reservation defers the incurred charge after its first bounded wait; retries retain the original
project identity and cannot charge a replacement at the same path. This deferred work remains
process-local: `usage_not_kept` does not mean the charge has reached a durable outbox.

A failed build-usage save retains complete turn reports in memory, including known token counts,
reported prices and estimate flags. A successful retry adds the retained aggregate to project
totals once and the individual reports to the latest-run tally in the same update. Unknown
prices and unknown token counts remain separate. Its receipt names the attempt actually saved;
periodic and final saves are distinct from a turn's save result. A ledger cleanup failure after
that write cannot turn the durable sample back into an unsaved one. Retained reports still do
not survive process exit before a successful save. Cancellation still bounds the final flush's
retries; a failed final save is reported in the conversation and completion message with an
explicit warning that saved totals may be incomplete, rather than only being logged.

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

A gate retains its run's original project identity. Reserving, settling and removing its holds
first reserve that generation, before taking the spending lock; a late request or cleanup cannot
create even a spending lock in a replacement project at the same path. Usage saves hold the same
project reservation before the ledger and usage locks. A turn's known settlements stay associated
with whether its report included their cost while a busy project delays the save. A later priced
turn cannot retire costs its earlier report omitted, and a periodic time save does not retire a
request whose turn has not yet reported.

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
file can't be read, so it is never written over. Only explicit project creation publishes a new
`craft.json`; a writer that previously opened a project refuses a manifest that has disappeared.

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
