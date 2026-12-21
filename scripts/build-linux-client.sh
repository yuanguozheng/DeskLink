#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
bash scripts/linux-codecs.sh
RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$HOME=/build -C link-arg=-Wl,--disable-new-dtags,-rpath,\$ORIGIN/runtime/lib" cargo build --release --locked --features linux-gui --bin desklink
dest=dist/linux-client/DeskLink
mkdir -p "$dest/runtime"
install -m 755 "${CARGO_TARGET_DIR:-target}/release/desklink" "$dest/"
install -m 755 client/linux/install-client.sh "$dest/"
install -m 644 LICENSE NOTICE ThirdPartyNotices.txt docs/linux.md docs/direct.md docs/ai.md "$dest/"
install -m 755 dist/linux/desklink-grab host/session/desklink-{share,live,video-session} "$dest/runtime/"
ln -sfn ../desklink "$dest/runtime/desklink-media"
install -m 644 host/capture/libyuv-LICENSE "$dest/"
install -m 644 host/x265/COPYING "$dest/x265-COPYING"
python3 scripts/bundle-linux.py "$dest"
tar -C dist/linux-client --owner=0 --group=0 -czf "dist/DeskLink-Linux-$(uname -m).tar.gz" \
  DeskLink/{desklink,qt.conf,install-client.sh,linux.md,direct.md,ai.md,LICENSE,NOTICE,ThirdPartyNotices.txt,libyuv-LICENSE,x265-COPYING} \
  DeskLink/runtime/{lib,plugins,licenses} DeskLink/runtime/desklink-{grab,media,share,live,video-session}
