//! Filesystem results that may be absent: a missing path is expected, anything else is logged.

/// `Some` on success; `None` for a path that isn't there; `None` with a warning for any other error.
/// `what` is a fixed operation and file role such as "Removing a note file": the warning carries it
/// and the error kind only, never the path or the raw error, which can name private folders.
pub(crate) fn present<T>(result: std::io::Result<T>, what: &str) -> Option<T> {
    match result {
        Ok(v) => Some(v),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            log::warn!("{what} failed: {:?}", e.kind());
            None
        }
    }
}
