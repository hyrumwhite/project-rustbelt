"""talk.py: how evenly a speaking unit's face is drawn (the fifth session's report of 6 December
2026: a talking crewman's jitter; docs/delta-time-plan.md).

    python scripts/delta/talk.py <trace> [--index <hex> | --def <name>] [--from T --to T] [--nodes a,b,..]

Reads the `pose` lines of one unit (HALO_DELTA_TIME_TRACE_POSES with HALO_DELTA_TIME_TRACE_AXES=1:
every node's forward and up in the drawn root node's frame; `m=` its mouth aperture as the datum
stands), by default the unit whose mouth is open on the most frames. Per node, the turn drawn from
one frame to the next (degrees, the larger of the forward's and the up's), over the frames in the
window where the mouth is open or was within 10 ticks:

- share: the share of the node's turn landing on tick-crossing frames, against even (the crossing
  frames' share of game time); ratio = share / even, 1 even, large stepped (drawn at 30 Hz);
- held: the share of frames between crossings on which the node did not turn at all
  (under 0.001 degrees) while it turned on the crossing frames: a pose held through the tick;
- back: frames whose turn reverses the frame before's (the dot of successive turn axes below -0.5,
  both over 0.01 degrees): the pose stepping back and forth.

The face nodes are the ones the talking moves: by default the 3 whose turn while talking most
exceeds their turn in the unit's quiet frames (or --nodes). "all" is every node together.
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


def axes_of(text):
    nodes = []
    for p in text.split(";"):
        v = list(map(float, p.split(",")))
        nodes.append((v[0:3], v[3:6]))
    return nodes


def angle(a, b):
    d = sum(x * y for x, y in zip(a, b))
    na = math.sqrt(sum(x * x for x in a)) or 1.0
    nb = math.sqrt(sum(x * x for x in b)) or 1.0
    return math.degrees(math.acos(max(-1.0, min(1.0, d / (na * nb)))))


def cross(a, b):
    return (a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0])


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("trace")
    ap.add_argument("--index")
    ap.add_argument("--def", dest="defname")
    ap.add_argument("--from", dest="t0", type=int, default=0)
    ap.add_argument("--to", dest="t1", type=int, default=10 ** 9)
    ap.add_argument("--nodes")
    ap.add_argument("--quiet", action="store_true", help="only the summary line")
    ap.add_argument("--states", help="only frames in these unit states (u= first field, e.g. 0 idle, 2,3 turns)")
    args = ap.parse_args()

    talking = {}
    rows = {}
    with open(args.trace, errors="replace") as f:
        for line in f:
            if not line.startswith("  pose ") or " axes=" not in line:
                continue
            fl = fields(line)
            idx = fl["index"]
            if args.index and idx != args.index:
                continue
            if args.defname and fl.get("def") != args.defname:
                continue
            tick = int(fl["tick"])
            if tick < args.t0 or tick > args.t1:
                continue
            m = float(fl.get("m", "0"))
            if m > 0:
                talking[idx] = talking.get(idx, 0) + 1
            rows.setdefault(idx, []).append((int(fl["frame"]), tick, float(fl["phase"]), m, fl["how"],
                                             axes_of(fl["axes"]), fl.get("u", "-1").split(",")[0]))
    if not rows:
        sys.exit("no pose lines with axes")
    idx = args.index or (max(talking, key=talking.get) if talking else max(rows, key=lambda k: len(rows[k])))
    series = rows[idx]
    print(f"unit {idx}: {len(series)} frames, mouth open on {talking.get(idx, 0)}")

    # (each frame: its game time, whether it crossed a tick, the mouth window)
    last_open = -10 ** 9
    frames = []
    states = set(args.states.split(",")) if args.states else None
    for i, (frame, tick, phase, m, how, axes, state) in enumerate(series):
        if m > 0:
            last_open = tick
        frames.append((frame, tick, phase, m, how, axes,
                       tick - last_open <= 10 and (states is None or state in states)))
    node_count = len(frames[0][5])
    talk_turn = [0.0] * node_count
    quiet_turn = [0.0] * node_count
    talk_n = quiet_n = 0
    steps = []
    for a, b in zip(frames, frames[1:]):
        if b[0] != a[0] + 1 or len(b[5]) != node_count:
            continue
        crossed = b[1] != a[1]
        dt = (b[1] + b[2]) - (a[1] + a[2])
        turns = []
        axes_turn = []
        for n in range(node_count):
            (fa, ua), (fb, ub) = a[5][n], b[5][n]
            t = max(angle(fa, fb), angle(ua, ub))
            turns.append(t)
            # (the turn's axis, roughly: forward's move crossed with up's move summed)
            axes_turn.append(tuple(x + y for x, y in zip(cross(fa, fb), cross(ua, ub))))
        steps.append((crossed, dt, turns, axes_turn, b[6], b[4]))
        if b[6]:
            talk_n += 1
            for n in range(node_count):
                talk_turn[n] += turns[n]
        else:
            quiet_n += 1
            for n in range(node_count):
                quiet_turn[n] += turns[n]
    if talk_n == 0:
        sys.exit("the mouth is never open in the window")
    if args.nodes:
        face = [int(n) for n in args.nodes.split(",")]
    else:
        excess = [(talk_turn[n] / talk_n - (quiet_turn[n] / quiet_n if quiet_n else 0.0), n) for n in range(node_count)]
        face = [n for _, n in sorted(excess, reverse=True)[:3]]
    hows = {}
    for s in steps:
        if s[4]:
            hows[s[5]] = hows.get(s[5], 0) + 1
    print(f"talking frames {talk_n}, quiet {quiet_n}; drawn as {hows}; face nodes {face}")

    def measure(nodes):
        on = total = 0.0
        game_on = game_total = 0.0
        held = between = 0
        back = 0
        prev_axis = None
        for crossed, dt, turns, axes_turn, in_talk, how in steps:
            if not in_talk:
                prev_axis = None
                continue
            t = sum(turns[n] for n in nodes)
            total += t
            game_total += dt
            if crossed:
                on += t
                game_on += dt
            else:
                between += 1
                if t < 0.001 * len(nodes):
                    held += 1
            axis = [0.0, 0.0, 0.0]
            for n in nodes:
                axis = [x + y for x, y in zip(axis, axes_turn[n])]
            if prev_axis is not None and t > 0.01:
                na = math.sqrt(sum(x * x for x in axis))
                nb = math.sqrt(sum(x * x for x in prev_axis))
                if na > 0 and nb > 0 and sum(x * y for x, y in zip(axis, prev_axis)) / (na * nb) < -0.5:
                    back += 1
            prev_axis = axis if t > 0.01 else None
        share = on / total if total else 0.0
        even = game_on / game_total if game_total else 0.0
        return total, share, even, (share / even if even else 0.0), (held / between if between else 0.0), back

    print(f"{'nodes':>12} {'turn':>9} {'share':>6} {'even':>6} {'ratio':>6} {'held':>6} {'back':>5}")
    rowsout = [("face " + ",".join(map(str, face)), face), ("all", list(range(node_count)))]
    if not args.quiet:
        rowsout += [(str(n), [n]) for n in face]
    for name, nodes in rowsout:
        total, share, even, ratio, held, back = measure(nodes)
        print(f"{name:>12} {total:9.2f} {share:6.2f} {even:6.2f} {ratio:6.2f} {held:6.2f} {back:5d}")


if __name__ == "__main__":
    main()
