"""A driven vehicle as drawn, frame by frame (the Warthog's frame jumps, 8
December 2026): which of the vehicle, the camera, the driver and the
vehicle's own nodes steps out of line, in which frame, against what.

    python scripts/delta/hogdrawn.py <trace> [--vehicle <hex>] [--events 130.4,230.6]
                                     [--window -3,15] [--from 100] [--top 12] [--frames a:b]

Reads `pose` lines (HALO_DELTA_TIME_TRACE_POSES=3: the drawn root `root=`, its
forward and left `rf=`, the nodes in the root's frame `nodes=`) and `camera`
lines (HALO_DELTA_TIME_TRACE_CAMERA=1: the camera drawn, its position and
forward). The vehicle is --vehicle, or the one the player's cyborg sits in
longest.

The jump of a series at a frame is hogstart.py's: how far the frame's move is
off the move its neighbours' velocities give (game time: tick + phase), in
thousandths (of a world unit for places; of a unit vector, about milliradians,
for directions). Series:

    vehicle          its drawn root in the world
    vehicle fwd      its drawn forward in the world
    camera           the camera's position in the world
    camera fwd       the camera's forward in the world (the world sweeping by)
    veh in cam       the vehicle's root in the camera's frame (what the eye sees
                     of the vehicle against the screen)
    veh fwd in cam   the vehicle's forward in the camera's frame (its turning on
                     the screen)
    driver in veh    the driver's (player's cyborg's) root in the vehicle's frame
    driver nodes     the largest of the driver's nodes in the driver's root frame
    veh nodes        the largest of the vehicle's nodes in its root's frame (wheels,
                     suspension, steering, turret)

Per event window (event + window ticks) the largest jump and its time, against
the 99th percentile over the frames from --from outside every window; then the
largest jumps of the run with their frame, time and series; then the frames
whose step crossed a tick unsplit and ran on past it (the step lines' last
one whole with a phase of 0.001 or more: HALO_DELTA_TIME_PLACE_AFTER_TICK),
with each series' largest and mean jump at them.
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


def norm(a):
    n = math.sqrt(dot(a, a))
    return tuple(x / n for x in a) if n > 1e-12 else a


def read(path, want_nodes):
    poses = defaultdict(dict)
    seats = defaultdict(int)
    cameras = {}
    times = {}
    for line in open(path, encoding="latin-1"):
        if line.startswith("  pose "):
            f = fields(line)
            frame = int(f["frame"])
            rf = vec(f["rf"])
            nodes = None
            if f["index"] in want_nodes or (f.get("def") == "cyborg"):
                nodes = [vec(n) for n in f["nodes"].split(";")] if "nodes" in f else None
            poses[frame][f["index"]] = (vec(f["root"]), rf[:3], rf[3:], f["parent"], int(f["type"]), nodes,
                                        f.get("def", ""))
            if f.get("def") == "cyborg" and f["parent"] != "ffffffff":
                seats[f["parent"]] += 1
            times[frame] = int(f["tick"]) + float(f["phase"])
        elif line.startswith("  camera "):
            f = fields(line)
            if f.get("player", "0") != "0":
                continue
            frame = int(f["frame"])
            cameras[frame] = (vec(f["position"]), vec(f["forward"]), f.get("way", ""))
    return poses, cameras, times, seats


def jumps(series, times):
    """series: frame -> point; per frame (time, jump in thousandths)"""
    frames = sorted(series)
    out = {}
    for k in range(2, len(frames) - 1):
        z, a, b, c = frames[k - 2], frames[k - 1], frames[k], frames[k + 1]
        if not (a == z + 1 and b == a + 1 and c == b + 1):
            continue
        if z not in times or c not in times:
            continue
        tz, t0, t1, t2 = times[z], times[a], times[b], times[c]
        d0, d1, d2 = t0 - tz, t1 - t0, t2 - t1
        if d0 <= 1e-6 or d1 <= 1e-6 or d2 <= 1e-6:
            continue
        v0 = tuple(x / d0 for x in sub(series[a], series[z]))
        v1 = tuple(x / d1 for x in sub(series[b], series[a]))
        v2 = tuple(x / d2 for x in sub(series[c], series[b]))
        expected = tuple((x + y) / 2 for x, y in zip(v0, v2))
        out[b] = (t1, math.dist(v1, expected) * d1 * 1000.0)
    return out


def node_jumps(node_series, times):
    """node_series: frame -> list of points; per frame the largest node jump"""
    count = max((len(v) for v in node_series.values()), default=0)
    best = {}
    for n in range(count):
        one = {f: v[n] for f, v in node_series.items() if len(v) > n}
        for frame, (t, j) in jumps(one, times).items():
            if frame not in best or j > best[frame][1]:
                best[frame] = (t, j, n)
    return {f: (t, j) for f, (t, j, n) in best.items()}, {f: n for f, (t, j, n) in best.items()}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("trace")
    parser.add_argument("--vehicle")
    parser.add_argument("--events", default="")
    parser.add_argument("--window", default="-3,15")
    parser.add_argument("--from", dest="start", type=float, default=100.0)
    parser.add_argument("--to", dest="end", type=float, default=1e9)
    parser.add_argument("--top", type=int, default=12)
    parser.add_argument("--frames", default="")
    parser.add_argument("--series", default="")
    args = parser.parse_args()
    # (the vehicle first, to read its nodes)
    seats = defaultdict(int)
    for line in open(args.trace, encoding="latin-1"):
        if line.startswith("  pose ") and " def=cyborg" in line:
            f = fields(line)
            if f["parent"] != "ffffffff":
                seats[f["parent"]] += 1
    vehicle = args.vehicle or (max(seats, key=seats.get) if seats else None)
    if not vehicle:
        print("no vehicle (the player's cyborg never seated)")
        return 1
    poses, cameras, times, _ = read(args.trace, {vehicle})
    series = defaultdict(dict)
    node_series = defaultdict(dict)
    ways = {}
    for frame in sorted(poses):
        here = poses[frame]
        if vehicle not in here:
            continue
        root, fwd, left, _, _, vnodes, _ = here[vehicle]
        up = cross(fwd, left)
        series["vehicle"][frame] = root
        series["vehicle fwd"][frame] = fwd
        if vnodes:
            node_series["veh nodes"][frame] = vnodes
        if frame in cameras:
            cpos, cfwd, way = cameras[frame]
            ways[frame] = way
            cf = norm(cfwd)
            cl = norm(cross((0.0, 0.0, 1.0), cf))
            cu = cross(cf, cl)
            series["camera"][frame] = cpos
            series["camera fwd"][frame] = cf
            rel = sub(root, cpos)
            series["veh in cam"][frame] = (dot(rel, cf), dot(rel, cl), dot(rel, cu))
            series["veh fwd in cam"][frame] = (dot(fwd, cf), dot(fwd, cl), dot(fwd, cu))
        for key, (r, f2, l2, parent, kind, nodes, name) in here.items():
            if parent == vehicle and kind == 0 and name == "cyborg":
                rel = sub(r, root)
                series["driver in veh"][frame] = (dot(rel, fwd), dot(rel, left), dot(rel, up))
                if nodes:
                    node_series["driver nodes"][frame] = nodes
    all_jumps = {}
    which_node = {}
    for name, s in series.items():
        all_jumps[name] = jumps(s, times)
    for name, s in node_series.items():
        all_jumps[name], which_node[name] = node_jumps(s, times)
    events = [float(e) for e in args.events.split(",") if e]
    lo, hi = (float(v) for v in args.window.split(","))
    order = ["vehicle", "vehicle fwd", "camera", "camera fwd", "veh in cam", "veh fwd in cam",
             "driver in veh", "driver nodes", "veh nodes"]
    names = [n for n in order if n in all_jumps]
    if args.series:
        names = [n for n in names if n in args.series.split(",")]

    def inside(t):
        return any(e + lo <= t <= e + hi for e in events)

    print(f"vehicle {vehicle}; jump in thousandths, events {events}, window {lo:g},{hi:g} ticks")
    print(f"{'series':>16} {'p50':>7} {'p99':>7} {'max':>7}" + "".join(f" {'@' + format(e, 'g'):>15}" for e in events))
    for name in names:
        j = all_jumps[name]
        steady = sorted(v for t, v in j.values() if args.start <= t <= args.end and not inside(t))
        p50 = steady[len(steady) // 2] if steady else float("nan")
        p99 = steady[int(0.99 * (len(steady) - 1))] if steady else float("nan")
        mx = steady[-1] if steady else float("nan")
        cells = []
        for e in events:
            w = [(v, t) for t, v in j.values() if e + lo <= t <= e + hi]
            cells.append(f"{max(w)[0]:7.2f} @{max(w)[1]:7.2f}" if w else f"{'-':>15}")
        print(f"{name:>16} {p50:7.2f} {p99:7.2f} {mx:7.2f}" + "".join(f" {c:>15}" for c in cells))
    if args.top:
        print(f"largest jumps from {args.start:g}, each series:")
        for name in names:
            j = all_jumps[name]
            items = sorted(((v, f, t) for f, (t, v) in j.items() if args.start <= t <= args.end), reverse=True)[:args.top]
            print(f"  {name}: " + ", ".join(
                f"{v:.2f}@{t:.2f}" + (f"(n{which_node[name][f]})" if name in which_node else "") for v, f, t in items))
    # (the frames whose step crossed a tick unsplit, run on past it)
    steps = defaultdict(list)
    for line in open(args.trace, encoding="latin-1"):
        if line.startswith("frame="):
            f = fields(line)
            steps[int(f["frame"])].append((int(f["whole"]), float(f["phase"])))
    unsplit = [fr for fr, s in steps.items() if s and s[-1][0] == 1 and s[-1][1] >= 1e-3 and times.get(fr, 0) >= args.start]
    print(f"unsplit crossing frames from {args.start:g}: {len(unsplit)}")
    if unsplit:
        for name in names:
            vals = [all_jumps[name][fr][1] for fr in unsplit if fr in all_jumps[name]]
            if vals:
                print(f"  {name:>16}: largest {max(vals):7.2f}, mean {sum(vals) / len(vals):7.2f}")
    if args.frames:
        a, b = (float(v) for v in args.frames.split(":"))
        print("frames:")
        for frame in sorted(series["vehicle"]):
            t = times[frame]
            if not a <= t <= b:
                continue
            cells = " ".join(f"{n.split()[0][:3]}{'F' if 'fwd' in n else ''}{'C' if 'cam' in n and n != 'camera' else ''}="
                             f"{all_jumps[n].get(frame, (0, float('nan')))[1]:6.2f}" for n in names)
            v = series["vehicle"][frame]
            print(f"  f{frame} t={t:9.4f} {ways.get(frame, ''):>4} v={v[0]:.4f},{v[1]:.4f},{v[2]:.4f} {cells}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
