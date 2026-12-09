"""The Warthog through the viewer, frame by frame against the WALL CLOCK
(hogplay.sh's run, the playtest of 9 December 2026): what the eye saw at each
of the viewer's frames, and what each game frame cost.

    python scripts/delta/hogplay.py <out> [--events 1400.37,1490.61,...] [--window -0.5,2]
                                    [--top 15] [--show a:b] [--bound 20]

Reads <out>/viewer_trace.txt (V lines: the viewer's time in microseconds, the
game frame shown, its tick, the camera and the nearest vehicle's root as
received), <out>/game_trace.txt (G lines: each game frame's index, tick and
fraction, its end on the same clock) and, when there, <out>/trace.txt (the
delta trace's step lines: the step s of each frame).

Series per viewer frame, their jump in thousandths (of a world unit for
places, of a unit vector for directions): a frame's move off the move its
neighbours' velocities give, the velocities taken by the VIEWER's time (what
the eye sees), and the same by the game time shown ("game" columns):

    camera       the camera's position (the world sweeping by)
    cam fwd      the camera's forward
    veh in cam   the vehicle's root in the camera's frame

and per viewer frame the game frames it stepped (0 a repeat, 2 or more a
skipped one), the game time it stepped against its own interval (`rate`, 1 is
even), the game frame's own interval (end to end) and step s.
"""
import argparse
import bisect
import math
import os
import re
import statistics
import sys


def sub(a, b):
    return tuple(x - y for x, y in zip(a, b))


def dot(a, b):
    return sum(x * y for x, y in zip(a, b))


def cross(a, b):
    return (a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0])


def norm(a):
    n = math.sqrt(dot(a, a))
    return tuple(x / n for x in a) if n > 1e-12 else a


def read_viewer(path):
    rows = []
    for line in open(path):
        p = line.split()
        if not p or p[0] != "V":
            continue
        t = int(p[1]) / 1e6
        g = int(p[2])
        cam = tuple(float(v) for v in p[5:8])
        fwd = tuple(float(v) for v in p[9:12])
        veh = None
        if "veh" in p:
            k = p.index("veh")
            if p[k + 1] != "none":
                veh = (p[k + 1], tuple(float(v) for v in p[k + 2:k + 5]))
        rows.append(dict(t=t, g=g, tick=int(p[3]), cam=cam, fwd=fwd, veh=veh))
    return rows


def read_game(path):
    frames = {}
    for line in open(path):
        p = line.split()
        if not p or p[0] != "G":
            continue
        g = int(p[1])
        end = int(p[p.index("end") + 1]) / 1e6
        frames[g] = dict(tick=int(p[2]), fraction=float(p[3]), end=end,
                         wait=int(p[p.index("wait") + 1]) / 1e3, late=int(p[-1]),
                         lead=int(p[p.index("lead") + 1]) / 1e3, look=int(p[p.index("interval") + 1]) / 1e3)
    order = sorted(frames)
    for a, b in zip(order, order[1:]):
        frames[b]["interval"] = (frames[b]["end"] - frames[a]["end"]) * 1e3
    return frames


def read_steps(path):
    """(tick + phase rounded to 4 places) -> (the frame's summed s, its wall time)"""
    steps = {}
    if not os.path.exists(path):
        return steps
    total = 0.0
    frame = None
    for line in open(path, encoding="latin-1"):
        if not line.startswith("frame="):
            continue
        m = re.match(r"frame=(\d+) tick=(\d+) s=(\S+) .*?whole=(\d) phase=(\S+) time=(\S+)", line)
        if not m:
            continue
        f, tick, s, whole, phase, wall = m.groups()
        if f != frame:
            total = 0.0
            frame = f
        total += float(s)
        key = round(int(tick) + float(phase), 4)
        steps[key] = (total, float(wall))
    return steps


def jumps(times, series):
    """per index k the jump of series[k] by the times given (thousandths)"""
    out = [None] * len(series)
    for k in range(2, len(series) - 1):
        tz, ta, tb, tc = times[k - 2], times[k - 1], times[k], times[k + 1]
        z, a, b, c = series[k - 2], series[k - 1], series[k], series[k + 1]
        if None in (z, a, b, c):
            continue
        d0, d1, d2 = ta - tz, tb - ta, tc - tb
        if d0 <= 1e-9 or d1 <= 1e-9 or d2 <= 1e-9:
            continue
        v0 = tuple(x / d0 for x in sub(a, z))
        v2 = tuple(x / d2 for x in sub(c, b))
        expected = tuple((x + y) / 2 for x, y in zip(v0, v2))
        moved = sub(b, a)
        out[k] = math.dist(moved, tuple(x * d1 for x in expected)) * 1000.0
    return out


