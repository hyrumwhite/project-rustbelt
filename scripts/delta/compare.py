#!/usr/bin/env python3
"""Compares delta time traces (HALO_DELTA_TIME_TRACE; scripts/delta/README.md).

  compare.py exact <reference> <other> [--ticks N] [--from T]
      The lines of steps that crossed a tick (whole=1; every line of an old
      path trace) matched by tick: player 0's position and velocity bits, the
      object count, the object hash and the global random seed must be the
      same tick by tick. Fails at the first tick that differs, or when fewer
      than N ticks (default 600) were compared.

  compare.py rate <trace> [--skip-seconds S]
      Ticks a second by the trace's wall clock (from S seconds in, default 5,
      past the level's load), steps a second, and the steps' sizes.

  compare.py table <trace@30> <trace@rate> ... [--tolerance PERCENT]
      Measured quantities of the player scenario (player.sh) by rate, with
      each one's deviation from the first trace's (the 30 Hz run), failing
      over the tolerance (default 1%; a jump's apex 2%). Every step's line is
      used, at its game time (the tick and the phase into the next), the
      player's place and velocity between lines found linearly. A
      "(sub-tick)" row is shown and not judged: a finer step lands between
      ticks, where the 30 Hz one can only land on one; its "(at ticks)" row,
      the path as it stands at each tick, is judged.

  compare.py device <trace@30> <trace@rate> ... [--tolerance PERCENT]
      lift.sh's and door.sh's: each machine whose position moves, its
      travels (from rest to rest: the time, start to arrival), and with an
      elevator node the player's height above the node while it moves
      (mean, spread, the largest change from one step to the next) and the
      player's rest height after.
  compare.py vehicle <trace@30> <trace@rate> ... [--tolerance PERCENT]
      vehicle.sh's: the vehicle the player drives (the one that goes
      furthest): the speed variable's ramp, the speed reached, the time to
      0.15 units a tick, the stop (distance, time, rest place), the sit's
      height and spread, the first jump in the slalom (take-off, air time,
      landing), the slalom's places and the last rest place. Places are
      judged by 5 cm, the slalom's by 2% of the distance driven from 550.
"""

import argparse
import math
import sys


def parse(path):
    """The trace's step lines, each a dict of its fields (strings)."""
    lines = []
    with open(path, encoding="utf-8", errors="replace") as f:
        for raw in f:
            if not raw.startswith("frame="):
                continue
            fields = {}
            for item in raw.split():
                key, _, value = item.partition("=")
                fields[key] = value
            lines.append(fields)
    return lines


def ticks_of(lines):
    """The lines of steps that crossed a tick, by tick (the last if one
    repeats, as after a revert)."""
    by_tick = {}
    for line in lines:
        if line.get("whole") == "1":
            by_tick[int(line["tick"])] = line
    return by_tick


EXACT_FIELDS = ("pos_bits", "vel_bits", "objects", "hash", "seed", "crouch", "air")


def exact(args):
    reference = ticks_of(parse(args.reference))
    other = ticks_of(parse(args.other))
    common = sorted(t for t in reference if t in other and t >= args.start)
    compared = 0
    for tick in common:
        a, b = reference[tick], other[tick]
        differing = [k for k in EXACT_FIELDS if a.get(k) != b.get(k)]
        if differing:
            print(f"FAIL: tick {tick} differs in {', '.join(differing)} after {compared} identical ticks")
            for k in differing:
                print(f"  {k}: {a.get(k)}  against  {b.get(k)}")
            print(f"  pos: {a.get('pos')}  against  {b.get('pos')}")
            return 1
        compared += 1
    span = f"ticks {common[0]} to {common[-1]}" if common else "no ticks"
    print(f"{compared} ticks identical ({span}; {len(reference)} in the reference, {len(other)} in the other)")
    if compared < args.ticks:
        print(f"FAIL: fewer than {args.ticks} ticks compared")
        return 1
    print("PASS")
    return 0


