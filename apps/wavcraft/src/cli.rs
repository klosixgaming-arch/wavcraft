//! The command line: `wavcraft [--session-dir DIR] [--reset-preferences] [FILE]` opens the window, `--version`
//! prints the build version and commit, and the subcommands `run`, `convert`, `inspect` and `mcp` work without one.
//! A pure parser: it opens no file and prints nothing.

use std::ffi::OsString;
use std::path::PathBuf;

use crate::Args;

/// Seven-character short git commit hash from build time, or `"unknown"` when `.git` is absent.
pub const COMMIT: &str = env!("WAVCRAFT_COMMIT");

/// Formatted version line printed by `--version` / `-V` and suitable for `Help > About`.
pub fn version_line() -> String {
    format!("wavcraft {} ({COMMIT})", env!("CARGO_PKG_VERSION"))
}

/// What the command line asks for.
#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    /// No subcommand: the window, with today's arguments.
    Window(Args),
    /// `--version` or `-V`.
    Version,
    /// `run <script> [FILE] [-o OUT]`.
    Run { script: PathBuf, file: Option<PathBuf>, out: Option<PathBuf>, session_dir: Option<PathBuf> },
    /// `convert <in> <out>`.
    Convert { input: PathBuf, output: PathBuf, session_dir: Option<PathBuf> },
    /// `inspect <file>`.
    Inspect { file: PathBuf, session_dir: Option<PathBuf> },
    /// `mcp [--attach]`.
    Mcp { attach: bool },
}

const WINDOW_USAGE: &str = "usage: wavcraft [--version] [--session-dir DIR] [--reset-preferences] [FILE]";
const VERSION_USAGE: &str = "usage: wavcraft --version";
const RUN_USAGE: &str = "usage: wavcraft run <script> [FILE] [-o OUT]";
const CONVERT_USAGE: &str = "usage: wavcraft convert <in> <out>";
const INSPECT_USAGE: &str = "usage: wavcraft inspect <file>";
const MCP_USAGE: &str = "usage: wavcraft mcp [--attach]";

/// Parses the arguments after the program name. An unknown flag or a wrong number of operands is an error whose
/// message names the problem and gives the usage line.
pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Command, String> {
    let mut args: Vec<OsString> = args.into_iter().collect();
    let mut session_dir = None;
    // The subcommand word is first, or after a `--session-dir DIR` or `--session-dir=DIR` at the front.
    let word_index = if args.first().is_some_and(|a| a == "--session-dir") {
        2
    } else if args.first().is_some_and(|a| a.to_string_lossy().starts_with("--session-dir=")) {
        1
    } else {
        0
    };
    let is_subcommand = args.get(word_index).is_some_and(|a| a == "convert" || a == "inspect" || a == "run");
    if is_subcommand {
        let mut i = 0;
        while i < args.len() {
            if args[i] == "--session-dir" {
                if i + 1 >= args.len() {
                    return Err("--session-dir needs a directory".to_owned());
                }
                session_dir = Some(PathBuf::from(args.remove(i + 1)));
                args.remove(i);
            } else if let Some(value) = args[i].to_string_lossy().strip_prefix("--session-dir=") {
                session_dir = Some(PathBuf::from(value));
                args.remove(i);
            } else {
                i += 1;
            }
        }
    }
    let Some((first, rest)) = args.split_first() else {
        return window(&args);
    };
    match first.to_str() {
        Some("--version" | "-V") => version(rest),
        Some("run") => run(rest, session_dir),
        Some("convert") => convert(rest, session_dir),
        Some("inspect") => inspect(rest, session_dir),
        Some("mcp") => mcp(rest),
        _ => window(&args),
    }
}

fn version(rest: &[OsString]) -> Result<Command, String> {
    match rest.first() {
        Some(extra) => Err(format!("unexpected argument '{}'\n{VERSION_USAGE}", extra.to_string_lossy())),
        None => Ok(Command::Version),
    }
}

