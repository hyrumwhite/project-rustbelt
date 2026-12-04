"""Drawn pops of units' roots at tick-crossing frames (pose lines with u=, HALO_DELTA_TIME_TRACE_POSES).

usage: python scripts/delta/pops.py <trace> [--from T] [--to T] [--units def-substring] [--player-too]

Per unit and frame k: d_k the drawn root's move since frame k-1, dt_k the game time between them;
the frame's deviation e_k = |d_k - dt_k * (v_{k-1} + v_{k+1}) / 2| with v = d/dt of the frames
either side (what the frame should have moved at the neighbours' speed). A crossing frame is one
whose tick changed. Rows by class (unit state, speed band, change of speed), crossing against other
frames: p50 / p90 / p99 / max in mm, and the share of crossing frames over 5 mm. Yaw likewise in
degrees.
"""
import argparse
import math
from collections import defaultdict

STATES = ("idle gesture turn_left turn_right move_front move_back move_left move_right "
          "stunned_front stunned_back stunned_left stunned_right slide_front slide_back slide_left slide_right "
          "flying_front flying_back flying_left flying_right airborne land_soft land_hard hard_ping "
          "dying_airborne dying entering_seat exiting_seat user_animation ai_impulse melee_attack "
          "melee_airborne melee_continuous throw_grenade resurrect_front resurrect_back feeding opening "
          "closing leap_start leap_airborne leap_melee shield_sapping hovering").split()


def fields(line):
    out = {}
    for item in line.split():
        if "=" in item:
            k, v = item.split("=", 1)
            out[k] = v
    return out