def rate(args):
    lines = parse(args.trace)
    if not lines:
        print("no lines")
        return 1
    start_time = float(lines[0]["time"]) + args.skip_seconds
    lines = [l for l in lines if float(l["time"]) >= start_time]
    whole = [l for l in lines if l.get("whole") == "1"]
    if len(whole) < 2:
        print("too few ticks")
        return 1
    seconds = float(whole[-1]["time"]) - float(whole[0]["time"])
    # (ticks run, not the tick's difference: a revert takes the tick back)
    ticks = len(whole) - 1
    frames = len({l["frame"] for l in lines})
    scales = [float(l["s"]) for l in lines]
    print(f"{ticks} ticks in {seconds:.3f} s: {ticks / seconds:.3f} ticks a second")
    print(f"{len(lines)} steps ({len(lines) / seconds:.1f} a second) in {frames} frames ({frames / seconds:.1f} a second)")
    scales.sort()
    def q(p):
        return scales[min(len(scales) - 1, int(p * len(scales)))]
    print(f"step size: min {scales[0]:.4f}, median {q(0.5):.4f}, 99% {q(0.99):.4f}, max {scales[-1]:.4f}; "
          f"{sum(1 for s in scales if s == 1.0)} of 1")
    return 0


def samples(lines):
    """(game time, position, velocity, crouch, airborne) of every step's line,
    in order (a revert's repeated ticks are not expected in the scenario)."""
    out = []
    for line in lines:
        t = int(line["tick"]) + float(line.get("phase", "0"))
        position = [float(x) for x in line["pos"].split(",")]
        velocity = [float(x) for x in line["vel"].split(",")]
        out.append((t, position, velocity, float(line.get("crouch", "0")), int(line.get("air", "0"))))
    out.sort(key=lambda sample: sample[0])
    return out


def at(series, t, index):
    """Field `index` of the series at game time t, linearly between lines."""
    for (t0, *a), (t1, *b) in zip(series, series[1:]):
        if t0 <= t <= t1:
            f = 0.0 if t1 == t0 else (t - t0) / (t1 - t0)
            va, vb = a[index - 1], b[index - 1]
            if isinstance(va, list):
                return [x + (y - x) * f for x, y in zip(va, vb)]
            return va + (vb - va) * f
    return None


def crossing(series, start, end, value_of, threshold, rising=True):
    """The first game time in [start, end] at which value_of(sample) crosses
    the threshold, found linearly between lines."""
    window = [s for s in series if start <= s[0] <= end]
    for a, b in zip(window, window[1:]):
        va, vb = value_of(a), value_of(b)
        if (rising and va < threshold <= vb) or (not rising and va > threshold >= vb):
            return a[0] + (b[0] - a[0]) * (threshold - va) / (vb - va)
    return None


def horizontal_speed(sample):
    return math.hypot(sample[2][0], sample[2][1]) * 30.0


def horizontal(a, b):
    return math.hypot(b[0] - a[0], b[1] - a[1])


