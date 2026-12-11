# Analog video measurement

The mod's analog video look (`crates/ucb-gta6/shaders/analog.hlsl`, glitches decided by
`crates/ucb-gta6/src/analog.rs`) is fitted to captures of Uncrashed's own image. Nothing of
Uncrashed's shaders is read: the model is a generic one of an analog video link, its constants
are measured. The digital look is the image as rendered: Uncrashed's digital video (without
signal loss) measured identical to its image without any effect (under 0.5/255 a frame, no
glitch in 180 frames).

## Captures

1. Build the developer's version (`powershell -File tools/install.ps1 -Dev …`, or
   `cargo build --release --features ucb-uncrashed/dev-probes`) and put a file
   `ucb-signal-test.txt` next to the bridge (`target/release`).
2. `target/release/ucb-bench.exe --current --rendered --seconds 90`, nothing touched.

After 12 s of steady flight the bridge shows, through engine functions only
(`CameraComponent::AddOrUpdateBlendable`, Uncrashed's own switch of video system): the camera
without any effect, every frame of 8 s of analog without the lens, without any effect again, a
few frames of analog with the lens, every frame of 3 s of digital without the lens, then without
any effect. Everything is restored at the end; the player's files are checked unchanged.

The captures are Uncrashed renders: they stay on the machine, never in the repository.

## Fit

`python -I tools/analog_fit.py measure <dir>`, then `fit <dir>` (NumPy, SciPy, Pillow):

- **Picture** (what stays the same from frame to frame), fitted to the mean of the quiet frames,
  the noise's clipping at black and white included: luma taps along and across lines, chroma
  blurred along the line, saturation and hue, a cubic curve per channel, a dark border.
- **Noise**, fitted to its statistics (spread by brightness, correlations along and across lines,
  between luma and chroma): chroma noise on a colour carrier fixed in the screen, per-line
  amplitudes plus a noise smooth along the line, luma noise blurred along the line.
- **Glitches** (counted on the sequence): a burst every 1.5 to 2.5 s, of 8 to 13 frames at
  60 frames/s, with dashes and stronger noise; rows shifted sideways (spread about 4 px) in about
  a quarter of the bursts, for 3 frames; two to four bands of colour (about 30 lines high) for one
  frame in about half of them.
- The analog look is drawn after the lens: its noise has the same structure with and without it.

`constants <dir>` prints the constants of `analog.hlsl`. To check the shader itself:
`export-ref <dir>`, then render Uncrashed's clean image through the mod's pass
(`UCB_ANALOG_REF=<dir>/analysis/ref.rgba UCB_ANALOG_OUT=<out> cargo test -p ucb-gta6 --lib
analog_renders_for_the_fit -- --ignored`) and `compare <dir> <out>`.

## Result (December 2026 captures, 1280×720)

| | mean frame against Uncrashed's | luma noise | chroma noise (U, V) |
|---|---|---|---|
| image as rendered | 9.35 / 255 | 0 | 0 |
| model (`analog_fit.py`) | 1.74 / 255 | 6.02 / 255 | 8.81, 9.03 / 255 |
| mod's shader | 2.18 / 255 | 5.95 / 255 | 8.59, 8.64 / 255 |
| Uncrashed | | 5.87 / 255 | 8.78, 8.11 / 255 |

The chroma noise's correlations along the line (the colour carrier, 4.80 px, and its second
harmonic) match within 0.1, across lines within 0.01; luma against chroma -0.51, -0.39 against
-0.51, -0.37. The luma noise's share of the carrier is a little weaker than Uncrashed's
(correlation at 5 px: 0.38 against 0.51). The border's widths (5 px on the sides, 3 px at the top and bottom) are
read from the frames' edge profiles: the fit leaves the edges out.
