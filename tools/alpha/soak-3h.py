#!/usr/bin/env python3
"""S5.7 golden end-to-end soak test against a release wavcraft binary.

    python3 tools/alpha/soak-3h.py --exe <release build> [--seconds 10800] [--port 47199] [--keep]

Streams a synthetic stereo 48 kHz 16-bit WAV (default 3 hours = 10800 s; pass --seconds 120 for
fast CI/PR validation) with speech-like phrases, pauses, and a planted clipped burst, then drives
the full podcast workflow through the control channel:
  open -> transcribe -> select/cut/undo/redo -> Episode Check -> capture noise print & Noise Reduction
  -> Match Loudness (-16 LUFS / -1.5 dBTP) -> Save MP3 -> playback underrun check -> QUIT discard

Asserts peak RSS < 1536 MB (1.5 GB), playback underruns=0, non-empty MP3 output, and zero ERROR lines
in wavcraft.log. Temp directory is removed unless --keep is passed.
"""
import argparse
import glob
import math
import os
import platform
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import time
import wave

RATE = 48_000
CHANNELS = 2
MAX_RSS_MB = 1536.0


def write_synthetic_wav(path, seconds):
    """Stream a stereo 48 kHz 16-bit WAV of `seconds` duration in 1 s chunks (O(1) RAM)."""
    # Build two reusable 1-second stereo blocks: a voiced tone burst and a quiet -60 dBFS noise gap.
    voice = bytearray()
    quiet = bytearray()
    for i in range(RATE):
        t = i / RATE
        v = int(7500 * math.sin(2.0 * math.pi * 220.0 * t))
        q = ((i * 1103515245 + 12345) & 0x1F) - 16
        voice.extend(struct.pack("<hh", v, v))
        quiet.extend(struct.pack("<hh", q, q))
    voice_bytes = bytes(voice)
    quiet_bytes = bytes(quiet)

    # One clipped 1-second block at second 3..4 so Episode Check always reports >= 1 finding.
    clipped = bytearray(voice_bytes)
    for k in range(0, 960):
        struct.pack_into("<hh", clipped, k * 4, 32767, 32767)
    clipped_bytes = bytes(clipped)

    with wave.open(path, "wb") as w:
        w.setnchannels(CHANNELS)
        w.setsampwidth(2)
        w.setframerate(RATE)
        for sec in range(seconds):
            if sec == 3:
                w.writeframesraw(clipped_bytes)
            elif sec % 10 == 5:
                w.writeframesraw(quiet_bytes)
            else:
                w.writeframesraw(voice_bytes)


class Control:
    def __init__(self, port, token):
        deadline = time.monotonic() + 60
        while time.monotonic() < deadline:
            try:
                self.sock = socket.create_connection(("127.0.0.1", port), timeout=120)
                break
            except OSError:
                time.sleep(0.2)
        else:
            raise RuntimeError("control channel did not start")
        self.file = self.sock.makefile("rw", encoding="utf-8")
        if self.ask(f"TOKEN {token}") != "OK":
            raise RuntimeError("control token refused")

    def ask(self, line):
        self.file.write(line + "\n")
        self.file.flush()
        answer = self.file.readline().strip()
        if answer.startswith("ERR"):
            raise RuntimeError(f"{line!r} -> {answer}")
        return answer

    def wait_idle(self, timeout=600):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            raw = self.ask("STATE")
            head = raw.split(" band=", 1)[0]
            fields = dict(kv.split("=", 1) for kv in head.split()[1:] if "=" in kv)
            if fields.get("busy") == "0":
                return fields
            time.sleep(0.2)
        raise TimeoutError("app stayed busy past timeout")

    def kv(self, cmd):
        raw = self.ask(cmd)
        return dict(kv.split("=", 1) for kv in raw.split()[1:] if "=" in kv)


