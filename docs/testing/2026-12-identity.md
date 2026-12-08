# Flight identity test — bridge mode versus "like a player" mode

Date: 2026-12-07. Uncrashed Steam build 26145167, current build, `Hangar` level without scenery
collisions, procedural ground 200 m × 200 m, drone placed at (0, 0, 0).

## Method

- **Synthetic** source flight (no radio plugged in): 30 s, one line every 2 ms — rest 3 s,
  arming at 3 s, throttle 0.3 from 4 to 5.5 s, then throttle `-0.15 + 0.25 sin(0.9 t)`, roll
  `0.25 sin(0.7 t)`, pitch `0.25 sin(0.5 t + 1)`, yaw `0.3 sin(0.3 t)`.
- Replay on **simulated time** (`sim_time_s`), through `VirtualAxis.UpdateValue` / `VirtualButton`.
- "r" = visible 1280×720 window (`--rendered`), "n" = bridge mode (320×180 rendering, minimised window).
- Measurement: `ucb-bench compare` — maximum position difference over the first 20 seconds.
- Criterion (spec § 15 bis): max(r1–n1, r1–n2) ≤ 2 × (r1–r2).

## Results

### Series 1 to 3 — replay by the client (abandoned)

The bench sent the axes at every observed step; the bridge applied them on the next frame. The
timing of the commands varied by a frame from one flight to the next, and this noise outweighed
everything else.

| Series | r1–r2 | n1–n2 | r1–n1 | r1–n2 |
|---|---|---|---|---|
| 1 (free frame rate) | 1.64 m | 4.20 m | 18.41 m | 14.81 m |
| 2 (`t.MaxFPS 60` requested, no effect on this exe) | 2.01 m | 2.48 m | 24.86 m | 22.82 m |
| 3 (60 fps imposed by the bridge) | 110.95 m | 30.93 m | 95.77 m | 68.08 m |

### Series 4 — exact replay by the bridge (adopted)

The whole sequence is written to shared memory (`InputTrack`, protocol v2); the bridge itself applies,
on every frame, the line for the simulated time reached (`Command::PlayTrack`). Frame rate imposed
by the bridge if requested (`-ucbfps=N`, wait at the end of the frame: 16.667 ± 0.05 ms at 60 fps).

| Comparison (20 s) | Difference |
|---|---|
| r–r, free frame rate (R1–R2) | 7.54 m |
| n–n, free frame rate (N1–N2) | 4.32 m |
| **r–n, free frame rate** (R1–N1, R1–N2, R2–N1, R2–N2) | **4.71 / 2.73 / 10.20 / 6.11 m** |
| r–r at 60 fps | 12.93 m |
| n–n at 60 fps | 17.73 m |
| r–n at 60 fps (4 pairs) | 2.07 / 16.50 / 14.60 / 14.23 m |
| same mode, free frame rate versus 60 fps (N1–N60, R1–R60) | 53.65 / 51.17 m |

Frame times: r free 12.2 ± 4.8 ms; n free 7.0 ± 0.5 ms; imposed 16.67 ± 0.05–0.15 ms.

**Criterion**: max(R1–N1, R1–N2) = 4.71 m ≤ 2 × 7.54 = 15.08 m → **passed**.

## Analysis

- The bridge mode (reduced rendering, minimised window) cannot be told apart from the "like a player"
  mode: the differences between modes are of the same order as the differences between two flights of
  the same mode, at a free frame rate as at an equal one.
- Uncrashed is not exactly reproducible from one flight to the next on this aggressive sequence
  (a few metres in 20 s): frame durations vary a little, and the flight amplifies these differences.
- The **frame rate** clearly changes the flight (≈ 50 m between 60 fps and the free frame rate), as for
  any player. The bridge keeps Uncrashed's free frame rate (≈ 140 fps with the window minimised);
  `-ucbfps=N` remains a test tool.
- Ruled out along the way: long frames (only during the first 1.5 s); drag frozen by the minimised
  window (`GetDragAreaCm2()` varies with attitude in both modes, ≈ 39 to 53 cm²).
