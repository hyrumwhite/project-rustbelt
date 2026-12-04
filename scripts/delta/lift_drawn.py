"""lift_drawn.py <trace> [--index <hex>] [--from T --to T]: a rider on a lift as DRAWN, frame by frame.

Reads a trace with HALO_DELTA_TIME_TRACE_POSES (the lift's type: machines, 80) and
HALO_DELTA_TIME_TRACE_CAMERA=1 (lift.sh with EXTRA_ENV). Per frame: the drawn lift's root (its
elevator node: `pose ... root=`), the drawn camera (`camera ... position=`) and the player's
position (the step line's `pos=`). While the lift moves:

- gap: the camera's height over the drawn lift (constant for a rider standing still): its range,
  standard deviation, and the frame-to-frame change (p50/p90/max, thousandths of a unit), on
  tick-crossing frames and the others;
- evenness of each one's vertical motion: the share of motion on tick-crossing frames against
  their share of game time (ratio 1 even, larger stepped), and the frame-to-frame change of the
  per-game-time speed (p90, %): 0 for perfectly even motion.

The lift is the machine whose drawn root moves most, unless --index names it."""
import sys
import re
import statistics


def pct(values, p):
    if not values:
        return float("nan")
    values = sorted(values)
    return values[min(len(values) - 1, int(p / 100.0 * len(values)))]


def main():
    args = sys.argv[1:]
    path = args[0]
    index = None
    first, last = 0, 1 << 30
    if "--index" in args:
        index = args[args.index("--index") + 1].lower()
    if "--from" in args:
        first = int(args[args.index("--from") + 1])
    if "--to" in args:
        last = int(args[args.index("--to") + 1])
    frames = {}
    order = []
    num = r"(-?[0-9.e+-]+)"
    step_re = re.compile(r"^frame=(\d+) tick=(\d+) s=\S+ s_bits=\S+ whole=(\d) phase=\S+ time=(\S+) seed=\S+ pos=" + num + "," + num + "," + num)
    pose_re = re.compile(r"^  pose frame=(\d+) tick=(\d+) phase=(\S+) index=([0-9a-f]+) type=7 .* root=" + num + "," + num + "," + num)
    cam_re = re.compile(r"^  camera frame=(\d+) tick=(\d+) phase=(\S+) player=0 way=(\S+) position=" + num + "," + num + "," + num)
    with open(path, errors="replace") as f:
        for line in f:
            m = step_re.match(line)
            if m:
                frame = int(m.group(1))
                entry = frames.setdefault(frame, {"lifts": {}})
                # (the frame's first step: its tick and wall time)
                if "tick" not in entry:
                    entry["tick"] = int(m.group(2))
                    entry["time"] = float(m.group(4))
                    order.append(frame)
                entry["whole"] = entry.get("whole", 0) | int(m.group(3))
                entry["player"] = float(m.group(7))
                continue
            m = pose_re.match(line)
            if m:
                frame = int(m.group(1))
                entry = frames.setdefault(frame, {"lifts": {}})
                entry["lifts"][m.group(4)] = float(m.group(7))
                entry["drawn_tick"] = int(m.group(2)) + float(m.group(3))
                continue
            m = cam_re.match(line)
            if m:
                frame = int(m.group(1))
                entry = frames.setdefault(frame, {"lifts": {}})
                entry["camera"] = float(m.group(7))
                entry["way"] = m.group(4)
                entry["drawn_tick"] = int(m.group(2)) + float(m.group(3))
    rows = [frames[f] for f in sorted(frames) if "camera" in frames[f] and frames[f]["lifts"] and "drawn_tick" in frames[f]]
    rows = [r for r in rows if first <= r["drawn_tick"] <= last]
    if index is None:
        motion = {}
        for a, b in zip(rows, rows[1:]):
            for key, z in b["lifts"].items():
                if key in a["lifts"]:
                    motion[key] = motion.get(key, 0.0) + abs(z - a["lifts"][key])
        index = max(motion, key=motion.get)
    rows = [r for r in rows if index in r["lifts"]]
    moving = []
    for a, b in zip(rows, rows[1:]):
        dz = b["lifts"][index] - a["lifts"][index]
        dt = b["drawn_tick"] - a["drawn_tick"]
        if abs(dz) > 1e-4 and dt > 0:
            crossing = int(b["drawn_tick"]) != int(a["drawn_tick"])
            moving.append((a, b, dz, dt, crossing))
    if not moving:
        print("the lift does not move")
        return
    print(f"lift {index}: {len(moving)} moving frames, drawn ticks {moving[0][0]['drawn_tick']:.2f} to {moving[-1][1]['drawn_tick']:.2f}")
    gaps = [b["camera"] - b["lifts"][index] for _, b, _, _, _ in moving]
    print(f"gap camera-lift: mean {statistics.mean(gaps):.4f} range {min(gaps):.4f}..{max(gaps):.4f} "
          f"(p-p {1000 * (max(gaps) - min(gaps)):.1f} thousandths) sd {1000 * statistics.pstdev(gaps):.2f} thousandths")
    for name, sel in (("crossing", True), ("other", False)):
        changes = [1000 * abs((b["camera"] - b["lifts"][index]) - (a["camera"] - a["lifts"][index]))
                   for a, b, _, _, c in moving if c == sel]
        print(f"  gap change a frame, {name} frames ({len(changes)}): p50 {pct(changes, 50):.2f} p90 {pct(changes, 90):.2f} max {max(changes) if changes else 0:.2f}")
    for name, key in (("lift", None), ("camera", "camera"), ("player", "player")):
        def z(r):
            return r["lifts"][index] if key is None else r[key]
        total = sum(abs(z(b) - z(a)) for a, b, _, _, _ in moving)
        cross = sum(abs(z(b) - z(a)) for a, b, _, _, c in moving if c)
        time_total = sum(dt for _, _, _, dt, _ in moving)
        time_cross = sum(dt for _, _, _, dt, c in moving if c)
        share = cross / total if total else 0
        even = time_cross / time_total if time_total else 0
        speeds = [(z(b) - z(a)) / dt for a, b, _, dt, _ in moving]
        jumps = [100 * abs(s1 - s0) / max(abs(s0), 1e-6) for s0, s1 in zip(speeds, speeds[1:])]
        print(f"{name:7s}: crossing share {100 * share:.1f}% (even {100 * even:.1f}%, ratio {share / even if even else 0:.2f}); "
              f"speed change a frame p50 {pct(jumps, 50):.1f}% p90 {pct(jumps, 90):.1f}% max {max(jumps):.0f}%")
    ways = {}
    for _, b, _, _, _ in moving:
        ways[b.get("way")] = ways.get(b.get("way"), 0) + 1
    print("camera ways:", ways)


if __name__ == "__main__":
    main()
