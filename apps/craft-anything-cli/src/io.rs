//! The two streams a command writes to, so `run` can be called with any writers and a test reads
//! what a command printed.

use crate::output::{self, Format};
use serde_json::Value;
use std::io::Write;

/// Standard output and standard error of one run.
pub struct Io<'a> {
    pub out: &'a mut dyn Write,
    pub err: &'a mut dyn Write,
    /// Pretty-print JSON: set when standard output is a terminal.
    pub pretty: bool,
    /// A write or flush failed for a reason other than a closed pipe: what the caller was meant to
    /// get is missing, so the run must not report success.
    failed: bool,
}

impl<'a> Io<'a> {
    pub fn new(out: &'a mut dyn Write, err: &'a mut dyn Write) -> Self {
        Self { out, err, pretty: true, failed: false }
    }

    /// Whether any output was lost to a write error (a closed pipe, `| head`, does not count).
    pub fn failed(&self) -> bool {
        self.failed
    }

    /// Keep the failure unless it is a closed pipe, which is not worth failing over.
    fn note(&mut self, result: std::io::Result<()>) {
        if let Err(e) = result
            && e.kind() != std::io::ErrorKind::BrokenPipe
        {
            self.failed = true;
        }
    }

    /// A line on stdout.
    pub fn line(&mut self, s: &str) {
        let r = self.out.write_all(s.as_bytes()).and_then(|()| self.out.write_all(b"\n")).and_then(|()| self.out.flush());
        self.note(r);
    }

    /// A line on stdout that the caller must get: true when all of it was written. Unlike
    /// [`Io::line`], a closed pipe is a failure here, because the caller then never gets the line.
    pub fn line_written(&mut self, s: &str) -> bool {
        self.out.write_all(s.as_bytes()).and_then(|()| self.out.write_all(b"\n")).and_then(|()| self.out.flush()).is_ok()
    }

    /// Text on stdout as it is, with no line end added.
    pub fn raw(&mut self, s: &str) {
        let r = self.out.write_all(s.as_bytes()).and_then(|()| self.out.flush());
        self.note(r);
    }

    /// Text on stderr as it is, flushed so a prompt shows before the answer is read.
    pub fn err_raw(&mut self, s: &str) {
        let r = self.err.write_all(s.as_bytes()).and_then(|()| self.err.flush());
        self.note(r);
    }

    /// A value in the chosen format, on stdout.
    pub fn emit(&mut self, v: &Value, f: Format) {
        let text = output::render(v, f, self.pretty);
        self.line(&text);
    }

    /// `error: <message>` on stderr.
    pub fn error(&mut self, message: impl std::fmt::Display) {
        self.err_raw(&format!("error: {message}\n"));
    }

    /// `warning: <message>` on stderr.
    pub fn warning(&mut self, message: impl std::fmt::Display) {
        self.err_raw(&format!("warning: {message}\n"));
    }
}

/// `println!` to the run's stdout.
macro_rules! outln {
    ($io:expr) => {{ $io.line("") }};
    ($io:expr, $($arg:tt)*) => {{ $io.line(&format!($($arg)*)) }};
}

/// `print!` to the run's stdout.
macro_rules! outp {
    ($io:expr, $($arg:tt)*) => {{ $io.raw(&format!($($arg)*)) }};
}

/// `eprintln!` to the run's stderr.
macro_rules! errln {
    ($io:expr) => {{ $io.err_raw("\n") }};
    ($io:expr, $($arg:tt)*) => {{ $io.err_raw(&format!("{}\n", format_args!($($arg)*))) }};
}

/// `eprint!` to the run's stderr, flushed so a prompt shows before the answer is read.
macro_rules! errp {
    ($io:expr, $($arg:tt)*) => {{ $io.err_raw(&format!($($arg)*)) }};
}
