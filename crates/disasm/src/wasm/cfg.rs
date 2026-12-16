//! WebAssembly basic blocks, control-flow graphs and direct-call graphs built from decoded bodies.

use std::collections::{BTreeSet, HashMap, HashSet};

use craft_anything_formats::wasm::{WasmImport, WasmReport};
use serde::Serialize;
use wasmparser::{Parser, Payload, TypeRef};

use super::{FunctionMeta, RawCall, WasmCode, WasmFunctionCode};
use crate::decode::{Flow, Insn, Op};
use crate::{Control, DisasmError};

/// The CFG and direct-call graph derived from a decoded WebAssembly module.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WasmAnalysis {
    /// The decoded operators the graphs were built from.
    pub code: WasmCode,
    /// Basic blocks and structured control constructs for each decoded function, aligned with
    /// [`WasmCode::functions`](super::WasmCode::functions).
    pub functions: Vec<WasmFunctionGraph>,
    /// Function imports retained by the module listing, in function-index order. An omitted
    /// import is disclosed by `limitations` and sets `truncated`.
    pub imports: Vec<WasmImportedFunction>,
    /// Direct `call` and `return_call` edges, including edges to imported functions.
    pub call_graph: Vec<WasmCallEdge>,
    /// `call_indirect`, `call_ref` and tail-call variants whose target is computed at run time.
    pub indirect_calls: Vec<WasmIndirectCall>,
    /// Some functions, operators, targets, handlers or imports were omitted by the limits or a
    /// truncated module listing; see the function fields and `limitations`.
    pub truncated: bool,
    /// Honest coverage notes for this analysis.
    pub limitations: Vec<String>,
}

impl WasmAnalysis {
    /// The CFG for a decoded function index, if the function was decoded.
    pub fn function(&self, index: u32) -> Option<&WasmFunctionGraph> {
        self.functions.iter().find(|function| function.index == index)
    }

    /// The retained import node for a function index, when the module listing kept its identity.
    pub fn import(&self, index: u32) -> Option<&WasmImportedFunction> {
        self.imports.iter().find(|import| import.index == index)
    }
}

/// Basic blocks and structured constructs of one decoded function.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WasmFunctionGraph {
    /// Function index in the WebAssembly function index space (imports first).
    pub index: u32,
    /// Basic blocks in file-offset order. Every decoded operator belongs to one block.
    pub blocks: Vec<WasmBlock>,
    /// Structured constructs opened in this function, in opening order. A construct left open by
    /// a damaged or truncated body has no `end`.
    pub constructs: Vec<WasmConstruct>,
}

/// A maximal straight-line run of WebAssembly operators with one entry and one exit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WasmBlock {
    /// File offset of the first operator.
    pub start: u64,
    /// File offset just past the last operator.
    pub end: u64,
    /// Index of the first operator in [`WasmFunctionCode::insns`](super::WasmFunctionCode::insns).
    pub first: usize,
    /// Number of operators in this block.
    pub count: usize,
    /// Successor block start offsets, deduplicated and in branch-target order.
    pub successors: Vec<u64>,
    /// How this block leaves.
    pub terminator: WasmTerminator,
}

/// How a basic block leaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WasmTerminator {
    /// Falls through into the next block (the operator itself continues, such as `block`, `end`
    /// or `call`, but another branch target starts the next block).
    Fallthrough,
    /// `br` or a resolved unconditional jump.
    Jump,
    /// A conditional branch (`if`, `br_if` or the `br_on_*` family): its target and/or fallthrough.
    Branch,
    /// `br_table`: `successors` holds its resolved targets; a truncated table is disclosed by the
    /// function's `truncated`/`error` fields.
    BranchTable,
    /// `return` or the function's final `end`.
    Return,
    /// `unreachable`, `throw`, `throw_ref` or `rethrow`.
    Stop,
    /// `return_call`, `return_call_indirect` or `return_call_ref`.
    TailCall,
    /// The decoded body stopped before a decidable terminator, or an unresolved indirect jump was
    /// left without targets.
    Unknown,
}

