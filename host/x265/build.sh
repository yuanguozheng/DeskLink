#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")"
# 只编译当前程序私有的 8 位编码器，不安装到系统或替换 FFmpeg 的依赖。
echo '85abb8a850000bf693947459c42a666a3ecd6de10a2ac6b3c6647554b14d3270  x265_4.1.orig.tar.xz' | sha256sum -c -
mkdir -p .cache
exec 8>.cache/lock
flock 8
key=$(sha256sum build.sh desktop.patch x265_4.1.orig.tar.xz | sha256sum | cut -d' ' -f1)
if [[ -f .cache/key && "$(cat .cache/key)" = "$key" && -s .cache/build/libx265.a && -s .cache/src/source/x265.h ]];then exit 0;fi
rm -f .cache/key
mkdir -p .cache/src
tar --no-same-owner --strip-components=1 -xf x265_4.1.orig.tar.xz -C .cache/src
patch -d .cache/src/source -p1 <desktop.patch
cmake -S .cache/src/source -B .cache/build -DCMAKE_BUILD_TYPE=Release \
    -DCMAKE_POLICY_VERSION_MINIMUM=3.5 -DCMAKE_CXX_FLAGS="-O3 -march=x86-64 -mtune=generic" \
    -DCMAKE_C_FLAGS="-O3 -march=x86-64 -mtune=generic" -DENABLE_LIBNUMA=OFF -DENABLE_CLI=OFF \
    -DENABLE_SHARED=OFF -DENABLE_PIC=ON -DENABLE_ASSEMBLY=ON \
    -DENABLE_HDR10_PLUS=OFF -DEXPORT_C_API=ON
cmake --build .cache/build --clean-first --target x265-static -j "${DESKLINK_BUILD_JOBS:-8}"
test -s .cache/build/libx265.a
printf '%s\n' "$key" >.cache/key
