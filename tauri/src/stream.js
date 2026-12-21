// Live streaming, page side. A second VideoRenderer (manual mode, off screen) draws
// the picture at the stream's size with the window's crop, colour and scaling
// settings; WebCodecs encodes it as H.264; each encoded frame goes to Rust
// (stream_video), which muxes it with the audio engine's mix and feeds ffmpeg.
// See src-tauri/src/stream.rs.
import { VideoRenderer } from "./fsr.js";

const { invoke } = window.__TAURI__.core;

const KEYFRAME_SECONDS = 2; // what Twitch and YouTube ask for
const MAX_IN_FLIGHT = 30; // frames waiting on IPC before we start dropping
const PROFILES = [["64", "00", "High"], ["4D", "40", "Main"], ["42", "E0", "Baseline"]];
// H.264 levels: [level_idc, max frame size (macroblocks), max macroblocks per second].
const LEVELS = [
  [0x1f, 3600, 108000], [0x20, 5120, 216000], [0x28, 8192, 245760], [0x2a, 8704, 522240],
  [0x32, 22080, 589824], [0x33, 36864, 983040], [0x34, 36864, 2073600],
];

export const canEncode = () => typeof VideoEncoder === "function" && typeof VideoFrame === "function";

function levelFor(width, height, fps) {
  const mbs = Math.ceil(width / 16) * Math.ceil(height / 16);
  const level = LEVELS.find(([, fs, rate]) => mbs <= fs && mbs * fps <= rate) ?? LEVELS.at(-1);
  return level[0].toString(16).toUpperCase().padStart(2, "0");
}

/** Encoder configurations to try, best first, that the platform says it supports. */
async function supportedConfigs(width, height, fps, bitrate) {
  const level = levelFor(width, height, fps);
  const out = [];
  for (const [profile, constraints, name] of PROFILES) {
    for (const hardwareAcceleration of ["prefer-hardware", "no-preference"]) {
      for (const bitrateMode of ["constant", "variable"]) {
        const config = {
          codec: `avc1.${profile}${constraints}${level}`,
          width, height, bitrate, framerate: fps, bitrateMode, hardwareAcceleration,
          latencyMode: "realtime", // no B-frames, no lookahead
          avc: { format: "avc" }, // length-prefixed NALs + avcC, as Matroska wants
        };
        try {
          if ((await VideoEncoder.isConfigSupported(config)).supported) out.push({ config, name });
        } catch { /* invalid for this platform: skip */ }
      }
    }
  }
  return out;
}

const bytesOf = (b) =>
  b instanceof ArrayBuffer ? new Uint8Array(b.slice(0)) : new Uint8Array(b.buffer, b.byteOffset, b.byteLength).slice();

export class StreamEncoder {
  /**
   * video: the <video> element showing the capture.
   * onError(message): the encoder failed; the stream should stop.
   */
  constructor(video, { onError = () => {} } = {}) {
    this.video = video;
    this.onError = onError;
    this.canvas = document.createElement("canvas");
    this.renderer = new VideoRenderer(this.canvas, video, () => {}, { manual: true });
    this.running = false;
    this.encoder = null;
    this.handle = 0;
    this.info = "";
    this.counts = { encoded: 0, busy: 0, ipc: 0 };
  }

  /**
   * width / height / fps: the stream's. bitrate: bits per second.
   * offset: add to performance.now() to get the audio engine's clock (ms).
   */
  async start({ width, height, fps, bitrate, offset }) {
    this.width = width;
    this.height = height;
    this.fps = fps;
    this.offset = offset;
    this.canvas.width = width;
    this.canvas.height = height;
    this.configs = await supportedConfigs(width, height, fps, bitrate);
    if (!this.configs.length) throw new Error(`no H.264 encoder for ${width} x ${height} at ${fps} fps`);
    this.running = true;
    this.chain = Promise.resolve();
    this.inFlight = 0;
    this.#open();
    this.rearm();
  }