/// A structured control construct in one function.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WasmConstruct {
    /// Which structured instruction opened this construct.
    pub kind: WasmConstructKind,
    /// File offset of the opening operator (`block`, `loop`, `if`, `try` or `try_table`).
    pub start: u64,
    /// File offset of the matching `end` (or legacy `delegate`), when decoded.
    pub end: Option<u64>,
    /// File offset of the `else` operator for an `if` with an `else` branch.
    pub else_at: Option<u64>,
    /// Exception handlers declared by `try_table` or legacy `try`/`catch`/`catch_all`/`delegate`.
    pub handlers: Vec<WasmHandler>,
}

/// A kind of structured control construct.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WasmConstructKind {
    Block,
    Loop,
    If,
    Try,
    TryTable,
}

/// One exception handler or forwarding entry on a `try_table` or legacy `try`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WasmHandler {
    /// Whether this is a typed catch, catch-all, legacy catch or delegate.
    pub kind: WasmHandlerKind,
    /// File offset of the operator that declared or enters this handler: the `try_table` for its
    /// catches, or the `catch`/`catch_all`/`delegate` operator for a legacy `try`.
    pub at: u64,
    /// Exception tag index for a tagged catch.
    pub tag: Option<u32>,
    /// Label depth named by a `try_table` catch or legacy `delegate`.
    pub depth: Option<u32>,
    /// Resolved label destination for a `try_table` catch or legacy `delegate`, when known: the
    /// branch target for a catch; for a delegate, the destination its label depth names (a loop's
    /// start, or another block's or the function's final `end`). A delegated exception is not
    /// caught there: it goes to the active catch handlers of the `try` that label names, or the
    /// next matching enclosing `try` (or the caller) when that label isn't such a `try`. Handler
    /// edges are not CFG successors yet.
    pub target: Option<u64>,
    /// First operator of a legacy `catch`/`catch_all` body (the operator after the handler
    /// marker), when decoded.
    pub body: Option<u64>,
}

/// Which exception-handler form a [`WasmHandler`] records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WasmHandlerKind {
    Catch,
    CatchRef,
    CatchAll,
    CatchAllRef,
    LegacyCatch,
    LegacyCatchAll,
    Delegate,
}

/// A function import retained by the module listing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WasmImportedFunction {
    /// Index in the function index space (imports first).
    pub index: u32,
    pub module: Option<String>,
    pub name: Option<String>,
    pub signature: Option<String>,
}

/// One direct call edge in the WebAssembly call graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WasmCallEdge {
    /// Function index of the caller.
    pub caller: u32,
    /// File offset of the `call` or `return_call` operator.
    pub site: u64,
    /// The called function or import.
    pub target: WasmCallTarget,
    /// Whether the call is a tail call (`return_call`).
    pub tail: bool,
}

/// Where a direct call goes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WasmCallTarget {
    /// A defined function from the module listing, with the body offset the listing reported.
    Function { index: u32, body_offset: u64 },
    /// An imported function, resolved through [`WasmAnalysis::import`](WasmAnalysis::import) when
    /// the module listing retained its identity.
    Import { index: u32 },
    /// A function index the module listing did not identify or retain.
    Unknown { index: u32 },
}

/// A call whose target is computed at run time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WasmIndirectCall {
    /// Function index of the caller.
    pub caller: u32,
    /// File offset of the call operator.
    pub site: u64,
    /// Which indirect or tail-indirect call form this is.
    pub kind: WasmIndirectCallKind,
}

/// Which indirect call operator was seen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WasmIndirectCallKind {
    CallIndirect,
    CallRef,
    ReturnCallIndirect,
    ReturnCallRef,
}

const LIMIT_TARGET: &str = "a control-flow target was outside the decoded operators";
const LIMIT_HANDLER: &str = "an exception handler target could not be resolved to a decoded operator";
const LIMIT_OPEN: &str = "a structured control construct was left open when decoding stopped";
const LIMIT_EXCEPTIONS: &str = "exception edges are recorded on constructs, not as CFG successors yet";
const LIMIT_UNKNOWN_CALL: &str = "a direct call targets a function missing from the module listing";
const LIMIT_IMPORTS: &str = "some import metadata is unavailable because the module's import listing is incomplete";
const LIMIT_FALL_OFF: &str = "decoded code ends before a terminating operator";
const LIMIT_INDIRECT_JUMP: &str = "an unresolved indirect jump has no decoded targets";

