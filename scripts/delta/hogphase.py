"""hogphase.py <trace> [--vehicle <index>|auto] [--windows name:from:to,...] [--no-events]
hogphase.py <viewer run folder> [--events on,off,on,off,...]

A vehicle's nodes and its riders' as drawn, in the vehicle root's frame, from the game's `pose` lines
(the delta trace's HALO_DELTA_TIME_TRACE_POSES, hogstart.sh's; the old path writes them too). Per window
and object (the vehicle's own nodes, each rider by its definition and seat):

  share/time  the share of the nodes' motion that falls in frames ending at a phase of 0.75 or later
              within a tick, against those frames' share of the game time (an even motion: equal)
  jump        a frame's largest node's move off the straight line through its neighbours at its game
              time (thousandths of a unit), 99th percentile and largest
  dev         (only where the ticks were drawn at phase 0: a fixed rate that divides the tick, e.g.
              HALO_DELTA_TIME_FIXED=120) each phase's largest node off the straight line between the
              two ticks' poses, mean / largest over the window

Given a folder (a hogplay.sh run, or a HALO_RT_PLAY_TRACE folder: viewer_trace.txt.nodes, the viewer's
own record of what it drew) the same share and jumps per object by the game time of each frame shown,
in windows from the throttle events (accel: the second after on; steady; let-off: the second after
off; rest); kind and root place (in the vehicle's frame) name the object.

--no-events leaves out a rider's frames around a change of its action, overlay or soft ping animation.
Default windows are hogstart.sh MAP=b30's drive (forward 1400-1460, reverse 1560-1620, forward
1720-1780); --windows for others (bloodgulch: accel:130:160,steady:160:200,letoff:200:230,...).
"""
import argparse, collections, math, os, re, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

parser = argparse.ArgumentParser()
parser.add_argument("trace")
parser.add_argument("--vehicle", default="auto")
parser.add_argument("--no-events", action="store_true",
                    help="leave out each rider's frames from a tick before to a tick after its action, overlay or "
                         "soft ping animation changes (a flinch from a hit, which the ahead cannot foresee)")
parser.add_argument("--windows", default="rest:1380:1400,accel 0-1s:1400:1430,steady:1430:1460,"
                    "let-off 1s:1460:1490,rev accel:1560:1590,rev let-off:1620:1650,accel3:1720:1750,let-off3:1780:1800")
parser.add_argument("--events", default="1400.37,1490.61,1550.29,1640.83,1700.43,1790.52,1850.21,1940.66,"
                    "2000.37,2090.61,2150.29,2240.83,2300.43,2390.52",
                    help="a viewer run: throttle on,off,on,off,... in ticks (hogplay.sh's drive by default)")
args = parser.parse_args()
windows = [(w.split(":")[0], int(w.split(":")[1]), int(w.split(":")[2])) for w in args.windows.split(",")]

