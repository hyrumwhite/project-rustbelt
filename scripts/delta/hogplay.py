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


def f9_note_clocks(out):
    """the clocks of the F9 notes (in the folder above a play trace's) whose `play trace:` line names it"""
    name = os.path.basename(os.path.normpath(out))
    clocks = []
    parent = os.path.dirname(os.path.normpath(out))
    for entry in os.listdir(parent):
        if not entry.endswith(".txt"):
            continue
        try:
            for line in open(os.path.join(parent, entry), encoding="utf-8", errors="replace"):
                if line.startswith("play trace:") and name in line:
                    clocks.append(int(line.rsplit("clock", 1)[1].strip()))
                    break
        except OSError:
            pass
    return sorted(clocks)


def read_inputs(path):
    """per V line in order: the input field (overlay.rs, since 9 December 2026) as (active, keys 'WSAD' bits, mouse
    x, y, pad left x, left y, left trigger, right trigger), or None"""
    out = []
    for line in open(path):
        p = line.split()
        if not p or p[0] != "V":
            continue
        if "in" in p[-12:]:
            k = len(p) - 1 - p[::-1].index("in")
            if k + 8 < len(p) and p[k + 1] != "-":
                try:
                    out.append((int(p[k + 1]), p[k + 2], int(p[k + 3]), int(p[k + 4]), int(p[k + 5]), int(p[k + 6]),
                                int(p[k + 7]), int(p[k + 8])))
                    continue
                except (ValueError, IndexError):
                    pass
        out.append(None)
    return out


def read_cpu(path):
    """the viewer's main frames (M: end, ms) and render frames (R: end, work ms, wait ms)"""
    main, render = [], []
    if not os.path.exists(path):
        return main, render
    for line in open(path):
        p = line.split()
        if len(p) >= 3 and p[0] == "M":
            main.append((int(p[1]) / 1e6, int(p[2]) / 1e3))
        elif len(p) >= 5 and p[0] == "R":
            render.append((int(p[1]) / 1e6, int(p[2]) / 1e3, int(p[4]) / 1e3))
    return main, render


def read_nodes(path):
    """clock (s) -> {object index: (kind, [node positions in the vehicle's frame])} (overlay.rs `.nodes`)"""
    frames = {}
    if not os.path.exists(path):
        return frames
    for line in open(path):
        parts = line.split("|")
        head = parts[0].split()
        if not head or head[0] != "N":
            continue
        objects = {}
        for part in parts[1:]:
            p = part.split()
            n = int(p[2])
            values = [float(v) for v in p[3:3 + 3 * n]]
            objects[p[0]] = (int(p[1]), [tuple(values[3 * i:3 * i + 3]) for i in range(n)])
        frames[int(head[1]) / 1e6] = objects
    return frames