/// Build the public analysis from the decode pass, keeping every omission honest in limitations.
pub(super) fn build(data: &[u8], report: WasmReport, code: WasmCode, meta: Vec<FunctionMeta>, ctl: &dyn Control) -> Result<WasmAnalysis, DisasmError> {
    if ctl.cancelled() {
        return Err(DisasmError::Cancelled);
    }
    let mut limitations = BTreeSet::new();
    let (imports, mut imports_incomplete) = collect_imports(data, &report.imports, ctl)?;
    let expected_imports = usize::try_from(report.imported_functions).ok();
    imports_incomplete |= expected_imports != Some(imports.len());
    if imports_incomplete {
        limitations.insert(LIMIT_IMPORTS.to_string());
    }
    let defined: HashMap<u32, u64> = report.functions.iter().map(|function| (function.index, function.body_offset)).collect();
    let mut functions = Vec::with_capacity(code.functions.len());
    let mut call_graph = Vec::new();
    let mut indirect_calls = Vec::new();
    let mut meta_iter = meta.into_iter();
    let mut work = 0usize;
    for function in &code.functions {
        if work.is_multiple_of(4096) && ctl.cancelled() {
            return Err(DisasmError::Cancelled);
        }
        work = work.saturating_add(function.insns.len());
        let function_meta = meta_iter.next().unwrap_or_default();
        functions.push(analyze_function(function, &function_meta, ctl, &mut limitations)?);
        for (position, call) in function_meta.calls.iter().enumerate() {
            if position.is_multiple_of(4096) && ctl.cancelled() {
                return Err(DisasmError::Cancelled);
            }
            match *call {
                RawCall::Direct { site, function_index, tail } => {
                    let target = if function_index < report.imported_functions {
                        WasmCallTarget::Import { index: function_index }
                    } else if let Some(&body_offset) = defined.get(&function_index) {
                        WasmCallTarget::Function { index: function_index, body_offset }
                    } else {
                        limitations.insert(LIMIT_UNKNOWN_CALL.to_string());
                        WasmCallTarget::Unknown { index: function_index }
                    };
                    call_graph.push(WasmCallEdge { caller: function.index, site, target, tail });
                }
                RawCall::Indirect { site, kind } => indirect_calls.push(WasmIndirectCall { caller: function.index, site, kind }),
            }
        }
    }
    if ctl.cancelled() {
        return Err(DisasmError::Cancelled);
    }
    let truncated = code.truncated || imports_incomplete;
    Ok(WasmAnalysis { code, functions, imports, call_graph, indirect_calls, truncated, limitations: limitations.into_iter().collect() })
}

/// Retain only function imports that the module listing kept, carrying each one's original
/// function index. Raw imports are read with `wasmparser` so omitted entries are never mistaken
/// for positional indices; all text still comes from the retained listing.
fn collect_imports(data: &[u8], retained: &[WasmImport], ctl: &dyn Control) -> Result<(Vec<WasmImportedFunction>, bool), DisasmError> {
    let mut imports = Vec::new();
    let mut next_retained = 0usize;
    let mut omitted = false;
    let mut parse_failed = false;
    let mut next_function = 0u32;
    let mut checked = 0usize;
    for payload in Parser::new(0).parse_all(data) {
        if checked.is_multiple_of(1024) && ctl.cancelled() {
            return Err(DisasmError::Cancelled);
        }
        checked = checked.saturating_add(1);
        match payload {
            Ok(Payload::Version { .. }) | Ok(Payload::TypeSection(_)) | Ok(Payload::CustomSection(_)) => {}
            Ok(Payload::ImportSection(reader)) => {
                let mut scanned = 0usize;
                for import in reader.into_imports() {
                    if scanned.is_multiple_of(1024) && ctl.cancelled() {
                        return Err(DisasmError::Cancelled);
                    }
                    scanned = scanned.saturating_add(1);
                    let Ok(import) = import else {
                        parse_failed = true;
                        break;
                    };
                    let (kind, type_index, function_index) = match import.ty {
                        TypeRef::Func(type_index) | TypeRef::FuncExact(type_index) => {
                            let function_index = next_function;
                            next_function = next_function.saturating_add(1);
                            ("func", Some(type_index), Some(function_index))
                        }
                        TypeRef::Table(_) => ("table", None, None),
                        TypeRef::Memory(_) => ("memory", None, None),
                        TypeRef::Global(_) => ("global", None, None),
                        TypeRef::Tag(tag) => ("tag", Some(tag.func_type_idx), None),
                    };
                    let matched = retained.get(next_retained).is_some_and(|entry| {
                        entry.kind == kind && entry.module.as_str() == import.module && entry.name.as_str() == import.name && entry.type_index == type_index
                    });
                    if matched {
                        if let Some(entry) = retained.get(next_retained) {
                            if let Some(index) = function_index {
                                imports.push(WasmImportedFunction {
                                    index,
                                    module: Some(entry.module.clone()),
                                    name: Some(entry.name.clone()),
                                    signature: Some(entry.signature.clone()),
                                });
                            }
                            next_retained = next_retained.saturating_add(1);
                        }
                    } else if function_index.is_some() {
                        omitted = true;
                    }
                }
                break;
            }
            Ok(_) => break,
            Err(_) => {
                parse_failed = true;
                break;
            }
        }
    }
    Ok((imports, omitted || parse_failed || next_retained < retained.len()))
}

