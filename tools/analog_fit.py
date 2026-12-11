# SPDX-License-Identifier: GPL-3.0-or-later
"""Measures Uncrashed's analog video look on captures and fits the mod's own analog model
(measurement, not copy: a generic model of an analog video link, its constants measured).

Input: the folder of a signal test (`ucb-signal-test.txt` next to the bridge, then
`ucb-bench --current --rendered --seconds 90`): `ucb-capture-signal-clean*-<n>.bmp` (every
camera effect off), `ucb-seq-analog-NNNN.bmp` (every frame of 8 s of analog, the lens off).

The model, per frame, on the image as rendered (screen units: pixels of a 720-line screen):

1. Picture. Luma (BT.601) = the pixel and taps at +-d1, +-d2 along the line and +-dv across
   lines; chroma blurred along the line (Gaussian sc, 13 taps half a sigma apart), saturation and hue; back to RGB; a cubic
   curve per channel; a dark border fading over ex (sides) and ey (top and bottom).
2. Noise, added in YUV, scaled by the picture's luma L:
   - chroma: sC(L) * m(x, y, t) * q(x), with q = cos(w x) + h cos(2 w x + phi2), w = 2 pi / P
     (the colour carrier: fixed in the screen), m a per-line amplitude (share rho) plus a noise
     smooth along the line (lattice spacing lc), independent for U and V;
   - luma: sY(L) * g(x, y, t) - kU U_noise - kV V_noise, g white noise blurred along the line
     (5 taps, sg); luma and chroma noises mixed with the line above (vy, vc).
   Then clipped to [0, 1].
3. Glitches now and then (measured separately: `events`).

Commands:
  measure <dir>   statistics of Uncrashed's frames (written to <dir>/analysis/stats.json)
  fit <dir>       fits the model (writes <dir>/analysis/analog-params.json, prints the constants
                  of shaders/analog.hlsl)
  preview <dir>   one frame of the model beside one of Uncrashed's (analysis/preview.png)
  export-ref <dir>  the image as rendered, raw RGBA (analysis/ref.rgba), for the mod's render:
                  UCB_ANALOG_REF=<dir>/analysis/ref.rgba UCB_ANALOG_OUT=<renders dir>
                  cargo test -p ucb-gta6 --lib analog_renders_for_the_fit -- --ignored
  compare <dir> <renders dir>   the statistics of frames rendered by the mod's shader
                  (`ucb-analog-NNNN.bmp`) against Uncrashed's
  constants <dir>  the fitted constants, as shaders/analog.hlsl declares them

Usage: python -I tools/analog_fit.py <command> <dir> [...]
"""

import json
import sys
from pathlib import Path

import numpy as np
from PIL import Image
from scipy import optimize
from scipy.special import erf

H, W = 720, 1280
M601 = np.array([[0.299, 0.587, 0.114], [-0.168736, -0.331264, 0.5], [0.5, -0.418688, -0.081312]])
MINV = np.linalg.inv(M601)
# OSD boxes of the bench's 1280x720 captures (x0, y0, x1, y1), and the border, left out
OSD = [(520, 0, 760, 130), (1090, 25, 1280, 360), (610, 340, 670, 380), (510, 590, 770, 712),
       (480, 555, 800, 590)]
BINS = 8
LAGS_X = 12


def load(path):
    return np.asarray(Image.open(path).convert("RGB")).astype(np.float64) / 255.0


def mask(margin=24):
    m = np.ones((H, W), bool)
    for x0, y0, x1, y1 in OSD:
        m[y0:y1, x0:x1] = False
    m[:margin] = m[-margin:] = False
    m[:, :margin] = m[:, -margin:] = False
    return m


def frames_of(d, pattern):
    return sorted(Path(d).glob(pattern))


# ---------------------------------------------------------------------------------------------
# Statistics (the same for Uncrashed's frames and the model's)

