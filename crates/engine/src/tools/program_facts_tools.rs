//! Facts read from a program or model file without running it: imports, exports, a Windows
//! program's signature block, AI model headers. Also pairing the functions of two builds, and
//! writing pseudo-C to a folder across several runs. Nothing here executes the target.

use super::native_common::{CtxControl, disasm_err, native, page, params_json, select_document, spec, user_names};
use super::static_input::{self, builder, format_err};
use super::{Detail, detailed};
use crate::tool::{Ctx, Effects, Requires, ToolOutput, ToolSpec, Toolset, parse_params, schema_of};
use craft_anything_analysis::function_match::{self, BodyStatus, MatchMethod, MatchResult, MatchedPair};
use craft_anything_disasm::pseudo::lift;
use craft_anything_disasm::{Image, Limits, Program};
use craft_anything_evidence::{
    Authority, Confidence, Coverage, CoverageStatus, Environment, ErrorCode, EvidenceBuilder, Limitation, Location, ToolError, host_triple,
};
use craft_anything_formats::authenticode::{self, CertTable, HashStatus, SignatureReport};
use craft_anything_formats::verify::Verified;
use craft_anything_formats::{Binary, Format, ai_model, elf, macho_deps, parse_binary, pe};
use craft_anything_platform::fs::{read_file_capped, write_atomic};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Largest program read whole (2 GiB).
const MAX_PROGRAM: u64 = 2 << 30;
/// Largest program analysed for a match, unless the call raises it.
const DEFAULT_MATCH_BYTES: u64 = 512 << 20;
/// Bytes of a model file read by default.
const DEFAULT_HEADER_BYTES: u64 = 256 << 20;
const MAX_HEADER_BYTES: u64 = 4 << 30;
const MIN_HEADER_BYTES: u64 = 1 << 10;

pub fn specs() -> Vec<ToolSpec> {
    let e = Effects::EVIDENCE | Effects::CARRIES_TARGET_CONTENT;
    vec![
        spec(
            "native_library_calls_list",
            "What a program imports",
            "The functions a program takes from other libraries, without analysing it. Windows programs: the import directory, the delay-load directory and bound imports, by name (with hint) or by ordinal, each saying which kind it is. ELF: the dynamic symbols with their needed version and library. Mach-O: bound symbols with how each library is linked. Libraries are summarised first, then rows are paged (offset/limit); contains keeps rows whose name or library holds that text, kind keeps one kind. Uses the active target unless path is given.",
            "See which outside libraries and functions a program uses.",
            Toolset::Formats,
            e,
            Requires::Nothing,
            schema_of::<ListParams>,
            native_library_calls_list,
        ),
        spec(
            "native_offered_symbols_list",
            "What a program exports",
            "The functions and data a program or library offers to others, without analysing it. Windows: the export directory with ordinals, names, ordinal-only entries and forwarders to other libraries. ELF: exported dynamic symbols with their versions. Mach-O: the export list. Paged (offset/limit); contains keeps rows whose name or forwarder holds that text. Uses the active target unless path is given.",
            "See what a library offers to the programs that use it.",
            Toolset::Formats,
            e,
            Requires::Nothing,
            schema_of::<ExportParams>,
            native_offered_symbols_list,
        ),
        spec(
            "native_publisher_show",
            "Who signed this Windows program",
            "Read a Windows program's Authenticode signature block: each certificate table entry, the signer's subject, issuer, serial and validity dates, every embedded certificate, and the digest algorithm. Checks what the file alone can show: its hash against the signed hash, the signature against the embedded signer certificate, and how the embedded certificates link. Doesn't check whether Windows trusts them, revocation, expiry against any date, or catalog signing, and lists timestamps and nested signatures without reading them. Uses the active target unless path is given.",
            "Find out who signed a Windows program, and whether the file still matches that signature.",
            Toolset::Formats,
            e,
            Requires::Nothing,
            schema_of::<SignerParams>,
            native_publisher_show,
        ),
        spec(
            "formats_ai_weights_show",
            "AI model file",
            "Read an AI model file's header: GGUF (versions 2 and 3) or safetensors. Architecture, name, quantization, approximate parameter count, metadata keys and values (long values shortened), and tensors with their types and shapes, paged (offset/limit). Reads at most max_header_bytes from the start of the file, so very large models are fine; tensor data is never read. Uses the active target unless path is given.",
            "See what kind of AI model a file holds and how big it is, without loading it.",
            Toolset::Formats,
            e,
            Requires::Nothing,
            schema_of::<ModelParams>,
            formats_ai_weights_show,
        ),
        spec(
            "app_builds_line_up",
            "Match functions between two builds",
            "Pair the functions of two builds of a program (two absolute paths) with the built-in engine. In order: unique names that aren't generated; Rust names with the compiler's hashes left out (a crate's hash changes with the toolchain); identical bytes; bytes with addresses masked out; a structural fingerprint of block count, called names and referenced strings. Each pair says how it was matched, with what confidence, and what comparing the bodies found: a pair by name is still reported as changed when its code differs. Candidates that can't be told apart stay unpaired and are listed as ambiguous. Lists are paged together (offset/limit); show picks one; detail=summary keeps every row for core_evidence_browse. Nothing is executed. Takes as long as analysing both programs.",
            "Line up the functions of an old and a new version of a program, to see what changed.",
            Toolset::Native,
            e,
            Requires::Nothing,
            schema_of::<MatchParams>,
            app_builds_line_up,
        ),
        spec(
            "native_source_folder_write",
            "Write pseudo-C to a folder",
            "Write each function the built-in analysis found as pseudo-C to its own file, preferring Ghidra in Deep mode and falling back to the built-in decompiler with a reason. Running again with the same folder keeps finished files and continues; retry_fallbacks also redoes those written by the built-in decompiler. A versioned state file records the target's SHA-256 and each function's source; another target is refused. Stops starting functions at max_functions or max_seconds; an analysis or function already started may take longer. Files are written atomically. Refuses a folder with other files in it.",
            "Save a whole program as readable code files, a part at a time.",
            Toolset::Native,
            Effects::MUTATES_SESSION | Effects::WRITES_FILESYSTEM | Effects::CARRIES_TARGET_CONTENT,
            Requires::Target,
            schema_of::<ExportCodeParams>,
            native_source_folder_write,
        ),
    ]
}

