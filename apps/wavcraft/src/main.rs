//! WavCraft: a single-file waveform editor on SoundCraft's engine.
//!
//! `wavcraft [--session-dir DIR] [--reset-preferences] [FILE]` opens the window, with FILE loaded if given.
//! `--session-dir` sets the folder opened files' session stores go in, for this run (over the
//! `WAVCRAFT_SESSION_DIR` environment variable and the setting made with File › Session Folder…).

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
// A release build is a windowed app: no console window behind it on Windows.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod batch_panel;
mod cd_ui;
mod check_panel;
mod cli;
mod control;
mod convert_ui;
mod diagnostics_panel;
mod display;
mod doclist;
mod effect_bodies;
mod effect_dialog;
mod effect_frame;
mod effect_preview;
mod fade_drag;
mod files;
mod freq_panel;
mod input_monitor;
mod markers_panel;
mod match_ui;
mod menus;
mod meters_ui;
mod mixer;
mod mixpaste;
mod mt_rack;
mod multitrack_ui;
mod noise_reduction_ui;
mod notices;
mod oscb;
mod parametric_eq_ui;
mod player;
mod playlist_panel;
mod rec_input;
mod recording;
// Not called yet: the Reveal in file manager menu item will use it.
mod rack_panel;
mod recovery;
#[allow(dead_code)]
mod reveal;
mod selflog;
mod shortcut_editor;
mod spectrum;
mod statspanel;
mod theme;
mod transcript_run;
mod v1;
mod video;
mod wheel;
#[cfg(windows)]
mod win_acl;

use std::ffi::OsString;
use std::path::PathBuf;