class Stats:
    """Noise statistics streamed over frames: residuals against the frames' mean."""

    def __init__(self, mean, m):
        self.mean_yuv = mean @ M601.T
        self.m = m
        level = self.mean_yuv[..., 0][m]
        self.bin = np.clip((level * BINS).astype(int), 0, BINS - 1)
        self.bin_n = np.bincount(self.bin, minlength=BINS).astype(float)
        self.n = 0
        self.var = np.zeros(3)
        self.var_bin = np.zeros((3, BINS))
        self.acx = np.zeros((3, LAGS_X))
        self.acy = np.zeros((3, 2))
        self.cross = np.zeros(3)

    def add(self, frame):
        r = frame @ M601.T - self.mean_yuv
        m = self.m
        for c in range(3):
            rc = r[..., c]
            v = rc[m]
            self.var[c] += (v * v).mean()
            self.var_bin[c] += np.bincount(self.bin, weights=v * v, minlength=BINS)
            for j, k in enumerate(range(1, LAGS_X + 1)):
                mm = m[:, :-k] & m[:, k:]
                self.acx[c, j] += (rc[:, :-k][mm] * rc[:, k:][mm]).mean()
            for j, k in enumerate((1, 2)):
                mm = m[:-k] & m[k:]
                self.acy[c, j] += (rc[:-k][mm] * rc[k:][mm]).mean()
        y, u, v = (r[..., c][m] for c in range(3))
        self.cross += [(y * u).mean(), (y * v).mean(), (u * v).mean()]
        self.n += 1

    def result(self, frames_in_mean):
        # residuals against a mean of N frames: variances short by (N - 1) / N
        k = frames_in_mean / max(frames_in_mean - 1, 1) / self.n
        var = self.var * k
        sd = np.sqrt(var)
        return {
            "std": (sd * 255).tolist(),
            "std_bin": [[float(np.sqrt(self.var_bin[c, b] * k / self.bin_n[b]) * 255)
                         if self.bin_n[b] > 2000 else None for b in range(BINS)] for c in range(3)],
            "acx": (self.acx * k / var[:, None]).tolist(),
            "acy": (self.acy * k / var[:, None]).tolist(),
            "cross": [float(self.cross[0] * k / (sd[0] * sd[1])), float(self.cross[1] * k / (sd[0] * sd[2])),
                      float(self.cross[2] * k / (sd[1] * sd[2]))],
        }


def reference(d):
    clean = [load(p) for p in frames_of(d, "ucb-capture-signal-clean*-*.bmp")]
    if not clean:
        sys.exit(f"no ucb-capture-signal-clean*-<n>.bmp in {d}")
    return np.mean(clean, 0)


def quiet_frames(d, events):
    ps = frames_of(d, "ucb-seq-analog-*.bmp")
    if not ps:
        sys.exit(f"no ucb-seq-analog-NNNN.bmp in {d}")
    return [p for i, p in enumerate(ps) if i not in events]


def glitch_frames(d, ref, m):
    """Frames with a glitch: far from the others (robust z-score of the distance to ref)."""
    ps = frames_of(d, "ucb-seq-analog-*.bmp")
    dist = np.array([np.abs(load(p) - ref)[m].mean() for p in ps])
    med = np.median(dist)
    mad = np.median(np.abs(dist - med)) + 1e-9
    odd = {i for i, v in enumerate(dist) if (v - med) / mad > 4}
    # a glitch lasts: the frames next to one are left out too
    return odd | {i + 1 for i in odd} | {i - 1 for i in odd}, dist


