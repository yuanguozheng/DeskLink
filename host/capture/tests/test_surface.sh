#!/bin/bash
set -eu
cd "$(dirname "$0")"
base=${DESKLINK_DEV_ROOT:-/usr}
mkdir -p ../../../dist/tests
g++ -I.. -std=c++17 -O2 -I"$base/include" -I"$base/include/x86_64-linux-gnu" surface_test.cc -o ../../../dist/tests/surface_test "$base/lib/x86_64-linux-gnu/libyuv.a" -l:libavutil.so.60
../../../dist/tests/surface_test