def quantities(series):
    """The player scenario's measured quantities (player.sh's ticks). Speeds
    in world units a second, times in seconds, lengths in world units."""
    q = {}
    pos = lambda t: at(series, t, 1)
    q["run speed (120-150)"] = horizontal(pos(120), pos(150)) / 1.0
    steady = q["run speed (120-150)"]
    reached = crossing(series, 60, 150, horizontal_speed, 0.95 * steady)
    q["time to 95% run speed"] = None if reached is None else (reached - 60) / 30.0
    q["distance to 95% run speed"] = None if reached is None else horizontal(pos(60), pos(reached))
    q["distance 60-75 (accelerating)"] = horizontal(pos(60), pos(75))
    stopped = crossing(series, 150, 210, horizontal_speed, 0.05 * steady, rising=False)
    q["stopping time to 5%"] = None if stopped is None else (stopped - 150) / 30.0
    q["stopping distance (150-210)"] = horizontal(pos(150), pos(210))
    q["strafe speed (270-300)"] = horizontal(pos(270), pos(300))
    z0 = pos(330)[2]
    window = [s for s in series if 330 <= s[0] <= 390]
    q["standing jump apex"] = max(s[1][2] for s in window) - z0
    landed = crossing(series, 340, 390, lambda s: s[1][2], z0 + 0.001, rising=False)
    took_off = crossing(series, 329, 340, lambda s: s[1][2], z0 + 0.001)
    q["jump air time (sub-tick)"] = None if landed is None or took_off is None else (landed - took_off) / 30.0
    # (the same on the path as it stands at each tick, as the 30 Hz trace
    # has it: a finer step lands between ticks, where the 30 Hz one can't)
    ticks = [(t, pos(t)) for t in range(325, 395)]
    up = next((t for t, p in ticks if p[2] > z0 + 0.001), None)
    down = next((t for t, p in ticks if up is not None and t > up + 3 and p[2] <= z0 + 0.001), None)
    q["jump air ticks (at ticks)"] = None if up is None or down is None else float(down - up)
    half = crossing(series, 400, 460, lambda s: s[3], 0.5)
    full = crossing(series, 400, 460, lambda s: s[3], 0.999)
    q["crouch to half (from 400)"] = None if half is None else (half - 400) / 30.0
    q["crouch to full (from 400)"] = None if full is None else (full - 400) / 30.0
    # (from 0.1 below where the move put it, whatever part of the tick the
    # move fell in, to the ground)
    ground = pos(580)[2]
    top = next(s[1][2] for s in series if s[0] >= 500 and s[1][2] > ground + 2.0)
    began = crossing(series, 500, 580, lambda s: s[1][2], top - 0.1, rising=False)
    fell = crossing(series, 500, 580, lambda s: s[1][2], ground + 0.001, rising=False)
    q["fall time (0.1 below to ground)"] = None if fell is None or began is None else (fell - began) / 30.0
    q["fall landing z"] = ground
    q["fall landing x,y (sum)"] = pos(580)[0] + pos(580)[1]
    q["run east distance (600-800)"] = horizontal(pos(600), pos(800))
    q["run east end z (800)"] = pos(800)[2]
    z1 = pos(700)[2]
    q["running jump apex (700-740)"] = max(s[1][2] for s in series if 700 <= s[0] <= 740) - z1
    q["crouch walk speed (900-950)"] = horizontal(pos(900), pos(950)) / (50.0 / 30.0)
    q["crouch walk crouch (925)"] = at(series, 925, 3)
    q["end x (1000)"] = pos(1000)[0]
    return q


def ledge_quantities(series):
    """ledge.sh's quantities: the two walk-offs and the lip."""
    q = {}
    pos = lambda t: at(series, t, 1)
    z = lambda s: s[1][2]
    for name, start, end, floor_at, ground_at, final in (("east", 100, 190, 100, 180, 220), ("west", 335, 515, 335, 420, 480)):
        floor = pos(floor_at)[2]
        ground = pos(ground_at)[2]
        left = crossing(series, start, end, z, floor - 0.01, rising=False)
        landed = crossing(series, start, end, z, ground + 0.01, rising=False)
        q[f"{name} edge left (tick)"] = left
        q[f"{name} landed (tick)"] = landed
        q[f"{name} fall time"] = None if left is None or landed is None else (landed - left) / 30.0
        q[f"{name} landing x"] = None if landed is None else pos(landed)[0]
        q[f"{name} x at {final}"] = pos(final)[0]
    q["end x,y (515, sum)"] = pos(515)[0] + pos(515)[1]
    return q


