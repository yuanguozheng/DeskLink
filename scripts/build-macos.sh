#!/bin/bash
# On Linux only the final link needs the Mac SDK. The SSH target is explicit.
set -euo pipefail
cd "$(dirname "$0")/.."
out=dist/DeskLink
app=DeskLink.app/Contents
bin="$out/$app/MacOS/DeskLink"
mkdir -p "$out/$app/MacOS"
# 在 Apple Silicon 上启用 RustCrypto 的 ARM 硬件加速。
# Cargo.lock 固定的版本需通过 cfg 显式开启对应指令。
RUSTFLAGS="${RUSTFLAGS:-} --cfg aes_armv8 --cfg polyval_armv8 --remap-path-prefix=$HOME=/build" \
    cargo build --release --locked --lib --features apple-static --target aarch64-apple-darwin
lib="${CARGO_TARGET_DIR:-target}/aarch64-apple-darwin/release/libdesklink.a"
if [[ "$(uname -s)" == Darwin ]]; then
    bash scripts/link-macos.sh "$lib" "$bin" host/portable/capture.m host/portable/cursor.m client/mac/drag.m client/mac/route.m client/mac/home.m client/mac/refresh.m
else
    : "${DESKLINK_BUILD_MAC:?Specify the macOS SSH build host with DESKLINK_BUILD_MAC}"
    remote=(ssh -o BatchMode=yes -o StrictHostKeyChecking=yes -o ConnectTimeout=6 -- "$DESKLINK_BUILD_MAC")
    stage=$("${remote[@]}" 'mktemp -d /tmp/desklink-build.XXXXXXXX')
    [[ "$stage" =~ ^/tmp/desklink-build\.[a-zA-Z0-9]{8}$ ]]
    trap '"${remote[@]}" "cd $stage && rm -f lib.a DeskLink capture.m cursor.m drag.m route.m home.m refresh.m && cd /tmp && rmdir $stage" || true' EXIT
    "${remote[@]}" "cd $stage && cat >lib.a" <"$lib"
    "${remote[@]}" "cd $stage && cat >capture.m" <host/portable/capture.m
    "${remote[@]}" "cd $stage && cat >cursor.m" <host/portable/cursor.m
    "${remote[@]}" "cd $stage && cat >drag.m" <client/mac/drag.m
    "${remote[@]}" "cd $stage && cat >route.m" <client/mac/route.m
    "${remote[@]}" "cd $stage && cat >home.m" <client/mac/home.m
    "${remote[@]}" "cd $stage && cat >refresh.m" <client/mac/refresh.m
    "${remote[@]}" "cd $stage && bash -s -- lib.a DeskLink capture.m cursor.m drag.m route.m home.m refresh.m" <scripts/link-macos.sh
    "${remote[@]}" "cat $stage/DeskLink" >"$bin.next"
    chmod 755 "$bin.next"
    mv "$bin.next" "$bin"
fi
install -m 644 "client/macos/$app/Info.plist" "$out/$app/"

install -m 644 LICENSE NOTICE ThirdPartyNotices.txt docs/direct.md docs/ai.md docs/windows-mac-performance.md "$out/"
bash scripts/mac-bundle.sh
