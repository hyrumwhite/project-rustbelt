"""How many frames one drawn pose series runs behind another (the animation
system's "pose current" measure): for shifts of 0 to --max frames, the mean
node distance between the first trace's frame f and the second's frame f+shift
over the ticks given; the best shift is how far the second is behind.

    python scripts/delta/poses_shift.py <current trace> <other trace> [--fp | --index <hex>] --from T --to T
"""
import argparse
import math
import sys

sys.path.insert(0, __import__("os").path.dirname(__file__))
from poses import series  # noqa: E402


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("a")
    parser.add_argument("b")
    parser.add_argument("--fp", action="store_true")
    parser.add_argument("--index")
    parser.add_argument("--from", dest="start", type=int, default=0)
    parser.add_argument("--to", dest="end", type=int, default=10 ** 9)
    parser.add_argument("--max", type=int, default=12)
    args = parser.parse_args()
    a = series(args.a, args.fp, args.index, args.start, args.end)
    b = series(args.b, args.fp, args.index, args.start, args.end + 5)
    key = "fp" if args.fp else (args.index or next(iter(a)))
    fa = {f: n for f, _, _, n, _, _ in a[key]}
    fb = {f: n for f, _, _, n, _, _ in b[key]}
    results = []
    for shift in range(0, args.max + 1):
        dists = [max(math.dist(p, q) for p, q in zip(n, fb[f + shift]))
                 for f, n in fa.items() if f + shift in fb and len(fb[f + shift]) == len(n)]
        if dists:
            results.append((sum(dists) / len(dists), shift, len(dists)))
    for d, shift, count in sorted(results, key=lambda r: r[1]):
        print(f"shift {shift:2d} frames: mean largest node distance {d:.6f} over {count}")
    best = min(results)
    print(f"best: the second {best[1]} frames behind the first")
    return 0


if __name__ == "__main__":
    sys.exit(main())