fn d_limit() -> usize {
    super::native_common::DEFAULT_LIMIT
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListParams {
    /// Absolute path of the program; the active target when omitted.
    #[serde(default)]
    pub path: Option<String>,
    /// Keep rows whose name or library holds this text (any case).
    #[serde(default)]
    pub contains: Option<String>,
    /// Keep one kind: normal, delay, dynamic, weak, load, reexport, lazy, upward.
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub offset: usize,
    /// Rows per page (1..=5000, default 200).
    #[serde(default = "d_limit")]
    pub limit: usize,
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExportParams {
    /// Absolute path of the program or library; the active target when omitted.
    #[serde(default)]
    pub path: Option<String>,
    /// Keep rows whose name or forwarder holds this text (any case).
    #[serde(default)]
    pub contains: Option<String>,
    #[serde(default)]
    pub offset: usize,
    /// Rows per page (1..=5000, default 200).
    #[serde(default = "d_limit")]
    pub limit: usize,
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SignerParams {
    /// Absolute path of the Windows program; the active target when omitted.
    #[serde(default)]
    pub path: Option<String>,
}

fn d_header_bytes() -> u64 {
    DEFAULT_HEADER_BYTES
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModelParams {
    /// Absolute path of the model file; the active target when omitted.
    #[serde(default)]
    pub path: Option<String>,
    /// Most bytes read from the start of the file (1 KiB..4 GiB, default 256 MiB).
    #[serde(default = "d_header_bytes")]
    pub max_header_bytes: u64,
    #[serde(default)]
    pub offset: usize,
    /// Tensors per page (1..=5000, default 200).
    #[serde(default = "d_limit")]
    pub limit: usize,
    /// complete (default) or summary.
    #[serde(default)]
    pub detail: Detail,
}

/// Which list of a match to return.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MatchShow {
    #[default]
    All,
    Pairs,
    Changed,
    Ambiguous,
    OnlyLeft,
    OnlyRight,
}

fn d_match_bytes() -> u64 {
    DEFAULT_MATCH_BYTES
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MatchParams {
    /// Absolute path of the first (older) build.
    pub left: String,
    /// Absolute path of the second (newer) build.
    pub right: String,
    /// all (default), pairs, changed (pairs whose code differs), ambiguous, only_left or only_right.
    #[serde(default)]
    pub show: MatchShow,
    /// Refuse files bigger than this (up to 2 GiB, default 512 MiB).
    #[serde(default = "d_match_bytes")]
    pub max_file_bytes: u64,
    #[serde(default)]
    pub offset: usize,
    /// Rows per list (1..=5000, default 200).
    #[serde(default = "d_limit")]
    pub limit: usize,
    /// complete (default) returns the page; summary keeps every row for core_evidence_browse.
    #[serde(default)]
    pub detail: Detail,
}

fn d_max_functions() -> usize {
    1000
}

fn d_max_seconds() -> u64 {
    120
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExportCodeParams {
    /// Open target (document) to use; the active one when omitted.
    #[serde(default)]
    pub document: Option<String>,
    /// Absolute path of the folder to write to: new or empty, or one an earlier run of this tool wrote.
    pub folder: String,
    /// Most functions to write in this call (1..=1000000, default 1000).
    #[serde(default = "d_max_functions")]
    pub max_functions: usize,
    /// Stop starting new functions after this long (0..=3600, default 120).
    #[serde(default = "d_max_seconds")]
    pub max_seconds: u64,
    /// Redo the functions an earlier run wrote with the built-in decompiler (say, Deep was unavailable), trying Deep again for them (default false).
    #[serde(default)]
    pub retry_fallbacks: bool,
}

fn holds(text: &str, needle_lower: &str) -> bool {
    text.to_lowercase().contains(needle_lower)
}

fn notes_limitation(notes: &[String]) -> Option<Limitation> {
    (!notes.is_empty()).then(|| Limitation::new("reader_notes", notes.join("; ")))
}

fn page_coverage(mut cov: Coverage, truncated: bool) -> Coverage {
    if truncated {
        cov.status = CoverageStatus::Partial;
    }
    cov
}

fn slice_limitation(b: &Binary) -> Option<Limitation> {
    (b.slice_offset != 0).then(|| Limitation::new("one_slice", format!("This is a universal file; only its {} part was read.", b.arch.name())))
}

// ---------------------------------------------------------------------------------------------
// Imports

/// One imported function, whatever the file format.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
struct ImportEntry {
    library: Option<String>,
    kind: String,
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ordinal: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    hint: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    slot: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    bound: bool,
}

#[derive(Default)]
struct ImportFacts {
    rows: Vec<ImportEntry>,
    /// Libraries with how they're linked, even those no row names.
    libraries: BTreeMap<String, BTreeSet<String>>,
    bound_modules: Value,
    truncated: bool,
    notes: Vec<String>,
}

fn pe_import_facts(data: &[u8]) -> Result<ImportFacts, ToolError> {
    let h = pe::headers(data).map_err(|e| format_err(e, "a Windows program"))?;
    let t = pe::import_table(data, &h);
    let mut f = ImportFacts { truncated: t.truncated, notes: t.warnings, bound_modules: json!(t.bound_modules), ..ImportFacts::default() };
    for r in t.rows {
        f.libraries.entry(r.library.clone()).or_default().insert(r.kind.name().to_string());
        f.rows.push(ImportEntry {
            library: Some(r.library),
            kind: r.kind.name().to_string(),
            name: r.name,
            ordinal: r.ordinal,
            hint: r.hint,
            slot: r.slot_va.map(|a| format!("{a:#x}")),
            version: None,
            bound: r.bound,
        });
    }
    Ok(f)
}

fn elf_import_facts(data: &[u8], b: &Binary) -> ImportFacts {
    let mut f = ImportFacts::default();
    for lib in &b.libraries {
        f.libraries.entry(lib.clone()).or_default().insert("needed".to_string());
    }
    let plain = |name: String, library: Option<String>, kind: &str, version: Option<String>| ImportEntry {
        library,
        kind: kind.to_string(),
        name: Some(name),
        ordinal: None,
        hint: None,
        slot: None,
        version,
        bound: false,
    };
    match elf::dynamic_symbols(data, b) {
        Some(s) => {
            f.truncated = s.truncated;
            f.notes = s.warnings;
            for i in s.imports {
                let kind = if i.binding == "weak" { "weak" } else { "dynamic" };
                f.rows.push(plain(i.name, i.library, kind, i.version));
            }
        }
        None => {
            f.notes.push("The file has no named dynamic symbol section, so versions weren't read.".into());
            f.rows.extend(b.imports.iter().map(|i| plain(i.name.clone(), i.library.clone(), "dynamic", None)));
        }
    }
    f
}

fn macho_import_facts(data: &[u8], b: &Binary) -> ImportFacts {
    let mut f = ImportFacts::default();
    let slice = usize::try_from(b.slice_offset).ok().and_then(|o| data.get(o..)).unwrap_or(data);
    let mut linked: BTreeMap<String, &'static str> = BTreeMap::new();
    match macho_deps::parse_thin(slice) {
        Ok(d) => {
            for lib in &d.dylibs {
                linked.insert(lib.name.clone(), lib.kind);
                f.libraries.entry(lib.name.clone()).or_default().insert(lib.kind.to_string());
            }
        }
        Err(e) => f.notes.push(format!("Load commands weren't read: {e}")),
    }
    for lib in &b.libraries {
        f.libraries.entry(lib.clone()).or_default();
    }
    for i in &b.imports {
        let kind = i.library.as_ref().and_then(|l| linked.get(l)).copied().unwrap_or("dynamic");
        f.rows.push(ImportEntry {
            library: i.library.clone(),
            kind: kind.to_string(),
            name: Some(i.name.clone()),
            ordinal: None,
            hint: None,
            slot: i.slot.map(|a| format!("{a:#x}")),
            version: None,
            bound: false,
        });
    }
    f
}

fn native_library_calls_list(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: ListParams = parse_params(params)?;
    let input = static_input::load(ctx, p.path.as_deref(), MAX_PROGRAM)?;
    let b = parse_binary(&input.bytes).map_err(|e| format_err(e, "a program"))?;
    let mut facts = match b.format {
        Format::Pe => pe_import_facts(&input.bytes)?,
        Format::Elf => elf_import_facts(&input.bytes, &b),
        Format::MachO => macho_import_facts(&input.bytes, &b),
        other => {
            return Err(
                ToolError::unsupported(format!("{} files don't list imports here.", other.plain())).with_remediation("Pass an ELF, PE or Mach-O program.")
            );
        }
    };
    facts.rows.sort();
    let total = facts.rows.len();
    let needle = p.contains.as_deref().map(str::to_lowercase);
    let kind = p.kind.as_deref();
    let rows: Vec<&ImportEntry> = facts
        .rows
        .iter()
        .filter(|r| kind.is_none_or(|k| r.kind == k))
        .filter(|r| needle.as_deref().is_none_or(|n| r.name.as_deref().is_some_and(|x| holds(x, n)) || r.library.as_deref().is_some_and(|x| holds(x, n))))
        .collect();
    let mut per_library: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    for r in &facts.rows {
        let slot = per_library.entry(r.library.as_deref().unwrap_or("")).or_insert((0, 0));
        slot.0 += 1;
        slot.1 += usize::from(r.ordinal.is_some() && r.name.is_none());
    }
    let libraries: Vec<Value> = facts
        .libraries
        .iter()
        .map(|(name, kinds)| {
            let (count, ordinals) = per_library.get(name.as_str()).copied().unwrap_or((0, 0));
            json!({"name": name, "kinds": kinds, "imports": count, "by_ordinal_only": ordinals})
        })
        .collect();
    let (items, cov) = page(&rows, p.offset, p.limit);
    let delay = facts.rows.iter().filter(|r| r.kind == "delay").count();
    let delay_note = if delay > 0 { format!(", {delay} of them delay-loaded") } else { String::new() };
    let summary = format!("{total} imported function(s) from {} librar{}{delay_note}.", libraries.len(), if libraries.len() == 1 { "y" } else { "ies" });
    let mut e = builder(ctx, "native_library_calls_list", input.subject.clone(), params_json(&p))
        .result(json!({"path": input.path, "format": b.format, "total": total, "matching": rows.len(), "libraries": libraries, "imports": items, "bound_modules": facts.bound_modules}))
        .summary(summary)
        .confidence(Confidence::Observed)
        .authority(Authority::OriginalFiles)
        .target_content(true)
        .coverage(page_coverage(cov, facts.truncated))
        .location(Location::new("path", input.path.display().to_string()));
    if facts.truncated {
        e = e.limitation(Limitation::new("list_capped", "The file declares more imports than are kept from one file; the list stops there."));
    }
    if let Some(l) = notes_limitation(&facts.notes) {
        e = e.limitation(l);
    }
    if let Some(l) = slice_limitation(&b) {
        e = e.limitation(l);
    }
    if total == 0 {
        e = e.limitation(Limitation::new(
            "absence_not_proof",
            "Listing no imports doesn't mean the program uses no libraries: it can load them while it runs, by name, which leaves no entry here.",
        ));
    }
    Ok(ToolOutput::evidence(e.build()?))
}

// ---------------------------------------------------------------------------------------------
// Exports

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct ExportEntry {
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ordinal: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    address: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    forwarder: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    kind: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    binding: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    size: Option<u64>,
}

fn native_offered_symbols_list(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: ExportParams = parse_params(params)?;
    let input = static_input::load(ctx, p.path.as_deref(), MAX_PROGRAM)?;
    let data: &[u8] = &input.bytes;
    let b = parse_binary(data).map_err(|e| format_err(e, "a program"))?;
    let plain = |name: String, addr: u64| ExportEntry {
        name: Some(name),
        ordinal: None,
        address: Some(format!("{addr:#x}")),
        forwarder: None,
        kind: None,
        binding: None,
        version: None,
        size: None,
    };
    let mut rows = Vec::new();
    let mut truncated = false;
    let mut notes = Vec::new();
    let mut extra = json!({});
    match b.format {
        Format::Pe => {
            let h = pe::headers(data).map_err(|e| format_err(e, "a Windows program"))?;
            if let Some(t) = pe::export_table(data, &h) {
                truncated = t.truncated;
                notes = t.warnings;
                extra = json!({"library_name": t.dll_name, "ordinal_base": t.ordinal_base, "declared_functions": t.declared_functions, "declared_names": t.declared_names});
                for x in t.entries {
                    let address = x.forwarder.is_none().then(|| format!("{:#x}", h.image_base.wrapping_add(u64::from(x.rva))));
                    rows.push(ExportEntry {
                        name: x.name,
                        ordinal: Some(x.ordinal),
                        address,
                        forwarder: x.forwarder,
                        kind: None,
                        binding: None,
                        version: None,
                        size: None,
                    });
                }
            }
        }
        Format::Elf => match elf::dynamic_symbols(data, &b) {
            Some(s) => {
                truncated = s.truncated;
                notes = s.warnings;
                for x in s.exports {
                    rows.push(ExportEntry {
                        name: Some(x.name),
                        ordinal: None,
                        address: Some(format!("{:#x}", x.addr)),
                        forwarder: None,
                        kind: Some(x.kind),
                        binding: Some(x.binding),
                        version: x.version,
                        size: Some(x.size),
                    });
                }
            }
            None => {
                notes.push("The file has no named dynamic symbol section, so versions weren't read.".to_string());
                rows.extend(b.exports.iter().map(|x| plain(x.name.clone(), x.addr)));
            }
        },
        Format::MachO => rows.extend(b.exports.iter().map(|x| plain(x.name.clone(), x.addr))),
        other => {
            return Err(ToolError::unsupported(format!("{} files don't list exports here.", other.plain())).with_remediation("Pass an ELF, PE or Mach-O file."));
        }
    }
    let total = rows.len();
    let forwarded = rows.iter().filter(|r| r.forwarder.is_some()).count();
    let by_ordinal = rows.iter().filter(|r| r.name.is_none()).count();
    let needle = p.contains.as_deref().map(str::to_lowercase);
    let kept: Vec<&ExportEntry> = rows
        .iter()
        .filter(|r| needle.as_deref().is_none_or(|n| r.name.as_deref().is_some_and(|x| holds(x, n)) || r.forwarder.as_deref().is_some_and(|x| holds(x, n))))
        .collect();
    let (items, cov) = page(&kept, p.offset, p.limit);
    let mut parts = Vec::new();
    if forwarded > 0 {
        parts.push(format!("{forwarded} forwarded to other libraries"));
    }
    if by_ordinal > 0 {
        parts.push(format!("{by_ordinal} by ordinal only"));
    }
    let tail = if parts.is_empty() { String::new() } else { format!(" ({})", parts.join(", ")) };
    let mut e = builder(ctx, "native_offered_symbols_list", input.subject.clone(), params_json(&p))
        .result(json!({"path": input.path, "format": b.format, "total": total, "matching": kept.len(), "forwarded": forwarded, "ordinal_only": by_ordinal, "details": extra, "exports": items}))
        .summary(format!("{total} export(s){tail}."))
        .confidence(Confidence::Observed)
        .authority(Authority::OriginalFiles)
        .target_content(true)
        .coverage(page_coverage(cov, truncated))
        .location(Location::new("path", input.path.display().to_string()));
    if truncated {
        e = e.limitation(Limitation::new("list_capped", "The file's export table couldn't be read to its end, or holds more than are kept from one file."));
    }
    if let Some(l) = notes_limitation(&notes) {
        e = e.limitation(l);
    }
    if let Some(l) = slice_limitation(&b) {
        e = e.limitation(l);
    }
    Ok(ToolOutput::evidence(e.build()?))
}

// ---------------------------------------------------------------------------------------------
// Signature block

/// The plain sentence for one signature: who, then only what was checked.
fn signature_sentence(s: &SignatureReport) -> String {
    let who = s.signer.as_ref().map_or_else(|| "an unnamed signer".to_string(), |c| c.subject.clone());
    let mut out = format!("Signed by {who}.");
    match s.file_hash {
        HashStatus::Matches => out.push_str(" The file's hash matches the signed hash."),
        HashStatus::Differs => {
            out.push_str(" The file's hash does NOT match the signed hash: the file changed after signing, or the signature came from another file.")
        }
        HashStatus::NotChecked => out.push_str(" The file's hash wasn't checked."),
    }
    match &s.signature_check {
        Verified::Valid => out.push_str(" The signature checks out against the certificate in the file."),
        Verified::Invalid => out.push_str(" The signature does NOT check out against the certificate in the file."),
        Verified::Unsupported { .. } => out.push_str(" The signature itself wasn't checked."),
    }
    out.push_str(" Whether Windows trusts that certificate wasn't checked.");
    out
}

fn native_publisher_show(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: SignerParams = parse_params(params)?;
    let input = static_input::load(ctx, p.path.as_deref(), MAX_PROGRAM)?;
    ctx.report(None, format!("Reading the signature block of {}", input.name));
    let h = pe::headers(&input.bytes).map_err(|e| format_err(e, "a Windows program"))?;
    let table: Option<CertTable> = authenticode::certificate_table(&input.bytes, &h);
    let signature = table.as_ref().and_then(|t| t.entries.iter().find_map(|x| x.signature.as_ref()));
    let summary = match (&table, signature) {
        (None, _) => "This file has no signature block.".to_string(),
        (Some(_), Some(s)) if s.parsed => signature_sentence(s),
        (Some(_), Some(_)) => "This file has a signature block, but it isn't well-formed, so nothing can be said about who signed it.".to_string(),
        (Some(t), None) if t.entries.is_empty() => "The file declares a signature block, but no entry could be read from it.".to_string(),
        (Some(_), None) => "The file's signature block holds no Authenticode signature.".to_string(),
    };
    let signed = signature.is_some_and(|s| s.parsed);
    let mut lims = Vec::new();
    if table.is_none() {
        lims.push(Limitation::new(
            "catalog_possible",
            "No signature block in the file doesn't prove it's unsigned to Windows: a system catalog may vouch for it from outside, which this can't see.",
        ));
    }
    if signed {
        lims.push(Limitation::new(
            "trust_not_checked",
            "Certificates were read from the file. They weren't checked against any trust store, for revocation, or against the current date, so a matching signature can still come from an untrusted or expired certificate.",
        ));
    }
    if signature.is_some_and(|s| !s.unsigned_attributes.is_empty()) {
        lims.push(Limitation::new("attachments_not_read", "Timestamps and nested signatures attached to the signature are listed, not read or checked."));
    }
    if let Some(l) = table.as_ref().and_then(|t| notes_limitation(&t.warnings)) {
        lims.push(l);
    }
    let result = json!({
        "path": input.path,
        "has_signature_block": table.is_some(),
        "signed": signed,
        "file_hash": signature.map(|s| s.file_hash),
        "signature_check": signature.map(|s| &s.signature_check),
        "signer": signature.and_then(|s| s.signer.as_ref()),
        "table": table,
    });
    let mut b = builder(ctx, "native_publisher_show", input.subject.clone(), params_json(&p))
        .result(result)
        .summary(summary)
        .confidence(Confidence::Observed)
        .authority(Authority::OriginalFiles)
        .target_content(true)
        .limitations(lims)
        .coverage(Coverage::complete(1))
        .location(Location::new("path", input.path.display().to_string()));
    if let Some(t) = &table {
        b = b.location(Location::new("file_offset", format!("{:#x}", t.file_offset)).with_label("certificate table"));
    }
    Ok(ToolOutput::evidence(b.build()?))
}

// ---------------------------------------------------------------------------------------------
// AI models

fn native_format_name(f: ai_model::ModelFormat) -> &'static str {
    match f {
        ai_model::ModelFormat::Gguf => "GGUF",
        ai_model::ModelFormat::Safetensors => "safetensors",
    }
}

fn formats_ai_weights_show(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: ModelParams = parse_params(params)?;
    if !(MIN_HEADER_BYTES..=MAX_HEADER_BYTES).contains(&p.max_header_bytes) {
        return Err(ToolError::invalid(format!("max_header_bytes must be between {MIN_HEADER_BYTES} and {MAX_HEADER_BYTES}")));
    }
    let input = static_input::load_prefix(ctx, p.path.as_deref(), p.max_header_bytes)?;
    let mut r = ai_model::parse(&input.bytes, input.file_size).map_err(|e| match e {
        craft_anything_formats::FormatError::TooLarge(m) => {
            ToolError::new(ErrorCode::OverLimit, format!("Couldn't read this model's header: {m}")).with_remediation("Raise max_header_bytes (up to 4 GiB).")
        }
        other => format_err(other, "a GGUF or safetensors model"),
    })?;
    let tensors = std::mem::take(&mut r.tensors);
    // summary keeps every tensor, for core_evidence_browse; complete returns the asked-for page.
    let (items, cov) = if p.detail == Detail::Summary {
        let all: Vec<Value> = tensors.iter().map(|t| serde_json::to_value(t).unwrap_or(Value::Null)).collect();
        let n = all.len() as u64;
        (all, Coverage::complete(n))
    } else {
        page(&tensors, p.offset, p.limit)
    };
    let arch = r.architecture.as_deref().map_or_else(|| "A model with no recorded architecture".to_string(), |a| format!("A {a} model"));
    let quant = r.quantization.as_deref().map_or_else(String::new, |q| format!(", quantized as {q}"));
    let summary = format!(
        "{arch} in {} format: about {} parameters in {} tensors{quant}.",
        native_format_name(r.format),
        ai_model::plain_count(r.parameters),
        r.tensors_read,
    );
    let mut lims = vec![Limitation::new("tensor_data_not_read", "Only the header was read. Whether the tensor data is really there and sound wasn't checked.")];
    if !input.whole {
        lims.push(Limitation::new(
            "part_of_file_read",
            format!("Only the first {} of {} bytes were read, so this record's identity has no SHA-256 for the file.", input.bytes.len(), input.file_size),
        ));
    }
    if !r.complete {
        lims.push(Limitation::new(
            "header_incomplete",
            "The header wasn't read to its end: tensors and metadata listed may not be all of them, and the totals count only what was read.",
        ));
    }
    if let Some(l) = notes_limitation(&r.warnings) {
        lims.push(l);
    }
    if r.format == ai_model::ModelFormat::Safetensors && r.architecture.is_none() {
        lims.push(Limitation::new("architecture_not_recorded", "safetensors files need not say what model they hold, and this one doesn't."));
    }
    let extras = json!({"format": r.format, "architecture": r.architecture, "parameters": r.parameters, "tensors": r.tensors_read, "complete": r.complete});
    let confidence = if r.complete { Confidence::Observed } else { Confidence::Inferred };
    let mut coverage = cov;
    if !r.complete {
        coverage.status = CoverageStatus::Partial;
    }
    let e = builder(ctx, "formats_ai_weights_show", input.subject.clone(), params_json(&p))
        .result(json!({"path": input.path, "bytes_read": input.bytes.len(), "report": r, "tensors": items}))
        .summary(summary)
        .confidence(confidence)
        .authority(Authority::OriginalFiles)
        .target_content(true)
        .limitations(lims)
        .coverage(coverage)
        .location(Location::new("path", input.path.display().to_string()))
        .build()?;
    detailed(ctx, e, p.detail, extras)
}

// ---------------------------------------------------------------------------------------------
// Matching two builds

fn analyse_side(ctx: &Ctx<'_>, path: &str, max: u64, side: &str) -> Result<(static_input::Input, Image, Program), ToolError> {
    let input = static_input::load_path(path, max)?;
    ctx.report(None, format!("Analysing the {side} build, {}", input.name));
    let img = Image::parse(input.bytes.clone()).map_err(disasm_err)?;
    let prog = Program::analyze(&img, &Limits::default(), &CtxControl::of(ctx)).map_err(disasm_err)?;
    Ok((input, img, prog))
}

/// Functions under the size where a body says enough to pair on: small stubs often stay listed on
/// both sides though nothing happened to them.
fn too_small(rows: &[function_match::FunctionRef]) -> usize {
    rows.iter().filter(|f| f.size < function_match::MIN_BODY_BYTES).count()
}

fn is_changed(p: &MatchedPair) -> bool {
    p.body == BodyStatus::Changed
}

fn method_counts(r: &MatchResult) -> Value {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for m in [MatchMethod::ExactName, MatchMethod::NameWithoutHash, MatchMethod::IdenticalBytes, MatchMethod::MaskedBytes, MatchMethod::Structure] {
        counts.insert(m.name(), r.pairs.iter().filter(|p| p.method == m).count());
    }
    json!(counts)
}

fn app_builds_line_up(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: MatchParams = parse_params(params)?;
    if p.max_file_bytes > MAX_PROGRAM {
        return Err(ToolError::invalid(format!("max_file_bytes can be at most {MAX_PROGRAM}")));
    }
    let (left, limg, lprog) = analyse_side(ctx, &p.left, p.max_file_bytes, "first")?;
    ctx.cancel.check()?;
    let (right, rimg, rprog) = analyse_side(ctx, &p.right, p.max_file_bytes, "second")?;
    ctx.cancel.check()?;
    let r = function_match::match_programs((&limg, &lprog), (&rimg, &rprog), &CtxControl::of(ctx)).map_err(disasm_err)?;

    let changed: Vec<&MatchedPair> = r.pairs.iter().filter(|x| is_changed(x)).collect();
    let unchanged = r.pairs.iter().filter(|x| matches!(x.body, BodyStatus::Identical | BodyStatus::SameApartFromAddresses)).count();
    let not_compared = r.pairs.iter().filter(|x| x.body == BodyStatus::NotCompared).count();
    let renamed = r.pairs.iter().filter(|x| x.renamed).count();
    let weak = r.pairs.iter().filter(|x| x.method == MatchMethod::Structure).count();
    let summary = format!(
        "Paired {} of {} and {} functions: {unchanged} unchanged, {} changed{}{}. Left unpaired: {} ambiguous group(s), {} only in the first build, {} only in the second.",
        r.pairs.len(),
        lprog.functions.len(),
        rprog.functions.len(),
        changed.len(),
        if not_compared > 0 { format!(", {not_compared} not compared") } else { String::new() },
        if renamed > 0 { format!(", {renamed} renamed") } else { String::new() },
        r.ambiguous.len(),
        r.only_left.len(),
        r.only_right.len(),
    );
    let counts = json!({
        "left_functions": lprog.functions.len(),
        "right_functions": rprog.functions.len(),
        "pairs": r.pairs.len(),
        "by_method": method_counts(&r),
        "unchanged": unchanged,
        "changed": changed.len(),
        "not_compared": not_compared,
        "renamed": renamed,
        "ambiguous_groups": r.ambiguous.len(),
        "only_left": r.only_left.len(),
        "only_right": r.only_right.len(),
        "only_left_too_small_to_pair": too_small(&r.only_left),
        "only_right_too_small_to_pair": too_small(&r.only_right),
    });

    // summary keeps every row, for core_evidence_browse; complete returns the asked-for page.
    let (offset, limit) = if p.detail == Detail::Summary { (0, usize::MAX) } else { (p.offset, p.limit.clamp(1, super::native_common::MAX_LIMIT)) };
    let window = |rows: Vec<Value>| -> (Vec<Value>, usize) {
        let total = rows.len();
        (rows.into_iter().skip(offset).take(limit).collect(), total)
    };
    let to_values = |rows: Vec<Value>| window(rows);
    let wants = |s: MatchShow| p.show == MatchShow::All || p.show == s;
    let mut result = json!({
        "left": {"path": left.path, "sha256": left.subject.sha256, "processor": lprog.mode.name()},
        "right": {"path": right.path, "sha256": right.subject.sha256, "processor": rprog.mode.name()},
        "counts": counts,
    });
    let mut examined = 0usize;
    let mut more = false;
    let mut add = |key: &str, rows: Vec<Value>| {
        let (page_rows, total) = to_values(rows);
        examined += page_rows.len();
        more |= offset.saturating_add(page_rows.len()) < total;
        if let Value::Object(m) = &mut result {
            m.insert(key.to_string(), Value::Array(page_rows));
        }
    };
    let as_json = |x: &[&MatchedPair]| x.iter().map(|v| serde_json::to_value(v).unwrap_or(Value::Null)).collect::<Vec<_>>();
    if p.show == MatchShow::Changed {
        add("pairs", as_json(&changed));
    } else if wants(MatchShow::Pairs) {
        add("pairs", as_json(&r.pairs.iter().collect::<Vec<_>>()));
    }
    if wants(MatchShow::Ambiguous) {
        add("ambiguous", r.ambiguous.iter().map(|v| serde_json::to_value(v).unwrap_or(Value::Null)).collect());
    }
    if wants(MatchShow::OnlyLeft) {
        add("only_left", r.only_left.iter().map(|v| serde_json::to_value(v).unwrap_or(Value::Null)).collect());
    }
    if wants(MatchShow::OnlyRight) {
        add("only_right", r.only_right.iter().map(|v| serde_json::to_value(v).unwrap_or(Value::Null)).collect());
    }

    let capped = lprog.discovery_capped() || rprog.discovery_capped();
    let mut coverage = Coverage {
        status: if more || capped { CoverageStatus::Partial } else { CoverageStatus::Complete },
        examined: Some(examined as u64),
        total: None,
        next_offset: more.then(|| offset.saturating_add(limit) as u64),
    };
    if !more && !capped {
        coverage.total = Some(examined as u64);
    }
    let mut lims = vec![
        Limitation::new(
            "changed_may_be_addresses",
            "\"changed\" means the bytes differ after the address fields the engine recognises are masked. An address built in a way it doesn't follow (across blocks, say) stays unmasked, so a changed function can be the same code moved. x86 and arm64 are masked; other processors compare exact bytes only.",
        ),
        Limitation::new(
            "same_name_not_same_code",
            "An exact-name pair says two functions correspond, not that the code is the same; read each pair's body field. \"unchanged\" compares this function's instructions, what it calls by name and the strings it uses, not the data it reads or how the functions it calls behave.",
        ),
        Limitation::new(
            "unpaired_not_removed",
            "A function listed on one side only isn't proof that it was added or removed: it may have been renamed and rewritten, inlined, split, not found by the analysis, or too small and unnamed to pair (bodies under 16 bytes aren't paired on bytes; counts has how many).",
        ),
    ];
    if weak > 0 {
        lims.push(Limitation::new(
            "structural_pairs_are_guesses",
            format!("{weak} pair(s) rest only on block count, called names and strings; two different functions can share those."),
        ));
    }
    if capped {
        lims.push(Limitation::new("discovery_capped", "Function discovery hit a limit on at least one side, so some functions weren't considered."));
    }
    if lprog.mode != rprog.mode {
        lims.push(Limitation::new(
            "different_processors",
            format!(
                "The builds are for different processors ({} and {}), so only names were matched and no bodies were compared.",
                lprog.mode.name(),
                rprog.mode.name()
            ),
        ));
    }
    let e = builder(ctx, "app_builds_line_up", right.subject.clone(), params_json(&p))
        .result(result)
        .summary(summary)
        .confidence(if weak > 0 { Confidence::Inferred } else { Confidence::Derived })
        .authority(Authority::OriginalFiles)
        .target_content(true)
        .limitations(lims)
        .coverage(coverage)
        .location(Location::new("path", left.path.display().to_string()).with_label("first build"))
        .location(Location::new("path", right.path.display().to_string()).with_label("second build"))
        .build()?;
    detailed(ctx, e, p.detail, json!({"counts": counts}))
}

// ---------------------------------------------------------------------------------------------
// Writing pseudo-C across runs

/// The state file's name inside an export folder.
pub const EXPORT_STATE_FILE: &str = "craft-pseudocode-export.json";
/// The state file's format version.
const EXPORT_STATE_VERSION: u32 = 2;
const MAX_EXPORT_STATE_BYTES: u64 = 256 << 20;
/// Save the state at least this often, so a crash costs little repeated work.
const SAVE_EVERY_FUNCTIONS: usize = 256;
const SAVE_EVERY: Duration = Duration::from_secs(5);
/// Most newly written file names listed in one result.
const MAX_LISTED: usize = 200;
const MAX_EXPORT_NOTES: usize = 5;

const EXPORT_STATE_STEPS: &[crate::versioned::Step<Value>] = &[export_v1_to_v2];
const _: () = assert!(EXPORT_STATE_STEPS.len() + 1 == EXPORT_STATE_VERSION as usize);

/// Version 1 only wrote built-in pseudo-C. Its files stay as they are; provenance moves from
/// the whole export to each function so a later Ghidra run can finish the same folder honestly.
fn export_v1_to_v2(doc: &mut Value) -> Result<(), String> {
    let obj = doc.as_object_mut().ok_or("the export state isn't an object")?;
    if obj.get("engine").and_then(Value::as_str) != Some("clean-room lifter") {
        return Err("the version-1 export has an unknown engine".into());
    }
    let functions = obj.get_mut("functions").and_then(Value::as_object_mut).ok_or("the export has no function records")?;
    for (entry, function) in functions {
        let function = function.as_object_mut().ok_or("a function record isn't an object")?;
        if function.contains_key("source") {
            return Err("a version-1 function already has source metadata".into());
        }
        function.insert("source".into(), json!({"engine": "builtin", "entry": entry}));
    }
    obj.remove("engine");
    Ok(())
}

/// Which decompiler wrote a file, with addresses in both coordinate systems when they differ.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ExportSource {
    engine: String,
    /// The entry of the returned function, in the built-in engine's address space.
    entry: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    engine_entry: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    engine_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    language_id: Option<String>,
}

/// One function that has been written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ExportedFunction {
    file: String,
    name: String,
    lines: usize,
    /// Ghidra does not report this property; unknown stays null, rather than false.
    structured: Option<bool>,
    source: ExportSource,
}

/// What an export folder holds, by function entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ExportState {
    version: u32,
    target_sha256: String,
    target_name: String,
    functions: BTreeMap<String, ExportedFunction>,
}

/// The published schema of a resumable pseudo-C export (`cargo xtask schemas`).
pub fn source_export_schema() -> String {
    let schema = schemars::generate::SchemaSettings::draft2020_12().into_generator().into_root_schema_for::<ExportState>();
    serde_json::to_string_pretty(&schema).map(|s| s + "\n").unwrap_or_default()
}

struct ExportCode {
    name: String,
    text: String,
    structured: Option<bool>,
    source: ExportSource,
    limitations: Vec<Limitation>,
}

/// Read the existing Deep tool's structured result, keeping its rebasing and user-name rules.
fn deep_export_code(output: ToolOutput) -> Result<ExportCode, String> {
    #[derive(Deserialize)]
    struct Code {
        function: String,
        entry: String,
        pseudo_code: Option<String>,
        engine_entry: Option<String>,
    }
    let ToolOutput::Evidence(evidence) = output else { return Err("The Deep engine returned no code evidence.".into()) };
    let code: Code = serde_json::from_value(evidence.result).map_err(|e| format!("The Deep engine's code result couldn't be read: {e}"))?;
    let text = code.pseudo_code.filter(|s| !s.trim().is_empty()).ok_or("Ghidra returned no pseudo-C for this function.")?;
    Ok(ExportCode {
        name: code.function,
        text,
        structured: None,
        source: ExportSource {
            engine: evidence.environment.engine,
            entry: code.entry,
            engine_entry: code.engine_entry,
            engine_version: evidence.environment.engine_version,
            language_id: evidence.environment.language_id,
        },
        limitations: evidence.limitations,
    })
}

/// A file name that's safe everywhere, whatever a hostile program calls its function: the entry
/// address keeps it unique and the name is only a readable hint.
fn export_file_name(entry: u64, name: &str) -> String {
    let safe: String = name.chars().filter(char::is_ascii).map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' }).take(64).collect();
    let safe = safe.trim_matches('_');
    if safe.is_empty() { format!("{entry:016x}.c") } else { format!("{entry:016x}_{safe}.c") }
}

/// A name inside a one-line comment: nothing in it can end the comment's line.
fn comment_safe(name: &str) -> String {
    name.chars().map(|c| if c.is_control() { ' ' } else { c }).take(512).collect()
}

/// Read the state of an existing folder, or start one in a new or empty folder. Refuses a folder
/// with anything else in it, another target's export, and a state it can't read.
fn open_export_state(folder: &Path, sha: &str, target: &str) -> Result<ExportState, ToolError> {
    let state_path = folder.join(EXPORT_STATE_FILE);
    let fresh = || ExportState { version: EXPORT_STATE_VERSION, target_sha256: sha.to_string(), target_name: target.to_string(), functions: BTreeMap::new() };
    if folder.exists() && !folder.is_dir() {
        return Err(ToolError::invalid(format!("{} is a file, not a folder", folder.display())));
    }
    if !state_path.exists() {
        if folder.is_dir() {
            let mut entries = std::fs::read_dir(folder).map_err(|e| ToolError::io(folder.display(), e))?;
            if entries.next().is_some() {
                return Err(ToolError::invalid(format!("{} already has other files in it", folder.display()))
                    .with_remediation("Pick a new or empty folder, so nothing of yours is overwritten."));
            }
        }
        return Ok(fresh());
    }
    let unreadable = |why: String| {
        ToolError::invalid(format!("Couldn't read the state file {}: {why}", state_path.display()))
            .with_remediation("Pick a new folder; this one is left as it is.")
    };
    let bytes = read_file_capped(&state_path, MAX_EXPORT_STATE_BYTES).map_err(|e| unreadable(e.message))?;
    let mut raw: Value = serde_json::from_slice(&bytes).map_err(|e| unreadable(e.to_string()))?;
    let version = raw.get("version").and_then(Value::as_u64).and_then(|v| u32::try_from(v).ok()).ok_or_else(|| unreadable("it has no valid version".into()))?;
    let version = crate::versioned::upgrade(&mut raw, version, 1, EXPORT_STATE_STEPS).map_err(unreadable)?;
    raw.as_object_mut().ok_or_else(|| unreadable("it isn't an object".into()))?.insert("version".into(), Value::from(version));
    let state: ExportState = serde_json::from_value(raw).map_err(|e| unreadable(e.to_string()))?;
    if state.target_sha256 != sha {
        return Err(ToolError::invalid(format!("{} holds an export of a different file ({})", folder.display(), state.target_name))
            .with_remediation("Pick a new folder for this target, or open the file this export belongs to.")
            .with_details(json!({"reason": "different_target", "folder_target_sha256": state.target_sha256, "target_sha256": sha})));
    }
    Ok(state)
}

fn save_export_state(folder: &Path, state: &ExportState) -> Result<(), ToolError> {
    let bytes = serde_json::to_vec_pretty(state).map_err(|e| ToolError::invalid(format!("Couldn't write the state: {e}")))?;
    if bytes.len() as u64 > MAX_EXPORT_STATE_BYTES {
        return Err(ToolError::new(ErrorCode::OverLimit, "The pseudo-C export state is too large to save.")
            .with_remediation("Keep this folder as it is and use a new folder for another export."));
    }
    write_atomic(&folder.join(EXPORT_STATE_FILE), &bytes)
}

fn native_source_folder_write(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: ExportCodeParams = parse_params(params)?;
    select_document(ctx, &p.document)?;
    if !(1..=1_000_000).contains(&p.max_functions) {
        return Err(ToolError::invalid("max_functions must be between 1 and 1000000"));
    }
    if p.max_seconds > 3600 {
        return Err(ToolError::invalid("max_seconds can be at most 3600"));
    }
    let folder = PathBuf::from(&p.folder);
    if !folder.is_absolute() {
        return Err(ToolError::invalid(format!("{:?} is not an absolute path", p.folder)).with_remediation("Pass the full path of a folder."));
    }
    // Refuse before the (possibly long) analysis.
    let (sha, target_name) = {
        let t = &ctx.session.active()?.target;
        (t.sha256.clone(), t.name.clone())
    };
    let mut state = open_export_state(&folder, &sha, &target_name)?;
    let st = native(ctx)?;
    std::fs::create_dir_all(&folder).map_err(|e| ToolError::io(folder.display(), e))?;
    save_export_state(&folder, &state)?;

    let t = ctx.session.active()?;
    let user = user_names(t);
    let names = |a: u64| user.get(&a).cloned();
    let total = st.prog.functions.len();
    let started = Instant::now();
    let limit = Duration::from_secs(p.max_seconds);
    let mut last_save = Instant::now();
    let mut unsaved = 0usize;
    let mut written_now = 0usize;
    let mut already_done = 0usize;
    let mut replaced_missing = 0usize;
    let mut functions_by_engine: BTreeMap<String, usize> = BTreeMap::new();
    let mut deep_available = None;
    let mut deep_fallbacks = 0usize;
    let mut fallback_examples = Vec::new();
    let mut listed = Vec::new();
    let mut stopped = "finished";
    let mut next_function = None;
    for (i, f) in st.prog.functions.values().enumerate() {
        if let Err(e) = ctx.cancel.check() {
            // What's written stays usable: the next run carries on from here.
            save_export_state(&folder, &state)?;
            return Err(e);
        }
        let key = format!("{:#x}", f.entry);
        let previous = state.functions.get(&key);
        let mut retries_fallback = false;
        if let Some(done) = previous
            && folder.join(&done.file).is_file()
        {
            if p.retry_fallbacks && done.source.engine == "builtin" {
                retries_fallback = true;
            } else {
                already_done += 1;
                *functions_by_engine.entry(done.source.engine.clone()).or_default() += 1;
                continue;
            }
        }
        let replaces_missing = previous.is_some() && !retries_fallback;
        // Keep checking the remaining records after a writing budget is spent. A record whose
        // file went missing is not finished, even when this call has no time to replace it.
        if next_function.is_some() {
            continue;
        }
        if written_now >= p.max_functions {
            stopped = "max_functions";
            next_function = Some(key);
            continue;
        }
        if started.elapsed() >= limit {
            stopped = "time_limit";
            next_function = Some(key);
            continue;
        }
        if i % 64 == 0 {
            ctx.report(Some(i as f32 / total.max(1) as f32), format!("writing {}", f.name));
        }
        // Start Ghidra only for work this call will do. Remember an unavailable installation
        // for this export call, avoiding a filesystem search for every function. A ready
        // provider is in DeepSlot, which a bridge failure can remove. Confirm it again so a
        // replacement starts before the post-startup budget check, not inside pseudo_code.
        if matches!(deep_available, Some(Ok(()))) {
            deep_available = None;
        }
        let availability = deep_available.get_or_insert_with(|| super::deep::provider_for_active(ctx).map(|_| ()));
        if let Err(e) = ctx.cancel.check() {
            save_export_state(&folder, &state)?;
            return Err(e);
        }
        if started.elapsed() >= limit {
            stopped = "time_limit";
            next_function = Some(key);
            continue;
        }
        let deep = match availability {
            Ok(()) => super::deep::pseudo_code(ctx, super::deep::At::Ours(f.entry), st.img.bin.image_base, json!({"function": key})),
            Err(why) => Err(why.clone()),
        };
        // Startup cancellation is reported as an unavailable Deep engine. Do not turn it into
        // a built-in write; a cancellation after decompilation must not write this file either.
        if let Err(e) = ctx.cancel.check() {
            save_export_state(&folder, &state)?;
            return Err(e);
        }
        let (deep_code, why_not_deep) = match deep {
            Ok(Ok(output)) => match deep_export_code(output) {
                Ok(code) => (Some(code), None),
                Err(why) => (None, Some(why)),
            },
            Ok(Err(e)) => {
                save_export_state(&folder, &state)?;
                return Err(e);
            }
            Err(why) => (None, why.map(|why| why.message)),
        };
        let mut code = deep_code.unwrap_or_else(|| {
            let ps = lift(&st.img, &st.prog, f, &names);
            ExportCode {
                name: names(f.entry).unwrap_or_else(|| f.name.clone()),
                text: ps.text,
                structured: Some(ps.structured),
                source: ExportSource {
                    engine: "builtin".into(),
                    entry: key.clone(),
                    engine_entry: None,
                    engine_version: Some(env!("CARGO_PKG_VERSION").into()),
                    language_id: None,
                },
                limitations: ps.limitations.into_iter().map(|(c, m)| Limitation::new(c, m)).collect(),
            }
        });
        if let Some(why) = why_not_deep {
            deep_fallbacks += 1;
            if fallback_examples.len() < MAX_EXPORT_NOTES {
                fallback_examples.push(json!({"entry": key, "reason": why.chars().take(1024).collect::<String>()}));
            }
            code.limitations.insert(0, Limitation::new("deep_engine_unavailable", why));
        }
        let file = export_file_name(f.entry, &code.name);
        let engine_name = if code.source.engine == "builtin" { "the built-in decompiler" } else { &code.source.engine };
        let mut text = format!(
            "// {} requested at {key}, from {}. Approximate pseudo-C from {}.\n// Source function at {}{}.\n",
            comment_safe(&code.name),
            comment_safe(&target_name),
            comment_safe(engine_name),
            comment_safe(&code.source.entry),
            code.source.engine_entry.as_deref().map(|a| format!(", engine address {}", comment_safe(a))).unwrap_or_default(),
        );
        for note in code.limitations.iter().take(MAX_EXPORT_NOTES) {
            text.push_str(&format!("// {}: {}\n", comment_safe(&note.code), comment_safe(&note.message)));
        }
        if code.limitations.len() > MAX_EXPORT_NOTES {
            text.push_str(&format!("// {} further notes; use native_function_pseudocode for the full result.\n", code.limitations.len() - MAX_EXPORT_NOTES));
        }
        text.push_str(&code.text);
        text.push('\n');
        write_atomic(&folder.join(&file), text.as_bytes())?;
        if listed.len() < MAX_LISTED {
            listed.push(file.clone());
        }
        *functions_by_engine.entry(code.source.engine.clone()).or_default() += 1;
        state
            .functions
            .insert(key, ExportedFunction { file, name: code.name, lines: code.text.lines().count(), structured: code.structured, source: code.source });
        replaced_missing += usize::from(replaces_missing);
        written_now += 1;
        unsaved += 1;
        if unsaved >= SAVE_EVERY_FUNCTIONS || last_save.elapsed() >= SAVE_EVERY {
            save_export_state(&folder, &state)?;
            unsaved = 0;
            last_save = Instant::now();
        }
    }
    save_export_state(&folder, &state)?;

    let done = already_done + written_now;
    let remaining = total.saturating_sub(done);
    let finished = remaining == 0;
    let summary = if finished {
        format!("All {total} functions are written ({written_now} in this run, {already_done} from earlier runs).")
    } else {
        format!("{done} of {total} functions are written ({written_now} in this run); {remaining} remain. Run this again with the same folder to continue.")
    };
    let capped = st.prog.discovery_capped();
    let mut lims = Vec::new();
    if functions_by_engine.contains_key("builtin") {
        lims.push(Limitation::new("pseudo_code_inferred", "Files attributed to the built-in decompiler contain register-level, approximate pseudo-C."));
    }
    if functions_by_engine.contains_key("ghidra") {
        lims.push(Limitation::new(
            "deep_engine",
            "Ghidra's pseudo-C is a reading aid, not the original source. Each file and state record identify its source.",
        ));
        lims.push(Limitation::new(
            "builtin_function_inventory",
            "The exported functions are those found by the built-in analysis; functions only Ghidra found are not included.",
        ));
    }
    if deep_fallbacks > 0 {
        lims.push(Limitation::new(
            "deep_engine_unavailable",
            format!("{deep_fallbacks} functions in this call used the built-in decompiler because Deep decompilation was unavailable or returned no code. The result keeps the first {MAX_EXPORT_NOTES} reasons, shortened to 1024 characters; file headers keep short notes."),
        ));
    }
    if capped {
        lims.push(Limitation::new("discovery_capped", "Function discovery hit a limit on this program, so \"all\" means all the functions it found."));
    }
    let engine = match functions_by_engine.len() {
        0 => "builtin".into(),
        1 => functions_by_engine.keys().next().cloned().unwrap_or_else(|| "builtin".into()),
        _ => "mixed".into(),
    };
    let confidence = if done > 0 && functions_by_engine.get("ghidra") == Some(&done) { Confidence::Derived } else { Confidence::Inferred };
    let environment = Environment { clean_room: ctx.session.clean_room(), engine, engine_version: None, host: host_triple(), language_id: None };
    let e = EvidenceBuilder::new("native_source_folder_write", ctx.session.active()?.target.subject(), environment)
        .params(params_json(&p))
        .result(json!({
            "folder": folder,
            "state_file": EXPORT_STATE_FILE,
            "target_sha256": sha,
            "functions_total": total,
            "functions_done": done,
            "written_now": written_now,
            "already_done": already_done,
            "replaced_missing": replaced_missing,
            "functions_by_engine": functions_by_engine,
            "deep_fallbacks": deep_fallbacks,
            "fallback_examples": fallback_examples,
            "remaining": remaining,
            "finished": finished,
            "stopped_because": stopped,
            "next_function": next_function,
            "written_files": listed,
        }))
        .summary(summary)
        .confidence(confidence)
        .target_content(true)
        .limitations(lims)
        .coverage(Coverage {
            status: if finished && !capped { CoverageStatus::Complete } else { CoverageStatus::Partial },
            examined: Some(done as u64),
            total: Some(total as u64),
            next_offset: None,
        })
        .location(Location::new("path", folder.display().to_string()))
        .build()?;
    Ok(ToolOutput::evidence(e))
}

#[cfg(test)]
mod tests {
    use super::super::native_common::test_support::{call, call_err, engine_with};
    use super::*;
    use crate::{CallOptions, Caller, Engine};
    use craft_anything_testkit::program_facts as pf;
    use craft_anything_testkit::temp_file;

    fn engine() -> Engine {
        Engine::new(crate::testing::session())
    }

    fn limitation<'a>(v: &'a Value, code: &str) -> Option<&'a Value> {
        v["limitations"].as_array().and_then(|l| l.iter().find(|x| x["code"] == code))
    }

    #[test]
    fn deep_only_all_of_them() {
        // Clean room refuses each: they look inside the target.
        let e = engine();
        e.session().settings.deep_mode = false;
        let p = temp_file("a.bin", &pf::pe_facts());
        for (id, params) in [
            ("native_library_calls_list", json!({"path": p})),
            ("native_offered_symbols_list", json!({"path": p})),
            ("native_publisher_show", json!({"path": p})),
            ("formats_ai_weights_show", json!({"path": p})),
            ("app_builds_line_up", json!({"left": p, "right": p})),
        ] {
            assert!(crate::clean_room::is_refusal(&call_err(&e, id, params)), "{id}");
        }
    }

    #[test]
    fn pe_imports_grouped_with_kinds_and_filters() {
        let e = engine();
        let p = temp_file("facts.dll", &pf::pe_facts());
        let v = call(&e, "native_library_calls_list", json!({"path": p}));
        assert_eq!(v["confidence"], "observed");
        let r = &v["result"];
        let version = r["libraries"].as_array().unwrap().iter().find(|l| l["name"] == "VERSION.dll").unwrap();
        assert_eq!(version["kinds"], json!(["delay"]));
        assert_eq!(version["by_ordinal_only"], 1);
        let delayed = r["imports"].as_array().unwrap().iter().find(|i| i["name"] == "GetFileVersionInfoW").unwrap();
        assert_eq!(delayed["kind"], "delay");
        assert!(delayed["slot"].as_str().unwrap().starts_with("0x"));
        assert_eq!(r["bound_modules"][0]["name"], "USER32.dll");
        assert!(v["summary"].as_str().unwrap().contains("delay-loaded"));

        let v = call(&e, "native_library_calls_list", json!({"path": p, "contains": "createfile"}));
        assert_eq!(v["result"]["matching"], 1);
        assert_eq!(v["result"]["imports"][0]["hint"], 7);
        let v = call(&e, "native_library_calls_list", json!({"path": p, "kind": "delay"}));
        assert_eq!(v["result"]["matching"], 2);
        // A library's name matches too.
        let v = call(&e, "native_library_calls_list", json!({"path": p, "contains": "user32"}));
        assert_eq!(v["result"]["imports"][0]["bound"], true);
        // Pages.
        let v = call(&e, "native_library_calls_list", json!({"path": p, "limit": 2}));
        assert_eq!(v["result"]["imports"].as_array().unwrap().len(), 2);
        assert_eq!(v["coverage"]["status"], "partial");
        assert_eq!(v["coverage"]["next_offset"], 2);
        let v = call(&e, "native_library_calls_list", json!({"path": p, "offset": 1000}));
        assert!(v["result"]["imports"].as_array().unwrap().is_empty());
    }

    #[test]
    fn elf_and_macho_imports_and_exports() {
        let e = engine();
        let p = temp_file("libv.so", &pf::elf_versioned_library());
        let v = call(&e, "native_library_calls_list", json!({"path": p}));
        let i = &v["result"]["imports"][0];
        assert_eq!((&i["name"], &i["version"], &i["library"]), (&json!("puts"), &json!("GLIBC_2.2.5"), &json!("libc.so.6")));
        let v = call(&e, "native_offered_symbols_list", json!({"path": p}));
        assert_eq!(v["result"]["total"], 2);
        assert_eq!(v["result"]["exports"][0]["version"], "LIB_1.0");
        assert_eq!(v["result"]["exports"][1]["binding"], "weak");

        let p = temp_file("m", &craft_anything_testkit::macho64());
        let v = call(&e, "native_library_calls_list", json!({"path": p}));
        assert!(v["result"]["imports"].as_array().unwrap().iter().any(|i| i["name"].as_str().unwrap().contains("puts")), "{v}");
        assert!(v["result"]["libraries"].as_array().unwrap().iter().any(|l| l["name"].as_str().unwrap().contains("libSystem")), "{v}");
        let _ = call(&e, "native_offered_symbols_list", json!({"path": p}));

        // A file that isn't a program.
        let p = temp_file("t.txt", b"just some words");
        assert!(!call_err(&e, "native_library_calls_list", json!({"path": p})).message.is_empty());
    }

    #[test]
    fn pe_exports_need_no_analysis_and_page() {
        // The active target: no analysis has run, and none does.
        let e = engine_with("facts.dll", &pf::pe_facts());
        let v = call(&e, "native_offered_symbols_list", json!({}));
        let r = &v["result"];
        assert_eq!((&r["total"], &r["forwarded"], &r["ordinal_only"]), (&json!(3), &json!(1), &json!(1)));
        assert_eq!(r["details"]["library_name"], "facts.dll");
        assert_eq!(r["exports"][1]["forwarder"], "NTDLL.RtlBeta");
        assert!(r["exports"][1].get("address").is_none(), "a forwarder holds no code here");
        assert_eq!(r["exports"][2]["ordinal"], 8);
        assert!(r["exports"][2].get("name").is_none_or(Value::is_null));
        assert!(v["summary"].as_str().unwrap().contains("forwarded"));
        let v = call(&e, "native_offered_symbols_list", json!({"contains": "rtlbeta"}));
        assert_eq!(v["result"]["matching"], 1);
        let v = call(&e, "native_offered_symbols_list", json!({"limit": 1, "offset": 1}));
        assert_eq!(v["coverage"]["next_offset"], 2);
    }

    #[test]
    fn signer_says_what_it_checked() {
        let e = engine();
        let p = temp_file("signed.exe", &pf::signed_pe());
        let v = call(&e, "native_publisher_show", json!({"path": p}));
        let s = v["summary"].as_str().unwrap();
        assert!(s.starts_with("Signed by") && s.contains("Craft Signer"), "{s}");
        assert!(s.contains("hash matches") && s.contains("checks out") && s.contains("wasn't checked"), "{s}");
        assert_eq!(v["result"]["signed"], true);
        assert_eq!(v["result"]["file_hash"], "matches");
        assert_eq!(v["result"]["signature_check"]["status"], "valid");
        assert!(v["result"]["signer"]["not_after"].is_string());
        assert!(limitation(&v, "trust_not_checked").is_some());
        assert!(limitation(&v, "attachments_not_read").is_some());
        assert_eq!(v["result"]["table"]["entries"][0]["signature"]["digest_algorithm"], "sha256");

        // Changed after signing.
        let mut tampered = pf::signed_pe();
        let at = craft_anything_formats::pe::headers(&tampered).unwrap().rva_to_offset(0x1000).unwrap();
        tampered[at] ^= 0x55;
        let p = temp_file("tampered.exe", &tampered);
        let v = call(&e, "native_publisher_show", json!({"path": p}));
        assert_eq!(v["result"]["file_hash"], "differs");
        assert!(v["summary"].as_str().unwrap().contains("does NOT match"));

        // Unsigned.
        let p = temp_file("plain.exe", &pf::pe_facts());
        let v = call(&e, "native_publisher_show", json!({"path": p}));
        assert_eq!(v["result"]["has_signature_block"], false);
        assert!(v["summary"].as_str().unwrap().contains("no signature block"));
        assert!(limitation(&v, "catalog_possible").is_some());

        // Not a signature, and not a Windows program.
        let p = temp_file("junk.exe", &pf::pe_with_certificate(&pf::pe_facts(), 2, b"garbage"));
        let v = call(&e, "native_publisher_show", json!({"path": p}));
        assert_eq!(v["result"]["signed"], false);
        assert!(v["summary"].as_str().unwrap().contains("isn't well-formed"));
        let p = temp_file("e", &pf::elf_versioned_library());
        assert!(!call_err(&e, "native_publisher_show", json!({"path": p})).message.is_empty());
    }

    #[test]
    fn model_summaries_are_plain_and_page() {
        let e = engine();
        let d = pf::gguf_header(3);
        let p = temp_file("m.gguf", &d);
        let v = call(&e, "formats_ai_weights_show", json!({"path": p, "limit": 2}));
        let s = v["summary"].as_str().unwrap();
        assert!(s.starts_with("A llama model in GGUF format") && s.contains("thousand parameters") && s.contains("Q4_K"), "{s}");
        assert_eq!(v["result"]["tensors"].as_array().unwrap().len(), 2);
        assert_eq!(v["coverage"]["next_offset"], 2);
        assert!(limitation(&v, "tensor_data_not_read").is_some());
        assert!(v["subject"]["sha256"].is_string(), "the whole file was read");

        let summary = call(&e, "formats_ai_weights_show", json!({"path": p, "detail": "summary"}));
        assert_eq!(summary["result"]["architecture"], "llama");
        assert!(summary["result"]["saved_evidence"]["evidence_id"].is_string());

        let d = pf::safetensors_file(pf::SAFETENSORS_HEADER, 32);
        let p = temp_file("m.safetensors", &d);
        let v = call(&e, "formats_ai_weights_show", json!({"path": p}));
        assert!(v["summary"].as_str().unwrap().contains("safetensors"), "{}", v["summary"]);
        assert_eq!(v["result"]["report"]["parameters"], 14);

        let p = temp_file("bad.safetensors", &pf::safetensors_file("{oops", 0));
        assert!(!call_err(&e, "formats_ai_weights_show", json!({"path": p})).message.is_empty());
        let p = temp_file("no.bin", b"not a model, not even close");
        assert!(!call_err(&e, "formats_ai_weights_show", json!({"path": p})).message.is_empty());
    }

    #[test]
    fn a_model_summary_keeps_every_tensor_for_browsing() {
        let e = engine();
        let mut header = json!({"__metadata__": {"format": "pt"}});
        for i in 0..250 {
            header[format!("t{i:03}.weight")] = json!({"dtype": "F32", "shape": [1], "data_offsets": [i * 4, i * 4 + 4]});
        }
        let p = temp_file("many.safetensors", &pf::safetensors_file(&header.to_string(), 1000));
        let summary = call(&e, "formats_ai_weights_show", json!({"path": p, "detail": "summary"}));
        assert_eq!(summary["result"]["tensors"], 250);
        let source = summary["result"]["saved_evidence"].clone();
        let browse = |offset: usize, limit: usize| {
            call(&e, "core_evidence_browse", json!({"source": source, "show": {"kind": "rows", "list": "tensors", "offset": offset, "limit": limit}}))
        };
        let tail = browse(200, 200);
        assert_eq!(tail["result"]["shown"]["items"].as_array().unwrap().len(), 50);
        assert_eq!(tail["result"]["coverage"]["total"], 250);
        let mut names = Vec::new();
        let mut cursor = 0usize;
        loop {
            let v = browse(cursor, 64);
            names.extend(v["result"]["shown"]["items"].as_array().unwrap().iter().map(|x| x["name"].as_str().unwrap().to_owned()));
            match v["result"]["coverage"]["next_offset"].as_u64() {
                Some(next) => {
                    assert!(next > cursor as u64);
                    cursor = next as usize;
                }
                None => break,
            }
        }
        assert_eq!(names, (0..250).map(|i| format!("t{i:03}.weight")).collect::<Vec<_>>());
    }

    #[test]
    fn a_big_model_is_read_only_at_its_start() {
        let e = engine();
        // A large file whose tail isn't needed: only the first KiB is read.
        let mut d = pf::gguf_header(3);
        d.resize(4 << 20, 0xee);
        let p = temp_file("big.gguf", &d);
        let v = call(&e, "formats_ai_weights_show", json!({"path": p, "max_header_bytes": 4096}));
        assert_eq!(v["result"]["bytes_read"], 4096);
        assert_eq!(v["result"]["report"]["file_size"], 4 << 20);
        assert!(limitation(&v, "part_of_file_read").is_some());
        assert!(v["subject"].get("sha256").is_none_or(Value::is_null), "a part's hash must not pass for the file's");

        // A limit that ends inside the header says so rather than passing for the whole model.
        let v = call(&e, "formats_ai_weights_show", json!({"path": p, "max_header_bytes": 1024}));
        let cut = pf::gguf_header(3).len() > 1024;
        assert_eq!(v["result"]["report"]["complete"], !cut);

        // Safetensors with a header past the limit: the remedy is named.
        let big = format!("{{\"__metadata__\":{{\"pad\":\"{}\"}}}}", "x".repeat(5000));
        let p = temp_file("h.safetensors", &pf::safetensors_file(&big, 0));
        let err = call_err(&e, "formats_ai_weights_show", json!({"path": p, "max_header_bytes": 1024}));
        assert!(err.remediation.unwrap_or_default().contains("max_header_bytes"));
        assert!(!call_err(&e, "formats_ai_weights_show", json!({"path": p, "max_header_bytes": 1})).message.is_empty());
    }

    /// A first build and a second one with one of everything that can happen to a function.
    fn two_builds() -> (Vec<u8>, Vec<u8>) {
        let left = pf::elf_with_functions(&[
            ("kept", pf::plain_body(1)),
            ("edited", pf::plain_body(2)),
            ("old_name", pf::plain_body(3)),
            ("removed", pf::plain_body(4)),
            ("twin_a", pf::plain_body(7)),
            ("twin_b", pf::plain_body(7)),
        ]);
        let right = pf::elf_with_functions(&[
            ("kept", pf::plain_body(1)),
            ("edited", pf::plain_body(200)),
            ("new_name", pf::plain_body(3)),
            ("added", pf::plain_body(5)),
            ("twin_c", pf::plain_body(7)),
            ("twin_d", pf::plain_body(7)),
        ]);
        (left, right)
    }

    fn pair<'a>(v: &'a Value, left_name: &str) -> &'a Value {
        v["result"]["pairs"].as_array().unwrap().iter().find(|p| p["left"]["name"] == left_name).unwrap_or_else(|| panic!("no pair for {left_name}: {v}"))
    }

    #[test]
    fn rust_names_pair_across_toolchains_without_their_crate_hash() {
        // Two toolchains give every crate a new hash (`Cs<hash>_`), so no exact name matches; a
        // live line-up of two `cargo` builds paired 1,448 of ~36,000 functions.
        let build = |hash: &str, edited: u32, dupes: &[(&str, u32)]| {
            let name = |path: &str| format!("_RNvNtCs{hash}_5alloc3vec{path}");
            let mut funcs =
                vec![(name("9from_elem"), pf::plain_body(1)), (name("6caller"), pf::calling_body(0x20, 0, 11)), (name("6edited"), pf::plain_body(edited))];
            for (h, v) in dupes {
                funcs.push((format!("_RNvCs{h}_4dupe3fun"), pf::plain_body(*v)));
            }
            let funcs: Vec<(&str, Vec<u8>)> = funcs.iter().map(|(n, b)| (n.as_str(), b.clone())).collect();
            pf::elf_with_functions(&funcs)
        };
        let l = build("3XW7gbOxCtj", 2, &[("aaaa", 40)]);
        let r = build("k1nqp0aJv2u", 200, &[("bbbb", 41), ("cccc", 42)]);
        let (lp, rp) = (temp_file("old.elf", &l), temp_file("new.elf", &r));
        let v = call(&engine(), "app_builds_line_up", json!({"left": lp, "right": rp}));

        let kept = pair(&v, "_RNvNtCs3XW7gbOxCtj_5alloc3vec9from_elem");
        assert_eq!(
            (&kept["method"], &kept["body"], &kept["confidence"], &kept["renamed"]),
            (&json!("name_without_hash"), &json!("identical"), &json!("high"), &json!(false))
        );
        // A call to the same path under another hash is the same call.
        let caller = pair(&v, "_RNvNtCs3XW7gbOxCtj_5alloc3vec6caller");
        assert_eq!((&caller["method"], &caller["body"]), (&json!("name_without_hash"), &json!("identical")));
        assert!(caller.get("differences").is_none(), "{caller}");
        let edited = pair(&v, "_RNvNtCs3XW7gbOxCtj_5alloc3vec6edited");
        assert_eq!((&edited["method"], &edited["body"]), (&json!("name_without_hash"), &json!("changed")));

        // Two versions of one crate in a build share the name: neither is guessed.
        let groups = v["result"]["ambiguous"].as_array().unwrap();
        assert_eq!(groups.len(), 1, "{groups:?}");
        assert_eq!(
            (groups[0]["method"].as_str(), groups[0]["left"].as_array().map(Vec::len), groups[0]["right"].as_array().map(Vec::len)),
            (Some("name_without_hash"), Some(1), Some(2))
        );
        let counts = &v["result"]["counts"];
        assert_eq!((&counts["by_method"]["name_without_hash"], &counts["by_method"]["exact_name"], &counts["renamed"]), (&json!(3), &json!(0), &json!(0)));
    }

    #[test]
    fn matching_renamed_ambiguous_removed_and_changed() {
        let (l, r) = two_builds();
        let (lp, rp) = (temp_file("old.elf", &l), temp_file("new.elf", &r));
        let e = engine();
        let v = call(&e, "app_builds_line_up", json!({"left": lp, "right": rp}));

        let kept = pair(&v, "kept");
        assert_eq!((&kept["method"], &kept["body"], &kept["confidence"]), (&json!("exact_name"), &json!("identical"), &json!("high")));

        // The same name doesn't mean the same code.
        let edited = pair(&v, "edited");
        assert_eq!((&edited["method"], &edited["body"]), (&json!("exact_name"), &json!("changed")));

        // A new name on the same bytes.
        let renamed = pair(&v, "old_name");
        assert_eq!(
            (&renamed["method"], &renamed["right"]["name"], &renamed["renamed"], &renamed["body"]),
            (&json!("identical_bytes"), &json!("new_name"), &json!(true), &json!("identical"))
        );

        // Twins stay unpaired, on both sides, and aren't guessed.
        let groups = v["result"]["ambiguous"].as_array().unwrap();
        assert_eq!(groups.len(), 1, "{groups:?}");
        assert_eq!(groups[0]["method"], "identical_bytes");
        let names = |k: &str| groups[0][k].as_array().unwrap().iter().map(|x| x["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        assert_eq!(names("left"), vec!["twin_a", "twin_b"]);
        assert_eq!(names("right"), vec!["twin_c", "twin_d"]);
        for p in v["result"]["pairs"].as_array().unwrap() {
            assert!(!p["left"]["name"].as_str().unwrap().starts_with("twin"), "{p}");
        }

        // What's on one side only.
        assert_eq!(v["result"]["only_left"].as_array().unwrap().iter().filter(|x| x["name"] == "removed").count(), 1);
        assert_eq!(v["result"]["only_right"].as_array().unwrap().iter().filter(|x| x["name"] == "added").count(), 1);
        assert!(limitation(&v, "same_name_not_same_code").is_some() && limitation(&v, "unpaired_not_removed").is_some());
        assert_eq!(v["result"]["counts"]["changed"], 1);

        // One list at a time, and pages of it.
        let v = call(&e, "app_builds_line_up", json!({"left": lp, "right": rp, "show": "changed"}));
        assert_eq!(v["result"]["pairs"].as_array().unwrap().len(), 1);
        assert!(v["result"].get("only_left").is_none());
        let v = call(&e, "app_builds_line_up", json!({"left": lp, "right": rp, "show": "pairs", "limit": 1}));
        assert_eq!(v["coverage"]["status"], "partial");
        assert_eq!(v["coverage"]["next_offset"], 1);
        let v = call(&e, "app_builds_line_up", json!({"left": lp, "right": rp, "detail": "summary"}));
        assert!(v["result"]["saved_evidence"]["evidence_id"].is_string());
        assert_eq!(v["result"]["counts"]["ambiguous_groups"], 1);

        // The summary names the lists it can page, with their lengths: a live Claude Code run
        // asked for `list: "changed"` (a count, and a `show` value) and ran the line-up again.
        let lists = &v["result"]["record"]["lists"];
        for list in ["pairs", "ambiguous", "only_left", "only_right"] {
            assert!(lists[list].is_u64(), "{list} in {lists}");
        }
        assert!(lists.get("changed").is_none(), "{lists}");
        let src = json!({"kind": "saved", "evidence_id": v["result"]["saved_evidence"]["evidence_id"]});
        let err = call_err(&e, "core_evidence_browse", json!({"source": src, "show": {"kind": "rows", "list": "changed", "matching": {"body": "changed"}}}));
        let remedy = err.remediation.clone().unwrap_or_default();
        assert!(remedy.contains(&format!("pairs ({})", lists["pairs"])) && remedy.contains("only_right ("), "{remedy}");
        assert_eq!(err.details.as_ref().and_then(|d| d.get("lists")), Some(lists));
        let err = call_err(&e, "core_evidence_browse", json!({"source": src, "show": {"kind": "rows", "list": "no_such_list"}}));
        assert!(err.remediation.unwrap_or_default().contains("ambiguous ("));
        let page = call(&e, "core_evidence_browse", json!({"source": src, "show": {"kind": "rows", "list": "pairs", "matching": {"body": "changed"}}}));
        assert_eq!(page["result"]["shown"]["total"], 1);
    }

    #[test]
    fn matching_masks_addresses_and_catches_what_masking_hides() {
        // `caller` moves, so its call's offset changes while its instructions don't.
        let callee = pf::plain_body(9);
        let filler = pf::plain_body(8);
        let left = pf::elf_with_functions(&[("callee", callee.clone()), ("", pf::calling_body(0x20, 0, 11))]);
        let right = pf::elf_with_functions(&[("callee", callee.clone()), ("filler", filler), ("", pf::calling_body(0x40, 0, 11))]);
        let (lp, rp) = (temp_file("a.elf", &left), temp_file("b.elf", &right));
        let e = engine();
        let v = call(&e, "app_builds_line_up", json!({"left": lp, "right": rp}));
        let rows = v["result"]["pairs"].as_array().unwrap();
        let moved = rows.iter().find(|p| p["method"] == "masked_bytes").unwrap_or_else(|| panic!("{v}"));
        assert_eq!(moved["body"], "same_apart_from_addresses", "{moved}");
        assert_eq!(moved["confidence"], "medium");

        // The same bytes apart from where the call goes, but it now reaches another named
        // function: that's changed code.
        let other = pf::plain_body(10);
        let left = pf::elf_with_functions(&[("first", callee.clone()), ("second", other.clone()), ("", pf::calling_body(0x40, 0, 11))]);
        let right = pf::elf_with_functions(&[("first", callee), ("second", other), ("", pf::calling_body(0x40, 0x20, 11))]);
        let (lp, rp) = (temp_file("c.elf", &left), temp_file("d.elf", &right));
        let v = call(&e, "app_builds_line_up", json!({"left": lp, "right": rp}));
        let moved = v["result"]["pairs"].as_array().unwrap().iter().find(|p| p["method"] == "masked_bytes").unwrap_or_else(|| panic!("{v}"));
        assert_eq!(moved["body"], "changed", "{moved}");
        assert_eq!(moved["differences"], json!(["calls"]));
    }

    #[test]
    fn matching_a_program_with_itself_and_with_bad_input() {
        let (l, _) = two_builds();
        let lp = temp_file("same.elf", &l);
        let e = engine();
        let v = call(&e, "app_builds_line_up", json!({"left": lp, "right": lp}));
        assert_eq!(v["result"]["counts"]["changed"], 0);
        assert!(v["result"]["pairs"].as_array().unwrap().iter().all(|p| p["body"] == "identical"));
        let junk = temp_file("junk", b"this is not a program");
        assert!(!call_err(&e, "app_builds_line_up", json!({"left": lp, "right": junk})).message.is_empty());
        assert!(!call_err(&e, "app_builds_line_up", json!({"left": "relative", "right": lp})).message.is_empty());
        assert!(!call_err(&e, "app_builds_line_up", json!({"left": lp, "right": lp, "max_file_bytes": u64::MAX})).message.is_empty());
    }

    #[test]
    fn tiny_unnamed_bodies_are_counted_not_paired() {
        // Same small body in both builds, unnamed: it says too little, so it isn't paired.
        let tiny = vec![0x55, 0x48, 0x89, 0xe5, 0x5d, 0xc3];
        let left = pf::elf_with_functions(&[("kept", pf::plain_body(1)), ("", tiny.clone())]);
        let right = pf::elf_with_functions(&[("kept", pf::plain_body(1)), ("", tiny)]);
        let (lp, rp) = (temp_file("t1.elf", &left), temp_file("t2.elf", &right));
        let v = call(&engine(), "app_builds_line_up", json!({"left": lp, "right": rp}));
        assert_eq!(v["result"]["counts"]["pairs"], 1, "{v}");
        assert_eq!(v["result"]["counts"]["only_left_too_small_to_pair"], 1, "{v}");
        assert_eq!(v["result"]["counts"]["only_right_too_small_to_pair"], 1, "{v}");
    }

    #[test]
    fn matching_works_on_arm64_and_says_when_processors_differ() {
        let (arm, _) = craft_anything_testkit::elf64(craft_anything_testkit::ElfArch::Aarch64, true);
        let (x64, _) = craft_anything_testkit::elf64(craft_anything_testkit::ElfArch::X86_64, true);
        let (ap, xp) = (temp_file("arm.elf", &arm), temp_file("x64.elf", &x64));
        let e = engine();
        let v = call(&e, "app_builds_line_up", json!({"left": ap, "right": ap}));
        assert_eq!(v["result"]["left"]["processor"], "arm64");
        assert!(v["result"]["counts"]["pairs"].as_u64().unwrap() >= 2, "{v}");
        assert_eq!(v["result"]["counts"]["changed"], 0);

        // Different processors: names still pair, and no body is called the same or different.
        let v = call(&e, "app_builds_line_up", json!({"left": ap, "right": xp}));
        assert!(limitation(&v, "different_processors").is_some());
        let main = pair(&v, "main");
        assert_eq!((&main["method"], &main["body"]), (&json!("exact_name"), &json!("not_compared")));
        assert_eq!(v["result"]["counts"]["by_method"]["identical_bytes"], 0);
    }

    #[test]
    fn matching_can_be_cancelled() {
        let (l, r) = two_builds();
        let (lp, rp) = (temp_file("x.elf", &l), temp_file("y.elf", &r));
        let e = engine();
        let token = crate::tool::CancelToken::default();
        token.cancel();
        let out = e.call("app_builds_line_up", json!({"left": lp, "right": rp}), CallOptions::new(Caller::Mcp).with_cancel(token));
        assert!(out.is_err());
    }

    #[test]
    fn matching_survives_damaged_builds() {
        let (l, r) = two_builds();
        let rp = temp_file("good.elf", &r);
        let e = engine();
        for (i, m) in craft_anything_testkit::mutations(&l).into_iter().enumerate().take(40) {
            let p = temp_file(&format!("m{i}.elf"), &m);
            let _ = e.call("app_builds_line_up", json!({"left": p, "right": rp}), CallOptions::new(Caller::Mcp));
        }
    }

    fn exported_files(dir: &Path) -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = std::fs::read_dir(dir).unwrap().map(|x| x.unwrap().path()).filter(|x| x.extension().is_some_and(|e| e == "c")).collect();
        v.sort();
        v
    }

    #[test]
    fn export_runs_in_parts_and_does_not_repeat_work() {
        let (bytes, _) = craft_anything_testkit::elf64(craft_anything_testkit::ElfArch::X86_64, true);
        let e = engine_with("prog", &bytes);
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path().join("out");

        let v = call(&e, "native_source_folder_write", json!({"folder": folder, "max_functions": 2}));
        let total = v["result"]["functions_total"].as_u64().unwrap();
        assert!(total > 2, "{v}");
        assert_eq!((&v["result"]["written_now"], &v["result"]["functions_done"], &v["result"]["finished"]), (&json!(2), &json!(2), &json!(false)));
        assert_eq!(v["result"]["stopped_because"], "max_functions");
        assert_eq!(v["result"]["remaining"], total - 2);
        assert!(v["result"]["next_function"].is_string());
        assert_eq!(v["coverage"]["status"], "partial");
        let first_files = exported_files(&folder);
        assert_eq!(first_files.len(), 2);
        let before: Vec<_> = first_files.iter().map(|f| std::fs::metadata(f).unwrap().modified().unwrap()).collect();
        let text = std::fs::read_to_string(&first_files[0]).unwrap();
        assert!(text.starts_with("// "), "{text}");

        // The rest, in a second call: nothing written twice.
        std::thread::sleep(Duration::from_millis(20));
        let v = call(&e, "native_source_folder_write", json!({"folder": folder}));
        assert_eq!(v["result"]["already_done"], 2);
        assert_eq!(v["result"]["written_now"], total - 2);
        assert_eq!(v["result"]["finished"], true);
        assert_eq!(v["result"]["stopped_because"], "finished");
        assert_eq!(v["coverage"]["status"], "complete");
        let after: Vec<_> = first_files.iter().map(|f| std::fs::metadata(f).unwrap().modified().unwrap()).collect();
        assert_eq!(before, after, "finished functions are skipped");
        assert_eq!(exported_files(&folder).len() as u64, total);

        // A third call has nothing to do.
        let v = call(&e, "native_source_folder_write", json!({"folder": folder}));
        assert_eq!((&v["result"]["written_now"], &v["result"]["already_done"]), (&json!(0), &json!(total)));

        // The state file is versioned and says what it's about.
        let state: Value = serde_json::from_slice(&std::fs::read(folder.join(EXPORT_STATE_FILE)).unwrap()).unwrap();
        assert_eq!(state["version"], 2);
        assert_eq!(state["functions"].as_object().unwrap().len() as u64, total);
        assert_eq!(state["target_sha256"], v["result"]["target_sha256"]);

        // A file that went missing is written again, and only that one.
        std::fs::remove_file(&first_files[0]).unwrap();
        let v = call(&e, "native_source_folder_write", json!({"folder": folder}));
        assert_eq!((&v["result"]["written_now"], &v["result"]["replaced_missing"]), (&json!(1), &json!(1)));
        assert!(first_files[0].is_file());
    }

    #[test]
    fn export_refuses_another_target_and_other_peoples_folders() {
        let (a, _) = craft_anything_testkit::elf64(craft_anything_testkit::ElfArch::X86_64, true);
        let (b, _) = craft_anything_testkit::elf64(craft_anything_testkit::ElfArch::Aarch64, true);
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path().join("out");
        let e = engine_with("a", &a);
        let v = call(&e, "native_source_folder_write", json!({"folder": folder, "max_functions": 1}));
        assert_eq!(v["result"]["written_now"], 1);
        let count = exported_files(&folder).len();

        let other = engine_with("b", &b);
        let err = call_err(&other, "native_source_folder_write", json!({"folder": folder}));
        assert!(err.message.contains("different file"), "{}", err.message);
        assert_eq!(exported_files(&folder).len(), count, "nothing was added");

        // A folder with someone's files in it.
        let theirs = tempfile::tempdir().unwrap();
        std::fs::write(theirs.path().join("notes.txt"), b"keep me").unwrap();
        let err = call_err(&e, "native_source_folder_write", json!({"folder": theirs.path()}));
        assert!(err.message.contains("other files"), "{}", err.message);
        assert_eq!(std::fs::read(theirs.path().join("notes.txt")).unwrap(), b"keep me");

        // A state file from the future, or damaged: left alone and refused.
        for bad in [&b"{\"version\":99}"[..], b"not json", b"{}", b"{\"version\":1}"] {
            let dir = tempfile::tempdir().unwrap();
            let state = dir.path().join(EXPORT_STATE_FILE);
            std::fs::write(&state, bad).unwrap();
            let err = call_err(&e, "native_source_folder_write", json!({"folder": dir.path()}));
            assert!(err.message.contains("state file"), "{}", err.message);
            assert_eq!(std::fs::read(&state).unwrap(), bad);
        }

        // Bad parameters and a file in the folder's place.
        assert!(!call_err(&e, "native_source_folder_write", json!({"folder": "relative/path"})).message.is_empty());
        assert!(!call_err(&e, "native_source_folder_write", json!({"folder": folder, "max_functions": 0})).message.is_empty());
        assert!(!call_err(&e, "native_source_folder_write", json!({"folder": folder, "max_seconds": 3601})).message.is_empty());
        let file = temp_file("a-file", b"x");
        assert!(!call_err(&e, "native_source_folder_write", json!({"folder": file})).message.is_empty());
    }

    #[test]
    fn export_stops_at_its_time_limit_and_when_cancelled() {
        let (bytes, _) = craft_anything_testkit::elf64(craft_anything_testkit::ElfArch::X86_64, true);
        let e = engine_with("prog", &bytes);
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path().join("out");

        let v = call(&e, "native_source_folder_write", json!({"folder": folder, "max_seconds": 0}));
        assert_eq!((&v["result"]["stopped_because"], &v["result"]["written_now"]), (&json!("time_limit"), &json!(0)));
        assert!(v["result"]["remaining"].as_u64().unwrap() > 0);

        // Cancelled mid-way: refused now, carried on later.
        let token = crate::tool::CancelToken::default();
        token.cancel();
        let out = e.call("native_source_folder_write", json!({"folder": folder}), CallOptions::new(Caller::Mcp).with_cancel(token));
        assert!(out.is_err());
        let v = call(&e, "native_source_folder_write", json!({"folder": folder}));
        assert_eq!(v["result"]["finished"], true);
    }

    #[test]
    fn export_counts_missing_files_even_when_the_writing_budget_is_zero() {
        let (bytes, _) = craft_anything_testkit::elf64(craft_anything_testkit::ElfArch::X86_64, true);
        let e = engine_with("prog", &bytes);
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path().join("out");
        let first = call(&e, "native_source_folder_write", json!({"folder": folder}));
        let total = first["result"]["functions_total"].as_u64().unwrap();
        let files = exported_files(&folder);
        std::fs::remove_file(&files[0]).unwrap();
        std::fs::remove_file(files.last().unwrap()).unwrap();

        let v = call(&e, "native_source_folder_write", json!({"folder": folder, "max_seconds": 0}));
        assert_eq!(v["result"]["finished"], false);
        assert_eq!(v["result"]["functions_done"], total - 2);
        assert_eq!(v["result"]["already_done"], total - 2);
        assert_eq!(v["result"]["functions_by_engine"]["builtin"], total - 2);
        assert_eq!(v["result"]["remaining"], 2);
        assert_eq!(v["result"]["written_now"], 0);
        assert_eq!(v["result"]["replaced_missing"], 0);
        assert_eq!(v["result"]["stopped_because"], "time_limit");
        assert_eq!(v["coverage"]["status"], "partial");
        assert_eq!(v["coverage"]["examined"], total - 2);

        let v = call(&e, "native_source_folder_write", json!({"folder": folder, "max_functions": 1}));
        assert_eq!(v["result"]["finished"], false);
        assert_eq!(v["result"]["functions_done"], total - 1);
        assert_eq!(v["result"]["replaced_missing"], 1);
        assert_eq!(v["result"]["remaining"], 1);
        assert_eq!(v["result"]["stopped_because"], "max_functions");
        let v = call(&e, "native_source_folder_write", json!({"folder": folder}));
        assert_eq!(v["result"]["finished"], true);
        assert_eq!(v["result"]["functions_done"], total);
    }

    #[test]
    fn export_refuses_damaged_current_provenance_and_oversized_state() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join(EXPORT_STATE_FILE);
        let bad = br#"{"version":2,"target_sha256":"test","target_name":"sample","functions":{"0x10":{"file":"sample.c","name":"sample","lines":1,"structured":null}}}"#;
        std::fs::write(&path, bad).unwrap();
        assert!(open_export_state(tmp.path(), "test", "sample").unwrap_err().message.contains("source"));
        assert_eq!(std::fs::read(&path).unwrap(), bad);

        std::fs::File::create(&path).unwrap().set_len(MAX_EXPORT_STATE_BYTES + 1).unwrap();
        let e = open_export_state(tmp.path(), "test", "sample").unwrap_err();
        assert!(e.message.contains("limit"), "{e:?}");
        assert_eq!(std::fs::metadata(&path).unwrap().len(), MAX_EXPORT_STATE_BYTES + 1);
    }

    #[test]
    fn the_source_export_schema_is_current() {
        let published = include_str!("../../../../docs/schemas/pseudocode-export.schema.json");
        assert_eq!(source_export_schema(), published.replace("\r\n", "\n"));
    }

    #[test]
    fn export_file_names_are_safe_whatever_a_program_calls_things() {
        for name in ["../../etc/passwd", "..\\..\\x", "a/b", "CON", "nul\0", "\u{202e}gnp.exe", "", "...", "名前", &"x".repeat(5000)] {
            let f = export_file_name(0x1234, name);
            assert!(f.starts_with("0000000000001234"), "{f}");
            assert!(f.ends_with(".c"), "{f}");
            assert!(f.len() < 96, "{f}");
            assert!(f.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.'), "{f}");
            assert_eq!(f.matches('.').count(), 1, "{f}");
        }
        assert!(!comment_safe("a\nsystem(\"x\");\r\u{2028}").contains(['\n', '\r']));
    }
}
