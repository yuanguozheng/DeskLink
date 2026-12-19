#!/usr/bin/env bash
# 从仓库根目录构建，依赖和产物仅写入 dist/android。
set -euo pipefail
cd "$(dirname "$0")/../.."
export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$HOME=/build"
sdk=${ANDROID_HOME:?请设置 ANDROID_HOME}
bt="$sdk/build-tools/${BUILD_TOOLS:-36.0.0}"
platform="$sdk/platforms/android-35/android.jar"
llvm="${ANDROID_NDK_HOME:-$sdk/ndk/25.1.8937393}/toolchains/llvm/prebuilt/${NDK_HOST:-linux-x86_64}/bin"
src=client/android
out=dist/android
mkdir -p "$out"/{deps,assets,lib/arm64-v8a,lib/x86_64}
dependency() {
    local file="$out/deps/$1.jar"
    if [[ ! -f "$file" ]]; then
        curl -fsSL --retry 3 "https://repo.maven.apache.org/maven2/$2" -o "$file.tmp"
        mv "$file.tmp" "$file"
    fi
    echo "$3  $file" | sha256sum -c -
}
dependency jsch com/github/mwiede/jsch/2.27.7/jsch-2.27.7.jar dc9c937a9f56eb9e4028c56ff70a879eeb745de4d879e242e6a4d3cc386532be
dependency bc org/bouncycastle/bcprov-jdk18on/1.84/bcprov-jdk18on-1.84.jar 64d6c5a6121fcd927152dd182cbed39afe0fda641a970d9bcc0c9cb1858b2731
cp LICENSE NOTICE ThirdPartyNotices.txt "$out/assets/"
unzip -p "$out/deps/jsch.jar" 'META-INF/LICENSE*.txt' > "$out/assets/JSch.txt"
java -cp "$out/deps/bc.jar" org.bouncycastle.LICENSE > "$out/assets/BouncyCastle.txt"
bash "$src/libyuv.sh"
native() {
    local target=$1 abi=$2
    cargo build --locked --release --lib --target "$target"
    "$llvm/${target}33-clang" -shared -fPIC -O2 -Wl,-z,max-page-size=16384 -Wl,--no-undefined \
        -Wl,--exclude-libs,ALL -Wl,--gc-sections -Wl,-s "$src/jni.c" "$src/preview.c" -I"$out/deps/libyuv-1904/include" "$out/deps/yuv-$abi/libyuv.a" -landroid \
        "${CARGO_TARGET_DIR:-target}/$target/release/libdesklink.a" -llog -ldl -lm -o "$out/lib/$abi/libdesklink.so"
}
native aarch64-linux-android arm64-v8a
native x86_64-linux-android x86_64
rm -rf "$out/classes" "$out/dex"
mkdir -p "$out/classes" "$out/dex"
javac --release 17 -encoding UTF-8 -cp "$platform:$out/deps/jsch.jar" -d "$out/classes" "$src"/src/*.java
jar cf "$out/ui.jar" -C "$out/classes" .
"$bt/d8" --release --lib "$platform" --min-api 35 --output "$out/dex" "$out/ui.jar" "$out/deps/jsch.jar" "$out/deps/bc.jar"
"$bt/aapt2" compile --dir "$src/res" -o "$out/res.zip"
"$bt/aapt2" link -I "$platform" --manifest "$src/AndroidManifest.xml" -A "$out/assets" "$out/res.zip" -o "$out/base.apk"
(cd "$out" && zip -q base.apk lib/*/*.so && cd dex && zip -q ../base.apk classes*.dex)
"$bt/zipalign" -f -P 16 4 "$out/base.apk" "$out/aligned.apk"
key="${DESKLINK_KEYSTORE:-$HOME/.android/debug.keystore}"
if [[ -z ${DESKLINK_KEYSTORE:-} ]]; then
    if [[ ! -e "$key" ]]; then
        mkdir -p "$HOME/.android"
        keytool -genkeypair -keystore "$key" -storepass android -alias androiddebugkey -keypass android \
            -keyalg RSA -keysize 3072 -validity 10000 -dname "CN=Android Debug"
    fi
    export DESKLINK_STOREPASS=android
fi
"$bt/apksigner" sign --ks "$key" --ks-pass env:DESKLINK_STOREPASS --out "$out/DeskLink.apk" "$out/aligned.apk"
"$bt/apksigner" verify --verbose "$out/DeskLink.apk"
