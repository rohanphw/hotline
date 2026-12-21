#!/bin/bash
# Build the call media engine (WebRTC + tgcalls + Hotline's C shim) as static
# libraries for macOS arm64. Run once; build.rs links the result when present
# and keeps the shim up to date afterwards.
#
#   scripts/calls-engine.sh
#
# Requirements: Xcode, and `brew install cmake ninja meson pkg-config nasm
# opus libvpx jpeg-turbo` (OpenSSL comes with tdlib).
#
# Environment:
#   HOTLINE_CALLS_PREFIX   where sources and build output live
#                          (default: ~/Library/Caches/hotline-calls)
#
# Everything is pinned to the revisions Telegram Desktop ships together.
set -euo pipefail
repo="$(cd "$(dirname "$0")/.." && pwd)"

prefix="${HOTLINE_CALLS_PREFIX:-$HOME/Library/Caches/hotline-calls}"
brew="$( [ -d /opt/homebrew ] && echo /opt/homebrew || echo /usr/local )"
jobs="$(sysctl -n hw.ncpu)"
# The same OpenSSL the app links (see build.rs), so headers and library agree.
openssl="${OPENSSL_PREFIX:-}"
for name in openssl@4 openssl@3 openssl; do
  if [ -z "$openssl" ] && [ -f "$brew/opt/$name/lib/libcrypto.a" ]; then openssl="$brew/opt/$name"; fi
done
export MACOSX_DEPLOYMENT_TARGET=12.0

TG_OWT_REV=b0f60203a4348eb4062346a18276170a499f9234
TGCALLS_REV=dfd598e4397bd152e6a7910b535607a62de3abf6
FFMPEG_REV=b591b1fc0f69af869a2462963b96ef8aeeb456b6   # release/8.1
DAV1D_TAG=1.5.5
OPENH264_TAG=v2.7.0
RNNOISE_REV=d8ea2b0

src="$prefix/src"
out="$prefix/local"
mkdir -p "$src" "$out/lib" "$out/include"

checkout() { # url dir rev
  if [ ! -d "$2/.git" ]; then git clone -q "$1" "$2"; fi
  git -C "$2" fetch -q origin "$3" 2>/dev/null || git -C "$2" fetch -q origin
  git -C "$2" checkout -q "$3"
}

step() { printf '\n== %s\n' "$1"; }

if [ ! -f "$out/lib/libopenh264.a" ]; then
  step "openh264"
  checkout https://github.com/cisco/openh264.git "$src/openh264" "$OPENH264_TAG"
  meson setup --prefix "$out" --default-library=static --buildtype=release \
    -Dtests=disabled "$src/openh264/build" "$src/openh264" >/dev/null
  meson install -C "$src/openh264/build" >/dev/null
fi

if [ ! -f "$out/lib/libdav1d.a" ]; then
  step "dav1d"
  checkout https://github.com/videolan/dav1d.git "$src/dav1d" "$DAV1D_TAG"
  meson setup --prefix "$out" --default-library=static --buildtype=release \
    -Denable_tools=false -Denable_tests=false "$src/dav1d/build" "$src/dav1d" >/dev/null
  meson install -C "$src/dav1d/build" >/dev/null
fi

if [ ! -f "$out/lib/.broadcast-codecs" ]; then
  step "ffmpeg (minimal, LGPL: call and broadcast decoding)"
  checkout https://github.com/FFmpeg/FFmpeg.git "$src/ffmpeg" "$FFMPEG_REV"
  ( cd "$src/ffmpeg"
    ./configure --prefix="$out" --disable-programs --disable-doc --disable-network \
      --disable-autodetect --disable-everything --disable-iamf --enable-static --disable-shared \
      --enable-decoder=h264,hevc,vp8,vp9,opus,aac --enable-parser=h264,hevc,vp8,vp9,opus,aac \
      --enable-demuxer=ogg,mov,matroska,mpegts >/dev/null
    make -j"$jobs" >/dev/null
    make install >/dev/null )
  touch "$out/lib/.broadcast-codecs"
fi

if [ ! -f "$out/lib/librnnoise.a" ]; then
  step "rnnoise"
  checkout https://github.com/desktop-app/rnnoise.git "$src/rnnoise" "$RNNOISE_REV"
  cmake -S "$src/rnnoise" -B "$src/rnnoise/out" -G Ninja -DCMAKE_BUILD_TYPE=Release \
    -DCMAKE_OSX_ARCHITECTURES=arm64 -DCMAKE_POLICY_VERSION_MINIMUM=3.5 >/dev/null
  cmake --build "$src/rnnoise/out" >/dev/null
  cp "$src/rnnoise/out/librnnoise.a" "$out/lib/"
  cp "$src/rnnoise/include/rnnoise.h" "$out/include/"
fi

owt="$src/tg_owt"
owt_build="$owt/out/Release"
if [ ! -f "$owt_build/libtg_owt.a" ] || [ "$(cat "$owt_build/.rev" 2>/dev/null)" != "$TG_OWT_REV $openssl" ]; then
  step "tg_owt (WebRTC): the long one"
  checkout https://github.com/desktop-app/tg_owt.git "$owt" "$TG_OWT_REV"
  git -C "$owt" submodule update -q --init --recursive
  cmake -S "$owt" -B "$owt_build" -G Ninja \
    -DCMAKE_BUILD_TYPE=Release \
    -DCMAKE_OSX_ARCHITECTURES=arm64 \
    -DCMAKE_OSX_DEPLOYMENT_TARGET="$MACOSX_DEPLOYMENT_TARGET" \
    -DTG_OWT_BUILD_AUDIO_BACKENDS=ON \
    -DTG_OWT_SPECIAL_TARGET=mac \
    -DTG_OWT_LIBJPEG_INCLUDE_PATH="$brew/opt/jpeg-turbo/include" \
    -DTG_OWT_OPENSSL_INCLUDE_PATH="$openssl/include" \
    -DTG_OWT_OPUS_INCLUDE_PATH="$brew/opt/opus/include/opus" \
    -DTG_OWT_LIBVPX_INCLUDE_PATH="$brew/opt/libvpx/include" \
    -DTG_OWT_OPENH264_INCLUDE_PATH="$out/include" \
    -DTG_OWT_FFMPEG_INCLUDE_PATH="$out/include" \
    -DTG_OWT_DAV1D_INCLUDE_PATH="$out/include" >/dev/null
  cmake --build "$owt_build" -j"$jobs"
  echo "$TG_OWT_REV $openssl" > "$owt_build/.rev"
fi

step "tgcalls"
checkout https://github.com/TelegramMessenger/tgcalls.git "$src/tgcalls" "$TGCALLS_REV"

step "engine (tgcalls + shim)"
cmake -S "$repo/engine" -B "$prefix/engine" -G Ninja \
  -DCMAKE_BUILD_TYPE=Release \
  -DCMAKE_OSX_ARCHITECTURES=arm64 \
  -DCMAKE_OSX_DEPLOYMENT_TARGET="$MACOSX_DEPLOYMENT_TARGET" \
  -Dtg_owt_DIR="$owt_build" \
  -DTGCALLS_DIR="$src/tgcalls" \
  -DDEPS_PREFIX="$out" \
  -DOPENSSL_PREFIX="$openssl" \
  -DBREW_PREFIX="$brew" >/dev/null
cmake --build "$prefix/engine" -j"$jobs"

echo
echo "Call engine ready in $prefix"
