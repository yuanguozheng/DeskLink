#!/bin/bash
set -eu
cd "$(dirname "$0")"
base=${DESKLINK_DEV_ROOT:-/usr}
bash ../x265/build.sh
mkdir -p ../../dist/linux
cpu=../x265/.cache
g++ -std=c++17 -O3 -march=x86-64 -mtune=generic -fopenmp -pthread \
    -I"$cpu/src/source" -I"$cpu/build" -I"$base/include" -I"$base/include/x86_64-linux-gnu" \
    grab.cc -o ../../dist/linux/desklink-grab "$base/lib/x86_64-linux-gnu/libyuv.a" \
    "$cpu/build/libx265.a" -Wl,--exclude-libs,libx265.a \
    -lX11 -lXext -l:libXdamage.so.1 -l:libavcodec.so.62 -l:libavutil.so.60 \
    -I/usr/include/libdrm -ldrm_amdgpu -lva -ldl -Wl,--export-dynamic-symbol=vaEndPicture -Wl,--disable-new-dtags,-rpath,'$ORIGIN/lib'
# NASM records absolute .asm paths in the ELF file symbols.
strip --strip-debug ../../dist/linux/desklink-grab