def measure(d):
    d = Path(d)
    out = d / "analysis"
    out.mkdir(exist_ok=True)
    m = mask()
    ref = reference(d)
    glitches, dist = glitch_frames(d, ref, m)
    quiet = quiet_frames(d, glitches)
    mean = np.mean([load(p) for p in quiet], 0)
    s = Stats(mean, m)
    for p in quiet:
        s.add(load(p))
    stats = s.result(len(quiet))
    stats["frames"] = len(quiet)
    stats["glitch_frames"] = sorted(glitches)
    np.save(out / "ref.npy", ref.astype(np.float32))
    np.save(out / "analog-quiet-mean.npy", mean.astype(np.float32))
    json.dump(stats, open(out / "stats.json", "w"), indent=1)
    print_stats("Uncrashed", stats)


def print_stats(name, s):
    print(f"{name}:")
    for c, n in enumerate("YUV"):
        print(f"  {n} std {s['std'][c]:.2f}  by level " +
              " ".join("-" if v is None else f"{v:.1f}" for v in s["std_bin"][c]))
        print(f"    acx " + " ".join(f"{v:+.2f}" for v in s["acx"][c]) +
              "  acy " + " ".join(f"{v:+.2f}" for v in s["acy"][c]))
    print("  cross YU %+.2f YV %+.2f UV %+.2f" % tuple(s["cross"]))


# ---------------------------------------------------------------------------------------------
# The model

PICTURE = {"a1": 0.07, "d1": 2.0, "a2": 0.07, "d2": 5.0, "av": 0.1, "dv": 4.0, "sc": 4.0,
           "sat": 1.15, "hue": 0.0, "ex": 5.0, "ey": 2.9,
           "r1": 0.86, "r2": -0.04, "r3": 0.24, "r0": 0.0, "g1": 0.89, "g2": -0.21, "g3": 0.42,
           "g0": 0.0, "b1": 1.06, "b2": -0.6, "b3": 0.68, "b0": -0.015}
NOISE = {"P": 4.80, "h": 0.57, "phi2": 0.0, "rho": 0.85, "lc": 24.0, "c0": 0.002, "c1": 0.06,
         "y0": 0.015, "y1": 0.025, "sg": 0.8, "kU": 0.25, "kV": 0.2, "vy": 0.3, "vc": 0.2}


def shift(a, dx=0.0, dy=0.0):
    """a read at (x + dx, y + dy), linear, edges clamped."""
    out = a
    if dx:
        x = np.clip(np.arange(W) + dx, 0, W - 1)
        x0 = np.floor(x).astype(int)
        x1 = np.minimum(x0 + 1, W - 1)
        t = x - x0
        out = out[:, x0] * (1 - t) + out[:, x1] * t
    if dy:
        y = np.clip(np.arange(out.shape[0]) + dy, 0, out.shape[0] - 1)
        y0 = np.floor(y).astype(int)
        y1 = np.minimum(y0 + 1, out.shape[0] - 1)
        t = (y - y0)[:, None]
        out = out[y0] * (1 - t) + out[y1] * t
    return out


def gauss_taps(s, n=4):
    k = np.arange(-n, n + 1)
    w = np.exp(-0.5 * (k / max(s, 1e-3)) ** 2)
    return k, w / w.sum()


def picture(rgb, p):
    """The deterministic picture (before the noise and the clip)."""
    yuv = rgb @ M601.T
    Y, U, V = yuv[..., 0], yuv[..., 1], yuv[..., 2]
    a0 = 1 - p["a1"] - p["a2"] - p["av"]
    Y1 = (a0 * Y + p["a1"] * 0.5 * (shift(Y, -p["d1"]) + shift(Y, p["d1"]))
          + p["a2"] * 0.5 * (shift(Y, -p["d2"]) + shift(Y, p["d2"]))
          + p["av"] * 0.5 * (shift(Y, 0, -p["dv"]) + shift(Y, 0, p["dv"])))
    # 13 taps half a sigma apart (as the shader samples them)
    k = np.arange(-6, 7)
    w = np.exp(-0.5 * (k / 2.0) ** 2)
    w /= w.sum()
    step = 0.5 * p["sc"]
    U1 = sum(wi * shift(U, ki * step) for ki, wi in zip(k, w))
    V1 = sum(wi * shift(V, ki * step) for ki, wi in zip(k, w))
    ch, sh = np.cos(p["hue"]), np.sin(p["hue"])
    U2 = p["sat"] * (ch * U1 - sh * V1)
    V2 = p["sat"] * (sh * U1 + ch * V1)
    out = np.stack([Y1, U2, V2], -1) @ MINV.T
    for c, n in enumerate("rgb"):
        x = np.clip(out[..., c], 0, 1)
        out[..., c] = p[n + "0"] + p[n + "1"] * x + p[n + "2"] * x * x + p[n + "3"] * x ** 3
    out *= border(out.shape[0], out.shape[1], p)[..., None]
    return out