fn main() -> eframe::Result {
    // Scan worker (f128): report one VST3 bundle on standard output and exit; no window, no log.
    {
        let mut raw = std::env::args_os().skip(1);
        if raw.next().is_some_and(|a| a == wavcraft_core::vst3::WORKER_FLAG) {
            if let Some(bundle) = raw.next() {
                use std::io::Write;
                let text = wavcraft_core::vst3::worker_lines(std::path::Path::new(&bundle));
                let mut out = std::io::stdout();
                let _ = out.write_all(text.as_bytes());
                let _ = out.flush();
            }
            std::process::exit(0);
        }
    }
    let command = match cli::parse(std::env::args_os().skip(1)) {
        Ok(command) => command,
        Err(reason) => exit_error(reason),
    };
    if let cli::Command::Convert { input, output, session_dir } = &command {
        match convert(input, output, session_dir.clone().unwrap_or_else(conversion_sessions_dir)) {
            Ok(()) => std::process::exit(0),
            Err(reason) => exit_error(reason),
        }
    }
    if let cli::Command::Mcp { attach } = &command {
        match serve_mcp(*attach) {
            Ok(()) => std::process::exit(0),
            Err(reason) => exit_error(reason),
        }
    }
    if let cli::Command::Inspect { file, session_dir } = &command {
        match inspect(file, session_dir.clone().unwrap_or_else(conversion_sessions_dir)) {
            Ok(text) => {
                use std::io::Write;
                let mut out = std::io::stdout();
                let _ = out.write_all(text.as_bytes());
                let _ = out.flush();
                std::process::exit(0)
            }
            Err(reason) => exit_error(reason),
        }
    }
    if let cli::Command::Run { script, file, out, session_dir } = &command {
        match run_script_file(script, file.as_deref(), out.as_deref(), session_dir.clone().unwrap_or_else(conversion_sessions_dir)) {
            Ok(()) => std::process::exit(0),
            Err(reason) => exit_error(reason),
        }
    }
    let cli::Command::Window(Args { file, session_dir, reset_preferences }) = command else {
        exit_error("command is not implemented yet".to_owned());
    };
    selflog::install();
    let mut options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("WavCraft")
            .with_inner_size([1280.0, 720.0])
            .with_min_inner_size([640.0, 360.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };
    configure_graphics(&mut options);
    eframe::run_native(
        "WavCraft",
        options,
        Box::new(move |cc| {
            let open_empty = file.is_none();
            let mut app = app::WaveApp::new(cc, file, session_dir, reset_preferences);
            if open_empty {
                app.apply_startup_view();
            }
            Ok(Box::new(app))
        }),
    )
}

fn exit_error(reason: String) -> ! {
    use std::io::Write;
    let _ = writeln!(std::io::stderr(), "{reason}");
    std::process::exit(2)
}

fn conversion_sessions_dir() -> PathBuf {
    std::env::var_os("WAVCRAFT_SESSION_DIR").map(PathBuf::from).unwrap_or_else(|| std::env::temp_dir().join("wavcraft-sessions"))
}

fn convert(input: &std::path::Path, output: &std::path::Path, sessions: PathBuf) -> Result<(), String> {
    use wavcraft_automation::{Backend, Request, SaveArgs, headless::Headless};
    let mut backend = Headless::new(sessions);
    backend.execute(&Request::Open(input.to_path_buf()))?;
    backend.execute(&Request::Save { path: Some(output.to_path_buf()), args: SaveArgs::default() })?;
    Ok(())
}

/// `wavcraft inspect <file>`: the file's Properties rows, one `Key: value` line each. The document is
/// dropped when this returns, which removes its session folder.
fn inspect(file: &std::path::Path, sessions: PathBuf) -> Result<String, String> {
    use std::fmt::Write as _;
    use wavcraft_core::{Document, io::OpenOptions};
    let opts = OpenOptions { sessions_root: Some(sessions), ..Default::default() };
    let doc =
        Document::open_in(file, &opts, &mut |_| {}, &std::sync::atomic::AtomicBool::new(false)).map_err(|e| format!("{}: {e}", file.display()))?;
    let mut text = String::new();
    for (key, value) in doc.properties() {
        let _ = writeln!(text, "{key}: {value}");
    }
    Ok(text)
}

/// `wavcraft run <script> <file> [-o <out>]`: open `file` headless, run the script text on it, and save to
/// `out` only when every line passed. With no `out` the script is only checked and nothing is written.
/// The document is dropped when this returns, which removes its session folder.
fn run_script_file(script: &std::path::Path, file: Option<&std::path::Path>, out: Option<&std::path::Path>, sessions: PathBuf) -> Result<(), String> {
    use wavcraft_automation::{Backend, Request, SaveArgs, headless::Headless};
    let Some(file) = file else {
        return Err("usage: wavcraft run <script> <file> [-o <out>]".to_owned());
    };
    let text = std::fs::read_to_string(script).map_err(|e| format!("{}: {e}", script.display()))?;
    let mut backend = Headless::new(sessions);
    backend.execute(&Request::Open(file.to_path_buf()))?;
    backend.run_script(&text)?;
    if let Some(out) = out {
        backend.execute(&Request::Save { path: Some(out.to_path_buf()), args: SaveArgs::default() })?;
    }
    Ok(())
}

/// `wavcraft mcp`: answer MCP lines on standard input over a headless engine; `mcp --attach`: over the
/// running app's control port (`WAVCRAFT_CONTROL_PORT`). The connection is made before any line is read,
/// so a missing port fails at once.
fn serve_mcp(attach: bool) -> Result<(), String> {
    if attach {
        let mut backend = wavcraft_automation::remote::Remote::from_env().map_err(|e| e.to_string())?;
        serve(&mut backend)
    } else {
        let mut backend = wavcraft_automation::headless::Headless::new(conversion_sessions_dir());
        serve(&mut backend)
    }
}

/// One MCP reply per input line, flushed as it is written; the end of standard input ends the loop.
fn serve(backend: &mut impl wavcraft_automation::Backend) -> Result<(), String> {
    use std::io::{BufRead, Write};
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    for line in stdin.lock().lines() {
        let line = line.map_err(|e| e.to_string())?;
        if let Some(reply) = wavcraft_automation::mcp::handle(&line, backend) {
            writeln!(out, "{reply}").map_err(|e| e.to_string())?;
            out.flush().map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// On Windows, start wgpu with DirectX 12 only unless `WGPU_BACKEND` says otherwise. SoundCraft
/// does the same: letting wgpu also create an OpenGL instance crashes some graphics drivers
/// before the window appears.
fn configure_graphics(options: &mut eframe::NativeOptions) {
    if cfg!(windows)
        && std::env::var_os("WGPU_BACKEND").is_none()
        && let eframe::egui_wgpu::WgpuSetup::CreateNew(create) = &mut options.wgpu_options.wgpu_setup
    {
        create.instance_descriptor.backends = eframe::wgpu::Backends::DX12;
    }
}

/// The command line.
#[derive(Debug, Default, PartialEq, Eq)]
struct Args {
    file: Option<PathBuf>,
    session_dir: Option<PathBuf>,
    /// `--reset-preferences`: move the settings file aside and start with the defaults.
    reset_preferences: bool,
}

/// `[--session-dir DIR | --session-dir=DIR] [--reset-preferences] [FILE]`, in any order. The first other argument is
/// the file; anything after it is ignored.
fn parse_args(args: impl IntoIterator<Item = OsString>) -> Args {
    let mut out = Args::default();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let text = arg.to_string_lossy();
        if text == "--session-dir" {
            out.session_dir = args.next().map(PathBuf::from);
        } else if text == "--reset-preferences" {
            out.reset_preferences = true;
        } else if let Some(dir) = text.strip_prefix("--session-dir=") {
            out.session_dir = Some(PathBuf::from(dir));
        } else if out.file.is_none() {
            out.file = Some(PathBuf::from(arg));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(a: &[&str]) -> Args {
        parse_args(a.iter().map(OsString::from))
    }

    #[test]
    fn the_session_dir_flag_and_the_file_in_any_order() {
        let both = Args { file: Some("a.wav".into()), session_dir: Some("D:/s".into()), reset_preferences: false };
        assert_eq!(args(&["--session-dir", "D:/s", "a.wav"]), both);
        assert_eq!(args(&["a.wav", "--session-dir=D:/s"]), both);
        assert_eq!(args(&["a.wav"]), Args { file: Some("a.wav".into()), ..Args::default() });
        assert_eq!(args(&[]), Args::default());
        assert_eq!(args(&["--session-dir"]), Args::default());
        assert!(args(&["--reset-preferences", "a.wav"]).reset_preferences);
        assert!(!args(&["a.wav"]).reset_preferences);
    }
}
