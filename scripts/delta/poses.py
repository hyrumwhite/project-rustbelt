"""The animation system's measures from a delta time trace's drawn poses
(HALO_DELTA_TIME_TRACE_POSES / HALO_DELTA_TIME_TRACE_FP, delta_time.c).

    python scripts/delta/poses.py <trace> [--fp] [--index <object index hex>] [--from T] [--to T]
                                  [--bound <world units>] [--moving <world units>]

For the first-person weapon (--fp: its nodes in the camera's frame) or each
traced object (its nodes in its drawn root node's frame; --index for one):
per frame the largest move of a node since the frame before, `d`. Frames are
"crossing" when the tick changed since the frame before, "within" otherwise.
A pose drawn a tick behind or held to the tick moves on the crossing frames
alone (a 30 Hz seam): the ratio of the mean move at crossing frames to that
within ticks is near 1 when the motion is spread over the frames. Frames
moving more than --bound are pops. The lag at a phase of 0 (pose lines'
lag=, the drawn pose's distance from the tick's) is 0 when the pose is
current. Only frames where something moves (d > --moving) count in the means.
"""
import argparse
import math
import sys
from collections import defaultdict


def parse_nodes(text):
    out = []
    for part in text.split(";"):
        x, y, z = part.split(",")
        out.append((float(x), float(y), float(z)))
    return out


def fields(line):
    out = {}
    for item in line.split():
        if "=" in item:
            k, v = item.split("=", 1)
            out[k] = v
    return out


def series(path, fp, index, start, end):
    by_object = defaultdict(list)
    for line in open(path, encoding="latin-1"):
        if fp and line.startswith("  fp "):
            f = fields(line)
            key = "fp"
        elif not fp and line.startswith("  pose "):
            f = fields(line)
            key = f["index"]
            if index and key != index:
                continue
        else:
            continue
        tick = int(f["tick"])
        if tick < start or tick > end:
            continue
        by_object[key].append((int(f["frame"]), tick, float(f["phase"]), parse_nodes(f["nodes"]),
                               float(f.get("lag", "nan")), f.get("how", "")))
    return by_object


def measure(frames, bound, moving):
    crossing, within = [], []
    pops = 0
    pop_frames = []
    lags0 = []
    hows = defaultdict(int)
    for i in range(1, len(frames)):
        f0, t0, _, n0, _, _ = frames[i - 1]
        f1, t1, ph1, n1, lag1, how1 = frames[i]
        hows[how1] += 1
        if abs(ph1) < 1e-6 and not math.isnan(lag1):
            lags0.append(lag1)
        if f1 != f0 + 1 or len(n0) != len(n1):
            continue
        d = max(math.dist(a, b) for a, b in zip(n0, n1))
        if d > bound:
            pops += 1
            pop_frames.append((f1, t1, round(d, 4)))
        if d <= moving:
            continue
        (crossing if t1 != t0 else within).append(d)
    return crossing, within, pops, pop_frames, lags0, hows


def mean(v):
    return sum(v) / len(v) if v else float("nan")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("trace")
    parser.add_argument("--fp", action="store_true")
    parser.add_argument("--index")
    parser.add_argument("--from", dest="start", type=int, default=0)
    parser.add_argument("--to", dest="end", type=int, default=10 ** 9)
    parser.add_argument("--bound", type=float, default=0.03)
    parser.add_argument("--moving", type=float, default=1e-4)
    parser.add_argument("--show-pops", type=int, default=0)
    args = parser.parse_args()
    data = series(args.trace, args.fp, args.index, args.start, args.end)
    if not data:
        print("no pose lines")
        return 1
    for key, frames in sorted(data.items(), key=lambda kv: -len(kv[1])):
        crossing, within, pops, pop_frames, lags0, hows = measure(frames, args.bound, args.moving)
        if not crossing and not within:
            continue
        ratio = mean(crossing) / mean(within) if within else float("nan")
        lag = f" lag at phase 0: max {max(lags0):.6f} over {len(lags0)}" if lags0 else ""
        how = ",".join(f"{k}:{v}" for k, v in sorted(hows.items()))
        print(f"{key}: frames {len(frames)} moving {len(crossing) + len(within)}; mean move crossing {mean(crossing):.5f}"
              f" within {mean(within):.5f} ratio {ratio:.2f}; pops over {args.bound} {pops}{lag}; drawn {how}")
        for p in pop_frames[:args.show_pops]:
            print("   pop frame/tick/d", p)
    return 0


if __name__ == "__main__":
    sys.exit(main())