/// Partition one decoded function into basic blocks and attach its structured constructs.
fn analyze_function(
    function: &WasmFunctionCode,
    meta: &FunctionMeta,
    ctl: &dyn Control,
    limitations: &mut BTreeSet<String>,
) -> Result<WasmFunctionGraph, DisasmError> {
    let insns = &function.insns;
    if insns.is_empty() {
        record_construct_limitations(meta, limitations);
        return Ok(WasmFunctionGraph { index: function.index, blocks: Vec::new(), constructs: meta.constructs.clone() });
    }
    let addresses: HashSet<u64> = insns.iter().map(|insn| insn.addr).collect();
    let calls: HashMap<u64, RawCall> = meta
        .calls
        .iter()
        .map(|call| match *call {
            RawCall::Direct { site, .. } | RawCall::Indirect { site, .. } => (site, *call),
        })
        .collect();
    let branch_tables: HashSet<u64> = meta.branch_tables.iter().copied().collect();
    let conditional_jumps: HashSet<u64> = meta.unresolved_conditionals.iter().copied().collect();
    let mut leaders = BTreeSet::new();
    if let Some(first) = insns.first() {
        leaders.insert(first.addr);
    }
    for (index, insn) in insns.iter().enumerate() {
        if index.is_multiple_of(4096) && ctl.cancelled() {
            return Err(DisasmError::Cancelled);
        }
        match &insn.flow {
            Flow::Jump { target } | Flow::Cond { target } => {
                if addresses.contains(target) {
                    leaders.insert(*target);
                }
            }
            Flow::IndirectJump { .. } => {
                for op in &insn.ops {
                    if let Op::Addr(target) = op
                        && addresses.contains(target)
                    {
                        leaders.insert(*target);
                    }
                }
            }
            _ => {}
        }
        if insn.flow.ends_block()
            && let Some(next) = insns.get(index + 1)
        {
            leaders.insert(next.addr);
        }
    }
    let mut checked_handlers = 0usize;
    for construct in &meta.constructs {
        for handler in &construct.handlers {
            if checked_handlers.is_multiple_of(4096) && ctl.cancelled() {
                return Err(DisasmError::Cancelled);
            }
            checked_handlers = checked_handlers.saturating_add(1);
            if let Some(target) = handler.target {
                if addresses.contains(&target) {
                    leaders.insert(target);
                } else {
                    limitations.insert(LIMIT_HANDLER.to_string());
                }
            }
        }
    }
    record_construct_limitations(meta, limitations);
    let mut blocks = Vec::new();
    let mut first = 0usize;
    while let Some(start_insn) = insns.get(first) {
        if first.is_multiple_of(4096) && ctl.cancelled() {
            return Err(DisasmError::Cancelled);
        }
        let mut next = first.saturating_add(1);
        while let Some(insn) = insns.get(next) {
            if next.is_multiple_of(4096) && ctl.cancelled() {
                return Err(DisasmError::Cancelled);
            }
            if leaders.contains(&insn.addr) {
                break;
            }
            next = next.saturating_add(1);
        }
        let Some(last_insn) = next.checked_sub(1).and_then(|index| insns.get(index)) else { break };
        let next_addr = insns.get(next).map(|insn| insn.addr);
        let (terminator, successors) = block_exit(last_insn, next_addr, &leaders, &calls, &branch_tables, &conditional_jumps, limitations);
        blocks.push(WasmBlock { start: start_insn.addr, end: last_insn.end(), first, count: next.saturating_sub(first), successors, terminator });
        if next <= first {
            break;
        }
        first = next;
    }
    Ok(WasmFunctionGraph { index: function.index, blocks, constructs: meta.constructs.clone() })
}

