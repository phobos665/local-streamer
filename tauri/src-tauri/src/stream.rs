//! Live streaming to Twitch, YouTube or any RTMP(S) server, through ffmpeg.
//!
//! The capture card belongs to the webview (only one app can open it), so the
//! picture is encoded there: WebCodecs H.264, drawn by a second WebGL renderer
//! so the stream gets the same crop, HDR tone mapping and scaling as the window.
//! Each encoded frame comes here through `stream_video` (a raw IPC body, see
//! [`VideoPacket::parse`]). Sound is the audio engine's output mix, through its
//! [`Tap`](crate::audio::Tap). Both are timestamped on the audio engine's clock
//! at the moment they are seen / heard, so the stream keeps the window's A/V sync.
//!
//! The muxer thread writes them as a live Matroska stream (H.264 + 48 kHz float
//! PCM, unknown-size segment and clusters) into ffmpeg's stdin. ffmpeg copies the
//! video, encodes AAC and sends FLV to one RTMP URL, or to several through its
//! `tee` muxer (each with its own queue, so a slow destination doesn't stall the
//! others). Progress (`-progress pipe:1`) and log lines come back as events:
//!
//!   * `stream-stats` - once a second: output frame rate, bitrate, dropped frames
//!   * `stream-log`   - ffmpeg warnings and errors, stream keys redacted
//!   * `stream-ended` - ffmpeg exited: by request, or with the error that stopped it
//!
//! Every event carries the session `id` that `start` returned, so the page can
//! ignore a previous session that is still shutting down.

use crate::audio::{Tap, TapSlot};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Sample rate of the stream's audio track. The engine's mix is resampled to it.
pub const AUDIO_RATE: u32 = 48_000;
const FRAMES_PER_MS: f64 = AUDIO_RATE as f64 / 1000.0;
/// Audio that lands further than this from where the timeline expects it is
/// re-aligned (a gap of silence, or dropped overlap). Smaller offsets, from
/// callback jitter and clock drift, are absorbed.
const AUDIO_REALIGN_MS: f64 = 40.0;
/// With no audio at all (engine off), silence is written this far behind the video.
const SILENCE_LAG_MS: i64 = 250;
/// Messages queued for ffmpeg. Past this (ffmpeg or the network can't keep up)
/// video frames are dropped until the next keyframe.
const QUEUE: usize = 512;
/// How long ffmpeg gets to flush and disconnect after stop before it is killed.
const STOP_GRACE: Duration = Duration::from_secs(5);

pub type Emit = Arc<dyn Fn(&'static str, serde_json::Value) + Send + Sync>;

// ------------------------------------------------------------------ options

#[derive(Deserialize, Clone, Debug)]
pub struct Destination {
    /// Shown in place of the URL in log lines ("Twitch", "YouTube", ...).
    pub name: String,
    /// Server, e.g. rtmp://live.twitch.tv/app
    pub server: String,
    /// Stream key, appended to the server as the last path segment. May be empty
    /// for a custom server whose URL already holds it.
    pub key: String,
}

impl Destination {
    fn url(&self) -> String {
        let server = self.server.trim().trim_end_matches('/');
        let key = self.key.trim().trim_start_matches('/');
        if key.is_empty() {
            server.to_string()
        } else {
            format!("{server}/{key}")
        }
    }
}

#[derive(Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct StartOptions {
    /// ffmpeg executable (or its folder). Empty: look in the usual places.
    pub ffmpeg: String,
    pub destinations: Vec<Destination>,
    /// AAC bitrate, kbit/s.
    pub audio_bitrate: u32,
}

// ------------------------------------------------------------------ ffmpeg discovery

#[derive(Serialize, Debug)]
pub struct FfmpegInfo {
    pub path: String,
    pub version: String,
    pub rtmp: bool,
    pub rtmps: bool,
    /// The copy installed with the app (next to our executable).
    pub bundled: bool,
}

/// Our own folder: where the installer puts the bundled ffmpeg (Tauri `externalBin`:
/// next to the .exe on Windows, Contents/MacOS in the macOS app).
fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf))
}

const EXE: &str = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };

/// Where to look for ffmpeg, in order: the configured path, next to our own
/// executable (a bundled copy), PATH, then common install locations, since apps
/// started from Finder / the Start menu don't always see the shell's PATH.
fn candidates(configured: &str) -> Vec<PathBuf> {
    let configured = configured.trim().trim_matches('"');
    if !configured.is_empty() {
        let p = PathBuf::from(configured);
        return vec![if p.is_dir() { p.join(EXE) } else { p }];
    }
    let mut out = Vec::new();
    if let Some(dir) = exe_dir() {
        out.push(dir.join(EXE));
    }
    if let Some(path) = std::env::var_os("PATH") {
        out.extend(std::env::split_paths(&path).map(|d| d.join(EXE)));
    }
    if cfg!(target_os = "macos") {
        out.extend(["/opt/homebrew/bin", "/usr/local/bin", "/opt/local/bin"].map(|d| Path::new(d).join(EXE)));
    }
    if cfg!(windows) {
        let env = |k: &str| std::env::var_os(k).map(PathBuf::from);
        if let Some(d) = env("LOCALAPPDATA") {
            out.push(d.join(r"Microsoft\WinGet\Links").join(EXE));
        }
        if let Some(d) = env("USERPROFILE") {
            out.push(d.join(r"scoop\shims").join(EXE));
        }
        if let Some(d) = env("ProgramData") {
            out.push(d.join(r"chocolatey\bin").join(EXE));
        }
        out.push(PathBuf::from(r"C:\ffmpeg\bin").join(EXE));
    }
    out
}

