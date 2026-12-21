# Local Streamer

A small app for Windows and macOS that shows an HDMI capture card's video and plays its audio in
one window, so you can screen-share a console game to Discord without running OBS.

Plug the console into a capture card (built and tested with an Elgato 4K S), open Local Streamer,
then in Discord pick **Screen Share → Applications → "Local Streamer - …"** (or the game title
you set under *Now playing*). The game's sound plays from the app itself, so it goes with the share.

It can also stream the same picture and sound straight to **Twitch**, **YouTube** or any RTMP
server, one or several at once (see [Live streaming](#live-streaming-twitch--youtube)).

## Contents

- [Install](#install)
- [Using it](#using-it)
- [Retro consoles (line multipliers)](#retro-consoles-line-multipliers)
- [Mixing in music](#mixing-in-music)
- [Discord status](#discord-status-rich-presence)
- [Live streaming (Twitch / YouTube)](#live-streaming-twitch--youtube)
- [Troubleshooting](#troubleshooting)
- [Building from source](#building-from-source)
- [How it works](#how-it-works)
- [Licence](#licence)

## Install

Download the latest build from the [Releases](../../releases) page.

### Windows 10 / 11

Run `Local Streamer_*_x64-setup.exe`. The app uses the WebView2 runtime, which ships with
Windows 11; the installer fetches it on Windows 10 if it's missing.

### macOS 12 or later (Apple Silicon and Intel)

1. Open `Local Streamer_*_universal.dmg` and drag **Local Streamer** to Applications.
2. The app isn't notarized by Apple, so the first launch is blocked. Open
   **System Settings → Privacy & Security**, scroll down and press **Open Anyway**.
   Or, in Terminal:

   ```sh
   xattr -dr com.apple.quarantine "/Applications/Local Streamer.app"
   ```

3. Allow **Camera** and **Microphone** access when asked. macOS treats the capture card's video
   as a camera and its sound as a microphone. If you pressed *Don't Allow*, turn them on later in
   **System Settings → Privacy & Security → Camera / Microphone**.

The app is ad-hoc signed, so macOS may ask for these permissions again after you update.

## Using it

Only one app can use the capture card at a time. Close OBS or the Elgato software before
starting Local Streamer.

| What | Windows | macOS |
| --- | --- | --- |
| Settings panel | Right-click, the gear icon (top right), or Ctrl+H | Right-click, the gear icon, Ctrl+H or ⌘, |
| Fullscreen | F11 or double-click. Esc to leave. | ⌃⌘F, the green window button, or double-click. Esc to leave. |
| Stats overlay | Ctrl+I | ⌃I |
| Game volume up / down / mute (global) | Ctrl+Alt+Up / Down / M | ⌃⌥Up / Down / M |
| Music volume up / down / mute (global) | Ctrl+Alt+Shift+Up / Down / M | ⌃⌥⇧Up / Down / M |
| Start / end the live stream (global) | Not set. Choose one under Settings → Global hotkeys. | Same |

Global hotkeys work while other windows are focused. Change them in the settings panel: click a
hotkey, press the new combination, Esc to cancel, Backspace to clear.

In the settings panel:

- **Now playing**: game and console. They become the window title (for example
  "Halo 3 · Xbox 360"), which is the name Discord shows in its share picker. Previous entries are
  suggested next time.
- **Video**: capture device, resolution / frame rate, colour, scaling, aspect ratio and crop.
  - *Mode* lists the modes the card can do, from 4K down to 720 x 576 (PAL) and 720 x 480 /
    640 x 480 (NTSC), with 50 fps modes for PAL consoles. Many cards scale everything to 720p or
    1080p over USB whatever the console sends, so the SD modes only show up on cards that offer
    them.
  - *Colour*: *HDR10 → SDR* converts an HDR console signal, which otherwise looks washed out and
    grey, to normal colours. *SDR white level* sets how bright HDR content has to be to show as
    white; lower it if the picture is dark. Set *Peak brightness* to the maximum from the console's
    HDR calibration so highlights roll off instead of clipping. Or turn HDR off on the console.
  - *Scaling*: *Standard* is smooth. *Sharp pixels* uses nearest neighbour, for pixel art.
    *Integer scale* is sharp too, and gives every source line the same number of screen pixels.
    *AMD FSR 1* upscales with EASU and sharpens with RCAS using WebGL, on any GPU; when the window
    is smaller than the video it only sharpens.
  - *Aspect ratio*: as captured, 4:3, 16:9, or stretched to the window.
  - *Crop* trims black bars, and *Overscan* trims a little more off every edge.
    *Detect borders and line multiplier* fills in the crop from the current frame, so run it on
    a bright, detailed screen.
- **Audio**: the capture input (for example "HDMI (Elgato 4K S)"), the output you listen on,
  volume up to 200% for quiet sources, a *Channels* choice (send the left or right side to both
  ears, or mix to mono), and an audio delay for when sound arrives before the picture.
  *Measure A/V sync* sets the delay for you (see [Retro consoles](#retro-consoles-line-multipliers)
  for a test to play).
- **Window**: always on top, fullscreen, and a stats overlay (frame rate, dropped frames, audio
  buffers, clipping). The overlay is part of the window, so Discord's share shows it too.

## Retro consoles (line multipliers)

With a line multiplier such as a RetroTINK 5X Pro between the console and the capture card, each
source line arrives repeated a whole number of times (5 in the 5X's 5x mode, 4 in 4x mode).

1. Turn off the scaler's own scanlines.
2. Open the settings panel on a bright, detailed screen and press **Detect borders and line
   multiplier**. It crops the black bars and finds the multiplier.
3. Set **Scaling** to **Integer scale**. Every source line then gets the same number of screen
   pixels, so there's no uneven shimmer. For even lines at full height, use 5x mode on a 1080p or
   4K screen and 4x mode on a 1440p screen.
4. Set **Aspect ratio** to **4:3** if the console's picture isn't already 4:3.

If a game switches between 240p and 480i (some PlayStation games do), run Detect again on the new
mode.

**A/V sync:** play a flash-and-beep test on the console, such as the 240p Test Suite's audio sync
test or a "flash and beep" video, and press **Audio → Measure A/V sync**. The app times about
eight flashes as they reach the screen against their beeps as they reach your output device, then
sets **Audio delay**. Measure again to confirm. The game audio must come through the capture card.
The app can only delay the sound, so if sound is late with no delay at all, it says so.

The app remembers your devices, mode, volumes, hotkeys and window position.

## Mixing in music

Local Streamer can capture music (Spotify and so on) from a spare audio device and mix it into
its own output. You hear it once, and Discord's window share includes it.

**Windows**: in **Settings → System → Sound → Volume mixer**, set the music player's *Output
device* to a device you don't listen on, such as "Speakers (Steam Streaming Speakers)". Choose that
same device under **Music → Capture from**.

**macOS**: macOS has no per-app output setting, so you need a virtual audio device. The free
[BlackHole 2ch](https://existential.audio/blackhole/) works:

1. Install BlackHole 2ch.
2. Send the music to it, either:
   - set **System Settings → Sound → Output** to BlackHole 2ch, and set Discord's own output
     (**Discord Settings → Voice & Video → Output Device**) to your real speakers or headphones,
     so you still hear your friends; or
   - route just the music player to BlackHole with an app such as SoundSource.
3. In Local Streamer, set **Audio → Output** to your real speakers or headphones (not
   "System default", if the system default is now BlackHole).
4. Choose **BlackHole 2ch** under **Music → Capture from**.

Capturing a regular output device (rather than a virtual one like BlackHole) needs macOS 14.6 or
later, and macOS asks once for permission to capture audio.

Music has its own volume, mute and hotkeys. The music device can't be the same device Local
Streamer plays to.

## Discord status (Rich Presence)

Optional. Shows "Playing &lt;game&gt;" and "on &lt;console&gt;" on your Discord profile. The app
sends the game as the activity name. Discord versions that ignore it show the application's name
in the profile card's header (so name it something generic like "Console"), with the game on the
line below and in the member list. One-time setup: go to [discord.com/developers/applications](https://discord.com/developers/applications),
click **New Application**, name it (for example "Console"), then paste its **Application ID** into
**Now playing → Discord status** in the settings panel. Leave it empty to turn it off. The Discord
desktop app must be running.

## Live streaming (Twitch / YouTube)

The **Stream** tab in the settings panel sends what the window shows and plays to Twitch, YouTube
or a custom RTMP(S) server (Kick, Restream, your own), one or several at once. You don't need OBS.

Nothing extra to install: the installers include a small build of [ffmpeg](https://ffmpeg.org),
which encodes the audio and sends the stream (Local Streamer encodes the picture itself). To use a
different ffmpeg, enter its location under **ffmpeg** in the Stream tab.

**One-time setup:**

1. Turn on a destination and paste its stream key:
   - **Twitch**: Creator Dashboard → Settings → Stream → *Primary Stream key*.
   - **YouTube**: YouTube Studio → Create → Go live → Stream → *Stream key*. With *Auto-start* on,
     the broadcast starts when the stream arrives.

   Keys are saved only on this computer, in the app's settings. Anyone with your key can stream to
   your channel, so keep the Stream tab off screen while you're live.
2. Pick a quality. 1080p60 at 6000 kbps is a good fit for Twitch. YouTube suggests about
   12000 kbps for 1080p60. Each destination gets the full stream, so with two destinations your
   upload has to cover twice the bitrate.
   For 4:3 retro games, the 4:3 sizes (1440 x 1080, 960 x 720, 640 x 480) send the picture without
   black side bars, so the bitrate all goes on the game. With **Integer scale** on, a 240-line game
   fills a 480-line stream at 2x and a 720-line one at 3x. A 1080-line stream gets 4x (960 lines)
   with thin bars above and below. Pick 50 fps for PAL games so frames aren't repeated.

Then press **Go live**. The status line shows the time live, bitrate, frame rate and dropped frames.
A red dot on the gear icon means you're live. To end the stream, click **End stream** twice (the
second click confirms), or use the hotkey. If the connection drops, the app reconnects up to five
times.

What goes out:

- **Picture**: what the window shows, with the same crop, HDR → SDR, aspect and scaling, at the
  stream's resolution. It's H.264, encoded by the system (the GPU's encoder where available), with
  a keyframe every 2 seconds and constant bitrate.
- **Sound**: what the app plays, game audio plus music, at the volumes you set. Volume and mute
  hotkeys change the stream too, and Audio delay keeps it in sync, as in the window.

Keep the window open. It can sit behind other windows (Discord, the game), but minimising it pauses
the picture.


| Problem | Fix |
| --- | --- |
| "Can't open the capture card" | Another app has it open. Close OBS or Elgato Studio / 4K Capture Utility. |
| macOS: no video or audio devices, or "macOS blocks camera and microphone access…" | You're running the bare binary (`target/release/local-streamer`) instead of the app. Open `Local Streamer.app`. macOS only grants camera and microphone access to a bundled app. |
| macOS: "Camera access is off" | System Settings → Privacy & Security → Camera → turn on Local Streamer, then reopen the app. |
| No video devices listed | Replug the card. On macOS, check that Local Streamer has Camera access. |
| Colours washed out, grey or dull | The console is sending HDR. Set **Video → Colour** to **HDR10 → SDR**. |
| No sound | Pick the card's audio under **Audio → Input**. On macOS, check Microphone access. |
| Sound in one ear only (often through a RetroTINK or other scaler) | The source is mono on one side, for example a single RCA lead. Set **Audio → Channels** to **Left to both ears** (or Right). |
| Sound is ahead of the picture | Raise **Audio delay**, or use **Measure A/V sync**. |
| Stuttering, crackles or gaps in the sound | Turn on the stats overlay (Ctrl+I / ⌃I). Rising *dropped* or *underruns* counts point to the cause, and *CLIPPING* means the volume is too high. |
| Discord profile shows the application's name, not the game | That Discord version ignores the activity name. The game still shows on the line below and in the member list. Rename the application in the developer portal to something generic, like "Console". |
| A hotkey button has a red border | Another app already uses that combination. Pick a different one. |
| macOS: "Local Streamer is damaged" or "can't be opened" | It's the quarantine flag on an un-notarized app. See [Install](#macos-12-or-later-apple-silicon-and-intel). |
| Discord share has no sound | Share the **Local Streamer window** (Applications tab), not the whole screen. On macOS, app audio in window shares depends on Discord's macOS support and your Discord / macOS version. |
| Video freezes when the window is behind others | Shouldn't happen: background throttling is disabled. On macOS this needs macOS 14 or later; on older versions keep the window visible. |
| Stream tab: "ffmpeg not found" | The installer puts `ffmpeg.exe` next to `local-streamer.exe` (macOS: inside the app). Reinstall, or enter the path to another ffmpeg under **ffmpeg → Location**. A build from source without it needs one installed (`winget install Gyan.FFmpeg` / `brew install ffmpeg`). |
| Stream tab: "can't do rtmps://" | The ffmpeg under **Location** was built without TLS. Clear Location to use the bundled one, or switch YouTube's server to `rtmp://a.rtmp.youtube.com/live2`. |
| Stream stops with "Input/output error" or never connects | Check the stream key and server. A key that was reset on Twitch or YouTube stops working at once. |
| Stream stutters for viewers, "falling behind" in the status, or *dropped* keeps rising | Your upload can't keep up. Lower the video bitrate, or stream to fewer destinations at once. |
| Stream picture freezes but the sound continues | The window was minimised. Restore it. |

## Building from source

Needs Rust (stable) and Node 18+, plus:

- **Windows**: the Visual Studio C++ build tools.
- **macOS**: the Xcode Command Line Tools (`xcode-select --install`).

```sh
cd tauri
npm install
npm run dev          # run with live reload of src/
npm run build        # Windows: tauri/src-tauri/target/release/local-streamer.exe
npm run build:mac    # macOS: tauri/src-tauri/target/release/bundle/macos/Local Streamer.app
npx tauri build      # full bundles for this OS: NSIS installer, or .app + .dmg
```

On macOS, always run the `.app` from `npm run build:mac`, not the bare
`target/release/local-streamer` binary next to it (or `npm run build`'s output). macOS reads the
camera and microphone permission text from the app bundle, so the bare binary gets no video and
silent audio. A universal (Apple Silicon + Intel) build
needs both Rust targets:

```sh
rustup target add aarch64-apple-darwin x86_64-apple-darwin
npx tauri build --target universal-apple-darwin
```

These builds don't include ffmpeg, so streaming uses one installed on the system
(`winget install Gyan.FFmpeg` / `brew install ffmpeg`). To bundle it as the release does, build it
once, then build with the ffmpeg config:

```sh
npm run ffmpeg               # macOS: universal ffmpeg. Linux / WSL: `npm run ffmpeg -- windows` (needs mingw-w64)
npm run build:installer      # = npx tauri build --config src-tauri/tauri.ffmpeg.conf.json
```

### Releases

Pushing a tag such as `v0.2.0` runs [.github/workflows/release.yml](.github/workflows/release.yml).
It creates a draft release for the tag, builds the Windows NSIS installer and the macOS universal
`.dmg` on GitHub Actions, and attaches both, each with ffmpeg built by
`tauri/scripts/build-ffmpeg.sh` (cached until the script changes). Check the draft on GitHub, then press **Publish**.
The app version is taken from the tag.

## How it works

- The front end (`tauri/src/`) is plain HTML/CSS/JS with no bundler. `getUserMedia` opens the
  capture card and the picture goes to a `<video>` element, or a WebGL canvas for crop, aspect,
  sharp / integer scaling and FSR.
- Sound does **not** go through the webview. Both system webviews play audio from a helper
  process (`msedgewebview2.exe` on Windows, WebKit's WebContent process on macOS), and Discord's
  window share doesn't attribute that to the app. Instead, `tauri/src-tauri/src/audio.rs`
  captures the card's audio with [cpal](https://github.com/RustAudio/cpal) (WASAPI on Windows,
  Core Audio on macOS) and plays it from the app's own process. The buffer is held at 15 ms plus
  the audio delay setting. If clock drift lets it grow it skips ahead; if it runs dry it refills
  with silence.
- Live streaming: a second WebGL renderer draws the picture at the stream's size and WebCodecs
  encodes it as H.264. `tauri/src-tauri/src/stream.rs` takes each frame, along with the audio
  engine's output mix, both timestamped on the audio clock, and writes them as a live Matroska
  stream into ffmpeg. ffmpeg copies the video, encodes AAC and sends RTMP to each destination.
- Global hotkeys come from `tauri-plugin-global-shortcut`, window position from
  `tauri-plugin-window-state`, and Rich Presence from `discord-rich-presence`.
- Webview background throttling is off, so video keeps updating while the window is behind other
  windows during a Discord share.

See [tauri/README.md](tauri/README.md) for more developer detail.

## Requirements

- Windows 10/11, or macOS 12 or later
- A UVC capture card, such as an Elgato 4K S

## Licence

GPL-3.0. See [LICENCE.md](LICENCE.md).

The installers include ffmpeg, built unmodified from a pinned [FFmpeg](https://ffmpeg.org) release
by [tauri/scripts/build-ffmpeg.sh](tauri/scripts/build-ffmpeg.sh), under the LGPL 2.1 or later
(`ffmpeg-NOTICE.txt` next to the app).
