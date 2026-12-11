// SPDX-License-Identifier: GPL-3.0-or-later
// The analog video look, measured on captures of Uncrashed (tools/analog_fit.py,
// docs/testing/analog.md): a generic model of an analog video link, its constants measured.
// Follows lens.hlsl: the picture is read through the lens (lensed), then softened and
// coloured as the link does, then the link's noise; the glitches (dashes, rows shifted, bands
// of colour) are decided on the CPU (analog.rs) and passed in `analog` and `bands`.
// Lengths are in pixels of a 720-line screen, whatever the screen's size.

static const float LINES = 720.0;

// The picture: luma taps along the line (+-D1, +-D2) and across lines (+-DV), chroma blurred
// along the line (Gaussian SC), saturation and hue, a cubic curve per channel, a dark border.
static const float A1 = 0.2374;
static const float D1 = 1.4931;
static const float A2 = 0.0365;
static const float D2 = 7.6709;
static const float AV = 0.1006;
static const float DV = 4.5300;
static const float SC = 4.2547;
static const float SAT = 1.1609;
static const float HUE = -0.0115;
static const float EX = 5.0000;
static const float EY = 3.0000;
static const float3 CURVE0 = float3(-0.0074, -0.0174, -0.0371);
static const float3 CURVE1 = float3(0.9839, 1.0979, 1.2334);
static const float3 CURVE2 = float3(-0.4325, -0.7628, -1.0272);
static const float3 CURVE3 = float3(0.5922, 0.8586, 1.0136);

// The noise: chroma on the colour carrier (period P, second harmonic H at PHI2), a per-line
// amplitude (share RHO) plus a noise smooth along the line (lattice LC), scaled by the luma
// (CN0 + CN1 L); luma noise (YN0 + YN1 L) blurred along the line (SG) minus KU, KV of the chroma
// noise; each line mixed with the one above (VY, VC).
static const float P = 4.8000;
static const float H = 0.5210;
static const float PHI2 = 1.7814;
static const float RHO = 0.4470;
static const float LC = 24.1661;
static const float CN0 = -0.0015;
static const float CN1 = 0.0935;
static const float YN0 = 0.0127;
static const float YN1 = 0.0139;
static const float SG = 1.9635;
static const float KU = 0.3491;
static const float KV = 0.2683;
static const float VY = 0.2446;
static const float VC = 0.2226;

// The glitches: noise growth with the glitch and with rows shifted (per pixel of spread),
// dashes (a chance per cell of a line), bands of colour (chroma added, segments blending over
// BAND_BLEND pixels).
static const float GLITCH_NOISE = 0.9;
static const float JITTER_NOISE = 0.18;
static const float DASH_CELL = 64.0;
static const float DASH_CHANCE = 0.012;
static const float DASH_WHITE = 0.65;
static const float BAND_CHROMA = 0.13;
static const float BAND_BLEND = 30.0;
// share of the segments coloured (the others leave a gap), share of them green; the others
// between blue and red through magenta (hues measured, degrees in the U/V plane)
static const float BAND_FILLED = 0.7;
static const float BAND_GREEN = 0.2;

static const float3x3 TO_YUV = {
    0.299, 0.587, 0.114,
    -0.168736, -0.331264, 0.5,
    0.5, -0.418688, -0.081312
};
static const float3x3 TO_RGB = {
    1.0, 0.0, 1.402,
    1.0, -0.344136, -0.714136,
    1.0, 1.772, 0.0
};

uint hash(uint x)
{
    x ^= x >> 16;
    x *= 0x7feb352du;
    x ^= x >> 15;
    x *= 0x846ca68bu;
    x ^= x >> 16;
    return x;
}

uint hash3(int a, int b, uint c)
{
    return hash(asuint(a) + hash(asuint(b) + hash(c)));
}

float unit(uint h)
{
    return (float)(h >> 8) * (1.0 / 16777216.0);
}

