"""The first-person weapon's drawn frame-to-frame jump (the shotgun's reload from
empty, 8 December 2026), from a delta time trace's `fp` lines
(HALO_DELTA_TIME_TRACE_FP=1: the drawn nodes in the camera's frame) or the old
path's.

    python scripts/delta/fpjump.py <trace> [--from T] [--to T] [--series T0:T1] [--events]

Per drawn frame and node: the velocity (move since the frame before over the game
time between them, in units a tick) and the jump, the second difference: how far
the frame's move is off the move its neighbours' velocities give
(|p[i] - p[i-1] - v_avg * dt_i|, v_avg the mean of the moves before and after by
game time), the largest over the nodes, thousandths of a unit. Game time is the
tick plus the phase, so a fixed rate's frames and a clock-paced run's compare.

`--events` lists each change of the tick's state (`st=`), with the largest jump
from 2 ticks before to 3 ticks after it and the 99th percentile of the jump over
the whole run (crossings and not); `--series T0:T1` prints every frame in that
range (tick, phase, state, ahead's guess, the largest node move and jump).
"""
import argparse
import math
import sys


def fields(line):
    out = {}
    for item in line.split():
        if "=" in item:
            k, v = item.split("=", 1)
            out[k] = v
    return out


def read(path):
    frames = []
    for line in open(path, encoding="latin-1"):
        if not line.startswith("  fp "):
            continue
        f = fields(line)
        nodes = []
        for part in f["nodes"].split(";"):
            x, y, z = part.split(",")
            nodes.append((float(x), float(y), float(z)))
        tick = int(f["tick"])
        phase = float(f.get("phase", "0"))
        frames.append({
            "frame": int(f["frame"]), "tick": tick, "phase": phase, "t": tick + phase,
            "nodes": nodes, "st": f.get("st", "-"), "ah": f.get("ah", "-"), "ip": f.get("ip", "-"),
        })
    return frames


def pct(values, p):
    if not values:
        return float("nan")
    v = sorted(values)
    return v[min(len(v) - 1, int(round(p * (len(v) - 1))))]


def jumps(frames):
    n = len(frames)
    move = [None] * n
    jump = [None] * n
    for i in range(1, n - 1):
        a, b, c = frames[i - 1], frames[i], frames[i + 1]
        if len(a["nodes"]) != len(b["nodes"]) or len(b["nodes"]) != len(c["nodes"]):
            continue
        dt0 = b["t"] - a["t"]
        dt1 = c["t"] - b["t"]
        if dt0 <= 1e-6 or dt1 <= 1e-6:
            continue
        worst = 0.0
        largest = 0.0
        for pa, pb, pc in zip(a["nodes"], b["nodes"], c["nodes"]):
            d0 = [pb[k] - pa[k] for k in range(3)]
            d1 = [pc[k] - pb[k] for k in range(3)]
            v = [(d0[k] + d1[k]) / (dt0 + dt1) for k in range(3)]
            off = math.sqrt(sum((d0[k] - v[k] * dt0) ** 2 for k in range(3)))
            worst = max(worst, off)
            largest = max(largest, math.sqrt(sum(x * x for x in d0)))
        jump[i] = worst * 1000.0
        move[i] = largest * 1000.0
    return move, jump


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("trace")
    parser.add_argument("--from", dest="start", type=int, default=0)
    parser.add_argument("--to", dest="end", type=int, default=10 ** 9)
    parser.add_argument("--series", default="")
    parser.add_argument("--events", action="store_true")
    args = parser.parse_args()
    frames = [f for f in read(args.trace) if args.start <= f["tick"] <= args.end]
    if len(frames) < 3:
        print("no fp lines")
        return 1
    move, jump = jumps(frames)
    valid = [j for j in jump if j is not None]
    print(f"frames {len(frames)}; jump p50 {pct(valid, .5):.2f} p99 {pct(valid, .99):.2f} max {max(valid):.2f}")
    if args.events:
        for i in range(1, len(frames)):
            s0 = frames[i - 1]["st"].split(":")
            s1 = frames[i]["st"].split(":")
            if s0[:2] == s1[:2] and int(s1[2]) >= int(s0[2]):
                continue
            tick = frames[i]["tick"]
            window = [(jump[j], j) for j in range(len(frames))
                      if tick - 2 <= frames[j]["tick"] <= tick + 3 and jump[j] is not None]
            if not window:
                continue
            peak, j = max(window)
            print(f"  tick {tick}: {frames[i - 1]['st']} -> {frames[i]['st']} (ahead drew {frames[i - 1]['ah']})"
                  f" largest jump {peak:.2f} at {frames[j]['tick']}+{frames[j]['phase']:.3f}")
    if args.series:
        t0, t1 = (int(v) for v in args.series.split(":"))
        for i, f in enumerate(frames):
            if t0 <= f["tick"] <= t1:
                m = f"{move[i]:7.2f}" if move[i] is not None else "      -"
                j = f"{jump[i]:7.2f}" if jump[i] is not None else "      -"
                print(f"  {f['frame']:6d} {f['tick']:5d}+{f['phase']:.3f} st={f['st']:>9} ip={f['ip']:>5}"
                      f" ah={f['ah']:>10} move {m} jump {j}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
