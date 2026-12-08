# SPDX-License-Identifier: GPL-3.0-or-later
"""Reads the settings diff dump (logs/ucb-gta6-settings-diff.txt, see docs/dev-probes.md).

    python -I tools/re/group_flips.py DUMP            change-time histogram, then the bytes
                                                      grouped by identical timelines
    python -I tools/re/group_flips.py DUMP T1,T2,...  the bytes changing at exactly these times
                                                      (seconds, 0.8 s tolerance), fewest extra
                                                      changes first
"""
import collections
import sys


def read(path):
    for line in open(path, encoding="utf-8"):
        va, a, b, n, times = line.split()
        yield va, a, b, int(n), [int(t) / 1000 for t in times.split(",")]


def main():
    rows = list(read(sys.argv[1]))
    if len(sys.argv) > 2:
        events = [float(t) for t in sys.argv[2].split(",")]
        out = []
        for va, a, b, n, ts in rows:
            k, extra = 0, []
            for t in ts:
                if k < len(events) and abs(t - events[k]) <= 0.8:
                    k += 1
                else:
                    extra.append(t)
            if k == len(events):
                out.append((len(extra), va, a, b, extra))
        for e, va, a, b, extra in sorted(out):
            print(va, a, "<->", b, "extra", extra)
        print(len(out), "bytes")
        return
    hist = collections.Counter(round(t, 1) for *_, ts in rows for t in ts)
    for t in sorted(hist):
        if hist[t] >= 40:
            print(f"{t:7.1f} s {hist[t]:6d}")
    groups = collections.defaultdict(list)
    for va, a, b, n, ts in rows:
        groups[tuple(ts)].append(va)
    for ts, vas in sorted(groups.items(), key=lambda g: -len(g[1]))[:60]:
        print(f"{len(vas):5d} bytes, changes at {[round(t, 1) for t in ts][:20]} e.g. {vas[0]}")


if __name__ == "__main__":
    main()