def pct(values, q):
    values = sorted(v for v in values if v is not None)
    if not values:
        return float("nan")
    return values[min(len(values) - 1, int(q * len(values)))]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("out")
    ap.add_argument("--events", default="1400.37,1490.61,1550.29,1640.83,1700.43,1790.52,1850.21,1940.66,"
                    "2000.37,2090.61,2150.29,2240.83,2300.43,2390.52")
    ap.add_argument("--window", default="-0.5,2.0")
    ap.add_argument("--keys", type=int, default=0,
                    help="hogplay.sh's KEYS: the events at the viewer's frames (V lines) KEYS + 270/450 steps")
    ap.add_argument("--from", dest="start", type=float, default=1390.0)
    ap.add_argument("--top", type=int, default=15)
    ap.add_argument("--show", default="")
    ap.add_argument("--bound", type=float, default=20.0)
    args = ap.parse_args()
    viewer = read_viewer(os.path.join(args.out, "viewer_trace.txt"))
    game = read_game(os.path.join(args.out, "game_trace.txt"))
    steps = read_steps(os.path.join(args.out, "trace.txt"))
    # (KEYS: the presses and releases by the viewer's own frames, the V line of that ordinal)
    key_walls = []
    if args.keys:
        for n in range(6):
            for f in (args.keys + 450 * n, args.keys + 450 * n + 270):
                if f - 1 < len(viewer):
                    key_walls.append(viewer[f - 1]["t"])
    rows = []
    for v in viewer:
        g = game.get(v["g"])
        if not g:
            continue
        gt = g["tick"] + g["fraction"]
        if gt < args.start:
            continue
        v["gt"] = gt
        v["gi"] = g.get("interval")
        st = steps.get(round(gt, 4))
        v["s"] = st[0] if st else None
        rows.append(v)
    if len(rows) < 10:
        print("too few frames")
        return 1
    vt = [r["t"] for r in rows]
    gtimes = [r["gt"] / 30.0 for r in rows]
    cam = [r["cam"] for r in rows]
    cf = [norm(r["fwd"]) for r in rows]
    vic = []
    for r, f in zip(rows, cf):
        if not r["veh"]:
            vic.append(None)
            continue
        left = norm(cross((0.0, 0.0, 1.0), f))
        up = cross(f, left)
        rel = sub(r["veh"][1], r["cam"])
        vic.append((dot(rel, f), dot(rel, left), dot(rel, up)))
    series = {"camera": cam, "cam fwd": cf, "veh in cam": vic}
    by_wall = {k: jumps(vt, s) for k, s in series.items()}
    # (by the game time shown: repeats have no game time step and are left out)
    by_game = {k: jumps(gtimes, s) for k, s in series.items()}
    for k, r in enumerate(rows):
        r["stepped"] = r["g"] - rows[k - 1]["g"] if k else 1
        r["dv"] = (r["t"] - rows[k - 1]["t"]) * 1e3 if k else None
        r["dg"] = (r["gt"] - rows[k - 1]["gt"]) / 30.0 * 1e3 if k else None
        for name in series:
            r["w " + name] = by_wall[name][k]
            r["g " + name] = by_game[name][k]
    events = [float(e) for e in args.events.split(",") if e]
    lo, hi = (float(x) for x in args.window.split(","))
    # the wall time at which the game time shown first reached each event
    event_wall = []
    for e in events:
        k = next((k for k, r in enumerate(rows) if r["gt"] >= e), None)
        event_wall.append(rows[k]["t"] if k is not None else None)
    if key_walls:
        event_wall = key_walls
        events = []
        for w in key_walls:
            k = next((k for k, r in enumerate(rows) if r["t"] >= w), len(rows) - 1)
            events.append(rows[k]["gt"])

    def in_windows(t):
        return any(w is not None and w + lo <= t <= w + hi for w in event_wall)

    dvs = [r["dv"] for r in rows if r["dv"] is not None]
    gis = [r["gi"] for r in rows if r["gi"] is not None]
    print(f"{len(rows)} viewer frames from tick {args.start}: viewer interval p50 {pct(dvs, .5):.2f} "
          f"p99 {pct(dvs, .99):.2f} max {max(dvs):.2f} ms; shown game frames' interval p50 {pct(gis, .5):.2f} "
          f"p99 {pct(gis, .99):.2f} max {max(gis):.2f} ms")
    rep = sum(1 for r in rows if r["stepped"] == 0)
    skip = sum(1 for r in rows if r["stepped"] >= 2)
    print(f"repeats {rep}, skips {skip} (of {len(rows)})")
    # (the overlay's pacing off: a frame whose lead was the viewer's interval or more ran unpaced)
    paced = [g for k, g in sorted(game.items()) if g["tick"] + g["fraction"] >= args.start]
    unpaced = sum(1 for g in paced if g["look"] and g["lead"] >= g["look"])
    uneven = [abs(r["dg"] - r["dv"]) for r in rows if r["dv"] is not None]
    print(f"unpaced game frames (lead over the viewer's interval) {unpaced} of {len(paced)}; viewer frames whose game "
          f"time stepped off their own interval by over 3 ms: {sum(1 for u in uneven if u > 3)} (largest {max(uneven):.1f} ms)")
    allg = sorted(game.items())
    gall = [g["interval"] for k, g in allg if "interval" in g and g["tick"] + g["fraction"] >= args.start]
    print(f"all game frames from then: {len(gall)}, interval p50 {pct(gall, .5):.2f} p99 {pct(gall, .99):.2f} "
          f"max {max(gall):.2f} ms; over 20 ms: {sum(1 for x in gall if x > 20)}")
    names = list(series)
    head = "steady p99 (outside the windows):"
    for name in names:
        w = [r["w " + name] for r in rows if not in_windows(r["t"])]
        g = [r["g " + name] for r in rows if not in_windows(r["t"])]
        head += f"  {name} wall {pct(w, .99):.1f} game {pct(g, .99):.1f}"
    print(head)
    print("\nper event: the largest jump in the window (wall / game), its time after the event (s), "
          "and the longest viewer and game intervals in the window")
    for e, w in zip(events, event_wall):
        if w is None:
            continue
        win = [r for r in rows if w + lo <= r["t"] <= w + hi]
        line = f"  {e:8.2f}"
        for name in names:
            best = max(win, key=lambda r: r["w " + name] or 0)
            bg = max((r["g " + name] or 0) for r in win)
            line += f" | {name} {best['w ' + name] or 0:6.1f}/{bg:6.1f} @{best['t'] - w:+.2f}"
        mv = max(win, key=lambda r: r["dv"] or 0)
        mg = max(win, key=lambda r: r["gi"] or 0)
        line += f" | dv {mv['dv']:.1f}@{mv['t'] - w:+.2f} gi {mg['gi']:.1f}@{mg['t'] - w:+.2f}"
        line += f" rep {sum(1 for r in win if r['stepped'] == 0)} skip {sum(1 for r in win if r['stepped'] >= 2)}"
        print(line)
    print(f"\ntop {args.top} camera jumps by the wall clock:")
    order = sorted((k for k in range(len(rows)) if rows[k]["w camera"] is not None),
                   key=lambda k: -rows[k]["w camera"])
    # (the game's long frames, frame_parts.txt's F lines: their clock and work, the longest section)
    hitches = []
    parts_path = os.path.join(args.out, "frame_parts.txt")
    if os.path.exists(parts_path):
        for line in open(parts_path):
            p = line.split()
            if p and p[0] == "F":
                sections = p[p.index("|") + 1:] if "|" in p else []
                # (the innermost: "steps" holds the steps, "step.whole" a tick's calls)
                pairs = [(float(sections[i + 1].split("/")[0]), sections[i]) for i in range(0, len(sections) - 1, 2)
                         if sections[i] not in ("steps", "step.whole", "step.between")]
                top = max(pairs) if pairs else (0.0, "-")
                hitches.append((int(p[1]) / 1e6, float(p[6]), top))
    for k in order[:args.top]:
        r = rows[k]
        near = min(((r["t"] - w, e) for e, w in zip(events, event_wall) if w is not None),
                   key=lambda x: abs(x[0]), default=(0.0, "-"))
        # (the vehicle's speed, world units a second, by the wall clock over the 10 frames before)
        a = rows[max(0, k - 10)]
        speed = math.dist(r["veh"][1], a["veh"][1]) / max(r["t"] - a["t"], 1e-6) if r["veh"] and a["veh"] else 0.0
        hitch = min(((h[0] - r["t"], h) for h in hitches if -0.15 <= h[0] - r["t"] <= 0.05), key=lambda x: abs(x[0]),
                    default=None)
        hitch_text = f"; game frame of {hitch[1][1]:.1f} ms work {hitch[0] * 1e3:+.0f} ms ({hitch[1][2][1]} {hitch[1][2][0]:.1f})"             if hitch else ""
        print(f"  tick {r['gt']:9.3f} game frame {r['g']} cam {r['w camera']:6.1f} (game {r['g camera'] or 0:6.1f}) "
              f"veh {r['w veh in cam'] or 0:6.1f} stepped {r['stepped']} dv {r['dv']:.2f} dg {r['dg']:.2f} "
              f"gi {r['gi'] or 0:.2f} s {r['s'] or 0:.3f} speed {speed:.1f}  ({near[0]:+.2f} s from {near[1]}){hitch_text}")
    if args.show:
        a, b = (float(x) for x in args.show.split(":"))
        print("\nframes:")
        print("  tick       g      stepped dv     dg     gi     s      cam(w)  cam(g)  fwd(w)  veh(w)  veh(g)  speed")
        for k, r in enumerate(rows):
            if a <= r["gt"] <= b:
                sp = math.dist(r["cam"], rows[k - 1]["cam"]) / max(r["dv"] or 1, 1e-6) if k else 0
                f = lambda x: f"{x:7.1f}" if x is not None else "      -"
                print(f"  {r['gt']:9.3f} {r['g']:6d} {r['stepped']:2d} {r['dv'] or 0:6.2f} {r['dg'] or 0:6.2f} "
                      f"{r['gi'] or 0:6.2f} {r['s'] or 0:6.3f} {f(r['w camera'])} {f(r['g camera'])} "
                      f"{f(r['w cam fwd'])} {f(r['w veh in cam'])} {f(r['g veh in cam'])} {sp:6.2f}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
