// SPDX-License-Identifier: GPL-3.0-or-later
// Uncrashed's own OSD image (shared by the bridge), stretched over the whole
// frame. Uncrashed draws its UI over transparent black: the colours are
// already weighted by alpha, the pipeline blends them premultiplied.

Texture2D<float4> osd : register(t0);
SamplerState osd_sampler : register(s0);

struct VsOut
{
    float4 position : SV_Position;
    float2 uv : TEXCOORD0;
};

// one triangle covering the screen, no vertex buffer
VsOut vs_main(uint id : SV_VertexID)
{
    VsOut o;
    o.uv = float2((id << 1) & 2, id & 2);
    o.position = float4(o.uv * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
    return o;
}

float4 ps_main(VsOut i) : SV_Target
{
    return osd.Sample(osd_sampler, i.uv);
}
