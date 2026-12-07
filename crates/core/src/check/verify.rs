//! Post-export loudness and true-peak verification (K5.6): stream-decodes an exported file
//! (typically MP3) packet by packet directly into a BS.1770 / true-peak meter so lossy codec
//! quantization overshoot above -0.8 dBTP or loudness drift > 0.3 LU from the target is caught
//! before publishing without holding the full decoded audio in RAM.

use std::fmt;
use std::fs::File;
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use soundcraft_dsp::meter::LoudnessMeter;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{self as sc, DecoderOptions};
use symphonia::core::errors::Error as SymError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::{MediaSourceStream, MediaSourceStreamOptions};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

use super::summary::target_lufs;

/// Maximum allowed deviation from the channel-count integrated loudness target (LU).
pub const LUFS_TOLERANCE_LU: f64 = 0.3;
/// Post-encode decoded true-peak warning threshold (dBTP).
pub const PEAK_WARN_DBTP: f64 = -0.8;
/// Limiter ceiling suggested when lossy encoding pushes decoded true peak above [`PEAK_WARN_DBTP`].
pub const RECOMMENDED_CEILING_DBTP: f64 = -1.5;

/// Post-export loudness and true-peak measurement.
#[derive(Debug, Clone, PartialEq)]
pub struct ExportVerification {
    pub channels: usize,
    pub sample_rate: u32,
    pub frames: u64,
    pub integrated_lufs: f64,
    pub target_lufs: f64,
    pub true_peak_dbtp: f64,
    pub lufs_ok: bool,
    pub peak_ok: bool,
    pub pass: bool,
    pub warning: Option<String>,
}

impl ExportVerification {
    /// One line formatted for the control channel: `OK lufs=.. peak=.. pass=<0|1>`.
    pub fn control_line(&self) -> String {
        format!(
            "OK lufs={} peak={} pass={}",
            fmt_db(self.integrated_lufs),
            fmt_db(self.true_peak_dbtp),
            if self.pass { 1 } else { 0 }
        )
    }
}

fn fmt_db(v: f64) -> String {
    if v.is_finite() { format!("{v:.2}") } else { "-inf".to_string() }
}

/// What the meter reports for silence (`MIN_DB`) mapped to `-inf`.
fn level(v: f32) -> f64 {
    if v.is_finite() && v > -143.0 { f64::from(v) } else { f64::NEG_INFINITY }
}

/// Errors returned by [`verify_export`] and [`verify_export_with`].
#[derive(Debug)]
pub enum VerifyError {
    Io(io::Error),
    Decode(String),
    Empty,
    Cancelled,
}

impl fmt::Display for VerifyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            VerifyError::Io(e) => write!(f, "{e}"),
            VerifyError::Decode(why) => write!(f, "{why}"),
            VerifyError::Empty => write!(f, "exported file decoded to zero frames"),
            VerifyError::Cancelled => write!(f, "verification cancelled"),
        }
    }
}

impl std::error::Error for VerifyError {}

impl From<io::Error> for VerifyError {
    fn from(e: io::Error) -> Self {
        VerifyError::Io(e)
    }
}

/// Stream-decode `path` and verify its integrated loudness (within 0.3 LU of target) and decoded
/// true peak (warning above -0.8 dBTP).
pub fn verify_export(path: &Path) -> Result<ExportVerification, VerifyError> {
    verify_export_with(path, &AtomicBool::new(false))
}

/// Same as [`verify_export`], polling `cancel` between packets.
pub fn verify_export_with(path: &Path, cancel: &AtomicBool) -> Result<ExportVerification, VerifyError> {
    let file = File::open(path)?;
    let ext = path.extension().and_then(|e| e.to_str()).map(str::to_owned);
    let result = catch_unwind(AssertUnwindSafe(move || decode_and_measure(file, ext.as_deref(), cancel)));
    result.unwrap_or_else(|_| Err(VerifyError::Decode("decoder failed on malformed export".to_string())))
}

