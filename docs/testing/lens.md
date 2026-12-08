# Lens measurement

The mod's FPV lens (`crates/ucb-gta6/shaders/lens.hlsl`, mirrored by `view::lens_source` and
`view::lens_mask`) is fitted to captures of Uncrashed's own image. Nothing of Uncrashed's shader
is read: the law is a generic one, its constants are measured.

## Captures

1. Build the developer's version (`cargo build --release --features ucb-uncrashed/dev-probes`)
   and put a file `ucb-lens-test.txt` next to the bridge (`target/release`).
2. `ucb-bench --current --capture lens-shots --seconds 25`, with Uncrashed's window visible.

Once the drone stands on the ground, the bridge shows Uncrashed's lens in phases, through engine
functions only (`CameraComponent::AddOrUpdateBlendable`, `KismetMaterialLibrary::Get/SetScalarParameterValue`):
as set by the player, turned off (the image as rendered), then at strengths 0.5 and 1.5. The
bench saves the window for each (`lens-on.bmp`, `lens-off.bmp`, `lens-k0.5.bmp`,
`lens-k1.5.bmp`). Everything is restored at the end; the player's files are checked unchanged.

The captures are Uncrashed renders: they stay on the machine, never in the repository.

## Fit

`python -I tools/lens_fit.py lens-shots` (OpenCV, SciPy):

- **Warp**: SIFT pairs between the lens image and the image as rendered; an output point
  `c = uv - 0.5` reads the rendered image at `c · a · (1 + b1·r² + b2·r⁴)`,
  `r² = (aspect·c.x)² + c.y²`. Richer models (a r⁶ term, a free aspect) did not lower the error.
- **Edge**: past the rendered image's edge, a per-channel smoothstep of
  `d = max(|2s.x|, |2s.y|) - 1`; rounded corners made no difference (never on screen).

## Result (build 26145167, 1280×720, render field 143.64°, player's strength 1)

| k | a | b1 | b2 | pairs | median error |
|---|---|---|---|---|---|
| 0.5 | 0.7883 | 0.1981 | 0.1268 | 553 | 0.19 px |
| 1.0 | 0.6454 | 0.3968 | 0.2514 | 381 | 0.26 px |
| 1.5 | 0.5431 | 0.5887 | 0.3871 | 268 | 0.31 px |

Law: `b1 = 0.3940·k`, `b2 = 0.2559·k`; `a` = normalisation at the middle of the screen's side
times `1 / (1 + 0.0529·k)`. Edge: width `0.0012 + 0.0193·k`, end `0.0002 + 0.0006·k`, red and
blue shifted by ±0.149 of the width.

Whole law against Uncrashed (mean |difference| per pixel, OSD left out):

| k | mod's law | without lens |
|---|---|---|
| 0.5 | 1.13 / 255 | 15.91 / 255 |
| 1.0 | 1.18 / 255 | 23.01 / 255 |
| 1.5 | 0.72 / 255 | 29.06 / 255 |

The remaining differences are Uncrashed's OSD (drawn on top, not warped) and image noise.
