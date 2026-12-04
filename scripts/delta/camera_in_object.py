"""camera_in_object.py <trace> [--index <hex>] [--type N] [--from T --to T]: the drawn camera in a
drawn object's frame, frame by frame (a camera riding or inside a moving object: a30's lifepod).

Reads a trace with HALO_DELTA_TIME_TRACE_POSES (the object's type) and
HALO_DELTA_TIME_TRACE_CAMERA=1. Per frame the camera's position is put in the object's drawn root
node frame (`pose ... root=` and `rf=`, forward and left; up their cross product). Prints, for the
window, the camera ways seen, the local position's range on each axis, and the frame-to-frame
change of the local position (p50/p90/max, thousandths of a unit) on tick-crossing frames and the
others: a camera fixed in the object changes by nothing; one drawn at another instant than the
object changes by the object's motion between those instants. The object is the one of `--type`
(default 1, vehicles) whose drawn root moves most in the window, unless --index names it."""
import re
import sys


def pct(values, p):
    if not values:
        return float("nan")
    values = sorted(values)
    return values[min(len(values) - 1, int(p / 100.0 * len(values)))]


def main():
    args = sys.argv[1:]
    path = args[0]
    opt = lambda name, default: args[args.index(name) + 1] if name in args else default
    index = opt("--index", None)
    kind = int(opt("--type", "1"))
    first, last = float(opt("--from", "0")), float(opt("--to", "1e9"))
    frames = {}
    num = r"(-?[0-9.e+-]+)"
    pose_re = re.compile(r"^  pose frame=(\d+) tick=(\d+) phase=(\S+) index=([0-9a-f]+) type=(\d+) parent=(\S+) how=(\S+) .*root="
                         + num + "," + num + "," + num + r" .*rf=" + ",".join([num] * 6))
    cam_re = re.compile(r"^  camera frame=(\d+) tick=(\d+) phase=(\S+) player=0 way=(\S+) position=" + num + "," + num + "," + num)
    with open(path, errors="replace") as f:
        for line in f:
            m = pose_re.match(line)
            if m and int(m.group(5)) == kind:
                entry = frames.setdefault(int(m.group(1)), {"objects": {}})
                g = [float(m.group(i)) for i in range(8, 17)]
                entry["objects"][m.group(4)] = (g[0:3], g[3:6], g[6:9], m.group(7))
                entry["t"] = int(m.group(2)) + float(m.group(3))
                continue
            m = cam_re.match(line)
            if m:
                entry = frames.setdefault(int(m.group(1)), {"objects": {}})
                entry["camera"] = [float(m.group(i)) for i in (5, 6, 7)]
                entry["way"] = m.group(4)
                entry["t"] = int(m.group(2)) + float(m.group(3))
    rows = [frames[k] for k in sorted(frames) if "camera" in frames[k] and frames[k]["objects"] and first <= frames[k]["t"] <= last]
    if not rows:
        print("no frames")
        return
    if index is None:
        motion = {}
        for a, b in zip(rows, rows[1:]):
            for key, value in b["objects"].items():
                if key in a["objects"]:
                    motion[key] = motion.get(key, 0.0) + sum(abs(value[0][i] - a["objects"][key][0][i]) for i in range(3))
        index = max(motion, key=motion.get)
    rows = [r for r in rows if index in r["objects"]]
    local = []
    for r in rows:
        root, fwd, left, how = r["objects"][index]
        up = [fwd[1] * left[2] - fwd[2] * left[1], fwd[2] * left[0] - fwd[0] * left[2], fwd[0] * left[1] - fwd[1] * left[0]]
        d = [r["camera"][i] - root[i] for i in range(3)]
        local.append(([sum(d[i] * axis[i] for i in range(3)) for axis in (fwd, left, up)], r["t"], r["way"], how))
    ways = {}
    hows = {}
    for _, _, way, how in local:
        ways[way] = ways.get(way, 0) + 1
        hows[how.split(":")[0]] = hows.get(how.split(":")[0], 0) + 1
    print(f"object {index}: {len(local)} frames, ticks {local[0][1]:.2f} to {local[-1][1]:.2f}; camera ways {ways}; object drawn {hows}")
    for axis, name in enumerate(("forward", "left", "up")):
        values = [l[0][axis] for l in local]
        print(f"  local {name:7s}: {min(values):.3f} .. {max(values):.3f}")
    for name, sel in (("crossing", True), ("other", False)):
        changes = []
        for (a, ta, wa, _), (b, tb, wb, _) in zip(local, local[1:]):
            if (int(tb) != int(ta)) == sel:
                changes.append(1000 * sum((b[i] - a[i]) ** 2 for i in range(3)) ** 0.5)
        print(f"  change a frame, {name} frames ({len(changes)}): p50 {pct(changes, 50):.1f} p90 {pct(changes, 90):.1f} max {max(changes) if changes else 0:.1f}")


if __name__ == "__main__":
    main()
