#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$HOME=/build" cargo build --release --locked --features linux-gui --bin desklink
dest=dist/linux-client/DeskLink
mkdir -p "$dest"
install -m 755 "${CARGO_TARGET_DIR:-target}/release/desklink" "$dest/"
install -m 755 client/linux/install-client.sh "$dest/"
install -m 644 LICENSE NOTICE ThirdPartyNotices.txt client/macos/desklink-hosts.txt docs/linux.md "$dest/"
if grep -Eq '^[[:space:]]*[^#[:space:]]' "$dest/desklink-hosts.txt"; then
    echo "地址模板含有本机设置，请检查源码。" >&2
    exit 1
fi
tar -C dist/linux-client --owner=0 --group=0 -czf "dist/DeskLink-Linux-$(uname -m).tar.gz" \
  DeskLink/{desklink,install-client.sh,desklink-hosts.txt,linux.md,LICENSE,NOTICE,ThirdPartyNotices.txt}