def border(h, w, p):
    def edge(n, width):
        t = np.clip((np.arange(n) + 0.5) / max(width, 0.3), 0, 1)
        t = t * t * (3 - 2 * t)
        return np.minimum(t, t[::-1])
    return edge(h, p["ey"])[:, None] * edge(w, p["ex"])[None, :]


def carrier(p, x):
    w = 2 * np.pi * x / p["P"]
    q = np.cos(w) + p["h"] * np.cos(2 * w + p["phi2"])
    return q / np.sqrt(0.5 * (1 + p["h"] ** 2))


def smooth_line_noise(rng, h, w, spacing):
    """Noise smooth along the line: unit lattice values every `spacing` pixels, smoothstep."""
    n = int(np.ceil(w / spacing)) + 2
    lat = rng.standard_normal((h, n))
    x = np.arange(w) / spacing
    i = np.floor(x).astype(int)
    t = x - i
    s = t * t * (3 - 2 * t)
    v = lat[:, i] * (1 - s) + lat[:, i + 1] * s
    return v / np.sqrt((1 - s) ** 2 + s ** 2)


def mix_up(a, v):
    """Each line mixed with the one above (lag-1 correlation v / (1 + v^2))."""
    up = np.vstack([a[:1] * 0 + a[-1:], a[:-1]])
    return (a + v * up) / np.sqrt(1 + v * v)


def noise_yuv(level, p, rng):
    h, w = level.shape
    x = np.arange(w)
    q = carrier(p, x)[None, :]
    rho = np.clip(p["rho"], 0, 1)

    def chroma():
        a = rng.standard_normal((h, 1))
        b = smooth_line_noise(rng, h, w, max(p["lc"], 1.0))
        return mix_up(rho * a + np.sqrt(1 - rho * rho) * b, p["vc"]) * q

    sc = np.maximum(p["c0"] + p["c1"] * level, 0)
    un, vn = sc * chroma(), sc * chroma()
    k, wt = gauss_taps(p["sg"], 2)
    white = rng.standard_normal((h, w + 4))
    g = sum(wi * white[:, 2 + ki: 2 + ki + w] for ki, wi in zip(k, wt)) / np.sqrt((wt * wt).sum())
    g = mix_up(g, p["vy"])
    yn = np.maximum(p["y0"] + p["y1"] * level, 0) * g - p["kU"] * un - p["kV"] * vn
    return np.stack([yn, un, vn], -1)


def render(rgb, params, rng):
    pic = picture(rgb, params)
    level = pic @ M601[0]
    return np.clip(pic + noise_yuv(level, params, rng) @ MINV.T, 0, 1)


# ---------------------------------------------------------------------------------------------
# Fit

def noise_cov_rgb(level, p):
    """Per-pixel RGB noise variances of the model (for the expected clip)."""
    sc2 = np.maximum(p["c0"] + p["c1"] * level, 0) ** 2
    sy2 = np.maximum(p["y0"] + p["y1"] * level, 0) ** 2
    vy = sy2 + (p["kU"] ** 2 + p["kV"] ** 2) * sc2
    cyu, cyv = -p["kU"] * sc2, -p["kV"] * sc2
    var = []
    for c in range(3):
        a, b, cc = MINV[c]
        var.append(a * a * vy + b * b * sc2 + cc * cc * sc2 + 2 * a * b * cyu + 2 * a * cc * cyv)
    return np.stack(var, -1)