// Standard normal from a hash.
float gauss(uint h)
{
    float u1 = max(unit(h), 1e-7);
    float u2 = unit(hash(h ^ 0x9e3779b9u));
    return sqrt(-2.0 * log(u1)) * cos(6.2831853 * u2);
}

float noise_at(int x, int row, uint frame, uint stream)
{
    return gauss(hash3(x, row, frame * 16u + stream));
}

// Noise smooth along the line: unit values every LC pixels, smoothstep between.
float smooth_noise(float x, int row, uint frame, uint stream, float spacing)
{
    float t = x / spacing;
    float i = floor(t);
    float s = t - i;
    s = s * s * (3.0 - 2.0 * s);
    float a = noise_at((int)i, row, frame, stream);
    float b = noise_at((int)i + 1, row, frame, stream);
    return (a * (1.0 - s) + b * s) / sqrt((1.0 - s) * (1.0 - s) + s * s);
}

float chroma_amplitude(float x, int row, uint frame, uint stream)
{
    return RHO * noise_at(0, row, frame, stream)
        + sqrt(1.0 - RHO * RHO) * smooth_noise(x, row, frame, stream + 1u, LC);
}

// White noise blurred along the line (5 taps), unit spread.
float luma_grain(int x, int row, uint frame)
{
    float sum = 0.0;
    float w2 = 0.0;
    float wsum = 0.0;
    [unroll] for (int k = -2; k <= 2; k++)
    {
        float w = exp(-0.5 * (k / SG) * (k / SG));
        sum += w * noise_at(x + k, row, frame, 1u);
        w2 += w * w;
        wsum += w;
    }
    return (sum / wsum) / (sqrt(w2) / wsum);
}

float mix_up(float a, float above, float v)
{
    return (a + v * above) / sqrt(1.0 + v * v);
}

float carrier(float x)
{
    float w = 6.2831853 * x / P;
    return (cos(w) + H * cos(2.0 * w + PHI2)) / sqrt(0.5 * (1.0 + H * H));
}

float luma(float3 c)
{
    return dot(TO_YUV[0], c);
}

float edge(float x, float size, float width)
{
    float t = saturate(min(x, size - x) / width);
    return t * t * (3.0 - 2.0 * t);
}

// The colour of a band's segment (U, V), from its hash.
float2 band_colour(uint h)
{
    if (unit(hash(h + 5u)) > BAND_FILLED)
    {
        return 0.0;
    }
    float u = unit(h);
    float deg = u < 1.0 - BAND_GREEN
        ? -50.0 + 150.0 * u / (1.0 - BAND_GREEN)
        : -145.0 + 50.0 * ((u - (1.0 - BAND_GREEN)) / BAND_GREEN - 0.5);
    float a = radians(deg);
    return (0.6 + 0.4 * unit(hash(h + 1u))) * float2(cos(a), sin(a));
}

