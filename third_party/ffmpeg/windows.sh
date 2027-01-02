#!/bin/bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Windows 进程内视频解码器，禁用解封装、文件协议和网络。
set -euo pipefail
cd "$(dirname "$0")/../.."
archive=ffmpeg-8.0.4.tar.xz
digest=4ac09a40b68b0d5328c195b264ed92021d821bfc26dfba80c3be25c47aec2e3a
cache="$PWD/dist/media-cache"
mkdir -p "$cache"
if [[ ! -f "$cache/$archive" ]]; then
    curl --proto '=https' -fsSL --retry 3 "https://ffmpeg.org/releases/$archive" -o "$cache/$archive.part"
    echo "$digest  $cache/$archive.part" | sha256sum -c -
    mv "$cache/$archive.part" "$cache/$archive"
fi
echo "$digest  $cache/$archive" | sha256sum -c -
if [[ ${1:-} == --prepare ]]; then
    tar -xOf "$cache/$archive" ffmpeg-8.0.4/COPYING.LGPLv2.1 > "$cache/windows-ffmpeg-LGPL"
    exit 0
fi
key=$(sha256sum third_party/ffmpeg/windows.sh | cut -c1-64)
mkdir -p "$1"
cd "$1"
if [[ -f built && "$(cat built)" == "$key" && -s libavcodec/libavcodec.a && -s libavutil/libavutil.a ]]; then
    exit 0
fi
tar --no-same-owner --strip-components=1 -xf "$cache/$archive"
./configure --target-os=mingw32 --arch=x86_64 --enable-cross-compile \
    --cross-prefix="$2" --cc="$CC" --ar="$AR" \
    --enable-static --disable-shared --disable-programs --disable-debug \
    --disable-doc --disable-network --disable-everything --disable-autodetect \
    --disable-avdevice --disable-avfilter --disable-avformat --disable-swscale \
    --disable-swresample --disable-pthreads --enable-w32threads \
    --enable-decoder=h264,hevc --enable-d3d11va \
    --enable-hwaccel=h264_d3d11va,h264_d3d11va2,hevc_d3d11va,hevc_d3d11va2
for name in H264_DECODER HEVC_DECODER H264_D3D11VA_HWACCEL HEVC_D3D11VA_HWACCEL H264_D3D11VA2_HWACCEL HEVC_D3D11VA2_HWACCEL; do
    grep -q "^#define CONFIG_$name 1$" config_components.h || { echo "Missing $name"; exit 1; }
done
make -j "${NUM_JOBS:-8}" libavcodec/libavcodec.a libavutil/libavutil.a
printf '%s\n' "$key" > built
