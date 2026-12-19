#!/usr/bin/env bash
# 仅链接缩放和色彩转换所需的静态代码，使用与客户端一致的 NDK。
set -euo pipefail
base=dist/android/deps
archive="$base/libyuv.tar.xz"
if [[ ! -f "$archive" ]]; then
    curl -fsSL --retry 3 'https://deb.debian.org/debian/pool/main/liby/libyuv/libyuv_0.0.1904.20250204.orig.tar.xz' -o "$archive.tmp"
    mv "$archive.tmp" "$archive"
fi
echo "958aeeefcae957a7503202fd7f210678b81f68286e7cc915c8b97feaf1e2d3ab  $archive" | sha256sum -c -
src="$base/libyuv-1904"
if [[ ! -f "$src/.ready" ]]; then
    mkdir -p "$src"
    tar -xJf "$archive" --strip-components=1 -C "$src"
    touch "$src/.ready"
fi
cp "$src/LICENSE" dist/android/assets/libyuv-LICENSE
cp "$src/PATENTS" dist/android/assets/libyuv-PATENTS
for abi in arm64-v8a x86_64; do
    build="$base/yuv-$abi"
    cmake -S "$src" -B "$build" -G Ninja -DCMAKE_POLICY_VERSION_MINIMUM=3.5 \
        -DCMAKE_TOOLCHAIN_FILE="${ANDROID_NDK_HOME:-$ANDROID_HOME/ndk/25.1.8937393}/build/cmake/android.toolchain.cmake" \
        -DANDROID_ABI="$abi" -DANDROID_PLATFORM=android-33 -DCMAKE_BUILD_TYPE=Release \
        -DCMAKE_CXX_FLAGS="-ffunction-sections -fdata-sections" -DCMAKE_DISABLE_FIND_PACKAGE_JPEG=ON
    cmake --build "$build" --target yuv --parallel 8
done