float3 analog_look(float2 uv)
{
    uint tw, th;
    scene.GetDimensions(tw, th);
    float width = LINES * (float)tw / (float)th;
    float2 p = uv * float2(width, LINES);
    int row = (int)floor(p.y);
    uint frame = (uint)analog.x;
    float glitch = analog.y;
    // rows shifted sideways (the line's sync lost for a moment)
    if (analog.z > 0.0)
    {
        p.x += analog.z * (0.8 * smooth_noise(p.y, 0, frame, 7u, 2.0) + 0.6 * noise_at(0, 1, frame, 7u));
    }
    float2 px = 1.0 / float2(width, LINES);
    float2 at = p * px;
    // the picture
    float y = luma(lensed(at));
    float y1 = 0.5 * (luma(lensed(at - float2(D1 * px.x, 0.0))) + luma(lensed(at + float2(D1 * px.x, 0.0))));
    float y2 = 0.5 * (luma(lensed(at - float2(D2 * px.x, 0.0))) + luma(lensed(at + float2(D2 * px.x, 0.0))));
    float yv = 0.5 * (luma(lensed(at - float2(0.0, DV * px.y))) + luma(lensed(at + float2(0.0, DV * px.y))));
    float yy = (1.0 - A1 - A2 - AV) * y + A1 * y1 + A2 * y2 + AV * yv;
    float2 c = 0.0;
    float csum = 0.0;
    [unroll] for (int k = -6; k <= 6; k++)
    {
        float w = exp(-0.125 * k * k);
        float3 s = lensed(at + float2(k * 0.5 * SC * px.x, 0.0));
        c += w * float2(dot(TO_YUV[1], s), dot(TO_YUV[2], s));
        csum += w;
    }
    c /= csum;
    float ch = cos(HUE);
    float sh = sin(HUE);
    c = SAT * float2(ch * c.x - sh * c.y, sh * c.x + ch * c.y);
    // bands of colour
    [unroll] for (int b = 0; b < 4; b++)
    {
        float4 band = bands[b];
        if (band.y > band.x)
        {
            float inside = saturate((uv.y - band.x) * LINES) * saturate((band.y - uv.y) * LINES);
            // segments of one colour, each blending into the next over its last pixels
            float t = p.x / band.z;
            int seg = (int)floor(t);
            float blend = saturate((t - seg - 1.0) * band.z / BAND_BLEND + 1.0);
            float2 c0 = band_colour(hash3(seg, b, frame * 16u + 9u));
            float2 c1 = band_colour(hash3(seg + 1, b, frame * 16u + 9u));
            // streaks: each line of the band its own strength
            float streak = 0.7 + 0.3 * unit(hash3(row, b, frame * 16u + 10u));
            c += inside * streak * BAND_CHROMA * lerp(c0, c1, blend);
        }
    }
    float3 rgb = saturate(mul(TO_RGB, float3(yy, c)));
    rgb = CURVE0 + rgb * (CURVE1 + rgb * (CURVE2 + rgb * CURVE3));
    rgb *= edge(p.x, width, EX) * edge(p.y, LINES, EY);
    // the noise
    float level = luma(rgb);
    float gain = 1.0 + GLITCH_NOISE * glitch + JITTER_NOISE * analog.z;
    float sc = max(CN0 + CN1 * level, 0.0) * gain;
    float sy = max(YN0 + YN1 * level, 0.0) * gain;
    float q = carrier(p.x);
    float un = sc * q * mix_up(chroma_amplitude(p.x, row, frame, 2u), chroma_amplitude(p.x, row - 1, frame, 2u), VC);
    float vn = sc * q * mix_up(chroma_amplitude(p.x, row, frame, 4u), chroma_amplitude(p.x, row - 1, frame, 4u), VC);
    int xi = (int)floor(p.x);
    float g = mix_up(luma_grain(xi, row, frame), luma_grain(xi, row - 1, frame), VY);
    rgb += mul(TO_RGB, float3(sy * g - KU * un - KV * vn, un, vn));
    // dashes: a chance per cell of each line, up to 40 pixels long
    if (glitch > 0.0)
    {
        int cell = (int)floor(p.x / DASH_CELL);
        [unroll] for (int k = -1; k <= 0; k++)
        {
            uint h = hash3(cell + k, row, frame * 16u + 6u);
            if (unit(h) < DASH_CHANCE * glitch)
            {
                float start = ((float)(cell + k) + unit(hash(h + 1u))) * DASH_CELL;
                float u = unit(hash(h + 2u));
                float len = 3.0 + 37.0 * u * u * u;
                if (p.x >= start && p.x < start + len)
                {
                    float tone = unit(hash(h + 3u)) < DASH_WHITE ? 1.0 : 0.0;
                    rgb = lerp(rgb, tone.xxx, 0.85);
                }
            }
        }
    }
    return saturate(rgb);
}

float4 ps_main(VsOut i) : SV_Target
{
    if (params.w < 0.5)
    {
        return float4(lensed(i.uv), 1.0);
    }
    return float4(analog_look(i.uv), 1.0);
}