def expected_clip(mu, var):
    s = np.sqrt(np.maximum(var, 1e-10))
    def phi(z):
        return np.exp(-0.5 * z * z) / np.sqrt(2 * np.pi)
    def cdf(z):
        return 0.5 * (1 + erf(z / np.sqrt(2)))
    a, b = (0 - mu) / s, (1 - mu) / s
    # E[clip(X, 0, 1)], X ~ N(mu, s^2)
    return mu * (cdf(b) - cdf(a)) + s * (phi(a) - phi(b)) + (1 - cdf(b))


def fit_picture(ref, mean, noise, m, start):
    names = list(PICTURE)
    lo = {"a1": -0.3, "d1": 0.5, "a2": -0.3, "d2": 2.5, "av": -0.3, "dv": 1.0, "sc": 0.3,
          "sat": 0.3, "hue": -1.0, "ex": 0.5, "ey": 0.5}
    hi = {"a1": 0.6, "d1": 3.5, "a2": 0.6, "d2": 9.0, "av": 0.6, "dv": 8.0, "sc": 8.0,
          "sat": 2.0, "hue": 1.0, "ex": 10.0, "ey": 8.0}
    lb = [lo.get(n, -3.0) for n in names]
    ub = [hi.get(n, 3.0) for n in names]
    rng = np.random.default_rng(1)
    ys, xs = np.where(m)
    pick = rng.choice(len(ys), 150000, replace=False)
    ys, xs = ys[pick], xs[pick]

    def resid(v):
        p = dict(zip(names, v))
        pic = picture(ref, p)
        level = pic @ M601[0]
        e = expected_clip(pic, noise_cov_rgb(level, noise))
        return (e[ys, xs] - mean[ys, xs]).ravel()

    x0 = np.clip([start[n] for n in names], lb, ub)
    r = optimize.least_squares(resid, x0, bounds=(lb, ub), diff_step=1e-3, max_nfev=40)
    p = dict(zip(names, r.x))
    pic = picture(ref, p)
    e = expected_clip(pic, noise_cov_rgb(pic @ M601[0], noise))
    print(f"picture: expected frame vs Uncrashed's mean {np.abs(e - mean)[m].mean() * 255:.2f}/255"
          f" (the image as rendered: {np.abs(ref - mean)[m].mean() * 255:.2f}/255)")
    return p


def strips():
    """Rows used to fit the noise (sky, horizon, ground)."""
    return [(60, 124), (330, 394), (600, 664)]


def stats_loss(sim, target, verbose=False):
    w_std, w_ac, w_cross = 1.0 / 2.0, 4.0, 3.0
    terms = []
    for c in range(3):
        for a, b in zip(sim["std_bin"][c], target["std_bin"][c]):
            if a is not None and b is not None:
                terms.append(w_std * (a - b))
        terms += [w_ac * (a - b) for a, b in zip(sim["acx"][c], target["acx"][c])]
        terms += [w_ac * (a - b) for a, b in zip(sim["acy"][c], target["acy"][c])]
    terms += [w_cross * (a - b) for a, b in zip(sim["cross"], target["cross"])]
    return np.array(terms)


def simulate_stats(ref, pic_params, noise, m, frames=6, seed=7, pic_full=None):
    rows = strips()
    sub = np.concatenate([ref[a:b] for a, b in rows], 0)
    msub = np.concatenate([m[a:b] for a, b in rows], 0)
    params = {**pic_params, **noise}
    if pic_full is None:
        pic_full = picture(ref, pic_params)
    pic = np.concatenate([pic_full[a:b] for a, b in rows], 0)
    level = pic @ M601[0]
    rng = np.random.default_rng(seed)
    fr = [np.clip(pic + noise_yuv(level, params, rng) @ MINV.T, 0, 1) for _ in range(frames)]
    mean = np.mean(fr, 0)
    global H
    h_saved, H = H, sub.shape[0]
    try:
        s = Stats(mean, msub)
        for f in fr:
            s.add(f)
        return s.result(frames)
    finally:
        H = h_saved