if os.path.isdir(args.trace):
    # a run through the viewer (hogplay.sh, HALO_RT_PLAY_TRACE): viewer_trace.txt.nodes by the game
    # time of the frame each viewer frame showed (repeats left out); the windows by the drive's events
    import hogplay as H
    nodes = H.read_nodes(os.path.join(args.trace, "viewer_trace.txt.nodes"))
    game = H.read_game(os.path.join(args.trace, "game_trace.txt"))
    shown = {int(l.split()[1]) / 1e6: int(l.split()[2]) for l in open(os.path.join(args.trace, "viewer_trace.txt"))
             if l.startswith("V ")}
    events = [float(x) for x in args.events.split(",")]
    vwindows = []
    for k in range(0, len(events) - 1, 2):
        on, off = events[k], events[k+1]
        nxt = events[k+2] if k + 2 < len(events) else off + 60
        vwindows += [("accel 0-1s", on, on + 30), ("steady", on + 30, off), ("let-off 1s", off, off + 30),
                     ("rest", off + 30, nxt)]
    series = []
    last_game = None
    for t in sorted(nodes):
        g = game.get(shown.get(t))
        if g is None or shown.get(t) == last_game:
            continue
        last_game = shown.get(t)
        series.append((g["tick"] + g["fraction"], nodes[t]))
    stats = collections.defaultdict(lambda: [0.0, 0.0, 0.0, 0.0, []])
    kinds = {}
    for k in range(1, len(series)):
        ta, fa = series[k-1]
        tb, fb = series[k]
        if tb <= ta:
            continue
        name = next((w for w, a, b in vwindows if a <= tb < b), None)
        if name is None:
            continue
        for obj, (kind, pos) in fb.items():
            if obj not in fa or len(fa[obj][1]) != len(pos):
                continue
            kinds[obj] = (kind, pos[0])
            keep = [n for n in range(len(pos)) if math.sqrt(H.dot(pos[n], pos[n])) <= 5]
            if not keep:
                continue
            st = stats[(name, obj)]
            m = sum(math.dist(fa[obj][1][n], pos[n]) for n in keep)
            st[0] += m
            st[2] += tb - ta
            if tb % 1 >= 0.75 and int(tb) == int(ta):
                st[1] += m
                st[3] += tb - ta
            if k + 1 < len(series):
                tc, fc = series[k+1]
                if obj in fc and len(fc[obj][1]) == len(pos) and tc > tb:
                    f = (tb - ta) / (tc - ta)
                    st[4].append(max(math.dist(pos[n], [fa[obj][1][n][i] + f*(fc[obj][1][n][i]-fa[obj][1][n][i])
                                                        for i in range(3)]) for n in keep))
    print("through the viewer: share/time and one-frame jumps (thousandths) by the shown frames' game time")
    print(f"{'window':12s} {'object':28s} share/time  jump p99    max  (frames)")
    for wname in ("accel 0-1s", "steady", "let-off 1s", "rest"):
        for obj in sorted(kinds, key=lambda o: (kinds[o][0] != 1, kinds[o][1])):
            st = stats.get((wname, obj))
            if not st or st[0] == 0 or not st[4]:
                continue
            j = sorted(st[4])
            kind, p0 = kinds[obj]
            label = f"{obj} {'vehicle' if kind == 1 else 'rider'} ({p0[0]:.1f},{p0[1]:.1f})"
            print(f"{wname:12s} {label:28s} {st[1]/st[0]:.2f}/{st[3]/st[2]:.2f}  {j[int(len(j)*0.99)]*1000:7.2f} {j[-1]*1000:7.2f}  ({len(j)})")
    raise SystemExit

veh = args.vehicle
if veh == "auto":
    counts = collections.Counter()
    for line in open(args.trace):
        if line.startswith("  pose "):
            m = re.search(r" parent=([0-9a-f]{8})", line)
            if m and m.group(1) != "ffffffff":
                counts[m.group(1)] += 1
    veh = counts.most_common(1)[0][0]


def vec(s):
    return [float(x) for x in s.split(",")]


frames = collections.OrderedDict()
animations = {}
for line in open(args.trace):
    if not line.startswith("  pose ") or veh not in line:
        continue
    d = dict(re.findall(r"(\w+)=(\S+)", line))
    if d["index"] != veh and d["parent"] != veh:
        continue
    rf = vec(d["rf"])
    F, L = rf[:3], rf[3:]
    U = [F[1]*L[2]-F[2]*L[1], F[2]*L[0]-F[0]*L[2], F[0]*L[1]-F[1]*L[0]]
    root = vec(d["root"])
    world = [[root[i] + n[0]*F[i] + n[1]*L[i] + n[2]*U[i] for i in range(3)] for n in (vec(x) for x in d["nodes"].split(";"))]
    name = "vehicle" if d["index"] == veh else d.get("def", "?") + ":" + d.get("u", ",,?").split(",")[2]
    if "u" in d:
        slots = tuple(x.split(":")[0] for x in d["u"].split(",")[5:8])
        animations.setdefault(d["index"], {}).setdefault(int(d["tick"]), slots)
    frames.setdefault(int(d["frame"]), [int(d["tick"]) + float(d["phase"]), {}])[1][d["index"]] = (name, root, F, L, U, world)