def knock_quantities(series):
    """knock.sh's quantities: where a grenade's blast sends the player."""
    q = {}
    pos = lambda t: at(series, t, 1)
    start = pos(100)
    moved = next((s for s in series if s[0] >= 100 and math.dist(s[1], start) > 0.001), None)
    q["blast (tick)"] = None if moved is None else moved[0]
    q["knockback distance (rest, 250)"] = horizontal(start, pos(250))
    q["knockback apex"] = max(s[1][2] for s in series if 100 <= s[0] <= 250) - start[2]
    left = crossing(series, 100, 250, lambda s: s[1][2], start[2] + 0.001)
    landed = crossing(series, (left or 100) + 2, 250, lambda s: s[1][2], start[2] + 0.001, rising=False)
    q["knockback air time"] = None if left is None or landed is None else (landed - left) / 30.0
    q["rest x+y (250)"] = pos(250)[0] + pos(250)[1]
    return q


def parse_objects(path):
    """The traced objects' lines (HALO_DELTA_TIME_TRACE_TYPES) by object, each
    a list of (game time, position, velocity, parent, rest) in order, and
    the events (hit, end) as (kind, index, game time, position)."""
    objects = {}
    events = []
    with open(path, encoding="utf-8", errors="replace") as f:
        for raw in f:
            raw = raw.strip()
            if raw.startswith("obj "):
                d = dict(item.partition("=")[::2] for item in raw.split()[1:])
                t = int(d["tick"]) + float(d["phase"])
                objects.setdefault(d["index"], []).append(
                    (t, [float(x) for x in d["pos"].split(",")], [float(x) for x in d["vel"].split(",")],
                     d["parent"], int(d["rest"])))
            elif raw.startswith("event="):
                d = dict(item.partition("=")[::2] for item in raw.split())
                # (during the step: a crossing step ends on the next tick)
                t = int(d["tick"]) + (1.0 if d["step_whole"] == "1" else float(d["phase"]))
                events.append((d["event"], d["index"], t, [float(x) for x in d["pos"].split(",")]))
    for series in objects.values():
        series.sort(key=lambda s: s[0])
    return objects, events


def arrival(series, point, before):
    """The game time the path reaches `point` (a hit), from the last line
    before game time `before` at its velocity: what a tick's line can't
    show, the hit between it and the next."""
    last = [s for s in series if s[0] < before - 1e-6 and s[3] == "ffffffff"]
    if not last:
        return None
    t, p, v = last[-1][0], last[-1][1], last[-1][2]
    speed = math.sqrt(sum(x * x for x in v))
    return None if speed == 0 else t + math.dist(p, point) / speed


