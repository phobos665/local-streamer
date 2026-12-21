# Local Streamer (Tauri)

The main version of Local Streamer, for Windows and macOS. See the [root README](../README.md)
for installing, using it, music setup and troubleshooting. This file covers building and how the
code works.

## Build

Needs Rust (stable) and Node 18+, plus the Visual Studio C++ build tools on Windows or the Xcode
Command Line Tools on macOS.

```sh
npm install
npm run dev          # run with live reload of src/
npm run build        # bare binary, no installer (Windows: src-tauri/target/release/local-streamer.exe)
npm run build:mac    # macOS .app: src-tauri/target/release/bundle/macos/Local Streamer.app
npx tauri build      # full bundles for this OS: NSIS installer, or .app + .dmg
npm run ffmpeg       # build the bundled ffmpeg into src-tauri/binaries/ (see below)
npm run build:installer   # full bundles with ffmpeg, as the release workflow makes them
```

### Bundled ffmpeg

Streaming needs ffmpeg. Releases ship a small one, built from a pinned FFmpeg tag (the commit is
checked) by `scripts/build-ffmpeg.sh`. It has only what the stream path uses: Matroska in, float
PCM decode, AAC encode, `aresample` / `aformat`, and FLV / `tee` / `fifo` out over `rtmp` / `rtmps`.
TLS comes from the OS (SChannel on Windows, Secure Transport on macOS). The build is LGPL 2.1+,
about 2 MB, and links nothing but system libraries.

- `npm run ffmpeg -- windows` cross-compiles with mingw-w64, from Linux or WSL (or runs natively
  in an MSYS2 MINGW64 shell). `-- macos` builds arm64 and x86_64 on a Mac and joins them with
  `lipo`. `-- linux` builds one with OpenSSL, for testing only.
- Output goes to `src-tauri/binaries/ffmpeg-<target triple>[.exe]`, plus `ffmpeg-NOTICE.txt`
  (git-ignored). `src-tauri/tauri.ffmpeg.conf.json` adds them as `externalBin` and a resource, so
  the installer puts `ffmpeg.exe` next to `local-streamer.exe`, and the app puts `ffmpeg` in
  `Contents/MacOS/`. That's the first place `stream.rs` looks. The overlay is separate because
  `externalBin` makes every build fail, `npm run dev` included, until the binary exists.
- Test a build against the stream pipeline:
  `STREAM_FFMPEG=src-tauri/binaries/ffmpeg-x86_64-unknown-linux-gnu cargo test stream -- --ignored`
  (from `src-tauri/`, with an absolute path).
- To update FFmpeg, change `FFMPEG_TAG` and `FFMPEG_COMMIT` (`git ls-remote https://github.com/FFmpeg/FFmpeg refs/tags/<tag>^{}`).

On Windows the .exe is self-contained and uses the WebView2 runtime that ships with Windows 11.
On macOS, run the `.app`, not the bare `target/release/local-streamer` binary or `npm run dev`:
macOS only reads the camera / microphone usage strings from a bundled app's `Info.plist`, so the
bare binary gets no video and silent audio. The app detects this and says so.

## Platform files

| File | Used on | Purpose |
| --- | --- | --- |
| `src-tauri/tauri.conf.json` | all | Base config. Bundle target NSIS. |
| `src-tauri/tauri.macos.conf.json` | macOS | Merged over the base: `.app` + `.dmg`, macOS 12 minimum, ad-hoc signing, entitlements. |
| `src-tauri/Info.plist` | macOS | Merged into the bundle's Info.plist: camera, microphone and audio-capture usage strings. |
| `src-tauri/Entitlements.plist` | macOS | Camera and audio-input entitlements for the hardened runtime. |

## How it works

- `src/` is plain HTML/CSS/JS with no bundler. `getUserMedia` opens the capture card and
  the picture goes to a `<video>` element. Crop, a forced aspect ratio, sharp / integer scaling
  and FSR 1 go through the WebGL renderer in `src/fsr.js` instead, drawing to a canvas.
  `main.js` gives it a layout function (which part of the frame, and where on the canvas, in
  device pixels) and a filter (`linear`, `nearest` or `fsr`).
- HDR10 → SDR (`setColour`) is a pass in front of the filters. The browser usually doesn't know
  a UVC capture is HDR, so it decodes the PQ / BT.2020 signal as BT.709 SDR (washed out). The
  pass uploads the frame as RGBA16F with `UNPACK_COLORSPACE_CONVERSION_WEBGL = NONE`, re-decodes
  the YCbCr with BT.2020's matrix (one 3x3 that undoes the browser's matrix), applies the PQ
  EOTF, converts BT.2020 → BT.709 primaries, tone maps max(R,G,B) (linear to a knee, then
  Reinhard to the peak) and sRGB-encodes into an RGBA8 texture that the filters read.
  `main.js` reads one frame through `MediaStreamTrackProcessor` (`probeColour`) to learn the
  pixel format and the colour space the browser assigns; it shows in the video status and stats
  overlay and picks the matrix to undo.
