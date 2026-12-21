#!/usr/bin/env bash
# Builds the small ffmpeg that Local Streamer bundles for live streaming, from a
# pinned FFmpeg release, into src-tauri/binaries/ under the names Tauri's
# `externalBin` expects (ffmpeg-<target triple>[.exe]).
#
# Only what the stream path uses is built: Matroska in on a pipe, float PCM
# decode, AAC encode, the aresample / aformat filters, FLV / tee / fifo out over
# rtmp:// and rtmps://. TLS is the OS's own (SChannel on Windows, Secure
# Transport on macOS), so nothing else ships with it. The result is LGPL 2.1+
# (no --enable-gpl / --enable-nonfree) and a few MB instead of ~100.
#
# Usage: scripts/build-ffmpeg.sh [windows|macos|linux]   (default: this OS)
#   windows - cross-compiles with mingw-w64 on Linux, or builds natively in an
#             MSYS2 MINGW64 shell. Output: ffmpeg-x86_64-pc-windows-msvc.exe
#   macos   - on a Mac: arm64 + x86_64, glued into a universal binary.
#             Output: ffmpeg-universal-apple-darwin (+ the two thin ones)
#   linux   - native, with OpenSSL for rtmps. Not shipped; for testing the
#             minimal build against the stream tests on Linux.
# Set FORCE=1 to rebuild when the output is already there.
set -euo pipefail
# Empty arrays are expanded as ${a[@]+"${a[@]}"}: macOS ships bash 3.2, where
# "${a[@]}" of an empty array is an "unbound variable" under set -u.

FFMPEG_TAG=n8.1.4
FFMPEG_COMMIT=b591b1fc0f69af869a2462963b96ef8aeeb456b6 # what $FFMPEG_TAG must point at
FFMPEG_REPO=https://github.com/FFmpeg/FFmpeg
MACOS_MIN=12.0 # keep in step with tauri.macos.conf.json

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/.." && pwd)
out="$root/src-tauri/binaries"
work="${FFMPEG_BUILD_DIR:-$root/.ffmpeg-build}"
jobs=$(getconf _NPROCESSORS_ONLN 2>/dev/null || sysctl -n hw.ncpu 2>/dev/null || echo 4)

target="${1:-}"
if [ -z "$target" ]; then
  case "$(uname -s)" in
    Darwin) target=macos ;;
    MINGW* | MSYS* | CYGWIN*) target=windows ;;
    *) target=linux ;;
  esac
fi

stamp="$out/ffmpeg-$target.version"
if [ "${FORCE:-}" != 1 ] && [ -f "$stamp" ] && [ "$(cat "$stamp")" = "$FFMPEG_TAG $(cksum < "$0")" ]; then
  echo "ffmpeg $FFMPEG_TAG for $target is already built (FORCE=1 to rebuild)."
  exit 0
fi

# ------------------------------------------------------------------ source
src="$work/src-$FFMPEG_TAG"
if [ ! -f "$src/configure" ]; then
  rm -rf "$src"
  mkdir -p "$work"
  git -c advice.detachedHead=false clone --quiet --depth 1 --branch "$FFMPEG_TAG" "$FFMPEG_REPO" "$src"
fi
got=$(git -C "$src" rev-parse HEAD)
if [ "$got" != "$FFMPEG_COMMIT" ]; then
  echo "error: $FFMPEG_TAG is $got, expected $FFMPEG_COMMIT. Refusing to build." >&2
  exit 1
fi

# ------------------------------------------------------------------ configure
common=(
  --disable-everything --disable-autodetect
  --disable-debug --disable-doc --disable-ffplay --disable-ffprobe
  --disable-avdevice --disable-swscale
  --disable-x86asm --enable-small
  --enable-static --disable-shared
  --enable-protocol=pipe,file,tcp,udp,tls,rtmp,rtmps # FFmpeg 8's TLS code links the UDP helpers (DTLS)
  --enable-demuxer=matroska
  --enable-decoder=pcm_f32le
  --enable-encoder=aac
  --enable-parser=h264
  --enable-muxer=flv,tee,fifo
  --enable-filter=aresample,aformat,anull
)

# build <dir> <configure args...>: configures and builds ffmpeg out of tree.
build() {
  local dir="$1"
  shift
  rm -rf "$dir"
  mkdir -p "$dir"
  (
    cd "$dir"
    if ! "$src/configure" "${common[@]}" "$@" > configure.log 2>&1; then
      tail -30 configure.log ffbuild/config.log 2>/dev/null >&2 || cat configure.log >&2
      exit 1
    fi
    make -j"$jobs" "ffmpeg$exe" > make.log 2>&1 || { tail -40 make.log >&2; exit 1; }
  )
}

mkdir -p "$out"
exe=""
case "$target" in
  windows)
    exe=.exe
    if [ -n "${MSYSTEM:-}" ]; then
      cross=() # MSYS2 MINGW64 shell: native
    else
      cross=(--enable-cross-compile --arch=x86_64 --target-os=mingw32 --cross-prefix=x86_64-w64-mingw32-)
    fi
    build "$work/windows" ${cross[@]+"${cross[@]}"} --enable-w32threads --enable-schannel \
      --extra-ldflags=-static
    cp "$work/windows/ffmpeg.exe" "$out/ffmpeg-x86_64-pc-windows-msvc.exe"
    ;;
  macos)
    for arch in arm64 x86_64; do
      flags="-arch $arch -mmacosx-version-min=$MACOS_MIN"
      extra=()
      [ "$arch" != "$(uname -m)" ] && extra=(--enable-cross-compile --target-os=darwin)
      build "$work/macos-$arch" ${extra[@]+"${extra[@]}"} --arch="$arch" --cc=clang \
        --extra-cflags="$flags" --extra-ldflags="$flags" \
        --enable-pthreads --enable-securetransport
    done
    cp "$work/macos-arm64/ffmpeg" "$out/ffmpeg-aarch64-apple-darwin"
    cp "$work/macos-x86_64/ffmpeg" "$out/ffmpeg-x86_64-apple-darwin"
    lipo -create -output "$out/ffmpeg-universal-apple-darwin" \
      "$out/ffmpeg-aarch64-apple-darwin" "$out/ffmpeg-x86_64-apple-darwin"
    ;;
  linux)
    build "$work/linux" --enable-pthreads --enable-openssl
    cp "$work/linux/ffmpeg" "$out/ffmpeg-$(uname -m)-unknown-linux-gnu"
    ;;
  *)
    echo "usage: $0 [windows|macos|linux]" >&2
    exit 2
    ;;
esac

# Licence and source notice, bundled next to the binary (see tauri.ffmpeg.conf.json).
{
  echo "Local Streamer includes ffmpeg $FFMPEG_TAG, built from the unmodified FFmpeg source:"
  echo "  $FFMPEG_REPO/tree/$FFMPEG_COMMIT"
  echo "with the configuration in tauri/scripts/build-ffmpeg.sh of Local Streamer's source."
  echo "FFmpeg is licensed under the GNU Lesser General Public License, version 2.1 or later:"
  echo
  cat "$src/COPYING.LGPLv2.1"
} > "$out/ffmpeg-NOTICE.txt"

echo "$FFMPEG_TAG $(cksum < "$0")" > "$stamp"
ls -l "$out"
