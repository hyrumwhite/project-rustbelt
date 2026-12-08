"""Seats taken and left, as drawn (hogseat.sh, 8 December 2026): whether a
biped's drawn root jumps when it gets into or out of a vehicle.

    python scripts/delta/hogseat.py <trace> [--vehicle <hex>] [--window -5,30] [--from 1380]

Reads `pose` lines (HALO_DELTA_TIME_TRACE_POSES=3) as hogstart.py does. The
vehicle is --vehicle, or the one the player's cyborg sits in longest. For each
biped that is ever seated in it, each change of its parent (a seat's entry or
exit: the tick of the first frame with the new parent) and, in the window
around it (default 5 ticks before to 30 after), the largest jump of its drawn
root in the world, against that biped's 99th percentile in the world over the
frames outside every window (from --from). The jump is hogstart.py's: how far
a frame's move is off the move its neighbours' velocities give, thousandths
of a world unit. While seated, the same in the vehicle's frame is shown too.
"""
import argparse
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import hogstart  # noqa: E402


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("trace")
    parser.add_argument("--vehicle")
    parser.add_argument("--window", default="-5,30")
    parser.add_argument("--from", dest="start", type=float, default=1380.0)
    args = parser.parse_args()
    poses, _, times, seats = hogstart.read(args.trace)
    if not poses:
        print("no pose lines")
        return 1
    vehicle = args.vehicle or (max(seats, key=seats.get) if seats else None)
    if not vehicle:
        print("no vehicle")
        return 1
    lo, hi = (int(v) for v in args.window.split(","))
    world = {}
    seated = {}
    parents = {}
    names = {}
    for line in open(args.trace, encoding="latin-1"):
        if line.startswith("  pose ") and " type=0 " in line:
            f = hogstart.fields(line)
            names[f["index"]] = f.get("def", "?")
    for frame in sorted(poses):
        here = poses[frame]
        for key, (root, _, _, parent, kind) in here.items():
            if kind != 0:
                continue
            world.setdefault(key, {})[frame] = root
            parents.setdefault(key, []).append((frame, parent))
            if parent == vehicle and vehicle in here:
                vroot, fwd, left, _, _ = here[vehicle]
                up = hogstart.cross(fwd, left)
                rel = hogstart.sub(root, vroot)
                seated.setdefault(key, {})[frame] = (hogstart.dot(rel, fwd), hogstart.dot(rel, left), hogstart.dot(rel, up))
    print(f"vehicle {vehicle}; jump in thousandths of a unit, window {lo},{hi} ticks about each change of parent")
    for key in sorted(world):
        if not any(p == vehicle for _, p in parents[key]):
            continue
        changes = []
        last = None
        for frame, parent in parents[key]:
            if last is not None and parent != last:
                changes.append((times[frame], last, parent))
            last = parent
        jw = hogstart.jumps(world[key], times)
        js = hogstart.jumps(seated.get(key, {}), times)
        steady = sorted(v for t, v in jw.values()
                        if t >= args.start and not any(c + lo <= t <= c + hi for c, _, _ in changes))
        p99 = steady[int(0.99 * (len(steady) - 1))] if steady else float("nan")
        print(f"{key} ({names.get(key, '?')}): world steady p99 {p99:.2f}")
        for t, old, new in changes:
            if t < args.start:
                continue
            what = "in" if new == vehicle else ("out" if old == vehicle else "parent")
            inside = [(v, u) for u, v in jw.values() if t + lo <= u <= t + hi]
            seat = [(v, u) for u, v in js.values() if t + lo <= u <= t + hi]
            cell = f"world {max(inside)[0]:7.2f} @{max(inside)[1]:8.2f}" if inside else "world -"
            cell2 = f"  in vehicle {max(seat)[0]:7.2f} @{max(seat)[1]:8.2f}" if seat else ""
            print(f"    {what:>3} at {t:8.2f}: {cell}{cell2}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
