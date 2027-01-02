// SPDX-License-Identifier: GPL-3.0-or-later
#pragma once
#include <cstddef>
#include <cstdint>

// Check only an Annex B IDR at decoder reset. The Windows low-delay encoder
// splits each picture into independent slices. A single-slice 4K picture
// would serialize software decoding and should stay on VA-API.
inline bool parallelIdr(const uint8_t *data, size_t size) {
  unsigned slices = 0;
  for (size_t i = 3; i < size; ++i) {
    if (data[i - 3] || data[i - 2] || data[i - 1] != 1)
      continue;
    if ((data[i] & 0x9f) == 5 && ++slices == 8)
      return true;
  }
  return false;
}
