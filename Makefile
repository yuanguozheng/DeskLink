.DEFAULT_GOAL := all
-include local.mk
export DESKLINK_DEV_ROOT DESKLINK_BUILD_MAC
.PHONY: android windows all client host server grab session test test-session test-takeover test-quality test-cpu test-x11 check-windows package

all: client host

android:
	bash client/android/build.sh

.PHONY: test-android
test-android:
	mkdir -p dist/tests/android
	javac --release 17 -encoding UTF-8 -d dist/tests/android client/android/src/DecodePolicy.java client/android/tests/DecodePolicyTest.java client/android/src/Endpoint.java client/android/src/SshProfile.java client/android/tests/EndpointTest.java
	java -ea -cp dist/tests/android org.desklink.DecodePolicyTest
	java -ea -cp dist/tests/android org.desklink.EndpointTest

client:
	bash scripts/build-macos.sh
	python3 scripts/verify-macos.py

host: server grab session

server:
	mkdir -p dist/linux
	RUSTFLAGS="$${RUSTFLAGS:-} --remap-path-prefix=$$HOME=/build" cargo build --release --locked --bin desklink-media
	install -m 700 "$${CARGO_TARGET_DIR:-target}/release/desklink-media" dist/linux/

grab:
	bash host/capture/build.sh

session:
	mkdir -p dist/linux
	install -m 700 host/session/desklink-* dist/linux/
	install -m 644 LICENSE NOTICE ThirdPartyNotices.txt host/capture/libyuv-LICENSE dist/linux/
	install -m 644 host/x265/COPYING dist/linux/x265-COPYING

test:
	cargo test --locked
	python3 scripts/bench/windows/view-analysis-test.py
	cargo check --locked --target aarch64-apple-darwin --lib --features apple-static

test-session: host
	bash scripts/test-session.sh

test-takeover: host
	bash scripts/test-takeover.sh

test-quality:
	bash host/capture/tests/test_scroll_quality.sh

test-cpu:
	bash host/capture/tests/test_clock.sh
	bash host/capture/tests/test_scroll.sh
	bash host/capture/tests/test_cpu.sh
	mkdir -p dist/tests
	$(CXX) -std=c++17 -O2 -Ihost/capture host/capture/tests/hevc_payload_test.cc -o dist/tests/hevc_payload_test
	dist/tests/hevc_payload_test

test-x11:
	bash host/capture/tests/test_damage.sh

check-windows:
	cargo check --locked --target x86_64-pc-windows-gnu --lib --bin desklink
	cargo check --locked --target aarch64-pc-windows-msvc --lib --bin desklink

.PHONY: check-windows-view
check-windows-view:
	DESKLINK_VIEW_BENCH=1 cargo test --locked --release --target x86_64-pc-windows-gnu --lib --features windows-video --no-run

package: test all
	bash scripts/package.sh

windows:
	bash scripts/build-windows.sh

.PHONY: linux linux-client test-linux-client test-linux-gpu
linux: host linux-client

linux-client: grab
	bash scripts/build-linux-client.sh

.PHONY: test-direct
test-direct: host linux-client
	bash scripts/test-session.sh --direct

test-linux-client: host linux-client
	bash scripts/test-session.sh --viewer

test-linux-gpu:
	bash scripts/test-linux-gpu.sh
