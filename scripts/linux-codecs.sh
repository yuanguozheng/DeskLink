#!/bin/bash
# 只构建 DeskLink 实际使用的编解码器，避免引入完整播放器的共享库依赖。
set -euo pipefail
cd "$(dirname "$0")/.."
base=dist/media-cache
archive=ffmpeg-8.0.1.tar.xz
mkdir -p "$base"
if [[ ! -f "$base/$archive" ]]; then
    curl --proto '=https' -fsSL --retry 3 "https://ffmpeg.org/releases/$archive" -o "$base/$archive.part"
    mv "$base/$archive.part" "$base/$archive"
fi
echo "05ee0b03119b45c0bdb4df654b96802e909e0a752f72e4fe3794f487229e5a41  $base/$archive" | sha256sum -c -
key=$(sha256sum "$0" | cut -d' ' -f1)
cd "$base"
if [[ -f linux/key && $(cat linux/key) == "$key" && -f linux/lib/libavcodec.so.62 && -f linux/lib/libavutil.so.60 ]]; then exit 0; fi
mkdir -p linux/src
tar --no-same-owner --strip-components=1 -xf "$archive" -C linux/src
cd linux/src
./configure --prefix="$PWD/.." --disable-static --enable-shared --disable-programs \
  --disable-doc --disable-debug --disable-everything --disable-autodetect \
  --disable-avdevice --disable-avfilter --disable-avformat --disable-swscale \
  --disable-swresample --enable-gpl --enable-libx264 --enable-vaapi --enable-vulkan \
  --enable-libdrm --enable-decoder=h264,hevc --enable-parser=h264,hevc \
  --enable-encoder=libx264,h264_vaapi,hevc_vaapi,hevc_vulkan \
  --enable-hwaccel=h264_vaapi,hevc_vaapi
for codec in LIBX264_ENCODER H264_VAAPI_ENCODER HEVC_VAAPI_ENCODER HEVC_VULKAN_ENCODER H264_VAAPI_HWACCEL HEVC_VAAPI_HWACCEL H264_DECODER HEVC_DECODER; do
    grep -q "^#define CONFIG_$codec 1$" config_components.h || { echo "缺少 $codec"; exit 1; }
done
make -j "${DESKLINK_BUILD_JOBS:-12}" install-libs
printf '%s\n' "$key" >../key