def target_on_strips(d, m):
    """Uncrashed's statistics measured on the same rows (the noise fit compares like with like)."""
    out = Path(d) / "analysis"
    cache = out / "stats-strips.json"
    if cache.exists():
        return json.load(open(cache))
    stats = json.load(open(out / "stats.json"))
    glitches = set(stats["glitch_frames"])
    quiet = quiet_frames(d, glitches)
    mean = np.load(out / "analog-quiet-mean.npy").astype(np.float64)
    rows = strips()
    msub = np.concatenate([m[a:b] for a, b in rows], 0)
    global H
    h_saved, H = H, msub.shape[0]
    try:
        s = Stats(np.concatenate([mean[a:b] for a, b in rows], 0), msub)
        for p in quiet:
            f = load(p)
            s.add(np.concatenate([f[a:b] for a, b in rows], 0))
        res = s.result(len(quiet))
    finally:
        H = h_saved
    json.dump(res, open(cache, "w"), indent=1)
    return res


def fit_noise(ref, pic_params, start, target, m):
    names = [n for n in NOISE if n != "P"]
    lo = {"h": 0.0, "phi2": -np.pi, "rho": 0.0, "lc": 4.0, "c0": -0.02, "c1": 0.0, "y0": 0.0,
          "y1": -0.02, "sg": 0.3, "kU": -1.0, "kV": -1.0, "vy": 0.0, "vc": 0.0}
    hi = {"h": 1.2, "phi2": np.pi, "rho": 1.0, "lc": 200.0, "c0": 0.05, "c1": 0.3, "y0": 0.08,
          "y1": 0.1, "sg": 3.0, "kU": 1.0, "kV": 1.0, "vy": 1.0, "vc": 1.0}

    pic_full = picture(ref, pic_params)

    def loss(v):
        p = dict(start, **dict(zip(names, np.clip(v, [lo[n] for n in names], [hi[n] for n in names]))))
        return stats_loss(simulate_stats(ref, pic_params, p, m, pic_full=pic_full), target)

    x0 = [start[n] for n in names]
    r = optimize.least_squares(loss, x0, bounds=([lo[n] for n in names], [hi[n] for n in names]),
                               diff_step=2e-2, max_nfev=40)
    return dict(start, **dict(zip(names, r.x)))


def fit(d):
    d = Path(d)
    out = d / "analysis"
    m = mask()
    if not (out / "stats.json").exists():
        measure(d)
    ref = np.load(out / "ref.npy").astype(np.float64)
    mean = np.load(out / "analog-quiet-mean.npy").astype(np.float64)
    target = target_on_strips(d, m)
    saved = out / "analog-params.json"
    params = json.load(open(saved)) if saved.exists() else {**PICTURE, **NOISE}
    pic = {k: params[k] for k in PICTURE}
    noise = {k: params[k] for k in NOISE}
    for round_ in range(2):
        pic = fit_picture(ref, mean, noise, m, pic)
        noise = fit_noise(ref, pic, noise, target, m)
        sim = simulate_stats(ref, pic, noise, m, frames=10, seed=11)
        print(f"round {round_ + 1}: noise loss {np.sqrt((stats_loss(sim, target) ** 2).mean()):.3f}")
        json.dump({**pic, **noise}, open(saved, "w"), indent=1)
    print_stats("model (strips)", sim)
    print_stats("Uncrashed (strips)", target)
    for k, v in {**pic, **noise}.items():
        print(f"  {k} = {v:.4f}")