  /** Opens the next candidate encoder. One that fails before its first frame falls back to the next. */
  #open() {
    const { config, name } = this.configs.shift();
    this.produced = false;
    this.description = null;
    this.forceKey = true;
    this.waitKey = true; // nothing is sent until a keyframe
    this.sinceKey = 0;
    this.lastTs = -Infinity;
    this.nextDue = 0;
    this.encoder = new VideoEncoder({
      output: (chunk, meta) => this.#output(chunk, meta),
      error: (e) => {
        if (!this.running) return;
        if (!this.produced && this.configs.length) {
          console.warn("stream encoder", config, e);
          this.#open();
        } else {
          this.onError(`Video encoder: ${e.message}`);
        }
      },
    });
    this.encoder.configure(config);
    const hw = config.hardwareAcceleration === "prefer-hardware" ? ", hardware preferred" : "";
    this.info = `H.264 ${name}, ${this.width} x ${this.height} @ ${this.fps}, ` +
      `${Math.round(config.bitrate / 1000)} kbps ${config.bitrateMode === "constant" ? "CBR" : "VBR"}${hw}`;
  }

  /** Frame callbacks are lost when the <video> source changes: call again after. */
  rearm() {
    if (!this.running) return;
    if (this.handle) this.video.cancelVideoFrameCallback?.(this.handle);
    this.handle = this.video.requestVideoFrameCallback((now, meta) => this.#frame(now, meta));
  }

  stop() {
    this.running = false;
    if (this.handle) this.video.cancelVideoFrameCallback?.(this.handle);
    this.handle = 0;
    try { this.encoder?.close(); } catch { /* already closed */ }
    this.encoder = null;
  }

  #frame(now, meta) {
    if (!this.running) return;
    this.handle = this.video.requestVideoFrameCallback((n, m) => this.#frame(n, m));
    // When the frame reaches the screen: the time base the audio uses too.
    const t = meta.expectedDisplayTime ?? now;
    const interval = 1000 / this.fps;
    if (t < this.nextDue - interval / 4) return; // thin a faster source to the stream's rate
    this.nextDue = t - this.nextDue > interval ? t + interval : this.nextDue + interval;
    const enc = this.encoder;
    if (!enc || enc.state !== "configured") return;
    if (enc.encodeQueueSize > 2) {
      this.counts.busy++; // encoder can't keep up: skip this frame
      return;
    }
    const ts = Math.round((t + this.offset) * 1000); // µs on the audio engine's clock
    if (ts <= this.lastTs) return;
    this.lastTs = ts;
    this.renderer.render();
    const frame = new VideoFrame(this.canvas, { timestamp: ts, duration: Math.round(interval * 1000) });
    const key = this.forceKey || this.sinceKey >= this.fps * KEYFRAME_SECONDS;
    this.forceKey = false;
    this.sinceKey = key ? 1 : this.sinceKey + 1;
    try {
      enc.encode(frame, { keyFrame: key });
    } finally {
      frame.close();
    }
  }

  #output(chunk, meta) {
    if (!this.running) return;
    this.produced = true;
    this.counts.encoded++;
    if (meta?.decoderConfig?.description) this.description = bytesOf(meta.decoderConfig.description);
    const key = chunk.type === "key";
    if (this.waitKey && !key) return;
    if (this.inFlight >= MAX_IN_FLIGHT) {
      // Rust isn't taking frames fast enough: drop until the next keyframe.
      this.counts.ipc++;
      this.waitKey = true;
      this.forceKey = true;
      return;
    }
    this.waitKey = false;
    // Layout matches VideoPacket::parse in stream.rs.
    const cfg = key && this.description ? this.description : new Uint8Array(0);
    const buf = new Uint8Array(17 + cfg.length + chunk.byteLength);
    const dv = new DataView(buf.buffer);
    dv.setFloat64(0, chunk.timestamp / 1000, true);
    buf[8] = key ? 1 : 0;
    dv.setUint16(9, this.width, true);
    dv.setUint16(11, this.height, true);
    dv.setUint32(13, cfg.length, true);
    buf.set(cfg, 17);
    chunk.copyTo(buf.subarray(17 + cfg.length));
    // One at a time, so frames reach Rust in order.
    this.inFlight++;
    this.chain = this.chain
      .then(() => invoke("stream_video", buf))
      .then((wantKey) => { if (wantKey) this.forceKey = true; })
      .catch((e) => { if (this.running) console.warn("stream_video", e); })
      .finally(() => this.inFlight--);
  }
}