/// No subcommand: the window's arguments. Only the flags the window knows are accepted; a file name is any other
/// argument, as before.
fn window(args: &[OsString]) -> Result<Command, String> {
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        let text = arg.to_string_lossy();
        if text == "--session-dir" {
            rest.next(); // its value, which may look like a flag
        } else if is_flag(&text) && text != "--reset-preferences" && !text.starts_with("--session-dir=") {
            return Err(format!("unknown option '{text}'\n{WINDOW_USAGE}"));
        }
    }
    Ok(Command::Window(crate::parse_args(args.iter().cloned())))
}

fn run(args: &[OsString], session_dir: Option<PathBuf>) -> Result<Command, String> {
    let parsed = scan(args, RUN_USAGE, true)?;
    match parsed.operands.as_slice() {
        [script] => Ok(Command::Run { script: script.clone(), file: None, out: parsed.out, session_dir }),
        [script, file] => Ok(Command::Run { script: script.clone(), file: Some(file.clone()), out: parsed.out, session_dir }),
        _ => Err(operand_error(&parsed.operands, 2, RUN_USAGE)),
    }
}

fn convert(args: &[OsString], session_dir: Option<PathBuf>) -> Result<Command, String> {
    let parsed = scan(args, CONVERT_USAGE, false)?;
    match parsed.operands.as_slice() {
        [input, output] => Ok(Command::Convert { input: input.clone(), output: output.clone(), session_dir }),
        _ => Err(operand_error(&parsed.operands, 2, CONVERT_USAGE)),
    }
}

fn inspect(args: &[OsString], session_dir: Option<PathBuf>) -> Result<Command, String> {
    let parsed = scan(args, INSPECT_USAGE, false)?;
    match parsed.operands.as_slice() {
        [file] => Ok(Command::Inspect { file: file.clone(), session_dir }),
        _ => Err(operand_error(&parsed.operands, 1, INSPECT_USAGE)),
    }
}

/// `mcp [--attach]`: no operands; `--attach` is the only flag.
fn mcp(args: &[OsString]) -> Result<Command, String> {
    let mut attach = false;
    for arg in args {
        let text = arg.to_string_lossy();
        if text == "--attach" {
            attach = true;
        } else if is_flag(&text) {
            return Err(format!("unknown option '{text}'\n{MCP_USAGE}"));
        } else {
            return Err(format!("unexpected argument '{text}'\n{MCP_USAGE}"));
        }
    }
    Ok(Command::Mcp { attach })
}

/// A subcommand's arguments split into operands and the `-o` value (when the subcommand takes one).
struct Scanned {
    operands: Vec<PathBuf>,
    out: Option<PathBuf>,
}

/// Splits a subcommand's arguments. Any flag other than `-o` (when `takes_out`) is an error naming it.
fn scan(args: &[OsString], usage: &str, takes_out: bool) -> Result<Scanned, String> {
    let mut out = Scanned { operands: Vec::new(), out: None };
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        let text = arg.to_string_lossy();
        if takes_out && text == "-o" {
            let value = rest.next().ok_or_else(|| format!("-o needs a file name\n{usage}"))?;
            out.out = Some(PathBuf::from(value));
        } else if is_flag(&text) {
            return Err(format!("unknown option '{text}'\n{usage}"));
        } else {
            out.operands.push(PathBuf::from(arg));
        }
    }
    Ok(out)
}

/// `-x` or `--name`; a lone `-` is an operand (standard input by convention).
fn is_flag(text: &str) -> bool {
    text.starts_with('-') && text.len() > 1
}