def f9_mode(args):
    """a play session's F9 bursts: what the frames did in the seconds before each burst's first press"""
    out = args.out
    clocks = f9_note_clocks(out) if args.f9 == "notes" else [int(c) for c in args.f9.split(",") if c]
    clocks = [c / 1e6 for c in clocks]
    viewer_path = os.path.join(out, "viewer_trace.txt")
    viewer = read_viewer(viewer_path)
    inputs = read_inputs(viewer_path)
    game = read_game(os.path.join(out, "game_trace.txt"))
    main_frames, render_frames = read_cpu(viewer_path + ".cpu")
    nodes = read_nodes(viewer_path + ".nodes")
    rows = []
    for v, i in zip(viewer, inputs):
        g = game.get(v["g"])
        if not g:
            continue
        v["gt"] = g["tick"] + g["fraction"]
        v["G"] = g
        v["input"] = i
        rows.append(v)
    vt = [r["t"] for r in rows]
    cams = [r["cam"] for r in rows]
    vehs = [r["veh"][1] if r["veh"] else None for r in rows]
    vic = []
    for r in rows:
        f = norm(r["fwd"])
        if not r["veh"]:
            vic.append(None)
            continue
        left = norm(cross((0.0, 0.0, 1.0), f))
        up = cross(f, left)
        rel = sub(r["veh"][1], r["cam"])
        vic.append((dot(rel, f), dot(rel, left), dot(rel, up)))
    cam_j, veh_j, vic_j = jumps(vt, cams), jumps(vt, vehs), jumps(vt, vic)
    # (the vehicle's nodes and its riders', in its frame: the largest node's jump by the wall clock)
    node_j = [(None, None)] * len(rows)
    if nodes:
        keyed = [nodes.get(t) for t in vt]
        for k in range(2, len(rows) - 1):
            frames = keyed[k - 2:k + 2]
            if any(f is None for f in frames):
                continue
            ts = vt[k - 2:k + 2]
            best_vehicle, best_rider = 0.0, 0.0
            vehicle = rows[k]["veh"][0] if rows[k]["veh"] else None
            for obj, (kind, positions) in frames[2].items():
                if not all(obj in f and len(f[obj][1]) == len(positions) for f in frames):
                    continue
                for n in range(len(positions)):
                    # (a node far from the vehicle is not drawn with it: the Warthog's gun's weapon object,
                    # attached to it, keeps a stale world position 60 units away)
                    if any(math.sqrt(dot(f[obj][1][n], f[obj][1][n])) > 5.0 for f in frames):
                        continue
                    j = jumps(ts, [f[obj][1][n] for f in frames])[2]
                    if j is None:
                        continue
                    if obj == vehicle:
                        best_vehicle = max(best_vehicle, j)
                    else:
                        best_rider = max(best_rider, j)
            node_j[k] = (best_vehicle, best_rider)
    for k, r in enumerate(rows):
        p = rows[k - 1] if k else r
        r["dv"] = (r["t"] - p["t"]) * 1e3
        r["st"] = r["g"] - p["g"]
        r["dg"] = (r["gt"] - p["gt"]) / 30.0 * 1e3
        r["camj"], r["vehj"], r["vicj"] = cam_j[k], veh_j[k], vic_j[k]
        r["vnode"], r["rider"] = node_j[k]
        # (driving in third person: the chase camera 1.5 to 4.5 units from the vehicle's root; a cutscene's
        # camera inside a dropship is nearer)
        r["near"] = bool(r["veh"]) and 1.5 < math.dist(r["veh"][1], r["cam"]) < 4.5
    # (speed and acceleration by game time, world units a second: over the 8 frames before and about 12 frames)
    for k, r in enumerate(rows):
        a = rows[max(0, k - 8)]
        r["spd"] = (math.dist(r["veh"][1][:2], a["veh"][1][:2]) / ((r["gt"] - a["gt"]) / 30.0)
                    if r["veh"] and a["veh"] and r["gt"] > a["gt"] and r["veh"][0] == a["veh"][0] else None)
    for k, r in enumerate(rows):
        a, b = rows[max(0, k - 6)], rows[min(len(rows) - 1, k + 6)]
        r["acc"] = ((b["spd"] - a["spd"]) / ((b["gt"] - a["gt"]) / 30.0)
                    if a["spd"] is not None and b["spd"] is not None and b["gt"] > a["gt"] else None)
    # (the viewer's main-thread stalls: a main frame over 20 ms; a capture's when an F9 came within 0.3 s before)
    stalls = [(end, ms) for end, ms in main_frames if ms > 20.0]
    for r in rows:
        r["stall"] = max((ms for end, ms in stalls if r["t"] - r["dv"] / 1e3 - 0.002 <= end <= r["t"] + 0.001), default=0.0)
        r["capture"] = r["stall"] > 0 and any(0 <= r["t"] - c <= 0.3 for c in clocks)
    # throttle on and off: by the input field when there, else by the vehicle's acceleration
    have_input = any(r["input"] and r["input"][0] for r in rows)
    events = []
    if have_input:
        before = False
        for r in rows:
            i = r["input"]
            on = bool(i) and (i[1][:2] != "00" or abs(i[5]) > 10000 or i[6] > 10000 or i[7] > 10000)
            if on != before:
                events.append((r["t"], "on" if on else "off"))
            before = on
        source = "the input forwarded (W/S, the pad's left stick and triggers)"
    else:
        state = None
        run = []
        for r in rows:
            if not r["near"] or r["acc"] is None:
                continue
            s = "on" if r["acc"] > 0.5 else "off"
            run.append((r["t"], s))
        # (debounced: a state held 8 frames)
        k = 0
        while k < len(run):
            j = k
            while j < len(run) and run[j][1] == run[k][1]:
                j += 1
            if j - k >= 8 and run[k][1] != state:
                events.append((run[k][0], run[k][1]))
                state = run[k][1]
            k = j
        source = "the vehicle's acceleration by game time (no input in this trace: on above 0.5 units/s/s)"
    # bursts: presses within a second of the one before
    bursts = []
    for c in clocks:
        if bursts and c - bursts[-1][-1] < 1.0:
            bursts[-1].append(c)
        else:
            bursts.append([c])
    windows = [(b[0] - args.before, b[-1] + 0.6) for b in bursts]
    inside = lambda t: any(a <= t <= b for a, b in windows)
    steady = [r for r in rows if r["near"] and not inside(r["t"]) and (r["spd"] or 0) > 0.2]

    def p99(key):
        return pct([r[key] for r in steady if r[key] is not None], 0.99)

    print(f"{len(rows)} viewer frames, {len(clocks)} F9 captures in {len(bursts)} bursts; throttle from {source}")
    print(f"steady driving (in a vehicle, moving, outside the bursts' windows: {len(steady)} frames) p99: "
          f"camera {p99('camj'):.1f} vehicle {p99('vehj'):.1f} vehicle in camera {p99('vicj'):.1f}"
          + (f" vehicle's nodes {p99('vnode'):.1f} riders {p99('rider'):.1f}" if nodes else " (no .nodes file)"))
    captures = [r for r in rows if r["capture"]]
    if captures:
        print(f"captures' own stalls: {len(captures)} viewer frames of {min(r['dv'] for r in captures):.0f} to "
              f"{max(r['dv'] for r in captures):.0f} ms (main thread {min(r['stall'] for r in captures):.0f} to "
              f"{max(r['stall'] for r in captures):.0f} ms), stepping {min(r['st'] for r in captures)} to "
              f"{max(r['st'] for r in captures)} game frames, camera jump {min(r['camj'] or 0 for r in captures):.0f} "
              f"to {max(r['camj'] or 0 for r in captures):.0f}")
    other = [r for r in rows if r["stall"] and not r["capture"] and r["near"]]
    print(f"other main-thread stalls in a vehicle: {len(other)}")
    fmt = lambda x, w=5, d=1: f"{x:{w}.{d}f}" if x is not None else " " * (w - 1) + "-"
    for b in bursts:
        first = b[0]
        on = [t for t, e in events if e == "on" and t <= first]
        off = [t for t, e in events if e == "off" and t <= first]
        since_on = f"{first - on[-1]:.2f} s after the throttle went on" if on else "no throttle on before"
        since_off = f"{first - off[-1]:.2f} s after it went off" if off else ""
        # (an earlier burst's capture stalls, 0 to 0.6 s after its presses, left out)
        win = [r for r in rows if first - args.before <= r["t"] <= first
               and not any(0 <= r["t"] - c <= 0.6 for c in clocks)]
        mx = lambda key: max((r[key] or 0) for r in win) if win else 0
        print(f"\n== burst of {len(b)} at {first:.3f} (presses at +" + ", +".join(f"{c - first:.2f}" for c in b)
              + f"): {since_on}; last {since_off}")
        print(f"   the {args.before:.0f} s before: frames {len(win)}, longest viewer frame {mx('dv'):.1f} ms, repeats "
              f"{sum(r['st'] == 0 for r in win)}, skips {sum(r['st'] >= 2 for r in win)}, game time off its interval "
              f"> 3 ms {sum(abs(r['dg'] - r['dv']) > 3 for r in win)}, stalls {sum(r['stall'] > 0 for r in win)}; "
              f"largest camera {mx('camj'):.1f} vehicle {mx('vehj'):.1f} in camera {mx('vicj'):.1f}"
              + (f" vehicle's nodes {mx('vnode'):.1f} riders {mx('rider'):.1f}" if nodes else ""))
        print("   t-F9    dv st   dg  Gint  lead  wait  speed   acc  camJ  vehJ  vicJ  node  ridr stall input")
        for r in rows:
            if first - args.rows <= r["t"] <= first + 0.3:
                G = r["G"]
                i = r["input"]
                flag = "CAPTURE" if r["capture"] else (f"{r['stall']:.0f}" if r["stall"] else "")
                print(f"  {r['t'] - first:+6.3f} {r['dv']:5.1f} {r['st']:2d} {r['dg']:5.1f} {G.get('interval', 0):5.1f} "
                      f"{G['lead']:5.1f} {G['wait']:5.1f} {fmt(r['spd'], 6, 2)} {fmt(r['acc'], 5, 2)} {fmt(r['camj'])} "
                      f"{fmt(r['vehj'])} {fmt(r['vicj'])} {fmt(r['vnode'])} {fmt(r['rider'])} {flag:>5} "
                      f"{i[1] if i else ''}")
    # the session's frames by place: repeats and skips, and how far the game time shown stepped off the viewer's
    print("\nthe session by place (capture windows, 0 to 0.6 s after each F9, left out):")
    # (the game running: the game time shown moved, or a frame was shown again; a paused game's frames left out)
    running = lambda r: r["dg"] > 0.5 or r["st"] == 0
    places = {"in a vehicle (chase camera 1.5 to 4.5 units from it)": lambda r: r["near"] and running(r),
              "elsewhere, game running": lambda r: not r["near"] and running(r)}
    for name, test in places.items():
        sel = [r for r in rows if test(r) and not any(0 <= r["t"] - c <= 0.6 for c in clocks)]
        if not sel:
            continue
        n = len(sel)
        skips = [r for r in sel if r["st"] >= 2]
        off = sorted(abs(r["dg"] - r["dv"]) for r in skips)
        print(f"  {name}: {n} frames, viewer frame p50 {pct([r['dv'] for r in sel], .5):.2f} p99 "
              f"{pct([r['dv'] for r in sel], .99):.2f} ms, repeats {sum(r['st'] == 0 for r in sel)}, skips {len(skips)} "
              f"({100.0 * len(skips) / n:.1f}%; their game step off the viewer's interval p50 "
              f"{off[len(off) // 2] if off else 0:.1f} ms), frames off by > 3 ms {sum(abs(r['dg'] - r['dv']) > 3 for r in sel)}")
    return 0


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
    ap.add_argument("--f9", default="",
                    help="a play session (HALO_RT_PLAY_TRACE): 'notes' (the F9 notes naming this folder, in its "
                    "parent) or the captures' clocks (microseconds, comma-separated): windows before each burst")
    ap.add_argument("--before", type=float, default=3.0, help="--f9: seconds before a burst's first press")
    ap.add_argument("--rows", type=float, default=1.0, help="--f9: seconds before the first press shown frame by frame")
    args = ap.parse_args()
    if args.f9:
        return f9_mode(args)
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