def pct(values, q):
    if not values:
        return float("nan")
    s = sorted(values)
    return s[min(len(s) - 1, int(q * len(s)))]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("trace")
    ap.add_argument("--from", dest="start", type=int, default=0)
    ap.add_argument("--to", dest="end", type=int, default=1 << 30)
    ap.add_argument("--units", default="")
    ap.add_argument("--worst", type=int, default=0, help="print the N largest crossing pops")
    ap.add_argument("--bound", type=float, default=0.3, help="a frame move over this (units) is a teleport: left out")
    args = ap.parse_args()

    series = defaultdict(list)  # index -> [(frame, tick, when, root, yaw, state, def, how)]
    for line in open(args.trace, encoding="latin-1"):
        if not line.startswith("  pose ") or " u=" not in line:
            continue
        f = fields(line)
        tick = int(f["tick"])
        if tick < args.start or tick > args.end:
            continue
        if args.units and args.units not in f.get("def", ""):
            continue
        if f.get("parent", "ffffffff") != "ffffffff":
            continue
        root = tuple(map(float, f["root"].split(",")))
        rf = list(map(float, f["rf"].split(",")))
        fo, le = rf[:3], rf[3:]
        up = (fo[1] * le[2] - fo[2] * le[1], fo[2] * le[0] - fo[0] * le[2], fo[0] * le[1] - fo[1] * le[0])
        yaw = (tuple(fo), tuple(le), up)
        u = f["u"].split(",")
        series[f["index"]].append((int(f["frame"]), tick, tick + float(f["phase"]), root, yaw, int(u[0]),
                                   f.get("def", "?"), f.get("how", "?")))

    rows = defaultdict(lambda: ([], [], [], [], [], []))  # class -> crossing mm, other mm, crossing deg, other deg
    worst = []
    for index, s in series.items():
        for k in range(2, len(s) - 1):
            a, b, c, d = s[k - 2], s[k - 1], s[k], s[k + 1]
            if not (a[0] + 1 == b[0] and b[0] + 1 == c[0] and c[0] + 1 == d[0]):
                continue
            dts = (b[2] - a[2], c[2] - b[2], d[2] - c[2])
            if min(dts) <= 1e-6:
                continue
            m0 = [b[3][i] - a[3][i] for i in range(3)]
            m1 = [c[3][i] - b[3][i] for i in range(3)]
            m2 = [d[3][i] - c[3][i] for i in range(3)]
            if max(math.dist((0, 0, 0), m) for m in (m0, m1, m2)) > args.bound:
                continue
            exp = [dts[1] * (m0[i] / dts[0] + m2[i] / dts[2]) / 2 for i in range(3)]
            e = 1000 * math.dist(m1, exp)
            hx = math.hypot(exp[0], exp[1])
            dev = [m1[i] - exp[i] for i in range(3)]
            along = 1000 * (dev[0] * exp[0] + dev[1] * exp[1]) / hx if hx > 1e-6 else 0.0
            vert = 1000 * dev[2]
            def dy(p, q):
                tr = sum(p[j][i] * q[j][i] for j in range(3) for i in range(3))
                return math.degrees(math.acos(max(-1.0, min(1.0, (tr - 1) / 2))))
            y0, y1, y2 = dy(a[4], b[4]), dy(b[4], c[4]), dy(c[4], d[4])
            ey = abs(y1 - dts[1] * (y0 / dts[0] + y2 / dts[2]) / 2)  # (rotation angles, unsigned)
            crossing = c[1] != b[1]
            speed0 = math.hypot(m0[0], m0[1]) / dts[0]  # units a tick
            speed2 = math.hypot(m2[0], m2[1]) / dts[2]
            speed = (speed0 + speed2) / 2
            state = STATES[c[5]] if 0 <= c[5] < len(STATES) else str(c[5])
            if state.startswith("move"):
                band = "walk" if speed < 0.05 else "run"
                cls = "%s %s" % (band, state)
                if abs(speed2 - speed0) > 0.004 * 1:
                    cls = ("start " if speed2 > speed0 else "stop ") + state
            elif state == "idle" and speed > 0.002:
                cls = "idle, moving (stop/push/slide)"
            else:
                cls = state
            cls = "%-12s %s" % (c[6][:12], cls)
            r = rows[cls]
            (r[0] if crossing else r[1]).append(e)
            (r[2] if crossing else r[3]).append(ey)
            if crossing:
                r[4].append(along)
                r[5].append(vert)
            if crossing:
                worst.append((e, ey, index, c[1], c[0], cls, c[7]))
    print("%-44s %6s %6s | %26s | %26s | %5s | %16s" % ("class", "cross", "other", "cross mm p50/p90/p99/max",
                                                         "other mm p50/p90/p99/max", ">5mm", "deg p90 cr/oth"))
    allc, allo = [], []
    for cls in sorted(rows):
        c, o, cy, oy, al, ve = rows[cls]
        allc += c
        allo += o
        if len(c) < 3:
            continue
        over = 100.0 * sum(1 for x in c if x > 5) / len(c)
        print("%-44s %6d %6d | %5.1f %6.1f %6.1f %6.1f | %5.1f %6.1f %6.1f %6.1f | %4.0f%% | %7.2f %7.2f" % (
            cls, len(c), len(o), pct(c, .5), pct(c, .9), pct(c, .99), max(c), pct(o, .5), pct(o, .9), pct(o, .99),
            max(o) if o else 0, over, pct(cy, .9), pct(oy, .9)) + "  along mean %+.1f |along| p90 %.1f vert p90 %.1f" % (sum(al)/len(al), pct([abs(x) for x in al], .9), pct([abs(x) for x in ve], .9)))
    if allc:
        print("%-44s %6d %6d | %5.1f %6.1f %6.1f %6.1f | %5.1f %6.1f %6.1f %6.1f | %4.0f%%" % (
            "ALL", len(allc), len(allo), pct(allc, .5), pct(allc, .9), pct(allc, .99), max(allc), pct(allo, .5),
            pct(allo, .9), pct(allo, .99), max(allo), 100.0 * sum(1 for x in allc if x > 5) / len(allc)))
    for w in sorted(worst, reverse=True)[:args.worst]:
        print("worst %.1f mm %.2f deg %s tick %d frame %d %s how=%s" % w)


if __name__ == "__main__":
    main()
