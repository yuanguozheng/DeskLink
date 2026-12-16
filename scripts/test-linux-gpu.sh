#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
mkdir -p dist/tests
cflags=$(pkg-config --cflags --libs libavcodec libavutil egl gl libdrm)
"${CXX:-c++}" -std=c++17 -O3 -Iclient/linux client/linux/{tests/gpu,gpu,decode}.cc $cflags -o dist/tests/linux-gpu
clip=${DESKLINK_TEST_HEVC:-}
if [[ -z "$clip" ]]; then
    clip=dist/tests/4k.265
    ffmpeg -v error -f lavfi -i testsrc2=size=3840x2160:rate=60 -frames:v 120 -c:v libx265 \
        -tune zerolatency -preset ultrafast -x265-params 'pools=6:frame-threads=1:keyint=30:aud=1' \
        -b:v 32M -f hevc -y "$clip"
fi
dist/tests/linux-gpu "$clip"