def proj_quantities(path, distance):
    """proj.sh's quantities: the first shot (from tick 100) and the grenade
    (thrown at 200)."""
    lines = samples(parse(path))
    objects, events = parse_objects(path)
    q = {}
    player = at(lines, 100, 1)
    first = lambda lo, hi: next((i for i, s in sorted(objects.items(), key=lambda kv: kv[1][0][0]) if lo <= s[0][0] < hi), None)
    shot = first(100, 150)
    if shot is not None:
        series = [s for s in objects[shot] if s[3] == "ffffffff"]
        reach = crossing(series, 0, 1e9, lambda s: math.hypot(s[1][0] - player[0], s[1][1] - player[1]), distance)
        q[f"shot: time to {distance:g} units"] = None if reach is None else (reach - 100) / 30.0
        hit = next((e for e in events if e[0] == "hit" and e[1] == shot), None)
        end = next((e for e in events if e[0] == "end" and e[1] == shot), None)
        if hit:
            q["shot: impact x"] = hit[3][0]
            q["shot: impact y"] = hit[3][1]
            q["shot: impact z"] = hit[3][2]
            t = arrival(objects[shot], hit[3], hit[2])
            q["shot: time to impact"] = None if t is None else (t - 100) / 30.0
        q["shot: end (sub-tick)"] = None if end is None else (end[2] - 100) / 30.0
    grenade = first(200, 1e9)
    if grenade is not None:
        series = objects[grenade]
        free = [s for s in series if s[3] == "ffffffff"]
        release = free[0]
        hits = [e for e in events if e[0] == "hit" and e[1] == grenade]
        end = next((e for e in events if e[0] == "end" and e[1] == grenade), None)
        first_hit = hits[0] if hits else None
        flight = [s for s in free if first_hit is None or s[0] <= first_hit[2]]
        q["grenade: release (tick)"] = release[0]
        q["grenade: apex"] = max(s[1][2] for s in flight) - release[1][2]
        if first_hit:
            q["grenade: landing x"] = first_hit[3][0]
            q["grenade: landing y"] = first_hit[3][1]
            q["grenade: landing z"] = first_hit[3][2]
            t = arrival(series, first_hit[3], first_hit[2])
            q["grenade: air time"] = None if t is None else (t - release[0]) / 30.0
        q["grenade: bounces"] = float(len(hits))
        rest = next((s for s in free if s[4]), None)
        if rest:
            q["grenade: rest x"] = rest[1][0]
            q["grenade: rest y"] = rest[1][1]
            q["grenade: rest z"] = rest[1][2]
            q["grenade: settle (sub-tick)"] = (rest[0] - release[0]) / 30.0
        last = free[-1]
        q["grenade: last x"] = last[1][0]
        q["grenade: last y"] = last[1][1]
        q["grenade: fuse (from release)"] = None if end is None else (end[2] - release[0]) / 30.0
    return q


def item_quantities(path, start, end):
    """item.sh's quantities: each item let go after game time `start` (the
    kill), its first landing, where and when it came to rest, and where it
    is at `end`."""
    objects, _ = parse_objects(path)
    q = {}
    dropped = sorted((s[0][0], i) for i, s in objects.items()
                     if any(x[3] == "ffffffff" and x[0] >= start and not x[4] for x in s))
    for number, (_, index) in enumerate(dropped):
        series = [s for s in objects[index] if s[0] >= start and s[3] == "ffffffff"]
        name = f"item {number}"
        released = series[0]
        rest = next((s for s in series if s[4]), None)
        at_tick = next((s for s in series if s[4] and s[0] == int(s[0])), None)
        q[f"{name}: let go (tick)"] = released[0]
        # (the first time it moves up again after falling: the first bounce)
        bounce = next((b for a, b in zip(series, series[1:]) if a[2][2] < 0 <= b[2][2] and b[0] > released[0] + 1), None)
        if bounce:
            q[f"{name}: first bounce (sub-tick)"] = (bounce[0] - released[0]) / 30.0
        q[f"{name}: settle (sub-tick)"] = None if rest is None else (rest[0] - released[0]) / 30.0
        q[f"{name}: settle (at ticks)"] = None if at_tick is None else (at_tick[0] - released[0]) / 30.0
        if rest:
            q[f"{name}: rest x"] = rest[1][0]
            q[f"{name}: rest y"] = rest[1][1]
            q[f"{name}: rest z"] = rest[1][2]
        last = [s for s in series if s[0] <= end][-1]
        q[f"{name}: at {end:g} x"] = last[1][0]
        q[f"{name}: at {end:g} y"] = last[1][1]
        q[f"{name}: at {end:g} z"] = last[1][2]
    return q


