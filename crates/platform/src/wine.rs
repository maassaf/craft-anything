//! Starting a Windows program where Windows programs don't run: on Linux and the other Unix
//! systems, through Wine when it is installed. Windows runs its own programs directly.

use std::io::Read as _;
use std::path::{Path, PathBuf};

/// Whether `path` is a Windows program by its bytes: an `MZ` header whose `e_lfanew` points at a
/// `PE\0\0` signature. The name is not trusted (a renamed ELF is not one).
pub fn is_windows_program(path: &Path) -> bool {
    let mut head = Vec::new();
    if std::fs::File::open(path).and_then(|f| f.take(4096).read_to_end(&mut head)).is_err() {
        return false;
    }
    has_pe_header(&head)
}

fn has_pe_header(head: &[u8]) -> bool {
    if !head.starts_with(b"MZ") {
        return false;
    }
    let Some(at) = head.get(0x3c..0x40).and_then(|b| <[u8; 4]>::try_from(b).ok()).map(u32::from_le_bytes) else { return false };
    usize::try_from(at).ok().and_then(|at| head.get(at..at.checked_add(4)?)) == Some(b"PE\0\0")
}

/// The Wine program that starts `program` on this computer: Some only for a Windows program on a
/// system that isn't Windows, with `wine` found on PATH. None means start it directly (or, for a
/// Windows program, that it can't be started here).
pub fn runner_for(program: &Path) -> Option<PathBuf> {
    runner_with(program, cfg!(windows), || crate::which::which("wine"))
}

fn runner_with(program: &Path, on_windows: bool, find_wine: impl FnOnce() -> Option<PathBuf>) -> Option<PathBuf> {
    if on_windows || !is_windows_program(program) {
        return None;
    }
    find_wine()
}

/// Whether this computer can start a Windows program: Windows itself, or Wine elsewhere.
pub fn can_start_windows_programs() -> bool {
    cfg!(windows) || crate::which::which("wine").is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pe() -> Vec<u8> {
        let mut b = vec![0u8; 0x100];
        b[..2].copy_from_slice(b"MZ");
        b[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        b[0x80..0x84].copy_from_slice(b"PE\0\0");
        b
    }

    /// A DOS stub, a truncated header or a pointer past the end is not a Windows program.
    #[test]
    fn only_a_pe_signature_makes_a_windows_program() {
        assert!(has_pe_header(&pe()));
        let mut dos = pe();
        dos[0x80..0x84].copy_from_slice(b"NE\0\0");
        assert!(!has_pe_header(&dos));
        let mut far = pe();
        far[0x3c..0x40].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(!has_pe_header(&far));
        assert!(!has_pe_header(b"MZ"));
        assert!(!has_pe_header(b"\x7fELF"));
    }

    /// Wine is asked for only for a Windows program, and never on Windows.
    #[test]
    fn wine_starts_only_windows_programs_off_windows() {
        let d = tempfile::tempdir().unwrap();
        let (exe, elf) = (d.path().join("Game.exe"), d.path().join("game"));
        std::fs::write(&exe, pe()).unwrap();
        std::fs::write(&elf, b"\x7fELF").unwrap();
        let wine = || Some(PathBuf::from("/usr/bin/wine"));
        assert!(runner_with(&exe, false, wine).is_some());
        assert!(runner_with(&exe, true, wine).is_none(), "Windows starts it directly");
        assert!(runner_with(&elf, false, wine).is_none(), "not a Windows program");
        assert!(runner_with(&exe, false, || None).is_none(), "no Wine installed");
    }
}