fn command(exe: &Path) -> Command {
    #[allow(unused_mut)] // mutated on Windows only
    let mut cmd = Command::new(exe);
    #[cfg(windows)]
    {
        // We're a GUI app: without this every ffmpeg run opens a console window.
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

fn run_capture(exe: &Path, args: &[&str]) -> Result<String, String> {
    let out = command(exe)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| format!("{}: {e}", exe.display()))?;
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Finds ffmpeg and checks that it can stream (rtmp; rtmps needs TLS).
pub fn find_ffmpeg(configured: &str) -> Result<FfmpegInfo, String> {
    let list = candidates(configured);
    let exe = list.iter().find(|p| p.is_file()).ok_or_else(|| {
        if configured.trim().is_empty() {
            "ffmpeg not found. It comes with the installer; for a build without it, install ffmpeg \
             or choose its location below."
                .to_string()
        } else {
            format!("ffmpeg not found at {}", list[0].display())
        }
    })?;
    let version = run_capture(exe, &["-hide_banner", "-version"])?;
    let version = version.lines().next().unwrap_or("").trim().to_string();
    if !version.starts_with("ffmpeg version") {
        return Err(format!("{} doesn't look like ffmpeg", exe.display()));
    }
    let protocols = run_capture(exe, &["-hide_banner", "-protocols"])?;
    // Listed once under "Input:" and once under "Output:"; we only need output.
    let output = protocols.split("Output:").nth(1).unwrap_or(&protocols);
    let has = |name: &str| output.lines().any(|l| l.trim() == name);
    Ok(FfmpegInfo {
        path: exe.display().to_string(),
        version: version.trim_start_matches("ffmpeg version ").split(' ').next().unwrap_or("").to_string(),
        rtmp: has("rtmp"),
        rtmps: has("rtmps"),
        bundled: exe_dir().is_some_and(|d| exe.parent() == Some(d.as_path())),
    })
}

/// Escapes one URL for the tee muxer's "[opts]url|[opts]url" list.
fn tee_escape(url: &str) -> String {
    let mut s = String::with_capacity(url.len());
    for c in url.chars() {
        if matches!(c, '\\' | '|' | '\'' | '[' | ']') {
            s.push('\\');
        }
        s.push(c);
    }
    s
}

/// ffmpeg's arguments: Matroska on stdin -> FLV to each destination.
fn ffmpeg_args(urls: &[String], audio_bitrate: u32) -> Vec<String> {
    let mut a: Vec<String> = [
        "-hide_banner", "-nostdin", "-loglevel", "warning",
        "-nostats", "-progress", "pipe:1", "-stats_period", "1",
        // Codec parameters are all in the Matroska header: don't sit on the input.
        // (Not -fflags nobuffer: that discards the frames read while probing.)
        "-probesize", "64k", "-analyzeduration", "500k",
        "-f", "matroska", "-i", "pipe:0",
        "-map", "0:v:0", "-map", "0:a:0",
        "-c:v", "copy",
        "-c:a", "aac", "-ar", "48000", "-ac", "2",
    ]
    .map(String::from)
    .to_vec();
    a.push("-b:a".into());
    a.push(format!("{}k", audio_bitrate.clamp(64, 320)));
    if let [url] = urls {
        a.extend(["-f", "flv", "-flvflags", "no_duration_filesize"].map(String::from));
        a.push(url.clone());
    } else {
        let slaves: Vec<String> = urls
            .iter()
            .map(|u| format!("[f=flv:flvflags=no_duration_filesize:onfail=ignore]{}", tee_escape(u)))
            .collect();
        a.extend(["-f", "tee", "-use_fifo", "1"].map(String::from));
        a.push(slaves.join("|"));
    }
    a
}

/// Replaces stream keys (and full URLs, by destination name) in ffmpeg's output.
struct Redactor(Vec<(String, String)>);

impl Redactor {
    fn new(dests: &[Destination]) -> Self {
        let mut pairs = Vec::new();
        for d in dests {
            pairs.push((d.url(), d.name.clone()));
            let key = d.key.trim();
            if key.len() >= 4 {
                pairs.push((key.to_string(), "••••".into()));
            }
        }
        Self(pairs)
    }
    fn apply(&self, line: &str) -> String {
        let mut s = line.to_string();
        for (secret, shown) in &self.0 {
            if !secret.is_empty() {
                s = s.replace(secret.as_str(), shown);
            }
        }
        s
    }
}

// ------------------------------------------------------------------ Matroska

mod mkv {
    pub const EBML: u32 = 0x1A45_DFA3;
    pub const SEGMENT: u32 = 0x1853_8067;
    pub const INFO: u32 = 0x1549_A966;
    pub const TRACKS: u32 = 0x1654_AE6B;
    pub const TRACK_ENTRY: u32 = 0xAE;
    pub const CLUSTER: u32 = 0x1F43_B675;
    pub const TIMESTAMP: u32 = 0xE7;
    pub const SIMPLE_BLOCK: u32 = 0xA3;

    /// Element size meaning "unknown": the element runs until its parent ends or
    /// a sibling starts. Lets a live stream be written without seeking back.
    pub const UNKNOWN_SIZE: [u8; 8] = [0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF];

    pub fn id(b: &mut Vec<u8>, id: u32) {
        let bytes = id.to_be_bytes();
        let skip = bytes.iter().take_while(|&&x| x == 0).count();
        b.extend_from_slice(&bytes[skip..]);
    }

    /// EBML variable-length size, shortest form (all-ones is reserved for "unknown").
    pub fn size(b: &mut Vec<u8>, n: u64) {
        let len = (1..=8).find(|&l| n < (1u64 << (7 * l)) - 1).expect("size fits in 56 bits");
        let v = n | (1u64 << (7 * len));
        b.extend_from_slice(&v.to_be_bytes()[8 - len..]);
    }

    pub fn bytes(b: &mut Vec<u8>, i: u32, data: &[u8]) {
        id(b, i);
        size(b, data.len() as u64);
        b.extend_from_slice(data);
    }

    pub fn uint(b: &mut Vec<u8>, i: u32, v: u64) {
        let be = v.to_be_bytes();
        let skip = be.iter().take_while(|&&x| x == 0).count().min(7);
        bytes(b, i, &be[skip..]);
    }

    pub fn float(b: &mut Vec<u8>, i: u32, v: f64) {
        bytes(b, i, &v.to_be_bytes());
    }

    pub fn string(b: &mut Vec<u8>, i: u32, s: &str) {
        bytes(b, i, s.as_bytes());
    }

    pub fn master(b: &mut Vec<u8>, i: u32, body: impl FnOnce(&mut Vec<u8>)) {
        let mut inner = Vec::new();
        body(&mut inner);
        bytes(b, i, &inner);
    }

    /// EBML header, an unknown-size Segment, Info and Tracks: H.264 (track 1,
    /// avcC from the encoder) and stereo float PCM (track 2).
    pub fn header(width: u16, height: u16, avcc: &[u8], audio_rate: u32) -> Vec<u8> {
        let mut b = Vec::new();
        master(&mut b, EBML, |b| {
            uint(b, 0x4286, 1); // EBMLVersion
            uint(b, 0x42F7, 1); // EBMLReadVersion
            uint(b, 0x42F2, 4); // EBMLMaxIDLength
            uint(b, 0x42F3, 8); // EBMLMaxSizeLength
            string(b, 0x4282, "matroska"); // DocType
            uint(b, 0x4287, 4); // DocTypeVersion
            uint(b, 0x4285, 2); // DocTypeReadVersion
        });
        id(&mut b, SEGMENT);
        b.extend_from_slice(&UNKNOWN_SIZE);
        master(&mut b, INFO, |b| {
            uint(b, 0x2A_D7B1, 1_000_000); // TimestampScale: 1 ms
            string(b, 0x4D80, "Local Streamer"); // MuxingApp
            string(b, 0x5741, "Local Streamer"); // WritingApp
        });
        master(&mut b, TRACKS, |b| {
            master(b, TRACK_ENTRY, |b| {
                uint(b, 0xD7, 1); // TrackNumber
                uint(b, 0x73C5, 1); // TrackUID
                uint(b, 0x83, 1); // TrackType: video
                uint(b, 0x9C, 0); // FlagLacing
                string(b, 0x86, "V_MPEG4/ISO/AVC"); // CodecID
                bytes(b, 0x63A2, avcc); // CodecPrivate
                master(b, 0xE0, |b| {
                    uint(b, 0xB0, width as u64); // PixelWidth
                    uint(b, 0xBA, height as u64); // PixelHeight
                });
            });
            master(b, TRACK_ENTRY, |b| {
                uint(b, 0xD7, 2);
                uint(b, 0x73C5, 2);
                uint(b, 0x83, 2); // TrackType: audio
                uint(b, 0x9C, 0);
                string(b, 0x86, "A_PCM/FLOAT/IEEE");
                master(b, 0xE1, |b| {
                    float(b, 0xB5, audio_rate as f64); // SamplingFrequency
                    uint(b, 0x9F, 2); // Channels
                    uint(b, 0x6264, 32); // BitDepth
                });
            });
        });
        b
    }

    pub fn cluster(b: &mut Vec<u8>, ts: u64) {
        id(b, CLUSTER);
        b.extend_from_slice(&UNKNOWN_SIZE);
        uint(b, TIMESTAMP, ts);
    }

    /// SimpleBlock: track (vint), timestamp relative to the cluster, flags, data.
    pub fn simple_block(b: &mut Vec<u8>, track: u8, rel: i16, key: bool, data: &[u8]) {
        id(b, SIMPLE_BLOCK);
        size(b, 4 + data.len() as u64);
        b.push(0x80 | track);
        b.extend_from_slice(&rel.to_be_bytes());
        b.push(if key { 0x80 } else { 0 });
        b.extend_from_slice(data);
    }
}

// ------------------------------------------------------------------ muxer

/// One encoded frame from the page.
pub struct VideoPacket {
    /// Audio-engine clock (ms) at which the frame is shown in the window.
    pub ts: f64,
    pub key: bool,
    pub width: u16,
    pub height: u16,
    /// avcC (AVCDecoderConfigurationRecord), sent with keyframes.
    pub config: Option<Vec<u8>>,
    /// Length-prefixed NAL units.
    pub data: Vec<u8>,
}

impl VideoPacket {
    /// Layout (little endian): f64 ts, u8 flags (bit 0 = keyframe), u16 width,
    /// u16 height, u32 config length, config bytes, frame bytes.
    pub fn parse(b: &[u8]) -> Result<Self, String> {
        const HEAD: usize = 8 + 1 + 2 + 2 + 4;
        if b.len() < HEAD {
            return Err("video packet too short".into());
        }
        let ts = f64::from_le_bytes(b[0..8].try_into().unwrap());
        let key = b[8] & 1 != 0;
        let width = u16::from_le_bytes([b[9], b[10]]);
        let height = u16::from_le_bytes([b[11], b[12]]);
        let clen = u32::from_le_bytes(b[13..17].try_into().unwrap()) as usize;
        if b.len() < HEAD + clen || !ts.is_finite() {
            return Err("bad video packet".into());
        }
        let config = (clen > 0).then(|| b[HEAD..HEAD + clen].to_vec());
        Ok(Self { ts, key, width, height, config, data: b[HEAD + clen..].to_vec() })
    }
}

enum Msg {
    Video(VideoPacket),
    Audio { t: f64, rate: u32, frames: Vec<[f32; 2]> },
    Stop,
}

/// Streaming linear resampler, stereo, to AUDIO_RATE.
struct Resampler {
    rate: u32,
    pos: f64, // read position; 0 = `prev`, 1 = the block's first frame
    prev: Option<[f32; 2]>,
}

impl Resampler {
    fn new() -> Self {
        Self { rate: 0, pos: 0.0, prev: None }
    }

    fn process(&mut self, rate: u32, input: &[[f32; 2]], out: &mut Vec<[f32; 2]>) {
        if rate == AUDIO_RATE || rate == 0 {
            self.prev = None;
            out.extend_from_slice(input);
            return;
        }
        if rate != self.rate {
            *self = Self { rate, pos: 0.0, prev: None };
        }
        let Some(&last) = input.last() else { return };
        let prev = self.prev.unwrap_or(input[0]);
        let at = |i: usize| if i == 0 { prev } else { input[i - 1] };
        let step = rate as f64 / AUDIO_RATE as f64;
        let n = input.len() as f64;
        while self.pos < n {
            let i = self.pos as usize;
            let f = (self.pos - i as f64) as f32;
            let (a, b) = (at(i), at(i + 1));
            out.push([a[0] + (b[0] - a[0]) * f, a[1] + (b[1] - a[1]) * f]);
            self.pos += step;
        }
        self.pos -= n;
        self.prev = Some(last);
    }
}

/// Writes the live Matroska stream. Time zero is the first keyframe.
struct Muxer<W: Write> {
    w: W,
    zero: Option<f64>,    // engine ms of time zero, once the header is written
    cluster: Option<i64>, // current cluster's timestamp (ms)
    last_video: i64,
    audio_frames: u64, // 48 kHz frames written since time zero
    resampler: Resampler,
    scratch: Vec<[f32; 2]>,
    buf: Vec<u8>,
}

impl<W: Write> Muxer<W> {
    fn new(w: W) -> Self {
        Self {
            w,
            zero: None,
            cluster: None,
            last_video: -1,
            audio_frames: 0,
            resampler: Resampler::new(),
            scratch: Vec::new(),
            buf: Vec::new(),
        }
    }

    fn audio_ms(&self) -> i64 {
        (self.audio_frames as f64 / FRAMES_PER_MS) as i64
    }

    fn block(&mut self, track: u8, ts: i64, key: bool, data: &[u8]) {
        let new_cluster = match self.cluster {
            None => true,
            Some(c) => (track == 1 && key) || (ts - c).abs() > 30_000,
        };
        if new_cluster {
            let c = ts.max(0);
            mkv::cluster(&mut self.buf, c as u64);
            self.cluster = Some(c);
        }
        let rel = (ts - self.cluster.unwrap()).clamp(i16::MIN as i64, i16::MAX as i64) as i16;
        mkv::simple_block(&mut self.buf, track, rel, key, data);
    }

    /// Returns false if the frame couldn't be used (no keyframe with config yet).
    fn video(&mut self, p: VideoPacket) -> std::io::Result<bool> {
        let zero = match self.zero {
            Some(z) => z,
            None => {
                let (true, Some(cfg)) = (p.key, p.config.as_deref()) else { return Ok(false) };
                self.buf.extend(mkv::header(p.width, p.height, cfg, AUDIO_RATE));
                self.zero = Some(p.ts);
                p.ts
            }
        };
        let mut ts = (p.ts - zero).round() as i64;
        if ts <= self.last_video {
            ts = self.last_video + 1; // keep video timestamps strictly increasing
        }
        self.last_video = ts;
        // No sound coming (audio engine off): keep the audio track going with silence.
        if self.audio_ms() + 2 * SILENCE_LAG_MS < ts {
            self.silence((ts - SILENCE_LAG_MS) as f64);
        }
        self.block(1, ts, p.key, &p.data);
        self.flush()?;
        Ok(true)
    }

    /// Writes silence until the audio track reaches `until_ms`.
    fn silence(&mut self, until_ms: f64) {
        let target = (until_ms * FRAMES_PER_MS).max(0.0) as u64;
        while self.audio_frames < target {
            let n = (target - self.audio_frames).min(AUDIO_RATE as u64 / 50) as usize; // 20 ms blocks
            let zeros = vec![0u8; n * 8];
            let ts = self.audio_ms();
            self.block(2, ts, true, &zeros);
            self.audio_frames += n as u64;
        }
    }

    fn audio(&mut self, t: f64, rate: u32, frames: &[[f32; 2]]) -> std::io::Result<()> {
        let Some(zero) = self.zero else { return Ok(()) };
        let mut out = std::mem::take(&mut self.scratch);
        out.clear();
        self.resampler.process(rate, frames, &mut out);
        // Where this block belongs on the track's timeline, vs where the track is.
        let start_ms = t - zero;
        let written_ms = self.audio_frames as f64 / FRAMES_PER_MS;
        let mut skip = 0;
        if start_ms - written_ms > AUDIO_REALIGN_MS {
            self.silence(start_ms);
        } else if written_ms - start_ms > AUDIO_REALIGN_MS {
            skip = (((written_ms - start_ms) * FRAMES_PER_MS) as usize).min(out.len());
        }
        let body = &out[skip..];
        if !body.is_empty() {
            let mut data = Vec::with_capacity(body.len() * 8);
            for f in body {
                data.extend_from_slice(&f[0].clamp(-1.0, 1.0).to_le_bytes());
                data.extend_from_slice(&f[1].clamp(-1.0, 1.0).to_le_bytes());
            }
            let ts = self.audio_ms();
            self.block(2, ts, true, &data);
            self.audio_frames += body.len() as u64;
        }
        self.scratch = out;
        Ok(())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        if !self.buf.is_empty() {
            self.w.write_all(&self.buf)?;
            self.buf.clear();
        }
        self.w.flush()
    }
}

// ------------------------------------------------------------------ sessions

struct Session {
    id: u64,
    tx: SyncSender<Msg>,
    stopping: Arc<AtomicBool>,
    need_key: Arc<AtomicBool>,
    dropped: Arc<AtomicU32>,
}

struct Inner {
    session: Mutex<Option<Session>>,
    next_id: AtomicU64,
    emit: Emit,
    tap: TapSlot,
}

/// Owns the current streaming session, if any. Cheap to clone.
#[derive(Clone)]
pub struct Streamer(Arc<Inner>);

impl Streamer {
    pub fn new(tap: TapSlot, emit: Emit) -> Self {
        Self(Arc::new(Inner { session: Mutex::new(None), next_id: AtomicU64::new(1), emit, tap }))
    }

    /// Starts ffmpeg and returns the session id. The stream goes out once the
    /// page sends its first keyframe.
    pub fn start(&self, opts: StartOptions) -> Result<u64, String> {
        let dests: Vec<Destination> = opts
            .destinations
            .into_iter()
            .filter(|d| !d.server.trim().is_empty())
            .collect();
        if dests.is_empty() {
            return Err("Turn on at least one destination and fill in its stream key.".into());
        }
        for d in &dests {
            let s = d.server.trim().to_ascii_lowercase();
            if !(s.starts_with("rtmp://") || s.starts_with("rtmps://")) {
                return Err(format!("{}: the server must start with rtmp:// or rtmps://", d.name));
            }
        }
        let ff = find_ffmpeg(&opts.ffmpeg)?;
        if !ff.rtmp {
            return Err(format!("This ffmpeg ({}) was built without RTMP support.", ff.path));
        }
        if !ff.rtmps && dests.iter().any(|d| d.server.trim().to_ascii_lowercase().starts_with("rtmps://")) {
            return Err(format!(
                "This ffmpeg ({}) can't do rtmps:// (no TLS). Use an rtmp:// server, or a full ffmpeg build.",
                ff.path
            ));
        }
        self.stop();

        let urls: Vec<String> = dests.iter().map(Destination::url).collect();
        let mut child = command(Path::new(&ff.path))
            .args(ffmpeg_args(&urls, opts.audio_bitrate))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("Couldn't start ffmpeg: {e}"))?;

        let id = self.0.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = sync_channel::<Msg>(QUEUE);
        let stopping = Arc::new(AtomicBool::new(false));
        let need_key = Arc::new(AtomicBool::new(true));
        let dropped = Arc::new(AtomicU32::new(0));
        let redact = Arc::new(Redactor::new(&dests));
        let log = Arc::new(Mutex::new(VecDeque::<String>::new()));

        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");

        let st = stopping.clone();
        spawn("stream-mux", move || mux_loop(stdin, rx, st));

        let (emit, dr) = (self.0.emit.clone(), dropped.clone());
        spawn("stream-progress", move || progress_loop(id, stdout, emit, dr));

        let (emit, rd, lg) = (self.0.emit.clone(), redact.clone(), log.clone());
        let stderr_thread = spawn("stream-log", move || log_loop(id, stderr, emit, rd, lg));

        let me = self.clone();
        let st = stopping.clone();
        spawn("stream-wait", move || me.wait_loop(id, child, st, stderr_thread, log));

        // Sound: the engine's output mix. Never block the audio thread: if the
        // queue is full the block is dropped (and re-aligned by timestamp later).
        let atx = tx.clone();
        let tap: Tap = Arc::new(move |t, rate, mix: &[[f32; 2]]| {
            let _ = atx.try_send(Msg::Audio { t, rate, frames: mix.to_vec() });
        });
        self.0.tap.set(Some(tap));

        *self.0.session.lock().unwrap() = Some(Session { id, tx, stopping, need_key, dropped });
        (self.0.emit)("stream-state", json!({ "id": id, "state": "connecting", "ffmpeg": ff.version }));
        Ok(id)
    }

    /// Ends the stream: ffmpeg gets end-of-input, flushes and disconnects.
    /// `stream-ended` follows when it has exited.
    pub fn stop(&self) {
        let Some(s) = self.0.session.lock().unwrap().take() else { return };
        self.0.tap.set(None);
        s.stopping.store(true, Ordering::Relaxed);
        let _ = s.tx.try_send(Msg::Stop);
    }

    /// Queues one encoded frame. Returns true if the page should make the next
    /// frame a keyframe (frames were dropped, or none has gone out yet).
    pub fn video(&self, p: VideoPacket) -> Result<bool, String> {
        let guard = self.0.session.lock().unwrap();
        let s = guard.as_ref().ok_or("Not streaming")?;
        if s.need_key.load(Ordering::Relaxed) && !(p.key && p.config.is_some()) {
            return Ok(true); // can't decode this until the next keyframe
        }
        let key = p.key;
        match s.tx.try_send(Msg::Video(p)) {
            Ok(()) => {
                if key {
                    s.need_key.store(false, Ordering::Relaxed);
                }
                Ok(false)
            }
            Err(TrySendError::Full(_)) => {
                s.dropped.fetch_add(1, Ordering::Relaxed);
                s.need_key.store(true, Ordering::Relaxed);
                Ok(true)
            }
            Err(TrySendError::Disconnected(_)) => Err("ffmpeg has stopped".into()),
        }
    }

    fn wait_loop(
        &self,
        id: u64,
        mut child: Child,
        stopping: Arc<AtomicBool>,
        stderr_thread: std::thread::JoinHandle<()>,
        log: Arc<Mutex<VecDeque<String>>>,
    ) {
        let mut stop_seen: Option<Instant> = None;
        let code = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status.code(),
                Ok(None) => {}
                Err(_) => break None,
            }
            if stopping.load(Ordering::Relaxed) {
                let since = *stop_seen.get_or_insert_with(Instant::now);
                if since.elapsed() > STOP_GRACE {
                    let _ = child.kill();
                }
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        let _ = stderr_thread.join();
        let by_user = stopping.load(Ordering::Relaxed);
        {
            let mut cur = self.0.session.lock().unwrap();
            if cur.as_ref().is_some_and(|s| s.id == id) {
                *cur = None;
                self.0.tap.set(None);
            }
        }
        let lines: Vec<String> = log.lock().map(|l| l.iter().cloned().collect()).unwrap_or_default();
        let error = if by_user && code == Some(0) {
            String::new()
        } else {
            lines.iter().rev().take(3).rev().cloned().collect::<Vec<_>>().join("\n")
        };
        (self.0.emit)(
            "stream-ended",
            json!({ "id": id, "code": code, "byUser": by_user, "error": error }),
        );
    }
}

fn spawn<F: FnOnce() + Send + 'static>(name: &str, f: F) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new().name(name.into()).spawn(f).expect("spawn stream thread")
}