- `src/analyse.js` works on luma arrays with no DOM: `findPicture` finds the black borders and a
  line multiplier (rows repeated in blocks of *f*, so all row-to-row change sits on every *f*-th
  row; the largest *f* that fits wins), and `flashFraction` drives the A/V sync helper.
- Stats overlay: frame rate and capture-to-screen latency come from
  `requestVideoFrameCallback`, dropped frames from `getVideoPlaybackQuality()` and the track's
  `stats`. Audio numbers come from the `audio_stats` command, which reads atomics that the
  audio callbacks keep up to date: FIFO fill vs target, underruns, skips, peaks, output buffer,
  device latency and clipped samples.
- A/V sync helper: `audio_sync_probe` turns on a beep detector on the game source in the output
  callback. It timestamps each beep at the moment it leaves the output device (callback time
  plus cpal's playback timestamp), on the engine's monotonic clock (`audio_clock`). The page
  times flashes with `requestVideoFrameCallback`'s `expectedDisplayTime`, converts beep times
  with a round-trip clock offset, pairs flashes with beeps, and sets the delay from the median.
- Sound does **not** go through the webview. WebView2 plays audio from its own helper process
  (msedgewebview2.exe) and WKWebView from WebKit's WebContent process, and Discord's window share
  doesn't attribute those to the app. `src-tauri/src/audio.rs` instead captures the input with
  cpal (WASAPI on Windows, Core Audio on macOS) and plays it from the app's own process.
  The buffer is held at 15 ms plus the audio delay setting. If clock drift lets the buffer grow,
  it skips ahead; if it runs dry, it refills with silence. When the delay setting changes, the
  buffer moves to the new level at once: it trims, or refills with silence.
  The *Channels* setting (`audio_set_channels`) can copy the game input's left or right side
  to both ears, or mix them, for mono sources that arrive on one side only.
- Music mix-in captures an output device: WASAPI loopback on Windows, a Core Audio process tap on
  macOS 14.6+. A virtual device with an input side, such as BlackHole, is read as an ordinary input.
- On macOS the output stream uses the device's own sample rate and format, because cpal would
  otherwise switch the speakers' hardware rate to match the capture card. The resampler in
  `audio.rs` covers the difference. On Windows it requests f32 stereo at the source rate.
- `src-tauri/src/main.rs` provides the global hotkeys (`tauri-plugin-global-shortcut`).
  On Windows it auto-grants camera and microphone access to the page, so you don't get a prompt
  every launch, and disables browser shortcuts such as F5. On macOS wry grants the page's media
  requests by default, and macOS asks once at the system level. Window position is saved with
  `tauri-plugin-window-state`.
- Background throttling is turned off, so video keeps updating while the window is behind other
  windows, for example during a Discord share: `additionalBrowserArgs` for WebView2 and
  `backgroundThrottling: "disabled"` for WKWebView (macOS 14+), both in `tauri.conf.json`.
- Live streaming (`src/stream.js` + `src-tauri/src/stream.rs`). The capture card belongs to the
  webview, so the picture is encoded there: a second `VideoRenderer` in manual mode (an off-screen
  canvas at the stream's size, same layout / filter / colour as the window) is drawn on each
  `requestVideoFrameCallback`, thinned to the stream's frame rate, and fed to a WebCodecs
  `VideoEncoder`. It's H.264 (`avc` format, so length-prefixed NALs plus an avcC), in realtime
  latency mode, CBR where offered, with a keyframe every 2 s, falling back through High / Main /
  Baseline and hardware / software. Frames are timestamped at `expectedDisplayTime` converted to
  the audio engine's clock (the same round-trip offset as the A/V sync helper). Each encoded frame
  goes to `stream_video` as a raw IPC body (layout in `VideoPacket::parse`), one call at a time so
  frames stay in order.
  In Rust, the audio engine's output callback hands its mix to a `Tap` while a stream is live,
  stamped with the time it's heard. A muxer thread resamples it to 48 kHz and places it on the
  timeline by timestamp (gaps over 40 ms become silence, and overlap is dropped). If the engine is
  off, it writes silence. Video and audio go out as a live Matroska stream (unknown-size segment
  and clusters, H.264 + `A_PCM/FLOAT/IEEE`) to ffmpeg's stdin:
  `-c:v copy -c:a aac -f flv <url>`, or the `tee` muxer with `use_fifo` and `onfail=ignore` for
  several destinations. `-progress pipe:1` drives the `stream-stats` events, and stderr lines,
  with stream keys redacted, become `stream-log`. If the queue to ffmpeg fills (slow upload),
  video is dropped until the next keyframe, and `stream_video` returns `true` to ask the page for
  one. ffmpeg is found from the configured path, then next to the executable (the bundled copy),
  then on PATH, then in the usual Homebrew / winget / scoop / Chocolatey folders. Routine startup
  warnings, such as the guessed channel layout, are left out of `stream-log`. On Windows it's started with `CREATE_NO_WINDOW`.
- Platform-specific text in `index.html` uses the `os-windows` / `os-mac` classes. `main.js`
  adds `mac` to `<html>` on macOS, and also uses it for Mac key labels (⌃⌥⇧⌘) and shortcuts
  (⌃⌘F fullscreen, ⌘, settings).
