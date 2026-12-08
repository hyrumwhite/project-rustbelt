"""The first-person weapon's drawn pose by its state (the sixth session's shotgun
reload, 7 December 2026), from a delta time trace's `fp` lines
(HALO_DELTA_TIME_TRACE_FP=1: the weapon's nodes in the camera's frame, with
`st=` the tick's state:animation:frame, `ip=` its interpolation frame:count,
`ah=` the ahead copy's valid:state:animation:frame).

    python scripts/delta/fpstates.py <trace> [--from T] [--to T] [--events] [--worst N]

Per frame `d` is the largest node move since the frame before (world units).
At a tick-crossing frame the move is judged against its neighbours: the mean
`d` of up to three frames within ticks either side; the excess is `d` minus
that mean (0 for motion spread evenly over the frames, positive for a jump at
the tick). Rows: per state (the tick's state after the crossing), and per
change of state at the crossing (`a->b`), the crossing frames' count, excess
p50/p90/max (thousandths of a unit), and how often the ahead copy had guessed
the new state (the frame before the crossing drawn towards it). `--events`
lists every change of state with its excess and its peak: the largest move a
frame from the crossing to the next tick, against the mean move a frame over
the tick before (a correction spread over the tick moves its frames faster
rather than jumping once).
"""
import argparse
import math
import sys
from collections import defaultdict


def fields(line):
    out = {}
    for item in line.split():
        if "=" in item:
            k, v = item.split("=", 1)
            out[k] = v
    return out


def read(path, start, end):
    frames = []
    for line in open(path, encoding="latin-1"):
        if not line.startswith("  fp "):
            continue
        f = fields(line)
        tick = int(f["tick"])
        if tick < start or tick > end:
            continue
        nodes = []
        for part in f["nodes"].split(";"):
            x, y, z = part.split(",")
            nodes.append((float(x), float(y), float(z)))
        st = tuple(int(v) for v in f.get("st", "-1:-1:-1").split(":"))
        ah = tuple(int(v) for v in f.get("ah", "0:-1:-1:-1").split(":"))
        frames.append((int(f["frame"]), tick, float(f["phase"]), nodes, st, ah))
    return frames


def pct(values, p):
    if not values:
        return float("nan")
    v = sorted(values)
    return v[min(len(v) - 1, int(round(p * (len(v) - 1))))]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("trace")
    parser.add_argument("--from", dest="start", type=int, default=0)
    parser.add_argument("--to", dest="end", type=int, default=10 ** 9)
    parser.add_argument("--events", action="store_true")
    parser.add_argument("--worst", type=int, default=0)
    args = parser.parse_args()
    frames = read(args.trace, args.start, args.end)
    if len(frames) < 3:
        print("no fp lines")
        return 1
    d = [None] * len(frames)
    crossing = [False] * len(frames)
    for i in range(1, len(frames)):
        f0, t0, _, n0, _, _ = frames[i - 1]
        f1, t1, _, n1, _, _ = frames[i]
        if f1 != f0 + 1 or len(n0) != len(n1):
            continue
        d[i] = max(math.dist(a, b) for a, b in zip(n0, n1))
        crossing[i] = t1 != t0
    by_state = defaultdict(list)
    by_change = defaultdict(list)
    guessed = defaultdict(int)
    events = []
    all_excess = []
    for i in range(1, len(frames)):
        if not crossing[i] or d[i] is None:
            continue
        near = []
        for j in list(range(i - 1, max(0, i - 8), -1)) + list(range(i + 1, min(len(frames), i + 8))):
            if d[j] is not None and not crossing[j]:
                near.append(d[j])
        before = [d[j] for j in range(i - 1, max(0, i - 8), -1) if d[j] is not None and not crossing[j]][:3]
        after = [d[j] for j in range(i + 1, min(len(frames), i + 8)) if d[j] is not None and not crossing[j]][:3]
        ref = before + after
        if not ref:
            continue
        excess = (d[i] - sum(ref) / len(ref)) * 1000.0
        st0 = frames[i - 1][4]
        st1 = frames[i][4]
        ah0 = frames[i - 1][5]
        all_excess.append((excess, frames[i][1], st0, st1))
        if st0[:2] != st1[:2] or st1[2] < st0[2]:
            key = f"{st0[0]}->{st1[0]}"
            by_change[key].append(excess)
            if ah0[0] and ah0[1:3] == st1[:2]:
                guessed[key] += 1
            # (the largest move a frame from the crossing through the tick after it, against the
            # mean move a frame over the tick before: a jump spread over the tick shows here too)
            tick = frames[i][1]
            peak = max([d[j] for j in range(i, len(frames)) if frames[j][1] in (tick,) and d[j] is not None]
                       + [d[i]])
            prior = [d[j] for j in range(max(1, i - 12), i) if frames[j][1] == tick - 1 and d[j] is not None]
            events.append((tick, st0, st1, ah0, excess, d[i] * 1000.0, peak * 1000.0,
                           sum(prior) / len(prior) * 1000.0 if prior else float("nan")))
        else:
            by_state[str(st1[0])].append(excess)
    print("excess of a crossing frame's move over its neighbours', thousandths of a unit")
    print(f"{'state / change':>16} {'n':>5} {'p50':>8} {'p90':>8} {'max':>8} {'guessed':>8}")
    for key in sorted(by_state, key=lambda k: int(k)):
        v = by_state[key]
        print(f"{key:>16} {len(v):5d} {pct(v, .5):8.2f} {pct(v, .9):8.2f} {max(v):8.2f}")
    for key in sorted(by_change):
        v = by_change[key]
        print(f"{key:>16} {len(v):5d} {pct(v, .5):8.2f} {pct(v, .9):8.2f} {max(v):8.2f} {guessed[key]:>5d}/{len(v)}")
    v = [e[0] for e in all_excess]
    print(f"{'all crossings':>16} {len(v):5d} {pct(v, .5):8.2f} {pct(v, .9):8.2f} {max(v):8.2f}")
    if args.events:
        for tick, st0, st1, ah0, excess, dd, peak, prior in events:
            print(f"  tick {tick}: {':'.join(map(str, st0))} -> {':'.join(map(str, st1))} "
                  f"(ahead drew {':'.join(map(str, ah0[1:]))}) move {dd:.2f} excess {excess:.2f}"
                  f" peak {peak:.2f} (tick before {prior:.2f} a frame)")
    if args.worst:
        for excess, tick, st0, st1 in sorted(all_excess, reverse=True)[:args.worst]:
            print(f"  worst: tick {tick} excess {excess:.2f} {st0} -> {st1}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