def device_quantities(path, since=0.0):
    """lift.sh's and door.sh's quantities (compare.py device): every machine
    whose position moves, by its first appearance's order."""
    machines = {}
    player = []
    with open(path, encoding="utf-8", errors="replace") as f:
        for raw in f:
            if raw.startswith("frame="):
                d = dict(item.partition("=")[::2] for item in raw.split())
                t = int(d["tick"]) + float(d["phase"])
                player.append((t, float(d["pos"].split(",")[2])))
                continue
            raw = raw.strip()
            if not raw.startswith("obj ") or " device=" not in raw:
                continue
            d = dict(item.partition("=")[::2] for item in raw.split()[1:])
            t = int(d["tick"]) + float(d["phase"])
            position, velocity = (float(x) for x in d["device"].split(","))
            enode = [float(x) for x in d["enode"].split(",")] if "enode" in d else None
            machines.setdefault(d["index"], []).append((t, position, velocity, enode))
    q = {}
    # (the machines that move after `since`, by their first move)
    moved = []
    for index, series in machines.items():
        first = next((b[0] for a, b in zip(series, series[1:]) if b[1] != a[1] and b[0] >= since), None)
        if first is not None:
            moved.append((first, index))
    player_at = dict(player)
    for number, (_, index) in enumerate(sorted(moved)):
        series = machines[index]
        name = f"machine {index[-4:]}"
        moved_from = since
        travels = []
        start = None
        for a, b in zip(series, series[1:]):
            if a[0] < moved_from:
                continue
            if start is None and b[1] != a[1]:
                start = a[0]
                origin = a[1]
            elif start is not None and b[1] == a[1] and a[2] == 0.0 and b[1] in (0.0, 1.0):
                # (arrived at the first line at the end, at rest)
                travels.append((start, a[0], origin, b[1]))
                start = None
        # (the first two: an opening and a closing, a lift's way and back)
        travels = travels[:2]
        for k, (t0, t1, p0, p1) in enumerate(travels):
            # (from the last line at rest: a finer step sees the start
            # sooner, within the tick it falls in; shown, not judged. The
            # time from the half way, found linearly between lines, to the
            # arrival is judged)
            q[f"{name}: travel {k} {p0:g}->{p1:g} (sub-tick)"] = t1 - t0
            way = [s for s in series if t0 <= s[0] <= t1]
            half = next(((a[0] + (b[0] - a[0]) * (0.5 - a[1]) / (b[1] - a[1])) for a, b in zip(way, way[1:])
                         if (a[1] - 0.5) * (b[1] - 0.5) <= 0 and a[1] != b[1]), None)
            q[f"{name}: travel {k} half way to arrival (ticks)"] = None if half is None else t1 - half
        enodes = [s for s in series if s[3] is not None]
        if enodes and travels:
            t0, t1 = travels[0][0], travels[0][1]
            riding = [(s[0], player_at[s[0]] - s[3][2]) for s in enodes
                      if t0 + 5 <= s[0] <= t1 - 5 and s[0] in player_at]
            if riding:
                values = [r for _, r in riding]
                mean = sum(values) / len(values)
                q[f"{name}: rider above node, mean"] = mean
                q[f"{name}: rider above node, spread (sub-tick)"] = (sum((v - mean) ** 2 for v in values) / len(values)) ** 0.5
                q[f"{name}: rider above node, largest step change (sub-tick)"] = max(abs(b - a) for a, b in zip(values, values[1:]))
            after = [z for t, z in player if t1 + 30 <= t <= t1 + 60]
            if after:
                q[f"{name}: rider rest z"] = after[-1]
    return q


