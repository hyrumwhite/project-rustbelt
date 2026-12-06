"""drops.py: dropped items' rest against the floor under them (the fourth session's report of
5 December 2026, floating dropped weapons; scripts/delta/drops.sh's traces).

    python scripts/delta/drops.py <run folder or trace>... [--after T] [--tol D] [--list]

Reads each trace's `obj` lines of items (HALO_DELTA_TIME_TRACE_TYPES=1c with the floor fields:
floor= the structure, scenery or device straight under the item, ground= its ground point
marker's height) and its `pose` lines (HALO_DELTA_TIME_TRACE_POSES=1c: lag= the drawn root's
distance from the tick's). An item counts if it was first seen free (no parent) after tick T
(default 1200: dropped in the run, not placed by the level) and is free at the trace's end. For
each: at rest or not, its last speed, its gap (the gap statistics count items at rest only) (ground point over the floor; the item's position
over the floor where it has no ground point; an item at rest at the end is read at the last tick
with a floor under it, as a level may load another BSP later), and the drawn lag over its last 30 ticks.
Floating: at rest with a gap over D (default 0.05 world units), or not at rest and still (speed
under 0.001 a tick) with a gap over D; sunk: a gap under -D. Prints a line per run and a total per arm (the folder name
without its last `_s<n>`), and with --list every counted item.
"""
import math
import os
import re
import sys
from collections import defaultdict

args = sys.argv[1:]
after = 1200
tol = 0.05
listing = False
paths = []
i = 0
while i < len(args):
    a = args[i]
    if a == "--after":
        after = int(args[i + 1]); i += 2; continue
    if a == "--tol":
        tol = float(args[i + 1]); i += 2; continue
    if a == "--list":
        listing = True; i += 1; continue
    paths.append(a); i += 1

OBJ = re.compile(r"^\s+obj tick=(\d+) phase=\S+ whole=(\d) index=(\w+) type=(\d+) definition=(\w+) parent=(\w+) "
                 r"pos=(\S+) vel=(\S+) rest=(\d)(.*)$")
POSE = re.compile(r"^\s+pose frame=\d+ tick=(\d+) phase=\S+ index=(\w+) type=\d+ parent=(\w+) how=(\S+) lag=(\S+)")


def field(rest, name):
    m = re.search(r"\b" + name + r"=(\S+)", rest)
    return m.group(1) if m else None


def read(path):
    trace = os.path.join(path, "trace.txt") if os.path.isdir(path) else path
    first_free = {}
    last = {}
    last_floor = {}
    lags = defaultdict(list)
    end_tick = 0
    with open(trace, errors="replace") as f:
        for line in f:
            if line.startswith("  obj "):
                m = OBJ.match(line)
                if not m:
                    continue
                tick = int(m.group(1))
                index = m.group(3)
                end_tick = max(end_tick, tick)
                if m.group(6) == "ffffffff":
                    first_free.setdefault(index, tick)
                last[index] = (tick, m)
                # (the last tick's line with a floor found under it: a level that loads another BSP
                # later leaves the items outside it, cluster -1, no floor)
                if m.group(2) == "1" and "floor=-10000" not in m.group(10):
                    last_floor[index] = m
            elif line.startswith("  pose "):
                m = POSE.match(line)
                if m and m.group(3) == "ffffffff":
                    lags[m.group(2)].append((int(m.group(1)), float(m.group(5)), m.group(4)))
    items = []
    for index, t0 in first_free.items():
        if t0 <= after:
            continue
        tick, m = last[index]
        if m.group(6) != "ffffffff" or tick < end_tick - 1:
            continue  # picked up again or gone
        fell = m.group(10)
        if index in last_floor and m.group(9) == "1" and last_floor[index].group(9) == "1":
            m = last_floor[index]  # at rest then and now: the gap as it was while the floor was there
        pos = [float(v) for v in m.group(7).split(",")]
        vel = [float(v) for v in m.group(8).split(",")]
        extra = m.group(10)
        floor = float(field(extra, "floor") or -10000)
        ground = float(field(extra, "ground") or pos[2])
        gap = ground - floor if floor > -9999 else float("nan")
        speed = math.sqrt(sum(v * v for v in vel))
        rest = m.group(9) == "1"
        recent = [l for (t, l, how) in lags.get(index, []) if t >= end_tick - 30]
        lag = max(recent) if recent else float("nan")
        floating = (gap > tol) and (rest or speed < 0.001)
        items.append(dict(index=index, definition=m.group(5), type=m.group(4), dropped=t0, rest=rest, speed=speed,
                          gap=gap, z=pos[2], floor=floor, lag=lag, floating=floating, cluster=field(extra, "cl"),
                          active=field(extra, "active"), pos=pos))
    return items


arms = defaultdict(lambda: [0, 0, 0, 0, 0.0, 0, []])
for path in paths:
    items = read(path)
    name = os.path.basename(os.path.normpath(path if os.path.isdir(path) else os.path.dirname(path)))
    arm = re.sub(r"_s\d+$", "", name)
    n = len(items)
    fl = sum(1 for it in items if it["floating"])
    moving = sum(1 for it in items if not it["rest"] and it["speed"] >= 0.001)
    nofloor = sum(1 for it in items if math.isnan(it["gap"]))
    gaps = sorted(it["gap"] for it in items if not math.isnan(it["gap"]) and it["rest"])
    lagmax = max([it["lag"] for it in items if not math.isnan(it["lag"])] or [0.0])
    print(f"{name}: {n} dropped items, {fl} floating (gap > {tol}), {moving} still moving, {nofloor} with no floor; "
          f"gap max {gaps[-1] if gaps else float('nan'):.3f}, drawn lag max {lagmax:.4f}")
    sunk = sum(1 for it in items if it["gap"] < -tol and it["rest"])
    a = arms[arm]
    a[0] += 1; a[1] += n; a[2] += fl; a[3] += moving; a[4] = max(a[4], lagmax); a[5] += sunk
    a[6].extend(gaps)
    if listing:
        for it in sorted(items, key=lambda it: -(it["gap"] if not math.isnan(it["gap"]) else 99)):
            print(f"  {it['index']} type={it['type']} def={it['definition']} dropped={it['dropped']} rest={int(it['rest'])} "
                  f"speed={it['speed']:.4f} z={it['z']:.3f} floor={it['floor']:.3f} gap={it['gap']:.3f} lag={it['lag']:.4f} "
                  f"cl={it['cluster']} active={it['active']} at {it['pos'][0]:.2f},{it['pos'][1]:.2f}"
                  + ("  FLOATING" if it["floating"] else ""))
print()
print(f"arm: runs, items, floating (gap > {tol}), sunk (gap < -{tol}), still moving, |gap| p50/p90/max, drawn lag max")
for arm in sorted(arms):
    runs, n, fl, moving, lagmax, sunk, gaps = arms[arm]
    absg = sorted(abs(g) for g in gaps) or [float("nan")]
    p = lambda q: absg[min(len(absg) - 1, int(q * len(absg)))]
    print(f"{arm}: {runs} runs, {n} items, {fl} floating ({100.0 * fl / max(n, 1):.1f}%), {sunk} sunk "
          f"({100.0 * sunk / max(n, 1):.1f}%), {moving} moving, |gap| {p(0.5):.3f}/{p(0.9):.3f}/{absg[-1]:.3f}, "
          f"lag max {lagmax:.4f}, gap range {min(gaps or [0]):+.3f}..{max(gaps or [0]):+.3f}")