fn mux_loop(stdin: ChildStdin, rx: Receiver<Msg>, stopping: Arc<AtomicBool>) {
    let mut m = Muxer::new(BufWriter::with_capacity(1 << 16, stdin));
    while let Ok(msg) = rx.recv() {
        let res = match msg {
            Msg::Video(p) => m.video(p).map(|_| ()),
            Msg::Audio { t, rate, frames } => m.audio(t, rate, &frames),
            Msg::Stop => break,
        };
        if res.is_err() || stopping.load(Ordering::Relaxed) {
            break; // ffmpeg is gone, or we're stopping
        }
    }
    let _ = m.flush();
    // Dropping the writer closes ffmpeg's stdin: it flushes and exits.
}

/// Parses `-progress` blocks (key=value lines ending in progress=...).
fn progress_loop(id: u64, stdout: impl Read, emit: Emit, dropped: Arc<AtomicU32>) {
    let mut cur = serde_json::Map::new();
    for line in BufReader::new(stdout).lines() {
        let Ok(line) = line else { break };
        let Some((k, v)) = line.split_once('=') else { continue };
        let v = v.trim();
        let num = |s: &str| s.trim_end_matches("kbits/s").trim_end_matches('x').trim().parse::<f64>().ok();
        match k.trim() {
            "frame" | "fps" | "drop_frames" | "dup_frames" | "total_size" => {
                cur.insert(k.trim().into(), json!(num(v)));
            }
            "bitrate" => {
                cur.insert("bitrate".into(), json!(num(v)));
            }
            "speed" => {
                cur.insert("speed".into(), json!(num(v)));
            }
            "out_time_us" => {
                cur.insert("seconds".into(), json!(num(v).map(|us| us / 1e6)));
            }
            "progress" => {
                cur.insert("id".into(), json!(id));
                cur.insert("queueDrops".into(), json!(dropped.load(Ordering::Relaxed)));
                emit("stream-stats", serde_json::Value::Object(std::mem::take(&mut cur)));
            }
            _ => {}
        }
    }
}

