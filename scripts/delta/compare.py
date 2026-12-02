#!/usr/bin/env python3
"""Compares delta time traces (HALO_DELTA_TIME_TRACE; scripts/delta/README.md).

  compare.py exact <reference> <other> [--ticks N] [--from T]
      The lines of steps that crossed a tick (whole=1; every line of an old
      path trace) matched by tick: player 0's position and velocity bits, the
      object count, the object hash and the global random seed must be the
      same tick by tick. Fails at the first tick that differs, or when fewer
      than N ticks (default 600) were compared.

  compare.py rate <trace> [--skip-seconds S]
      Ticks a second by the trace's wall clock (from S seconds in, default 5,
      past the level's load), steps a second, and the steps' sizes.

  compare.py table <trace@30> <trace@rate> ... [--tolerance PERCENT]
      Measured quantities by rate, with each one's deviation from the first
      trace's (the 30 Hz run), failing over the tolerance (default 1%). A
      stub for the later phases: its one quantity so far is the distance
      player 0 travels between two ticks (--between A,B).
"""

import argparse
import math
import sys


def parse(path):
    """The trace's step lines, each a dict of its fields (strings)."""
    lines = []
    with open(path, encoding="utf-8", errors="replace") as f:
        for raw in f:
            if not raw.startswith("frame="):
                continue
            fields = {}
            for item in raw.split():
                key, _, value = item.partition("=")
                fields[key] = value
            lines.append(fields)
    return lines


def ticks_of(lines):
    """The lines of steps that crossed a tick, by tick (the last if one
    repeats, as after a revert)."""
    by_tick = {}
    for line in lines:
        if line.get("whole") == "1":
            by_tick[int(line["tick"])] = line
    return by_tick


EXACT_FIELDS = ("pos_bits", "vel_bits", "objects", "hash", "seed")


def exact(args):
    reference = ticks_of(parse(args.reference))
    other = ticks_of(parse(args.other))
    common = sorted(t for t in reference if t in other and t >= args.start)
    compared = 0
    for tick in common:
        a, b = reference[tick], other[tick]
        differing = [k for k in EXACT_FIELDS if a.get(k) != b.get(k)]
        if differing:
            print(f"FAIL: tick {tick} differs in {', '.join(differing)} after {compared} identical ticks")
            for k in differing:
                print(f"  {k}: {a.get(k)}  against  {b.get(k)}")
            print(f"  pos: {a.get('pos')}  against  {b.get('pos')}")
            return 1
        compared += 1
    span = f"ticks {common[0]} to {common[-1]}" if common else "no ticks"
    print(f"{compared} ticks identical ({span}; {len(reference)} in the reference, {len(other)} in the other)")
    if compared < args.ticks:
        print(f"FAIL: fewer than {args.ticks} ticks compared")
        return 1
    print("PASS")
    return 0


def rate(args):
    lines = parse(args.trace)
    if not lines:
        print("no lines")
        return 1
    start_time = float(lines[0]["time"]) + args.skip_seconds
    lines = [l for l in lines if float(l["time"]) >= start_time]
    whole = [l for l in lines if l.get("whole") == "1"]
    if len(whole) < 2:
        print("too few ticks")
        return 1
    seconds = float(whole[-1]["time"]) - float(whole[0]["time"])
    # (ticks run, not the tick's difference: a revert takes the tick back)
    ticks = len(whole) - 1
    frames = len({l["frame"] for l in lines})
    scales = [float(l["s"]) for l in lines]
    print(f"{ticks} ticks in {seconds:.3f} s: {ticks / seconds:.3f} ticks a second")
    print(f"{len(lines)} steps ({len(lines) / seconds:.1f} a second) in {frames} frames ({frames / seconds:.1f} a second)")
    scales.sort()
    def q(p):
        return scales[min(len(scales) - 1, int(p * len(scales)))]
    print(f"step size: min {scales[0]:.4f}, median {q(0.5):.4f}, 99% {q(0.99):.4f}, max {scales[-1]:.4f}; "
          f"{sum(1 for s in scales if s == 1.0)} of 1")
    return 0


def distance(lines, a, b):
    """Player 0's distance between ticks a and b (world units)."""
    ticks = ticks_of(lines)
    if a not in ticks or b not in ticks:
        return None
    pa = [float(x) for x in ticks[a]["pos"].split(",")]
    pb = [float(x) for x in ticks[b]["pos"].split(",")]
    return math.dist(pa, pb)


def table(args):
    a, b = (int(x) for x in args.between.split(","))
    rows = []
    for path in args.traces:
        lines = parse(path)
        rows.append((path, distance(lines, a, b)))
    base = rows[0][1]
    failed = False
    print(f"{'trace':60} {'distance':>12} {'deviation':>10}")
    for path, value in rows:
        if value is None or base is None:
            print(f"{path:60} {'-':>12} {'-':>10}")
            failed = True
            continue
        deviation = 0.0 if base == 0 else 100.0 * (value - base) / base
        mark = "" if abs(deviation) <= args.tolerance else "  FAIL"
        failed |= bool(mark)
        print(f"{path:60} {value:12.6f} {deviation:9.3f}%{mark}")
    return 1 if failed else 0


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="mode", required=True)
    p = sub.add_parser("exact")
    p.add_argument("reference")
    p.add_argument("other")
    p.add_argument("--ticks", type=int, default=600)
    p.add_argument("--from", dest="start", type=int, default=0)
    p.set_defaults(run=exact)
    p = sub.add_parser("rate")
    p.add_argument("trace")
    p.add_argument("--skip-seconds", type=float, default=5.0)
    p.set_defaults(run=rate)
    p = sub.add_parser("table")
    p.add_argument("traces", nargs="+")
    p.add_argument("--between", default="300,600")
    p.add_argument("--tolerance", type=float, default=1.0)
    p.set_defaults(run=table)
    args = parser.parse_args()
    sys.exit(args.run(args))


if __name__ == "__main__":
    main()
