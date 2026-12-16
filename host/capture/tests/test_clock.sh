#!/bin/bash
set -eu
cd "$(dirname "$0")"
dir=$(mktemp -d)
trap 'rm -f "$dir/clock"; rmdir "$dir"' EXIT
g++ -I.. -std=c++17 -Wall -Wextra -Werror -O2 capture_clock_test.cc -o "$dir/clock"
"$dir/clock"
