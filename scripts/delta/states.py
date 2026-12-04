"""The animation survey: the share of drawn node motion on tick-crossing frames by unit animation
state, from a delta time trace's pose lines (HALO_DELTA_TIME_TRACE_POSES, whose unit lines carry
`u=` and `def=`, delta_time.c).

    python scripts/delta/states.py <trace> [--from T] [--to T] [--moving M] [--by def|state|channel]

Per frame and unit the largest move of a node since the frame before (nodes in the drawn root's
frame, so the unit's own travel is left out), attributed to the unit's animation state on that
frame and to each animation channel that is playing (base state, replacement `act`, overlay
`ovl`, soft ping `ping`, a transition `interp`). "Crossing" frames are those whose tick changed
since the frame before. Share = motion on crossing frames / all motion: about 21% at 144 when the
motion is spread over the frames, 100% when it is stepped at 30 Hz. Rows with too little motion
to judge are marked.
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
SEATS = "asleep alert stand crouch flee flaming".split()


def fields(line):
    out = {}
    for item in line.split():
        if "=" in item:
            k, v = item.split("=", 1)
            out[k] = v
    return out


def nodes(text):
    return [tuple(map(float, p.split(","))) for p in text.split(";")]


def to_world(local, f):
    r = tuple(map(float, f["root"].split(",")))
    fw = list(map(float, f["rf"].split(",")))
    fo, le = fw[:3], fw[3:]
    up = (fo[1] * le[2] - fo[2] * le[1], fo[2] * le[0] - fo[0] * le[2], fo[0] * le[1] - fo[1] * le[0])
    return [tuple(r[i] + fo[i] * x + le[i] * y + up[i] * z for i in range(3)) for x, y, z in local]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("trace")
    ap.add_argument("--from", dest="start", type=int, default=0)
    ap.add_argument("--to", dest="end", type=int, default=1 << 30)
    ap.add_argument("--moving", type=float, default=0.0005)
    ap.add_argument("--bound", type=float, default=0.3, help="a move over this is a pop (left out of the share)")
    ap.add_argument("--world", action="store_true",
                    help="nodes in the world (root place and turn included, from root= and rf=), not the root's frame")
    ap.add_argument("--changes", choices=("keep", "skip", "only"), default="keep",
                    help="frames where the unit's animations changed (state, an animation's index, a transition "
                         "begun): kept, left out (the rest is the motion between changes), or alone")
    ap.add_argument("--min", type=float, default=0.5, help="total motion under this: too little to judge")
    args = ap.parse_args()

    last = {}
    # motion crossing, motion all, frames, moving, pops, game time crossing, game time all (moving frames)
    rows = defaultdict(lambda: [0.0, 0.0, 0, 0, 0, 0.0, 0.0])
    for line in open(args.trace, encoding="latin-1"):
        if not line.startswith("  pose ") or " u=" not in line:
            continue
        f = fields(line)
        tick = int(f["tick"])
        if tick < args.start or tick > args.end:
            continue
        frame = int(f["frame"])
        key = f["index"]
        n = nodes(f["nodes"])
        if args.world:
            n = to_world(n, f)
        u = f["u"].split(",")
        when = tick + float(f["phase"])
        prev = last.get(key)
        last[key] = (frame, tick, n, u, when)
        if not prev or prev[0] != frame - 1 or len(prev[2]) != len(n):
            continue
        d = max(math.dist(a, b) for a, b in zip(prev[2], n))
        crossing = tick != prev[1]
        pu = prev[3]
        changed = (u[0] != pu[0] or u[1] != pu[1] or
                   any(u[i].split(":")[0] != pu[i].split(":")[0] for i in (4, 5, 6, 7)) or
                   (u[9].split(":")[1] != "0" and u[9].split(":")[0] == "0" and pu[9] != u[9]))
        if (args.changes == "skip" and changed) or (args.changes == "only" and not changed):
            continue
        dt = when - prev[4]
        state = int(u[0])
        seat = int(u[1])
        name = f.get("def", "?")
        sname = STATES[state] if 0 <= state < len(STATES) else str(state)
        seatname = SEATS[seat] if 0 <= seat < len(SEATS) else str(seat)
        keys = ["%s %s/%s" % (name, seatname, sname)]
        if u[5].split(":")[0] != "-1":
            keys.append("%s act" % name)
        if u[6].split(":")[0] != "-1":
            keys.append("%s ovl" % name)
        if u[7].split(":")[0] != "-1":
            keys.append("%s ping" % name)
        if int(u[9].split(":")[1]) > 0:
            keys.append("%s interp" % name)
        for k in keys:
            r = rows[k]
            r[2] += 1
            if d > args.bound:
                r[4] += 1
                continue
            if d <= args.moving:
                continue
            r[3] += 1
            r[1] += d
            r[6] += dt
            if crossing:
                r[0] += d
                r[5] += dt
    # (even: the crossing frames' share of the game time, what an even motion would give; ratio:
    # the motion a tick of game time at crossing frames over that within ticks, 1 when even)
    print("%-46s %7s %7s %5s %8s %6s %6s %6s" % ("unit seat/state or channel", "frames", "moving", "pops", "motion",
                                                "share", "even", "ratio"))
    for k in sorted(rows):
        c, a, fr, mv, pops, tc, ta = rows[k]
        share = "%5.0f%%" % (100 * c / a) if a > 0 else "    -"
        even = "%5.0f%%" % (100 * tc / ta) if ta > 0 else "    -"
        within_rate = (a - c) / (ta - tc) if ta - tc > 0 else 0
        ratio = "%6.2f" % ((c / tc) / within_rate) if tc > 0 and within_rate > 0 else "     -"
        note = "" if a >= args.min else "  (little motion)"
        print("%-46s %7d %7d %5d %8.2f %6s %6s %6s%s" % (k, fr, mv, pops, a, share, even, ratio, note))


if __name__ == "__main__":
    main()
