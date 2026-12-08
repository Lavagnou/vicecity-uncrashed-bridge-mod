# SPDX-License-Identifier: GPL-3.0-or-later
"""Measures Uncrashed's FPV lens on captures and fits the mod's lens law (measurement, not copy).

Input: the folder written by `ucb-bench --capture <dir>` with `ucb-lens-test.txt` next to the
bridge: `lens-off.bmp` (the image as rendered, the lens turned off) and `lens-on.bmp` (the
player's strength, k = 1 by default: --k-on), `lens-k<k>.bmp` (the lens at strength k).

1. Warp. The same details are found in both images (SIFT, ratio test), and a generic even radial
   model is fitted to the pairs: an output point c = uv - 0.5 reads the rendered image at
   c * a * (1 + b1 r^2 + b2 r^4), r^2 = (aspect c.x)^2 + c.y^2 (image heights). Then b1 and b2
   are fitted as proportional to k, and a as the normalisation at the middle of the screen's
   side times a zoom 1 + zoom * k.
2. Edge. Past the rendered image's edge the picture fades to black: the ratio between the lens
   image and the warped rendered image is fitted, per colour channel, with a smoothstep of the
   distance d = max(|2 s.x|, |2 s.y|) - 1 (s: the point read), of width and end affine in k,
   red and blue shifted by a fraction of the width.

Prints the constants of `view::lens_law` (crates/ucb-gta6/src/view.rs) and the image difference
of the whole law. Usage: python -I tools/lens_fit.py <captures dir> [--k-on 1.0]
"""

import argparse
import sys
from pathlib import Path

import cv2
import numpy as np
from scipy.optimize import least_squares

# OSD boxes of the bench's 1280x720 captures (x0, y0, x1, y1): drawn on top, not warped
OSD = [(0, 0, 80, 24), (1120, 0, 1280, 280), (480, 540, 800, 720)]


def read(path):
    img = cv2.imread(str(path), cv2.IMREAD_COLOR)
    if img is None:
        sys.exit(f"cannot read {path}")
    return img


def osd_free(h, w):
    m = np.ones((h, w), bool)
    for x0, y0, x1, y1 in OSD:
        m[y0:y1, x0:x1] = False
    return m


def pairs(sift, off_kd, on, mask):
    ko, do = off_kd
    kn, dn = sift.detectAndCompute(cv2.cvtColor(on, cv2.COLOR_BGR2GRAY), mask)
    good = [a for a, b in cv2.BFMatcher().knnMatch(dn, do, k=2) if a.distance < 0.7 * b.distance]
    p_on = np.array([kn[g.queryIdx].pt for g in good])
    p_off = np.array([ko[g.trainIdx].pt for g in good])
    return p_on, p_off


def fit_radial(c_on, c_off, aspect, size):
    def model(p, c):
        a, b1, b2 = p
        r2 = (aspect * c[:, 0]) ** 2 + c[:, 1] ** 2
        return c * (a * (1 + b1 * r2 + b2 * r2 * r2))[:, None]

    keep = np.ones(len(c_on), bool)
    for _ in range(3):  # fit, drop pairs off by more than 3 px, refit
        r = least_squares(
            lambda p: ((model(p, c_on[keep]) - c_off[keep]) * size).ravel(),
            [1.0, 0.0, 0.0],
            loss="soft_l1",
        )
        err = np.linalg.norm((model(r.x, c_on) - c_off) * size, axis=1)
        keep = err < 3.0
    return r.x, keep.sum(), float(np.median(err[keep]))


def source(k, law, w, h, aspect):
    b1, b2, zoom = law
    u = (np.arange(w) + 0.5) / w - 0.5
    v = (np.arange(h) + 0.5) / h - 0.5
    cx, cy = np.meshgrid(u, v)
    f = lambda r2: 1 + b1 * k * r2 + b2 * k * r2 * r2
    g = f((aspect * cx) ** 2 + cy**2) / (f((aspect / 2) ** 2) * (1 + zoom * k))
    return cx * g, cy * g


def smooth(t):
    t = np.clip(t, 0.0, 1.0)
    return t * t * (3 - 2 * t)


def edge_mask(sx, sy, end, width, fringe):
    d = np.maximum(np.abs(2 * sx), np.abs(2 * sy)) - 1
    # B, G, R (OpenCV order): blue fades first, red last
    return np.stack([smooth((end + s * width - d) / width) for s in (-fringe, 0.0, fringe)], -1)


