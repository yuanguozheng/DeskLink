#!/bin/bash
set -eu
cd "$(dirname "$0")"
base=${DESKLINK_DEV_ROOT:-/usr}
mkdir -p ../../../dist/tests
bash ../../x265/build.sh
cpu=../../x265/.cache
g++ -I.. -std=c++17 -O3 -march=native -Wall -Wextra -Werror -pthread \
    -I"$cpu/src/source" -I"$cpu/build" -I"$base/include" -I"$base/include/x86_64-linux-gnu" \
    scroll_quality.cc -o ../../../dist/tests/scroll_quality "$cpu/build/libx265.a" \
    -Wl,--exclude-libs,libx265.a -l:libavcodec.so.62 -l:libavutil.so.60 -ldl
ulimit -c 0
timeout -k 1 100 ../../../dist/tests/scroll_quality
