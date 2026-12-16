#!/bin/bash
set -eu
cd "$(dirname "$0")"
base=${DESKLINK_DEV_ROOT:-/usr}
mkdir -p ../../../dist/tests
g++ -I.. -std=c++17 -Wall -Wextra -Werror -O3 -march=native -fopenmp -I"$base/include" scroll_test.cc -o ../../../dist/tests/scroll_test "$base/lib/x86_64-linux-gnu/libyuv.a"
../../../dist/tests/scroll_test