local = []
for fr, (t, objs) in frames.items():
    if veh not in objs:
        continue
    _, vr, F, L, U, _ = objs[veh]
    out = {}
    for idx, (name, root, f, l, u, world) in objs.items():
        out[idx] = (name, [tuple(sum((w[i]-vr[i])*A[i] for i in range(3)) for A in (F, L, U)) for w in world])
    local.append((t, out))
names = {}
for t, out in local:
    for idx, (name, _) in out.items():
        names[idx] = name
order = [veh] + sorted((i for i in names if i != veh), key=lambda i: names[i])
events = collections.defaultdict(set)
if args.no_events:
    for idx, by_tick in animations.items():
        ticks = sorted(by_tick)
        for a, b in zip(ticks, ticks[1:]):
            if by_tick[a] != by_tick[b]:
                events[idx].update(range(b - 2, b + 2))
tickpose = {int(round(t)): out for t, out in local if abs(t - round(t)) < 1e-6}


def dist(a, b):
    return math.sqrt(sum((a[i]-b[i])**2 for i in range(3)))


print(f"vehicle {veh}")
print(f"{'window':12s} {'object':18s} share/time  jump p99    max  (frames)  dev by phase: mean/largest")
for wname, w0, w1 in windows:
    for idx in order:
        tot = late = ttot = tlate = 0.0
        jumps = []
        dev = collections.defaultdict(list)
        for k in range(1, len(local)):
            ta, oa = local[k-1]
            tb, ob = local[k]
            if int(tb) in events[idx] or int(ta) in events[idx]:
                continue
            if not (w0 <= tb < w1) or idx not in oa or idx not in ob or tb <= ta or len(oa[idx][1]) != len(ob[idx][1]):
                continue
            s = sum(dist(a, b) for a, b in zip(oa[idx][1], ob[idx][1]))
            tot += s
            ttot += tb - ta
            if tb % 1 >= 0.75 and int(tb) == int(ta):
                late += s
                tlate += tb - ta
            if k + 1 < len(local):
                tc, oc = local[k+1]
                if idx in oc and len(oc[idx][1]) == len(ob[idx][1]) and tc > tb:
                    f = (tb - ta) / (tc - ta)
                    jumps.append(max(dist(b, [a[i] + f*(c[i]-a[i]) for i in range(3)])
                                     for a, b, c in zip(oa[idx][1], ob[idx][1], oc[idx][1])))
            t0 = int(math.floor(tb + 1e-9))
            ph = tb - t0
            if ph > 1e-6 and t0 in tickpose and t0 + 1 in tickpose and idx in tickpose[t0] and idx in tickpose[t0+1]:
                p0, p1 = tickpose[t0][idx][1], tickpose[t0+1][idx][1]
                if len(p0) == len(p1) == len(ob[idx][1]):
                    dev[round(ph, 2)].append(max(dist([a[i] + ph*(b[i]-a[i]) for i in range(3)], c)
                                                 for a, b, c in zip(p0, p1, ob[idx][1])))
        if tot == 0 or not jumps:
            continue
        jumps.sort()
        devs = " ".join(f"{p:.2f}:{sum(v)/len(v)*1000:.2f}/{max(v)*1000:.2f}" for p, v in sorted(dev.items()) if len(dev) <= 8)
        print(f"{wname:12s} {names[idx]:18s} {late/tot:.2f}/{tlate/ttot:.2f}  {jumps[int(len(jumps)*0.99)]*1000:7.2f} {jumps[-1]*1000:7.2f}  ({len(jumps)})  {devs}")