/// The error for the wrong number of operands: a missing one, or the first extra one.
fn operand_error(operands: &[PathBuf], wanted: usize, usage: &str) -> String {
    match operands.get(wanted) {
        Some(extra) => format!("unexpected argument '{}'\n{usage}", extra.display()),
        None => format!("missing operand\n{usage}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(a: &[&str]) -> Vec<OsString> {
        a.iter().map(OsString::from).collect()
    }

    /// The error message, or an empty string when the parse succeeded (so the assertion on it fails).
    fn err(a: &[&str]) -> String {
        parse(argv(a)).err().unwrap_or_default()
    }

    #[test]
    fn convert_takes_in_and_out() {
        assert_eq!(
            parse(argv(&["convert", "a.wav", "b.flac"])),
            Ok(Command::Convert { input: "a.wav".into(), output: "b.flac".into(), session_dir: None })
        );
    }

    #[test]
    fn convert_takes_session_dir_in_equals_form_before_the_subcommand() {
        assert_eq!(
            parse(argv(&["--session-dir=/x", "convert", "a.wav", "b.flac"])),
            Ok(Command::Convert { input: "a.wav".into(), output: "b.flac".into(), session_dir: Some("/x".into()) })
        );
    }

    #[test]
    fn a_bad_flag_is_an_error_with_a_message() {
        assert!(err(&["convert", "a.wav", "b.flac", "--nope"]).contains("--nope"));
    }

    #[test]
    fn a_bad_flag_with_no_subcommand_is_an_error() {
        assert!(err(&["--nope"]).contains("--nope"));
    }

    #[test]
    fn a_missing_operand_is_an_error() {
        assert!(err(&["convert", "a.wav"]).contains("convert <in> <out>"));
    }

    #[test]
    fn no_subcommand_is_the_window() {
        assert_eq!(
            parse(argv(&["a.wav", "--session-dir=D"])),
            Ok(Command::Window(Args { file: Some("a.wav".into()), session_dir: Some("D".into()), reset_preferences: false }))
        );
    }

    #[test]
    fn run_takes_o() {
        assert_eq!(
            parse(argv(&["run", "s.txt", "a.wav", "-o", "b.wav"])),
            Ok(Command::Run { script: "s.txt".into(), file: Some("a.wav".into()), out: Some("b.wav".into()), session_dir: None })
        );
    }

    #[test]
    fn inspect_takes_a_file() {
        assert_eq!(parse(argv(&["inspect", "a.wav"])), Ok(Command::Inspect { file: "a.wav".into(), session_dir: None }));
    }

    #[test]
    fn inspect_takes_session_dir_after_the_file() {
        assert_eq!(
            parse(argv(&["inspect", "a.wav", "--session-dir", "D"])),
            Ok(Command::Inspect { file: "a.wav".into(), session_dir: Some("D".into()) })
        );
    }

    #[test]
    fn inspect_takes_session_dir_before_the_subcommand() {
        assert_eq!(
            parse(argv(&["--session-dir=D", "inspect", "a.wav"])),
            Ok(Command::Inspect { file: "a.wav".into(), session_dir: Some("D".into()) })
        );
    }

    #[test]
    fn inspect_with_no_file_is_an_error() {
        assert!(err(&["inspect"]).contains("inspect <file>"));
    }

    #[test]
    fn mcp_takes_attach() {
        assert_eq!(parse(argv(&["mcp"])), Ok(Command::Mcp { attach: false }));
        assert_eq!(parse(argv(&["mcp", "--attach"])), Ok(Command::Mcp { attach: true }));
    }

    #[test]
    fn mcp_refuses_a_bad_flag_and_an_operand() {
        assert!(err(&["mcp", "--nope"]).contains("--nope"));
        assert!(err(&["mcp", "--nope"]).contains("usage: wavcraft mcp [--attach]"));
        assert!(err(&["mcp", "x.wav"]).contains("unexpected argument"));
    }

    #[test]
    fn version_flag_parses_and_rejects_extra_args() {
        assert_eq!(parse(argv(&["--version"])), Ok(Command::Version));
        assert_eq!(parse(argv(&["-V"])), Ok(Command::Version));
        assert!(err(&["--version", "extra"]).contains("unexpected argument"));
        let line = version_line();
        assert!(line.starts_with(&format!("wavcraft {} (", env!("CARGO_PKG_VERSION"))), "{line}");
        assert!(COMMIT == "unknown" || (COMMIT.len() == 7 && COMMIT.bytes().all(|b| b.is_ascii_hexdigit())));
    }
}