fn decode_and_measure(file: File, ext: Option<&str>, cancel: &AtomicBool) -> Result<ExportVerification, VerifyError> {
    let mss = MediaSourceStream::new(Box::new(file), MediaSourceStreamOptions::default());
    let mut hint = Hint::new();
    if let Some(ext) = ext {
        hint.with_extension(ext.trim_start_matches('.'));
    }
    let fmt_opts = FormatOptions { enable_gapless: true, ..FormatOptions::default() };
    let probed = symphonia::default::get_probe()
        .format(&hint, mss, &fmt_opts, &MetadataOptions::default())
        .map_err(|e| VerifyError::Decode(e.to_string()))?;
    let mut reader = probed.format;
    let Some(track) = reader.tracks().iter().find(|t| t.codec_params.codec != sc::CODEC_TYPE_NULL) else {
        return Err(VerifyError::Decode("no decodable audio track in export".to_string()));
    };
    let mut track_id = track.id;
    let params = track.codec_params.clone();
    let sample_rate = params.sample_rate.filter(|&r| r > 0).ok_or_else(|| VerifyError::Decode("missing sample rate".to_string()))?;
    let initial_ch = params.channels.map_or(0, |c| c.count());
    let mut decoder = symphonia::default::get_codecs()
        .make(&params, &DecoderOptions::default())
        .map_err(|e| VerifyError::Decode(e.to_string()))?;

    let mut meter: Option<LoudnessMeter> = None;
    let mut measured_channels = initial_ch;
    let mut planar: Vec<Vec<f32>> = Vec::new();
    let mut sbuf: Option<SampleBuffer<f32>> = None;
    let mut frames: u64 = 0;

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(VerifyError::Cancelled);
        }
        let packet = match reader.next_packet() {
            Ok(p) => p,
            Err(SymError::IoError(e)) if e.kind() == io::ErrorKind::UnexpectedEof => break,
            Err(SymError::ResetRequired) => {
                sbuf = None;
                let Some(next_track) = reader.tracks().iter().find(|t| t.codec_params.codec != sc::CODEC_TYPE_NULL) else {
                    break;
                };
                if next_track.codec_params.sample_rate != Some(sample_rate) {
                    break;
                }
                let Ok(next_dec) = symphonia::default::get_codecs().make(&next_track.codec_params, &DecoderOptions::default()) else {
                    break;
                };
                track_id = next_track.id;
                decoder = next_dec;
                continue;
            }
            Err(e) => {
                if frames == 0 {
                    return Err(VerifyError::Decode(e.to_string()));
                }
                break;
            }
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(SymError::DecodeError(_)) => continue,
            Err(SymError::IoError(_)) => break,
            Err(e) => return Err(VerifyError::Decode(e.to_string())),
        };
        let spec = *decoded.spec();
        let ch = spec.channels.count();
        let pkt_frames = decoded.frames();
        if ch == 0 || pkt_frames == 0 {
            continue;
        }
        if meter.is_none() {
            measured_channels = ch;
            meter = Some(LoudnessMeter::new(sample_rate as f32, ch));
            planar = vec![Vec::new(); ch];
        } else if ch != measured_channels {
            break;
        }
        let sb = match &mut sbuf {
            Some(sb) if sb.capacity() >= decoded.capacity() * ch => sb,
            _ => sbuf.insert(SampleBuffer::<f32>::new(decoded.capacity() as u64, spec)),
        };
        sb.copy_interleaved_ref(decoded);
        for plane in &mut planar {
            plane.clear();
            if plane.capacity() < pkt_frames {
                plane.reserve(pkt_frames - plane.capacity());
            }
        }
        for frame in sb.samples().chunks_exact(ch) {
            for (plane, &s) in planar.iter_mut().zip(frame) {
                plane.push(if s.is_finite() { s } else { 0.0 });
            }
        }
        if let Some(m) = meter.as_mut() {
            m.process(&planar, pkt_frames);
        }
        frames += pkt_frames as u64;
    }

    let Some(meter) = meter.filter(|_| frames > 0) else {
        return Err(VerifyError::Empty);
    };
    let integrated_lufs = level(meter.integrated_lufs());
    let true_peak_dbtp = level(meter.true_peak_db());
    let target = target_lufs(measured_channels);
    let lufs_ok = integrated_lufs.is_finite() && (integrated_lufs - target).abs() <= LUFS_TOLERANCE_LU;
    let peak_ok = !true_peak_dbtp.is_finite() || true_peak_dbtp <= PEAK_WARN_DBTP;
    let pass = lufs_ok && peak_ok;
    let warning = build_warning(integrated_lufs, target, true_peak_dbtp, lufs_ok, peak_ok);
    Ok(ExportVerification {
        channels: measured_channels,
        sample_rate,
        frames,
        integrated_lufs,
        target_lufs: target,
        true_peak_dbtp,
        lufs_ok,
        peak_ok,
        pass,
        warning,
    })
}

fn build_warning(integrated: f64, target: f64, peak: f64, lufs_ok: bool, peak_ok: bool) -> Option<String> {
    let mut parts = Vec::new();
    if !peak_ok {
        parts.push(format!(
            "decoded true peak ({peak:.2} dBTP) exceeds {PEAK_WARN_DBTP:.1} dBTP; lower the limiter ceiling to {RECOMMENDED_CEILING_DBTP:.1} dBTP before exporting MP3"
        ));
    }
    if !lufs_ok {
        parts.push(format!(
            "decoded integrated loudness ({} LUFS) differs from target {target:.1} LUFS by more than {LUFS_TOLERANCE_LU:.1} LU",
            fmt_db(integrated)
        ));
    }
    (!parts.is_empty()).then(|| parts.join("; "))
}