def vehicle_quantities(path):
    """vehicle.sh's quantities (compare.py vehicle)."""
    series = {}
    with open(path, encoding="utf-8", errors="replace") as f:
        for raw in f:
            raw = raw.strip()
            if not raw.startswith("obj ") or " veh=" not in raw:
                continue
            d = dict(item.partition("=")[::2] for item in raw.split()[1:])
            t = int(d["tick"]) + float(d["phase"])
            series.setdefault(d["index"], []).append(
                (t, [float(x) for x in d["pos"].split(",")], [float(x) for x in d["vel"].split(",")],
                 int(d["rest"]), int(d["air"]), [float(x) for x in d["veh"].split(",")]))
    index = max(series, key=lambda i: math.dist(series[i][0][1], series[i][-1][1]))
    s = sorted(series[index], key=lambda x: x[0])
    q = {}
    hspeed = lambda x: math.hypot(x[2][0], x[2][1])
    def value_at(t, get):
        for a, b in zip(s, s[1:]):
            if a[0] <= t <= b[0]:
                f = 0.0 if b[0] == a[0] else (t - a[0]) / (b[0] - a[0])
                return get(a) + (get(b) - get(a)) * f
        return None
    top = max(x[5][0] for x in s)
    ramp = next((x[0] for x in s if x[0] >= 100 and x[5][0] >= top), None)
    q["speed variable: top"] = top
    q["speed variable: ramp (ticks)"] = None if ramp is None else ramp - 100
    q["speed: 0 to 0.15 (ticks)"] = (lambda c: None if c is None else c - 100)(
        crossing(s, 100, 250, hspeed, 0.15))
    window = [hspeed(x) for x in s if 200 <= x[0] <= 250]
    q["speed: mean 200-250"] = sum(window) / len(window)
    path = lambda t0, t1: sum(math.hypot(b[1][0] - a[1][0], b[1][1] - a[1][1]) for a, b in zip(s, s[1:]) if t0 <= a[0] and b[0] <= t1)
    rest = next((x for x in s if x[0] > 250 and x[3]), None)
    q["stop: distance"] = path(250, rest[0] if rest else 400)
    q["stop: to rest (sub-tick)"] = None if rest is None else rest[0] - 250
    if rest:
        q["stop: rest x"], q["stop: rest y"], q["stop: rest z"] = rest[1]
    sit = [x[1][2] for x in s if 420 <= x[0] <= 550]
    mean = sum(sit) / len(sit)
    q["sit: z mean"] = mean
    q["sit: z spread (cm)"] = 30.48 * (sum((z - mean) ** 2 for z in sit) / len(sit)) ** 0.5
    settle = [x[1][2] for x in s if 290 <= x[0] <= 340]
    q["settle 290-340: z range (cm)"] = 30.48 * (max(settle) - min(settle))
    # (the first jump in the slalom: airborne ticks counted on the tick; the
    # take-off and landing found by the step lines' flag)
    flying = [x for x in s if x[0] >= 640 and x[4] > 0]
    if flying:
        take_off = flying[0][0]
        land = next((x for x in s if x[0] > take_off and x[4] == 0), None)
        q["jump: take-off (sub-tick)"] = take_off
        if land:
            q["jump: air time (sub-tick)"] = land[0] - take_off
            q["jump: landing x"], q["jump: landing y"], q["jump: landing z"] = land[1]
    q["jump: highest z 640-760"] = max(x[1][2] for x in s if 640 <= x[0] <= 760)
    for t in (610, 670, 730, 790):
        q[f"slalom: at {t} x"] = value_at(t, lambda x: x[1][0])
        q[f"slalom: at {t} y"] = value_at(t, lambda x: x[1][1])
    q["slalom: path 550-790"] = path(550, 790)
    last = s[-1]
    q["end: x"], q["end: y"], q["end: z"] = last[1]
    return q


