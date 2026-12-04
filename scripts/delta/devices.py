"""devices.py <reference trace> <other trace> [--tolerance T]: every device's position and power
at each tick (the `obj` lines of type 7, 8 or 9 at whole=1: HALO_DELTA_TIME_TRACE_TYPES with
0x380 set) in two runs, the devices whose positions part (by more than T, default 0.001) listed
with the first tick they part at and their travel in each run: a door one run opens and the other
does not, a machine moving faster. Written for the playtest of 3 December 2026 (a10's airlock
door stayed shut in delta mode). Exit status 1 when any part."""
import argparse
import sys


def read(path):
    """{index: {tick: (position, power)}} and each index's definition"""
    devices = {}
    for line in open(path, errors="replace"):
        if not line.startswith("  obj ") or " whole=1 " not in line:
            continue
        fields = dict(f.split("=", 1) for f in line.split()[1:] if "=" in f)
        if fields.get("type") not in ("7", "8", "9") or "device" not in fields:
            continue
        position = float(fields["device"].split(",")[0])
        devices.setdefault(fields["index"], {})[int(fields["tick"])] = (position, float(fields.get("power", "0")))
    return devices


def travel(series):
    """the ticks a device moved at, as runs 'from-to (start->end)'"""
    ticks = sorted(series)
    runs = []
    start = None
    for a, b in zip(ticks, ticks[1:]):
        moving = series[b][0] != series[a][0]
        if moving and start is None:
            start = a
        if not moving and start is not None:
            runs.append(f"{start}-{a} ({series[start][0]:.3f}->{series[a][0]:.3f})")
            start = None
    if start is not None:
        runs.append(f"{start}-{ticks[-1]} ({series[start][0]:.3f}->{series[ticks[-1]][0]:.3f})")
    return runs


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("reference")
    parser.add_argument("other")
    parser.add_argument("--tolerance", type=float, default=0.001)
    parser.add_argument("--to", type=int, default=None, help="the last tick compared")
    args = parser.parse_args()
    a = read(args.reference)
    b = read(args.other)
    if args.to is not None:
        a = {k: {t: v for t, v in s.items() if t <= args.to} for k, s in a.items()}
        b = {k: {t: v for t, v in s.items() if t <= args.to} for k, s in b.items()}
    parted = 0
    moving = 0
    for index in sorted(set(a) | set(b)):
        sa, sb = a.get(index, {}), b.get(index, {})
        ticks = sorted(set(sa) & set(sb))
        if travel(sa) or travel(sb):
            moving += 1
        first = next((t for t in ticks if abs(sa[t][0] - sb[t][0]) > args.tolerance), None)
        if first is None:
            continue
        parted += 1
        print(f"{index}: parts at tick {first} ({sa[first][0]:.4f} against {sb[first][0]:.4f})")
        print(f"   reference: {', '.join(travel(sa)[:6]) or 'still'}")
        print(f"   other:     {', '.join(travel(sb)[:6]) or 'still'}")
    print(f"{len(set(a) | set(b))} devices, {moving} moving in either run, {parted} parting")
    sys.exit(1 if parted else 0)


main()
