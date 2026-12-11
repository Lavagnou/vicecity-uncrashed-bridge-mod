// SPDX-License-Identifier: GPL-3.0-or-later
// The signal screen: an analog receiver's static while FPV mode starts, over the picture and
// Uncrashed's OSD, under the mod's texts. Follows lens.hlsl and analog.hlsl (their constants
// and hashes). Drawn premultiplied: alpha is the static's strength (signal.x), 1 covering the
// screen, fading to 0 as the signal locks.

// snow cells: about a pixel and a half wide on a 720-line screen, one line high
static const float SNOW_CELL = 1.6;
// level of the static: black, plus snow, plus each line's own offset (spread)
static const float SNOW_BLACK = 0.10;
static const float SNOW_GAIN = 0.62;
static const float LINE_SPREAD = 0.05;
// broad bands rolling up the screen: strength, bands per screen, screens per second
static const float ROLL = 0.10;
static const float ROLL_BANDS = 1.3;
static const float ROLL_SPEED = 0.35;
// torn lines: a chance per line and frame, brightness added
static const float TEAR_CHANCE = 0.008;
static const float TEAR = 0.30;
// colour speckle on the colour carrier (U, V spread)
static const float SPECKLE = 0.05;

float snow_at(int cell, int row, uint frame)
{
    float v = unit(hash3(cell, row, frame * 16u + 11u));
    return v * v;
}

float4 ps_signal(VsOut i) : SV_Target
{
    float strength = saturate(signal.x);
    float width = LINES * max(screen.x, 1.0) / max(screen.y, 1.0);
    float2 p = i.uv * float2(width, LINES);
    int row = (int)floor(p.y);
    uint frame = (uint)analog.x;
    int cell = (int)floor(p.x / SNOW_CELL);
    // snow smeared along the line, as the receiver's bandwidth blurs it
    float snow = 0.65 * snow_at(cell, row, frame) + 0.35 * snow_at(cell - 1, row, frame);
    float y = SNOW_BLACK + SNOW_GAIN * snow;
    y += LINE_SPREAD * gauss(hash3(0, row, frame * 16u + 12u));
    y += ROLL * sin(6.2831853 * (ROLL_BANDS * i.uv.y + ROLL_SPEED * frame / 60.0));
    if (unit(hash3(1, row, frame * 16u + 13u)) < TEAR_CHANCE)
    {
        y += TEAR;
    }
    float2 c = SPECKLE * carrier(p.x)
        * float2(gauss(hash3(cell, row, frame * 16u + 14u)), gauss(hash3(cell, row, frame * 16u + 15u)));
    float3 rgb = saturate(mul(TO_RGB, float3(y, c)));
    // the dark border of an analog picture
    rgb *= edge(p.x, width, EX) * edge(p.y, LINES, EY);
    return float4(rgb * strength, strength);
}
