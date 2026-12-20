#!/bin/bash
# 内嵌工具必须先签，然后对包含它的应用整体签名。只做本地签名，不申请公证。
set -euo pipefail
test "$(uname -s)" = Darwin
app=DeskLink.app
tool="$app/Contents/MacOS/ffmpeg"
test "$(lipo -archs "$app/Contents/MacOS/DeskLink")" = arm64
test "$(lipo -archs "$tool")" = arm64
if otool -L "$tool" | tail -n +2 | grep -Ev '^[[:space:]]+(/usr/lib/|/System/Library/)'; then
    echo 'FFmpeg 依赖外部动态库' >&2
    exit 1
fi
codesign --force --sign - --timestamp=none "$tool"
codesign --force --sign - --timestamp=none "$app"
codesign --verify --deep --strict --all-architectures "$app"
"$tool" -hide_banner -devices >devices.txt 2>&1
grep avfoundation devices.txt
"$tool" -hide_banner -encoders >encoders.txt 2>&1
for e in hevc_videotoolbox h264_videotoolbox libx264; do grep -w "$e" encoders.txt; done
