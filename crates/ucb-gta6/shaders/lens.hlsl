// SPDX-License-Identifier: GPL-3.0-or-later
// The FPV lens, measured on captures of Uncrashed (tools/lens_fit.py,
// docs/testing/lens.md). Mirrored in Rust by view::lens_source and
// view::lens_mask (constants: view::lens_law).
// The game image, rendered rectilinear with Uncrashed's (wider) render field
// of view, is read at a radially scaled point, then faded to black past the
// rendered image's edge, red last and blue first.
// Followed by analog.hlsl (the analog video look and the pass's entry point), then
// signal.hlsl (the signal screen's static, its own entry point).

cbuffer LensPass : register(b0)
{
    // x: strength k, y: view width / height, z: 1 to apply the lens, w: 1 for the analog look
    float4 params;
    // the OSD's (unused here)
    float4 screen;
    // x: video frame, y: glitch (0 to 1), z: rows shifted (spread, pixels of 720 lines)
    float4 analog;
    // bands of colour: top, bottom (fractions of the height), segment length (pixels), unused
    float4 bands[4];
    // x: the signal screen's static (0 to 1, signal.hlsl)
    float4 signal;
};

Texture2D<float4> scene : register(t0);
SamplerState scene_sampler : register(s0);

static const float B1 = 0.3940;
static const float B2 = 0.2559;
static const float ZOOM = 0.0529;
static const float2 WIDTH = float2(0.0012, 0.0193);
static const float2 END = float2(0.0002, 0.0006);
static const float FRINGE = 0.149;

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

float radial(float k, float r2)
{
    return 1.0 + B1 * k * r2 + B2 * k * r2 * r2;
}

float fade(float d, float end, float w, float shift)
{
    float t = saturate((end + shift * w - d) / w);
    return t * t * (3.0 - 2.0 * t);
}

// The picture through the lens at the screen point uv (0 to 1).
float3 lensed(float2 uv)
{
    float k = params.x;
    float aspect = params.y;
    if (params.z < 0.5 || k <= 1e-5)
    {
        return scene.SampleLevel(scene_sampler, uv, 0.0).rgb;
    }
    // the point read, from the image centre (view::lens_source)
    float2 c = uv - 0.5;
    float r2 = (aspect * c.x) * (aspect * c.x) + c.y * c.y;
    float side = radial(k, (aspect * 0.5) * (aspect * 0.5));
    float2 s = c * radial(k, r2) / (side * (1.0 + ZOOM * k));
    uint width, height;
    scene.GetDimensions(width, height);
    float2 half_texel = 0.5 / float2(width, height);
    float2 read = clamp(0.5 + s, half_texel, 1.0 - half_texel);
    // the fade past the rendered image's edge (view::lens_mask)
    float d = max(abs(2.0 * s.x), abs(2.0 * s.y)) - 1.0;
    float w = WIDTH.x + WIDTH.y * k;
    float end = END.x + END.y * k;
    float3 mask = float3(fade(d, end, w, FRINGE), fade(d, end, w, 0.0), fade(d, end, w, -FRINGE));
    float3 color = scene.SampleLevel(scene_sampler, read, 0.0).rgb * mask;
    return max(color, 0.0);
}