/// Add coverage notes for open constructs, exception-handler metadata and unresolved labels.
fn record_construct_limitations(meta: &FunctionMeta, limitations: &mut BTreeSet<String>) {
    if meta.constructs.iter().any(|construct| construct.end.is_none()) {
        limitations.insert(LIMIT_OPEN.to_string());
    }
    if meta.constructs.iter().any(|construct| !construct.handlers.is_empty()) {
        limitations.insert(LIMIT_EXCEPTIONS.to_string());
    }
    if meta
        .constructs
        .iter()
        .any(|construct| construct.handlers.iter().any(|handler| handler.depth.is_some() && handler.target.is_none() && construct.end.is_some()))
    {
        limitations.insert(LIMIT_HANDLER.to_string());
    }
}

/// Compute a block's terminator kind and successor block starts from its last operator.
fn block_exit(
    last: &Insn,
    next_addr: Option<u64>,
    leaders: &BTreeSet<u64>,
    calls: &HashMap<u64, RawCall>,
    branch_tables: &HashSet<u64>,
    conditional_jumps: &HashSet<u64>,
    limitations: &mut BTreeSet<String>,
) -> (WasmTerminator, Vec<u64>) {
    if let Some(call) = calls.get(&last.addr) {
        match call {
            RawCall::Direct { tail: true, .. } => return (WasmTerminator::TailCall, Vec::new()),
            RawCall::Indirect { kind: WasmIndirectCallKind::ReturnCallIndirect | WasmIndirectCallKind::ReturnCallRef, .. } => {
                return (WasmTerminator::TailCall, Vec::new());
            }
            _ => {}
        }
    }
    match last.flow {
        Flow::Next | Flow::Call { .. } | Flow::IndirectCall { .. } => {
            let Some(next_addr) = next_addr else {
                limitations.insert(LIMIT_FALL_OFF.to_string());
                return (WasmTerminator::Unknown, Vec::new());
            };
            let mut successors = Vec::new();
            let mut seen = BTreeSet::new();
            push_successor(&mut successors, &mut seen, next_addr, leaders, limitations);
            if successors.is_empty() { (WasmTerminator::Unknown, successors) } else { (WasmTerminator::Fallthrough, successors) }
        }
        Flow::Jump { target } => {
            let mut successors = Vec::new();
            let mut seen = BTreeSet::new();
            push_successor(&mut successors, &mut seen, target, leaders, limitations);
            if successors.is_empty() { (WasmTerminator::Unknown, successors) } else { (WasmTerminator::Jump, successors) }
        }
        Flow::Cond { target } => {
            let mut successors = Vec::new();
            let mut seen = BTreeSet::new();
            push_successor(&mut successors, &mut seen, target, leaders, limitations);
            if let Some(next_addr) = next_addr {
                push_successor(&mut successors, &mut seen, next_addr, leaders, limitations);
            } else {
                limitations.insert(LIMIT_FALL_OFF.to_string());
            }
            if successors.is_empty() { (WasmTerminator::Unknown, successors) } else { (WasmTerminator::Branch, successors) }
        }
        Flow::IndirectJump { .. } => {
            if !branch_tables.contains(&last.addr) {
                limitations.insert(LIMIT_INDIRECT_JUMP.to_string());
                if !conditional_jumps.contains(&last.addr) {
                    return (WasmTerminator::Unknown, Vec::new());
                }
                let mut successors = Vec::new();
                let mut seen = BTreeSet::new();
                if let Some(next_addr) = next_addr {
                    push_successor(&mut successors, &mut seen, next_addr, leaders, limitations);
                } else {
                    limitations.insert(LIMIT_FALL_OFF.to_string());
                }
                return if successors.is_empty() { (WasmTerminator::Unknown, successors) } else { (WasmTerminator::Branch, successors) };
            }
            let mut successors = Vec::new();
            let mut seen = BTreeSet::new();
            for op in &last.ops {
                if let Op::Addr(target) = op {
                    push_successor(&mut successors, &mut seen, *target, leaders, limitations);
                }
            }
            if successors.is_empty() {
                limitations.insert(LIMIT_INDIRECT_JUMP.to_string());
                (WasmTerminator::Unknown, successors)
            } else {
                (WasmTerminator::BranchTable, successors)
            }
        }
        Flow::Return => (WasmTerminator::Return, Vec::new()),
        Flow::Stop => (WasmTerminator::Stop, Vec::new()),
    }
}

