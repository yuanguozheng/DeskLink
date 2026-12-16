#include <metal_stdlib>
using namespace metal;

// One thread per NV12 chroma sample. Mapping in chroma coordinates keeps
// each 2x2 luma block together with its UV pair, including at wrap points.
kernel void restore420(texture2d<half, access::read> y [[texture(0)]],
                       texture2d<half, access::read> uv [[texture(1)]],
                       texture2d<half, access::write> outY [[texture(2)]],
                       texture2d<half, access::write> outUV [[texture(3)]],
                       constant uint *r [[buffer(0)]],
                       uint2 d [[thread_position_in_grid]]) {
    uint2 src = d;
    if (d.x >= r[0] && d.x < r[2] && d.y >= r[1] && d.y < r[3]) {
        src.y += r[4];
        if (src.y >= r[3]) src.y -= r[3] - r[1];
    }
    if (r[5]) {
        src.y += (d.x / r[5]) * r[6];
        if (src.y >= uv.get_height()) src.y -= uv.get_height();
    }
    outUV.write(uv.read(src), d);
    for (uint j = 0; j < 2; ++j)
        for (uint i = 0; i < 2; ++i) {
            uint2 offset(i, j);
            outY.write(y.read(src * 2 + offset), d * 2 + offset);
        }
}
