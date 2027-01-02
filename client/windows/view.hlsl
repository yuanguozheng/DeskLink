// SPDX-License-Identifier: GPL-3.0-or-later
Texture2D<float> luma : register(t0);
Texture2D<float2> uv : register(t1);
Texture2D<float> v : register(t2);
SamplerState linearClamp : register(s0);
cbuffer Conversion : register(b0) {
    float4 range;
    float4 coeff;
};

struct Vertex {
    float4 position : SV_Position;
    float2 tex : TEXCOORD0;
};

Vertex screen(uint id : SV_VertexID) {
    Vertex o;
    o.tex = float2((id << 1) & 2, id & 2);
    o.position = float4(o.tex * float2(2, -2) + float2(-1, 1), 0, 1);
    return o;
}

float4 convert(Vertex i) : SV_Target {
    float y = (luma.Load(int3(i.position.xy, 0)) - range.x) * range.y;
    float2 c = uv.SampleLevel(linearClamp, i.tex, 0);
    if (range.w != 0) c.y = v.SampleLevel(linearClamp, i.tex, 0);
    c = (c - 128.0 / 255.0) * range.z;
    return float4(y + coeff.x * c.y, y + dot(coeff.yz, c), y + coeff.w * c.x, 1);
}