/// Keep a deduplicated successor that is a real block start, or disclose the missing target.
fn push_successor(successors: &mut Vec<u64>, seen: &mut BTreeSet<u64>, target: u64, leaders: &BTreeSet<u64>, limitations: &mut BTreeSet<String>) {
    if !leaders.contains(&target) {
        limitations.insert(LIMIT_TARGET.to_string());
        return;
    }
    if seen.insert(target) {
        successors.push(target);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NoControl;

    fn leb(out: &mut Vec<u8>, mut value: usize) {
        loop {
            let byte = (value & 0x7f) as u8;
            value >>= 7;
            out.push(byte | if value == 0 { 0 } else { 0x80 });
            if value == 0 {
                break;
            }
        }
    }

    fn section(module: &mut Vec<u8>, id: u8, body: &[u8]) {
        module.push(id);
        leb(module, body.len());
        module.extend_from_slice(body);
    }

    fn import_module() -> Vec<u8> {
        let mut module = b"\0asm\x01\0\0\0".to_vec();
        section(&mut module, 1, &[1, 0x60, 0, 0]);
        let mut imports = vec![4u8];
        imports.extend_from_slice(&[3, b'e', b'n', b'v', 1, b'a', 0, 0]);
        imports.extend_from_slice(&[3, b'e', b'n', b'v', 6, b'h', b'i', b'd', b'd', b'e', b'n', 0, 0]);
        imports.extend_from_slice(&[3, b'e', b'n', b'v', 1, b't', 1, 0x70, 0, 0]);
        imports.extend_from_slice(&[3, b'e', b'n', b'v', 1, b'b', 0, 0]);
        section(&mut module, 2, &imports);
        module
    }

    fn import(module: &str, name: &str, kind: &'static str, type_index: Option<u32>, signature: &str) -> WasmImport {
        WasmImport { module: module.into(), name: name.into(), kind, type_index, signature: signature.into() }
    }

    #[test]
    fn retained_imports_keep_their_original_function_indices() {
        let data = import_module();
        let partial = vec![
            import("env", "a", "func", Some(0), "() -> ()"),
            import("env", "t", "table", None, "table min 0"),
            import("env", "b", "func", Some(0), "() -> ()"),
        ];
        let (imports, incomplete) = collect_imports(&data, &partial, &NoControl).unwrap();
        assert!(incomplete);
        assert_eq!(imports.iter().map(|entry| (entry.index, entry.name.as_deref())).collect::<Vec<_>>(), [(0, Some("a")), (2, Some("b"))]);

        let all = vec![
            import("env", "a", "func", Some(0), "() -> ()"),
            import("env", "hidden", "func", Some(0), "() -> ()"),
            import("env", "t", "table", None, "table min 0"),
            import("env", "b", "func", Some(0), "() -> ()"),
        ];
        let (imports, incomplete) = collect_imports(&data, &all, &NoControl).unwrap();
        assert!(!incomplete);
        assert_eq!(imports.iter().map(|entry| entry.index).collect::<Vec<_>>(), [0, 1, 2]);
    }

    #[test]
    fn import_collection_honours_cancellation() {
        struct Stop;
        impl Control for Stop {
            fn cancelled(&self) -> bool {
                true
            }
        }
        assert_eq!(collect_imports(&import_module(), &[], &Stop), Err(DisasmError::Cancelled));
    }
}