def table(args):
    names = None
    columns = []
    measure = {"ledge": ledge_quantities, "knock": knock_quantities}.get(args.mode, quantities)
    for path in args.traces:
        if args.mode == "item":
            q = item_quantities(path, args.start, args.end)
            names = names or list(q)
            columns.append(q)
            continue
        if args.mode == "device":
            q = device_quantities(path, args.start)
            names = names or list(q)
            columns.append(q)
            continue
        if args.mode == "vehicle":
            q = vehicle_quantities(path)
            names = names or list(q)
            columns.append(q)
            continue
        if args.mode == "proj":
            q = proj_quantities(path, args.distance)
            names = names or list(q)
            columns.append(q)
            continue
        q = measure(samples(parse(path)))
        names = names or list(q)
        columns.append(q)
    failed = False
    labels = [p.replace("\\", "/").rstrip("/").split("/")[-2] if "/" in p.replace("\\", "/") else p for p in args.traces]
    print(f"{'quantity':34}" + "".join(f"{l[-14:]:>16}" for l in labels))
    for name in names:
        base = columns[0][name]
        row = f"{name:34}"
        for column in columns:
            value = column.get(name)
            if value is None or base is None:
                row += f"{'-':>16}"
                failed = True
                continue
            deviation = 0.0 if abs(base) < 1e-9 else 100.0 * (value - base) / abs(base)
            # (a sub-tick time is the finer step's own: shown, not judged;
            # a place in the proj table is judged by its distance, 5 cm)
            place = (args.mode in ("proj", "item", "vehicle") and name.endswith((" x", " y", " z"))) or \
                (args.mode == "device" and name.endswith(("rest z", "mean")))
            tolerance = None if "sub-tick" in name or "bounces" in name else 2.0 if "apex" in name else args.tolerance
            if place:
                off_cm = (value - base) * 30.48
                # (a slalom's place by 2% of the way driven)
                limit = 0.02 * columns[0]["slalom: path 550-790"] * 30.48 if name.startswith("slalom:") else 5.0
                mark = "!" if abs(off_cm) > limit else " "
                failed |= mark == "!"
                row += f"{value:9.3f}{off_cm:+5.1f}cm{mark}"[:16].rjust(16) if column is not columns[0] else f"{value:16.5f}"
                continue
            mark = "!" if tolerance is not None and abs(deviation) > tolerance else " "
            failed |= mark == "!"
            row += f"{value:9.4f}{deviation:+6.2f}%{mark}"[:16].rjust(16) if column is not columns[0] else f"{value:16.5f}"
        print(row)
    print("FAIL (! over the tolerance)" if failed else "PASS")
    return 1 if failed else 0


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="mode", required=True)
    p = sub.add_parser("exact")
    p.add_argument("reference")
    p.add_argument("other")
    p.add_argument("--ticks", type=int, default=600)
    p.add_argument("--from", dest="start", type=int, default=0)
    p.set_defaults(run=exact)
    p = sub.add_parser("rate")
    p.add_argument("trace")
    p.add_argument("--skip-seconds", type=float, default=5.0)
    p.set_defaults(run=rate)
    p = sub.add_parser("table")
    p.add_argument("traces", nargs="+")
    p.add_argument("--tolerance", type=float, default=1.0)
    p.set_defaults(run=table)
    p = sub.add_parser("knock")
    p.add_argument("traces", nargs="+")
    p.add_argument("--tolerance", type=float, default=2.0)
    p.set_defaults(run=table)
    p = sub.add_parser("proj")
    p.add_argument("traces", nargs="+")
    p.add_argument("--tolerance", type=float, default=2.0)
    p.add_argument("--distance", type=float, default=15.0)
    p.set_defaults(run=table)
    p = sub.add_parser("item")
    p.add_argument("traces", nargs="+")
    p.add_argument("--tolerance", type=float, default=2.0)
    p.add_argument("--start", type=float, default=100.0)
    p.add_argument("--end", type=float, default=185.0)
    p.set_defaults(run=table)
    p = sub.add_parser("device")
    p.add_argument("traces", nargs="+")
    p.add_argument("--tolerance", type=float, default=2.0)
    p.add_argument("--start", type=float, default=0.0)
    p.set_defaults(run=table)
    p = sub.add_parser("vehicle")
    p.add_argument("traces", nargs="+")
    p.add_argument("--tolerance", type=float, default=2.0)
    p.set_defaults(run=table)
    p = sub.add_parser("ledge")
    p.add_argument("traces", nargs="+")
    p.add_argument("--tolerance", type=float, default=1.0)
    p.set_defaults(run=table)
    args = parser.parse_args()
    sys.exit(args.run(args))


if __name__ == "__main__":
    main()