def sample_rss_mb(pid):
    """Return `(current_rss_mb, peak_hwm_mb)` where available."""
    sysname = platform.system()
    if sysname == "Linux":
        status_path = f"/proc/{pid}/status"
        if os.path.isfile(status_path):
            rss = hwm = 0.0
            with open(status_path, encoding="utf-8") as f:
                for line in f:
                    if line.startswith("VmRSS:"):
                        rss = int(line.split()[1]) / 1024.0
                    elif line.startswith("VmHWM:"):
                        hwm = int(line.split()[1]) / 1024.0
            return rss, max(rss, hwm)
    elif sysname == "Windows":
        out = subprocess.run(["tasklist", "/FI", f"PID eq {pid}", "/FO", "CSV", "/NH"], capture_output=True, text=True).stdout.strip()
        if out and "," in out:
            mem = out.split(",")[-1].strip('"').upper().replace(",", "").replace(" K", "").replace("K", "")
            if mem.isdigit():
                val = int(mem) / 1024.0
                return val, val
    out = subprocess.run(["ps", "-o", "rss=", "-p", str(pid)], capture_output=True, text=True).stdout.strip()
    val = int(out) / 1024.0 if out.isdigit() else 0.0
    return val, val


def check_logs_no_error(log_dir):
    files = sorted(glob.glob(os.path.join(log_dir, "*")))
    for path in files:
        if os.path.isfile(path):
            with open(path, encoding="utf-8", errors="replace") as f:
                for lineno, line in enumerate(f, 1):
                    if " ERROR " in line or line.startswith("ERROR"):
                        raise AssertionError(f"ERROR line in log {os.path.basename(path)}:{lineno}: {line.strip()}")


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--exe", required=True, help="Path to release wavcraft binary")
    ap.add_argument("--seconds", type=int, default=10_800, help="Audio length in seconds (default: 10800 = 3h)")
    ap.add_argument("--port", type=int, default=47_199, help="Loopback control port")
    ap.add_argument("--keep", action="store_true", help="Keep temporary scratch folder")
    args = ap.parse_args()

    if args.seconds < 20:
        raise SystemExit("--seconds must be at least 20")

    exe = os.path.abspath(args.exe)
    work = tempfile.mkdtemp(prefix="soak3h.")
    proc = None
    peak_rss_mb = 0.0

    def record_rss(label):
        nonlocal peak_rss_mb
        if proc is None:
            return
        cur, hwm = sample_rss_mb(proc.pid)
        peak_rss_mb = max(peak_rss_mb, cur, hwm)
        print(f"RSS [{label}]: current={cur:.1f} MB peak={peak_rss_mb:.1f} MB")
        if peak_rss_mb > MAX_RSS_MB:
            raise AssertionError(f"peak RSS {peak_rss_mb:.1f} MB exceeded {MAX_RSS_MB:.0f} MB limit")

    try:
        home = os.path.join(work, "home")
        sessions = os.path.join(work, "sessions")
        logs = os.path.join(work, "logs")
        os.makedirs(home)
        os.makedirs(sessions)
        os.makedirs(logs)
        wav_path = os.path.join(work, "episode.wav")
        mp3_path = os.path.join(work, "episode.mp3")
        token_path = os.path.join(work, "control.token")

        t0 = time.monotonic()
        write_synthetic_wav(wav_path, args.seconds)
        print(f"PASS generated {args.seconds}s stereo WAV in {time.monotonic() - t0:.1f}s")

        env = dict(
            os.environ,
            HOME=home,
            XDG_CONFIG_HOME=os.path.join(home, ".config"),
            XDG_CACHE_HOME=os.path.join(home, ".cache"),
            WAVCRAFT_SESSION_DIR=sessions,
            WAVCRAFT_LOG_DIR=logs,
            WAVCRAFT_CONTROL_PORT=str(args.port),
            WAVCRAFT_CONTROL_TOKEN_FILE=token_path,
            WAVCRAFT_NO_AUDIO="1",
            WAVCRAFT_FAKE_SPEECH="1",
        )
        proc = subprocess.Popen([exe, wav_path], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        deadline = time.monotonic() + 60
        while not (os.path.isfile(token_path) and os.path.getsize(token_path) >= 64):
            if time.monotonic() >= deadline:
                raise TimeoutError("control token file was not created")
            time.sleep(0.1)
        with open(token_path, encoding="utf-8") as tf:
            token = tf.read().strip()

        c = Control(args.port, token)
        state = c.wait_idle(timeout=900)
        want_frames = args.seconds * RATE
        assert int(state["frames"]) == want_frames, f"frames mismatch: {state.get('frames')} != {want_frames}"
        print(f"PASS open ({state['frames']} frames)")
        record_rss("after_open")

        # 1. Transcribe
        c.ask("ACTION transcript.run")
        deadline = time.monotonic() + 600
        t_state = {}
        while time.monotonic() < deadline:
            t_state = c.kv("TRANSCRIPT state")
            if t_state.get("running") == "0":
                break
            time.sleep(0.1)
        assert t_state.get("running") == "0" and int(t_state.get("words", "0")) >= 1, t_state
        print(f"PASS transcript (words={t_state['words']})")
        record_rss("after_transcript")

        # 2. Cut / Undo / Redo on first word window
        steps0 = int(c.wait_idle()["steps"])
        c.ask(f"SELECT {RATE} {RATE * 3 // 2}")
        c.ask("ACTION edit.delete")
        s1 = c.wait_idle()
        assert int(s1["frames"]) == want_frames - RATE // 2, s1
        assert int(s1["steps"]) == steps0 + 1, s1
        c.ask("ACTION edit.undo")
        s2 = c.wait_idle()
        assert int(s2["frames"]) == want_frames, s2
        c.ask("ACTION edit.redo")
        s3 = c.wait_idle()
        assert int(s3["frames"]) == want_frames - RATE // 2, s3
        print("PASS cut/undo/redo")
        record_rss("after_edit")

        # 3. Episode Check
        c.ask("ACTION check.run")
        deadline = time.monotonic() + 900
        chk = {}
        while time.monotonic() < deadline:
            chk = c.kv("CHECK state")
            if chk.get("running") == "0" and chk.get("progress") == "100":
                break
            time.sleep(0.2)
        assert chk.get("running") == "0" and int(chk.get("findings", "0")) >= 1, chk
        print(f"PASS check (findings={chk['findings']})")
        record_rss("after_check")

        # 4. Noise print capture & Noise Reduction over first 10 s (stays O(1) fast at any duration)
        c.ask(f"SELECT {5 * RATE} {6 * RATE}")
        c.ask("ACTION nr.capture_print")
        np_reply = c.ask("NOISE_PRINT")
        assert np_reply.startswith("OK frames="), np_reply
        c.ask(f"SELECT 0 {10 * RATE}")
        c.ask("EFFECT noise_reduction")
        c.wait_idle(timeout=300)
        print("PASS noise print & reduction")
        record_rss("after_nr")

        # 5. Match Loudness (-16 LUFS, -1.5 dBTP)
        m_reply = c.ask("MATCH target=-16.0 tp=-1.5")
        assert m_reply.startswith("OK "), m_reply
        c.wait_idle(timeout=900)
        print(f"PASS match loudness ({m_reply})")
        record_rss("after_match")

        # 6. Export MP3
        c.ask(f"SAVE {mp3_path} bitrate=192")
        c.wait_idle(timeout=900)
        mp3_bytes = os.path.getsize(mp3_path) if os.path.isfile(mp3_path) else 0
        assert mp3_bytes > 0, "exported MP3 missing or empty"
        print(f"PASS save MP3 ({mp3_bytes} bytes)")
        record_rss("after_save")

        # 7. Playback & underruns check
        c.ask("SELECT 0 0")
        c.ask("PLAYBACK PLAY")
        time.sleep(1.5)
        pb = c.kv("PLAYBACK STOP")
        assert int(pb.get("underruns", "999")) == 0, pb
        print(f"PASS playback (underruns={pb['underruns']})")
        record_rss("after_play")

        c.ask("QUIT discard")
        proc.wait(timeout=30)
        check_logs_no_error(logs)
        print(f"SOAK PASS: {args.seconds}s completed, peak_rss={peak_rss_mb:.1f} MB (< {MAX_RSS_MB:.0f} MB), underruns=0")
    finally:
        if proc is not None and proc.poll() is None:
            proc.kill()
            proc.wait()
        if not args.keep:
            shutil.rmtree(work, ignore_errors=True)
        else:
            print(f"kept scratch folder: {work}", file=sys.stderr)


if __name__ == "__main__":
    main()
