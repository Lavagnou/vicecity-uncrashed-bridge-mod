// SPDX-License-Identifier: GPL-3.0-or-later
// The egui meshes of the OSD and the menu: positions in screen pixels,
// premultiplied colours, a texture (egui's font atlas or an image), blending
// done in gamma space as egui expects on a UNORM target.

cbuffer Constants : register(b0)
{
    float4 params; // the lens one (unused here)
    float4 screen; // x, y: screen size of the meshes, in pixels
};

Texture2D<float4> tex : register(t0);
SamplerState tex_sampler : register(s0);

struct VsIn
{
    float2 pos : POSITION;
    float2 uv : TEXCOORD0;
    float4 color : COLOR0;
};

struct VsOut
{
    float4 position : SV_Position;
    float2 uv : TEXCOORD0;
    float4 color : COLOR0;
};

VsOut vs_main(VsIn i)
{
    VsOut o;
    o.position = float4(2.0 * i.pos.x / screen.x - 1.0, 1.0 - 2.0 * i.pos.y / screen.y, 0.0, 1.0);
    o.uv = i.uv;
    o.color = i.color;
    return o;
}

float4 ps_main(VsOut i) : SV_Target
{
    return i.color * tex.Sample(tex_sampler, i.uv);
}