/// Warnings ffmpeg prints at the start of every stream that mean nothing is wrong:
/// PCM tracks carry no channel layout; the frame rate comes from timestamps; and
/// with no reorder info in the SPS, the first frames' DTS get nudged (tee only).
fn is_routine(line: &str) -> bool {
    ["Guessed Channel Layout", "not enough frames to estimate rate", "Non-monotonic DTS"]
        .iter()
        .any(|m| line.contains(m))
}

fn log_loop(id: u64, stderr: impl Read, emit: Emit, redact: Arc<Redactor>, log: Arc<Mutex<VecDeque<String>>>) {
    let mut r = BufReader::new(stderr);
    let mut raw = Vec::new();
    loop {
        raw.clear();
        match r.read_until(b'\n', &mut raw) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let line = redact.apply(String::from_utf8_lossy(&raw).trim());
        if line.is_empty() || is_routine(&line) {
            continue;
        }
        if let Ok(mut l) = log.lock() {
            l.push_back(line.clone());
            if l.len() > 20 {
                l.pop_front();
            }
        }
        emit("stream-log", json!({ "id": id, "line": line }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ebml_sizes() {
        let enc = |n| {
            let mut b = Vec::new();
            mkv::size(&mut b, n);
            b
        };
        assert_eq!(enc(0), [0x80]);
        assert_eq!(enc(126), [0xFE]);
        assert_eq!(enc(127), [0x40, 0x7F]); // 0xFF would mean "unknown"
        assert_eq!(enc(300), [0x41, 0x2C]);
        let mut b = Vec::new();
        mkv::uint(&mut b, 0x2A_D7B1, 1_000_000);
        assert_eq!(b, [0x2A, 0xD7, 0xB1, 0x83, 0x0F, 0x42, 0x40]);
    }

    #[test]
    fn packet_roundtrip() {
        let mut b = Vec::new();
        b.extend_from_slice(&1234.5f64.to_le_bytes());
        b.push(1);
        b.extend_from_slice(&1920u16.to_le_bytes());
        b.extend_from_slice(&1080u16.to_le_bytes());
        b.extend_from_slice(&3u32.to_le_bytes());
        b.extend_from_slice(&[1, 2, 3, 9, 9]);
        let p = VideoPacket::parse(&b).unwrap();
        assert_eq!((p.ts, p.key, p.width, p.height), (1234.5, true, 1920, 1080));
        assert_eq!(p.config.as_deref(), Some(&[1u8, 2, 3][..]));
        assert_eq!(p.data, [9, 9]);
        assert!(VideoPacket::parse(&b[..10]).is_err());
    }

    #[test]
    fn urls_and_redaction() {
        let d = Destination { name: "Twitch".into(), server: "rtmp://live.twitch.tv/app/".into(), key: "live_123_abc".into() };
        assert_eq!(d.url(), "rtmp://live.twitch.tv/app/live_123_abc");
        let r = Redactor::new(std::slice::from_ref(&d));
        assert_eq!(r.apply("[flv] rtmp://live.twitch.tv/app/live_123_abc: I/O error"), "[flv] Twitch: I/O error");
        assert_eq!(r.apply("key live_123_abc"), "key ••••");
        assert_eq!(tee_escape("rtmp://h/a/k|x"), "rtmp://h/a/k\\|x");
        let one = ffmpeg_args(&[d.url()], 160);
        assert!(one.windows(2).any(|w| w == ["-f", "flv"]));
        let two = ffmpeg_args(&[d.url(), "rtmps://a.rtmps.youtube.com/live2/k".into()], 160);
        assert!(two.last().unwrap().contains("onfail=ignore]rtmps://a.rtmps.youtube.com/live2/k"));
    }

    #[test]
    fn resampler_rate() {
        let mut r = Resampler::new();
        let mut out = Vec::new();
        let block = vec![[0.5f32, -0.5]; 441];
        for _ in 0..100 {
            r.process(44_100, &block, &mut out); // 1 s of 44.1 kHz
        }
        assert!((out.len() as i64 - 48_000).abs() <= 2, "{}", out.len());
        assert!(out.iter().all(|f| (f[0] - 0.5).abs() < 1e-6));
    }

    fn key_packet(ts: f64) -> VideoPacket {
        VideoPacket { ts, key: true, width: 64, height: 36, config: Some(vec![1, 0x64, 0, 0x1F, 0xFF, 0xE0, 0]), data: vec![0, 0, 0, 1, 0x65] }
    }

    #[test]
    fn audio_is_placed_on_the_timeline() {
        let mut m = Muxer::new(Vec::new());
        // Audio before the first keyframe has nowhere to go.
        m.audio(1000.0, AUDIO_RATE, &[[0.1; 2]; 480]).unwrap();
        assert_eq!(m.audio_frames, 0);
        assert!(m.video(key_packet(1000.0)).unwrap());
        // On time: appended.
        m.audio(1000.0, AUDIO_RATE, &[[0.1; 2]; 480]).unwrap();
        assert_eq!(m.audio_frames, 480);
        // 5 ms early (jitter): appended as is.
        m.audio(1005.0, AUDIO_RATE, &[[0.1; 2]; 480]).unwrap();
        assert_eq!(m.audio_frames, 960);
        // 100 ms gap: filled with silence first.
        m.audio(1120.0, AUDIO_RATE, &[[0.1; 2]; 480]).unwrap();
        assert_eq!(m.audio_frames, 120 * 48 + 480);
        // Overlapping what's written by 60 ms: the overlap is dropped.
        m.audio(1065.0, AUDIO_RATE, &[[0.1; 2]; 4800]).unwrap();
        assert_eq!(m.audio_frames, 65 * 48 + 4800);
    }

    #[test]
    fn silence_without_audio() {
        let mut m = Muxer::new(Vec::new());
        assert!(!m.video(VideoPacket { config: None, ..key_packet(0.0) }).unwrap());
        assert!(m.video(key_packet(500.0)).unwrap());
        for i in 1..=120 {
            m.video(VideoPacket { key: false, config: None, ..key_packet(500.0 + i as f64 * 16.7) }).unwrap();
        }
        let ms = m.audio_ms();
        assert!((1500..=2004).contains(&ms), "audio at {ms} ms, video at ~2004 ms");
    }

    /// End to end through a real ffmpeg: synthetic H.264 from ffmpeg's own
    /// encoder, muxed here, then remuxed by ffmpeg to FLV with our arguments
    /// (FLV file instead of RTMP). Needs ffmpeg with libx264 on PATH.
    #[test]
    #[ignore]
    fn ffmpeg_accepts_our_stream() {
        use std::process::Command;
        let dir = std::env::temp_dir().join(format!("ls-stream-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let h264 = dir.join("in.h264");
        let ok = Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc2=size=320x180:rate=30", "-t", "3"])
            .args(["-c:v", "libx264", "-bf", "0", "-g", "60", "-bsf:v", "h264_mp4toannexb", "-f", "h264"])
            .arg(&h264)
            .status()
            .unwrap();
        assert!(ok.success());
        let frames = annexb_to_avc_frames(&std::fs::read(&h264).unwrap());
        assert_eq!(frames.len(), 90);

        let flv = dir.join("out.flv");
        let mut args = ffmpeg_args(&[flv.display().to_string()], 128);
        args.insert(0, "-y".into());
        let mut child = Command::new(sender_ffmpeg()).args(&args).stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
        let mut m = Muxer::new(BufWriter::new(child.stdin.take().unwrap()));
        let t0 = 5000.0;
        let mut phase = 0f32;
        for (i, (avcc, key, data)) in frames.into_iter().enumerate() {
            let ts = t0 + i as f64 * 1000.0 / 30.0;
            assert!(m.video(VideoPacket { ts, key, width: 320, height: 180, config: avcc, data }).unwrap());
            // 1600 frames at 48 kHz per video frame (480 + 480 + 640), with a 440 Hz tone.
            let mut at = ts;
            for n in [480usize, 480, 640] {
                let blk: Vec<[f32; 2]> = (0..n)
                    .map(|_| {
                        phase += 440.0 / 48_000.0 * std::f32::consts::TAU;
                        [phase.sin() * 0.3; 2]
                    })
                    .collect();
                m.audio(at, AUDIO_RATE, &blk).unwrap();
                at += n as f64 / 48.0;
            }
        }
        m.flush().unwrap();
        drop(m);
        assert!(child.wait().unwrap().success());
        let probe = Command::new("ffprobe")
            .args(["-v", "error", "-count_packets", "-show_entries", "stream=codec_name,nb_read_packets:format=duration", "-of", "compact"])
            .arg(&flv)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&probe.stdout);
        println!("{text}");
        assert!(text.contains("codec_name=h264|nb_read_packets=90"), "{text}");
        assert!(text.contains("codec_name=aac"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Frames recorded from the page (u32 length + `stream_video` body each, e.g.
    /// from a headless-browser run), muxed with a tone and sent through our
    /// ffmpeg arguments to a local RTMP server (another ffmpeg) that saves FLV.
    /// Run with STREAM_PACKETS=/path/to/packets.bin cargo test -- --ignored rtmp
    #[test]
    #[ignore]
    fn recorded_page_packets_over_rtmp() {
        use std::process::Command;
        let Ok(path) = std::env::var("STREAM_PACKETS") else { return };
        let raw = std::fs::read(path).unwrap();
        let mut packets = Vec::new();
        let mut i = 0;
        while i + 4 <= raw.len() {
            let n = u32::from_le_bytes(raw[i..i + 4].try_into().unwrap()) as usize;
            packets.push(VideoPacket::parse(&raw[i + 4..i + 4 + n]).unwrap());
            i += 4 + n;
        }
        let dir = std::env::temp_dir().join(format!("ls-rtmp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let flv = dir.join("received.flv");
        let url = "rtmp://127.0.0.1:19356/app/live_test_key";
        let mut server = Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-y", "-listen", "1", "-i", url, "-c", "copy"])
            .arg(&flv)
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(700));
        let mut child = Command::new(sender_ffmpeg())
            .args(ffmpeg_args(&[url.to_string()], 160))
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let mut m = Muxer::new(BufWriter::new(child.stdin.take().unwrap()));
        let (first, last) = (packets[0].ts, packets.last().unwrap().ts);
        let count = packets.len();
        let mut at = first;
        let mut phase = 0f32;
        for p in packets {
            while at < p.ts + 20.0 {
                let blk: Vec<[f32; 2]> = (0..480)
                    .map(|_| {
                        phase += 440.0 / 48_000.0 * std::f32::consts::TAU;
                        [phase.sin() * 0.3; 2]
                    })
                    .collect();
                m.audio(at, AUDIO_RATE, &blk).unwrap();
                at += 10.0;
            }
            m.video(p).unwrap();
        }
        m.flush().unwrap();
        drop(m);
        assert!(child.wait().unwrap().success());
        assert!(server.wait().unwrap().success());
        let probe = Command::new("ffprobe")
            .args(["-v", "error", "-count_packets", "-show_entries", "stream=codec_name,width,height,nb_read_packets:format=duration", "-of", "compact"])
            .arg(&flv)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&probe.stdout);
        println!("sent {:.2} s of video\n{text}", (last - first) / 1000.0);
        assert!(text.contains("codec_name=h264") && text.contains("codec_name=aac"), "{text}");
        assert!(text.contains(&format!("nb_read_packets={count}")), "all {count} video frames should arrive: {text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The ffmpeg under test (the one that receives our stream): STREAM_FFMPEG, e.g.
    /// the bundled build from scripts/build-ffmpeg.sh, or ffmpeg on PATH. Helpers
    /// (test source, RTMP server, ffprobe) always use the full ffmpeg on PATH.
    fn sender_ffmpeg() -> String {
        std::env::var("STREAM_FFMPEG").unwrap_or_else(|_| "ffmpeg".into())
    }

    /// The bundled-style build must report itself as able to stream.
    #[test]
    #[ignore]
    fn sender_ffmpeg_is_recognised() {
        let info = find_ffmpeg(&std::env::var("STREAM_FFMPEG").unwrap_or_default()).unwrap();
        println!("{info:?}");
        assert!(info.rtmp && info.rtmps, "{info:?}");
    }

    /// Splits an Annex B stream into access units (one per VCL NAL here), as
    /// WebCodecs "avc" chunks: 4-byte length prefixes, avcC with keyframes.
    fn annexb_to_avc_frames(b: &[u8]) -> Vec<(Option<Vec<u8>>, bool, Vec<u8>)> {
        let mut nals = Vec::new();
        let mut i = 0;
        let mut start = None;
        while i + 3 <= b.len() {
            if b[i] == 0 && b[i + 1] == 0 && b[i + 2] == 1 {
                if let Some(s) = start {
                    let mut e = i;
                    while e > s && b[e - 1] == 0 {
                        e -= 1;
                    }
                    nals.push(&b[s..e]);
                }
                i += 3;
                start = Some(i);
            } else {
                i += 1;
            }
        }
        if let Some(s) = start {
            nals.push(&b[s..]);
        }
        let (mut sps, mut pps) = (Vec::new(), Vec::new());
        let mut out = Vec::new();
        let mut au = Vec::new();
        for n in nals {
            match n[0] & 0x1F {
                7 => sps = n.to_vec(),
                8 => pps = n.to_vec(),
                t @ (1 | 5) => {
                    au.extend_from_slice(&(n.len() as u32).to_be_bytes());
                    au.extend_from_slice(n);
                    let key = t == 5;
                    let cfg = key.then(|| {
                        let mut c = vec![1, sps[1], sps[2], sps[3], 0xFF, 0xE1];
                        c.extend_from_slice(&(sps.len() as u16).to_be_bytes());
                        c.extend_from_slice(&sps);
                        c.push(1);
                        c.extend_from_slice(&(pps.len() as u16).to_be_bytes());
                        c.extend_from_slice(&pps);
                        c
                    });
                    out.push((cfg, key, std::mem::take(&mut au)));
                }
                _ => {}
            }
        }
        out
    }
}
