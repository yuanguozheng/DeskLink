#!/bin/bash
set -euo pipefail
# No Rust toolchain is required on the Mac when linking a Linux build.
xcrun clang -fobjc-arc -O2 "$3" "$4" "$5" "$6" -framework SystemConfiguration -framework UniformTypeIdentifiers -framework ScreenCaptureKit -arch arm64 -mmacosx-version-min=13.0 -Wl,-dead_strip -Wl,-S -Wl,-u,_main "$1" -o "$2" \
  -framework ApplicationServices -framework Vision -framework CoreImage -framework CoreGraphics -framework AppKit -framework Foundation -framework CoreFoundation -framework CoreMedia \
  -framework CoreVideo -framework AVFoundation -framework AVFAudio -framework VideoToolbox \
  -framework QuartzCore -framework Metal -framework Security -liconv -lobjc
codesign --force --sign - --timestamp=none "$2"
codesign --verify --strict "$2"
