#!/bin/bash
# Source archive from https://github.com/mirror/x264 (stable, GPL-2.0-or-later).
set -eu
here="$(cd "$(dirname "$0")" && pwd)"
mkdir -p "$1"
cd "$1"
if [ ! -e libx264.a ] || [ "$here/x264.tar.gz" -nt libx264.a ] || [ "$here/build.sh" -nt libx264.a ]; then
    tar -xzf "$here/x264.tar.gz" --strip-components=1
    ./configure --host=x86_64-w64-mingw32 --cross-prefix="$2" --enable-static --disable-cli --disable-opencl --bit-depth=8 --chroma-format=420
    make -j"${NUM_JOBS:-4}" libx264.a
fi