def preview(d):
    d = Path(d)
    out = d / "analysis"
    params = json.load(open(out / "analog-params.json"))
    ref = np.load(out / "ref.npy").astype(np.float64)
    stats = json.load(open(out / "stats.json"))
    quiet = quiet_frames(d, set(stats["glitch_frames"]))
    model = render(ref, params, np.random.default_rng(3))
    unc = load(quiet[len(quiet) // 2])
    crop = (slice(300, 480), slice(200, 680))
    tile = np.concatenate([ref[crop], unc[crop], model[crop]], 0)
    img = (np.clip(tile, 0, 1) * 255).astype(np.uint8)
    Image.fromarray(img).resize((img.shape[1] * 2, img.shape[0] * 2), Image.NEAREST).save(out / "preview.png")
    full = np.concatenate([unc, model], 1)
    Image.fromarray((full * 255).astype(np.uint8)).save(out / "preview-full.png")
    print(f"written {out / 'preview.png'}")


def compare(d, renders):
    d = Path(d)
    out = d / "analysis"
    m = mask()
    ps = frames_of(renders, "ucb-analog-*.bmp")
    if not ps:
        sys.exit(f"no ucb-analog-NNNN.bmp in {renders}")
    fr = [load(p) for p in ps]
    mean = np.mean(fr, 0)
    s = Stats(mean, m)
    for f in fr:
        s.add(f)
    unc = np.load(out / "analog-quiet-mean.npy").astype(np.float64)
    print(f"mean frame: mod {np.abs(mean - unc)[m].mean() * 255:.2f}/255 from Uncrashed's")
    print_stats("mod's shader", s.result(len(fr)))
    print_stats("Uncrashed", json.load(open(out / "stats.json")))


def export_ref(d):
    out = Path(d) / "analysis"
    ref = np.load(out / "ref.npy").astype(np.float64)
    rgba = np.concatenate([np.round(ref * 255), np.full((H, W, 1), 255.0)], -1).astype(np.uint8)
    (out / "ref.rgba").write_bytes(rgba.tobytes())
    print(f"written {out / 'ref.rgba'}")


def constants(d):
    p = json.load(open(Path(d) / "analysis" / "analog-params.json"))
    scalars = [("A1", "a1"), ("D1", "d1"), ("A2", "a2"), ("D2", "d2"), ("AV", "av"), ("DV", "dv"),
               ("SC", "sc"), ("SAT", "sat"), ("HUE", "hue"), ("EX", "ex"), ("EY", "ey")]
    for name, k in scalars:
        print(f"static const float {name} = {p[k]:.4f};")
    for i, name in enumerate(["CURVE0", "CURVE1", "CURVE2", "CURVE3"]):
        k = "0123"[i]
        print(f"static const float3 {name} = float3({p['r' + k]:.4f}, {p['g' + k]:.4f}, {p['b' + k]:.4f});")
    noise = [("P", "P"), ("H", "h"), ("PHI2", "phi2"), ("RHO", "rho"), ("LC", "lc"), ("CN0", "c0"),
             ("CN1", "c1"), ("YN0", "y0"), ("YN1", "y1"), ("SG", "sg"), ("KU", "kU"), ("KV", "kV"),
             ("VY", "vy"), ("VC", "vc")]
    for name, k in noise:
        print(f"static const float {name} = {p[k]:.4f};")


if __name__ == "__main__":
    if len(sys.argv) < 3:
        sys.exit(__doc__)
    cmd, d = sys.argv[1], sys.argv[2]
    if cmd == "measure":
        measure(d)
    elif cmd == "fit":
        fit(d)
    elif cmd == "preview":
        preview(d)
    elif cmd == "export-ref":
        export_ref(d)
    elif cmd == "constants":
        constants(d)
    elif cmd == "compare" and len(sys.argv) > 3:
        compare(d, sys.argv[3])
    else:
        sys.exit(__doc__)
