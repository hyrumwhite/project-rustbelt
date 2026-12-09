"""The game time shown against the wall clock it is shown at (9 December 2026): per viewer frame that shows a new game
frame, (game time shown) - (the viewer's look), detrended over +-40 frames, in milliseconds; and what it would be if the
game time were its frame's start (where the game reads its clock) or the look the pacing aimed that frame at (start +
lead). A world moving at v units a second is seen off by v times this error: the camera's and the vehicle's jumps by
the wall clock in hogplay.py that game time does not have.

    python scripts/delta/timeerr.py <hogplay.sh folder or HALO_RT_PLAY_TRACE folder> [--from s --to s]

(--from/--to: the viewer's clock in seconds, to leave out menus, loads and pauses of a played session.)
"""
import argparse
import os
import statistics
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import hogplay as H  # noqa: E402

ap = argparse.ArgumentParser()
ap.add_argument("out")
ap.add_argument("--from", dest="lo", type=float, default=0.0)
ap.add_argument("--to", dest="hi", type=float, default=1e12)
args = ap.parse_args()
game = H.read_game(os.path.join(args.out, "game_trace.txt"))
shown, seen = [], set()
for v in H.read_viewer(os.path.join(args.out, "viewer_trace.txt")):
    if v["g"] in seen or v["g"] not in game or v["g"] - 1 not in game or not (args.lo <= v["t"] <= args.hi):
        continue
    seen.add(v["g"])
    G, P = game[v["g"]], game[v["g"] - 1]
    # (a frame starts where the one before it ended its pacing: the G line's `end`)
    shown.append(dict(t=v["t"], gt=(G["tick"] + G["fraction"]) / 30, start=P["end"], lead=P["lead"] / 1e3, waited=P["wait"] > 0))


def detrend(xs, w=40):
    return [xs[k] - sum(xs[max(0, k - w):k + w + 1]) / len(xs[max(0, k - w):k + w + 1]) for k in range(len(xs))]


runs, cur = [], []
for r in shown:
    if cur and not (0 < r["gt"] - cur[-1]["gt"] < 0.04 and r["t"] - cur[-1]["t"] < 0.04):
        runs.append(cur)
        cur = []
    cur.append(r)
runs.append(cur)
series = {"game time shown - look": [], "frame start - look": [], "start + lead (the look paced for) - look": []}
paced = []
for run in runs:
    if len(run) < 100:
        continue
    for name, f in (("game time shown - look", lambda r: r["gt"] - r["t"]), ("frame start - look", lambda r: r["start"] - r["t"]),
                    ("start + lead (the look paced for) - look", lambda r: r["start"] + r["lead"] - r["t"])):
        series[name] += detrend([f(r) * 1e3 for r in run])[40:-40]
    paced += [r["waited"] for r in run[40:-40]]


def pc(xs, q):
    xs = sorted(xs)
    return xs[int(q * (len(xs) - 1))]


for name, xs in series.items():
    if xs:
        change = [b - a for a, b in zip(xs, xs[1:])]
        print(f"{name:42s} frames {len(xs)}  sd {statistics.pstdev(xs):.3f} ms  p1 {pc(xs, .01):6.2f} p99 {pc(xs, .99):6.2f}"
              f"  frame to frame sd {statistics.pstdev(change):.3f}")
if paced:
    print(f"frames paced (the game waited for the look): {sum(paced) / len(paced):.1%}")
