"""A driven vehicle's start from rest as drawn (the sixth session's Warthog, 7
December 2026): which of the vehicle, the camera and the riders jumps.

    python scripts/delta/hogstart.py <trace> [--index <vehicle hex>] [--starts 130,300,460]
                                     [--window -5,20] [--frames]

Reads `pose` lines (HALO_DELTA_TIME_TRACE_POSES=3: the drawn root `root=`
and its forward and left `rf=`) and `camera` lines
(HALO_DELTA_TIME_TRACE_CAMERA=1). The vehicle is --index, the one the
player's cyborg sits in longest, or the vehicle whose drawn root travels
furthest; riders are the bipeds whose parent it is.

Per frame and per series, the drawn velocity over game time (tick + phase),
and the jump: how far the frame's move is off the move its neighbours'
velocities give, |v_i - (v_(i-1) + v_(i+1)) / 2| * dt_i, in thousandths of a
world unit (0 for motion smooth across the frame; a one-frame step shows on
it and its neighbours). Series: the vehicle in the world, the camera in the
world, the camera in the vehicle's drawn frame (what the eye sees of the
vehicle against the screen), each rider in the vehicle's frame. Per start
window (ticks start-5 to start+20 by default) the largest jump and its tick,
against the 99th percentile over the frames of steady driving outside the
windows.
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


def vec(text):
    return tuple(float(v) for v in text.split(","))


def sub(a, b):
    return tuple(x - y for x, y in zip(a, b))


def dot(a, b):
    return sum(x * y for x, y in zip(a, b))


def cross(a, b):
    return (a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0])


def read(path):
    poses = defaultdict(dict)   # frame -> index -> (root, forward, left, parent, type)
    seats = defaultdict(int)    # vehicle -> frames the player's cyborg sat in it
    cameras = {}
    times = {}
    for line in open(path, encoding="latin-1"):
        if line.startswith("  pose "):
            f = fields(line)
            frame = int(f["frame"])
            rf = vec(f["rf"])
            poses[frame][f["index"]] = (vec(f["root"]), rf[:3], rf[3:], f["parent"], int(f["type"]))
            if f.get("def") == "cyborg" and f["parent"] != "ffffffff":
                seats[f["parent"]] += 1
            times[frame] = int(f["tick"]) + float(f["phase"])
        elif line.startswith("  camera "):
            f = fields(line)
            if f.get("player", "0") != "0":
                continue
            frame = int(f["frame"])
            cameras[frame] = vec(f["position"])
            times[frame] = int(f["tick"]) + float(f["phase"])
    return poses, cameras, times, seats


def jumps(series, times):
    """series: frame -> point; per frame (time, jump in thousandths)"""
    frames = sorted(series)
    out = {}
    for k in range(1, len(frames) - 1):
        a, b, c = frames[k - 1], frames[k], frames[k + 1]
        if b != a + 1 or c != b + 1:
            continue
        t0, t1, t2 = times[a], times[b], times[c]
        d1, d2 = t1 - t0, t2 - t1
        if d1 <= 1e-6 or d2 <= 1e-6:
            continue
        if k < 2 or frames[k - 2] != a - 1:
            continue
        tz = times[frames[k - 2]]
        d0 = t0 - tz
        if d0 <= 1e-6:
            continue
        v0 = tuple(x / d0 for x in sub(series[a], series[frames[k - 2]]))
        v1 = tuple(x / d1 for x in sub(series[b], series[a]))
        v2 = tuple(x / d2 for x in sub(series[c], series[b]))
        expected = tuple((x + z) / 2 for x, z in zip(v0, v2))
        out[b] = (t1, math.dist(v1, expected) * d1 * 1000.0)
    return out


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("trace")
    parser.add_argument("--index")
    parser.add_argument("--starts", default="130,300,460")
    parser.add_argument("--window", default="-5,20")
    parser.add_argument("--frames", action="store_true")
    args = parser.parse_args()
    poses, cameras, times, seats = read(args.trace)
    if not poses:
        print("no pose lines")
        return 1
    index = args.index
    if not index and seats:
        index = max(seats, key=seats.get)
    if not index:
        travel = defaultdict(float)
        last = {}
        for frame in sorted(poses):
            for key, (root, _, _, parent, kind) in poses[frame].items():
                if kind != 1 or parent != "ffffffff":
                    continue
                if key in last:
                    travel[key] += math.dist(root, last[key])
                last[key] = root
        if not travel:
            print("no vehicle")
            return 1
        index = max(travel, key=travel.get)
    series = defaultdict(dict)
    for frame in sorted(poses):
        if index not in poses[frame]:
            continue
        root, fwd, left, _, _ = poses[frame][index]
        up = cross(fwd, left)
        series["vehicle"][frame] = root
        if frame in cameras:
            series["camera"][frame] = cameras[frame]
            rel = sub(cameras[frame], root)
            series["camera in vehicle"][frame] = (dot(rel, fwd), dot(rel, left), dot(rel, up))
        for key, (r, _, _, parent, kind) in poses[frame].items():
            if parent == index and kind == 0:
                rel = sub(r, root)
                series[f"rider {key} in vehicle"][frame] = (dot(rel, fwd), dot(rel, left), dot(rel, up))
    starts = [int(s) for s in args.starts.split(",") if s]
    lo, hi = (int(v) for v in args.window.split(","))
    print(f"vehicle {index}; jump = a frame's move off its neighbours' velocities, thousandths of a unit")
    header = f"{'series':>28} {'steady p99':>10}" + "".join(f" {'start ' + str(s):>16}" for s in starts)
    print(header)
    for name in sorted(series, key=lambda n: (not n.startswith("vehicle"), not n.startswith("camera"), n)):
        j = jumps(series[name], times)
        steady = sorted(v for t, v in j.values()
                        if not any(s + lo <= t <= s + hi for s in starts) and t > starts[0] - 40)
        p99 = steady[int(0.99 * (len(steady) - 1))] if steady else float("nan")
        cells = []
        for s in starts:
            inside = [(v, t) for t, v in j.values() if s + lo <= t <= s + hi]
            if inside:
                v, t = max(inside)
                cells.append(f"{v:8.2f} @{t:7.2f}")
            else:
                cells.append(f"{'-':>16}")
        print(f"{name:>28} {p99:10.2f}" + "".join(f" {c:>16}" for c in cells))
    if args.frames:
        jv = jumps(series["vehicle"], times)
        jc = jumps(series["camera"], times)
        jr = jumps(series["camera in vehicle"], times)
        for s in starts:
            print(f"start {s}:")
            for frame in sorted(series["vehicle"]):
                t = times[frame]
                if s + lo <= t <= s + hi:
                    how = ""
                    print(f"  frame {frame} t={t:8.3f} veh={series['vehicle'][frame][0]:.4f},{series['vehicle'][frame][1]:.4f}"
                          f" jump veh {jv.get(frame, (0, float('nan')))[1]:7.2f}"
                          f" cam {jc.get(frame, (0, float('nan')))[1]:7.2f}"
                          f" cam-in-veh {jr.get(frame, (0, float('nan')))[1]:7.2f}{how}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
