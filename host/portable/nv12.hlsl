// SPDX-License-Identifier: GPL-3.0-or-later
// Each invocation owns eight luma bytes and two complete UV pairs.
Texture2D<float4> desktop : register(t0);
RWByteAddressBuffer packed : register(u0);
cbuffer Layout : register(b0) {
    uint2 size;
    uint2 cursorOrigin;
};

int3 pixel(uint2 p) {
    return (int3)round(desktop.Load(int3(p, 0)).rgb * 255.0);
}

// Match the CPU's integer limited-range BT.709 transform, including rounding.
uint luma(int3 v) {
    return (16 * 256 + 128 + v.r * 47 + v.g * 157 + v.b * 16) >> 8;
}

uint chroma(int3 sum) {
    uint u = (128 * 1024 + 512 - sum.r * 26 - sum.g * 86 + sum.b * 112) >> 10;
    uint v = (128 * 1024 + 512 + sum.r * 112 - sum.g * 102 - sum.b * 10) >> 10;
    return u | (v << 8);
}

[numthreads(16, 8, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint2 p = id.xy * uint2(4, 2);
    if (any(p >= size))
        return;
    int3 a = pixel(p), b = pixel(p + uint2(1, 0));
    int3 c = pixel(p + uint2(2, 0)), d = pixel(p + uint2(3, 0));
    int3 e = pixel(p + uint2(0, 1)), f = pixel(p + uint2(1, 1));
    int3 g = pixel(p + uint2(2, 1)), h = pixel(p + uint2(3, 1));
    uint offset = p.y * size.x + p.x;
    packed.Store(offset, luma(a) | (luma(b) << 8) | (luma(c) << 16) | (luma(d) << 24));
    packed.Store(offset + size.x, luma(e) | (luma(f) << 8) | (luma(g) << 16) | (luma(h) << 24));
    packed.Store((size.y + id.y) * size.x + p.x, chroma(a + b + e + f) | (chroma(c + d + g + h) << 16));

    // Carry the original BGRA patch in the same readback. GDI handles masked,
    // monochrome and alpha cursors exactly as it does on the CPU path.
    if (id.x < 128 && id.y < 128 && all(cursorOrigin < size)) {
        uint4 bgra = (uint4)round(desktop.Load(int3(cursorOrigin + id.xy, 0)).bgra * 255.0);
        uint rgbaOffset = size.x * size.y * 3 / 2 + (id.y * 128 + id.x) * 4;
        packed.Store(rgbaOffset, bgra.x | (bgra.y << 8) | (bgra.z << 16) | (bgra.w << 24));
    }
}
