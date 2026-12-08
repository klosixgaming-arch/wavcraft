//! Console companion launcher (`wavcraft.com` on Windows, `wavcraft-console` on Unix).
//!
//! Forwards CLI invocations (`convert`, `inspect`, `run`, `mcp`, `--version`) to the sibling GUI
//! executable with inherited stdio pipes and exit codes, avoiding console-subsystem mismatches
//! when `wavcraft.exe` is built with `windows_subsystem = "windows"`.

#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

use std::ffi::OsString;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, ExitCode, Stdio};

fn sibling_binary() -> PathBuf {
    let name = if cfg!(windows) { "wavcraft.exe" } else { "wavcraft" };
    match std::env::current_exe().ok().and_then(|exe| exe.parent().map(|dir| dir.join(name))) {
        Some(candidate) if candidate.is_file() => candidate,
        _ => PathBuf::from(name),
    }
}

fn exit_code_from(code: Option<i32>) -> ExitCode {
    match code {
        Some(value) if (0..=255).contains(&value) => ExitCode::from(value as u8),
        Some(0) => ExitCode::SUCCESS,
        _ => ExitCode::from(1),
    }
}

fn run_forwarded(args: impl IntoIterator<Item = OsString>) -> ExitCode {
    let target = sibling_binary();
    match Command::new(&target).args(args).stdin(Stdio::inherit()).stdout(Stdio::inherit()).stderr(Stdio::inherit()).status() {
        Ok(status) => exit_code_from(status.code()),
        Err(err) => {
            let _ = writeln!(std::io::stderr(), "wavcraft-console: failed to run {}: {err}", target.display());
            ExitCode::from(1)
        }
    }
}

fn main() -> ExitCode {
    run_forwarded(std::env::args_os().skip(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_code_mapping_preserves_zero_two_and_clamps_others() {
        assert_eq!(format!("{:?}", exit_code_from(Some(0))), format!("{:?}", ExitCode::from(0)));
        assert_eq!(format!("{:?}", exit_code_from(Some(2))), format!("{:?}", ExitCode::from(2)));
        assert_eq!(format!("{:?}", exit_code_from(None)), format!("{:?}", ExitCode::from(1)));
        assert_eq!(format!("{:?}", exit_code_from(Some(-1))), format!("{:?}", ExitCode::from(1)));
    }
}