def warped(off, sx, sy):
    h, w = off.shape[:2]
    mx = ((0.5 + sx) * w - 0.5).astype(np.float32)
    my = ((0.5 + sy) * h - 0.5).astype(np.float32)
    return cv2.remap(off, mx, my, cv2.INTER_LINEAR, borderMode=cv2.BORDER_REPLICATE)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("dir", type=Path)
    ap.add_argument("--k-on", type=float, default=1.0)
    args = ap.parse_args()
    off = read(args.dir / "lens-off.bmp")
    h, w = off.shape[:2]
    aspect, size = w / h, np.array([w, h])
    ok = osd_free(h, w)
    sift = cv2.SIFT_create(nfeatures=20000, contrastThreshold=0.01)
    mask8 = ok.astype(np.uint8) * 255
    off_kd = sift.detectAndCompute(cv2.cvtColor(off, cv2.COLOR_BGR2GRAY), mask8)

    shots = {}
    for f in sorted(args.dir.glob("lens-*.bmp")):
        name = f.stem[len("lens-") :]
        if name != "off":
            shots[name] = (args.k_on if name == "on" else float(name[1:]), read(f))

    print("1. warp, per capture (pairs kept, median error):")
    ks, coef = [], []
    for name, (k, on) in sorted(shots.items(), key=lambda s: s[1][0]):
        p_on, p_off = pairs(sift, off_kd, on, mask8)
        to_c = lambda p: (p + 0.5) / size - 0.5
        (a, b1, b2), kept, err = fit_radial(to_c(p_on), to_c(p_off), aspect, size)
        print(f"   k {k:.2f}: a {a:.4f} b1 {b1:.4f} b2 {b2:.4f}  ({kept} pairs, {err:.2f} px)")
        ks.append(k)
        coef.append((a, b1, b2))
    ks, coef = np.array(ks), np.array(coef)
    B1 = coef[:, 1] @ ks / (ks @ ks)
    B2 = coef[:, 2] @ ks / (ks @ ks)
    re2 = (aspect / 2) ** 2
    side = 1 + B1 * ks * re2 + B2 * ks * re2**2
    zoom_k = 1 / (coef[:, 0] * side) - 1
    ZOOM = zoom_k @ ks / (ks @ ks)
    print(f"   law: B1 {B1:.4f}  B2 {B2:.4f}  ZOOM {ZOOM:.4f}")

    print("2. edge fade, per capture:")
    offf = off.astype(np.float32)
    fades = []
    for name, (k, on) in sorted(shots.items(), key=lambda s: s[1][0]):
        sx, sy = source(k, (B1, B2, ZOOM), w, h, aspect)
        pred = warped(offf, sx, sy)
        sel = ok & (pred.min(-1) > 40) & (np.maximum(np.abs(2 * sx), np.abs(2 * sy)) > 0.93)
        P, O, SX, SY = pred[sel], on[sel].astype(np.float32), sx[sel], sy[sel]
        r = least_squares(
            lambda p: (P * edge_mask(SX, SY, *p) - O).ravel() / 255,
            [0.0, 0.02, 0.1],
            bounds=([-0.1, 0.002, 0.0], [0.1, 0.2, 1.0]),
        )
        fades.append((k, *r.x))
        print(f"   k {k:.2f}: end {r.x[0]:+.4f}  width {r.x[1]:.4f}  fringe {r.x[2]:.3f}")
    fades = np.array(fades)
    WIDTH = np.polyfit(fades[:, 0], fades[:, 2], 1)[::-1]
    END = np.polyfit(fades[:, 0], fades[:, 1], 1)[::-1]
    FRINGE = fades[:, 3].mean()
    print(f"   law: WIDTH ({WIDTH[0]:.4f}, {WIDTH[1]:.4f})  END ({END[0]:.4f}, {END[1]:.4f})"
          f"  FRINGE {FRINGE:.3f}")

    print("3. the whole law against the captures (mean |difference| / 255, OSD left out):")
    for name, (k, on) in sorted(shots.items(), key=lambda s: s[1][0]):
        sx, sy = source(k, (B1, B2, ZOOM), w, h, aspect)
        ours = warped(offf, sx, sy) * edge_mask(
            sx, sy, END[0] + END[1] * k, WIDTH[0] + WIDTH[1] * k, FRINGE
        )
        diff = np.abs(ours - on).max(-1)[ok]
        base = np.abs(offf - on).max(-1)[ok]
        print(f"   k {k:.2f}: {diff.mean():.2f} (p99 {np.percentile(diff, 99):.1f});"
              f" without the lens {base.mean():.2f}")


if __name__ == "__main__":
    main()
