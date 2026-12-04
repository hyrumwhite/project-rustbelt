"""actors.py <run dir or trace> ... [--type 7] [--first 1200] [--window 250] [--windows 7] [--per-run]

Reads the `actor=` lines (HALO_DELTA_TIME_TRACE_ACTORS=1, a line a tick per actor) of b30mig.sh's
runs and measures the actors of one type (7: marines) in each window after a migration:
  arrive   ticks from the window's start to the actor's last move in it (a move: over 0.01 a tick)
  path     the distance walked in the window (sum of the per-tick moves, horizontal)
  moving   the share of the window's ticks with a move
  holds    the number of stands of 30 ticks or more between two moves in the window
  thwart   ticks with movement_thwarted, and its rising edges (`thw+`)
  fpchg    changes of the destination firing position (path destination type 3)
  fire     ticks with a fire target (target != 0)
--skip-alert leaves out an actor-window spent all in alert mode (2: an actor that never took
the migration, as b30's marines stuck after the Pelican's drop). Prints a line per run (with --per-run) and, over all runs given, the mean and its standard error
per metric, each actor-window one sample. Group runs by mode on the command line (one call per
mode) and compare the means."""
import math
import os
import re
import sys

args = sys.argv[1:]


def option(name, default):
    if name in args:
        i = args.index(name)
        value = args[i + 1]
        del args[i:i + 2]
        return type(default)(value)
    return default


kind = option('--type', 7)
first = option('--first', 1200)
window = option('--window', 250)
windows = option('--windows', 7)
per_run = '--per-run' in args
skip_alert = '--skip-alert' in args
args = [a for a in args if a not in ('--per-run', '--skip-alert')]

line_re = re.compile(r'conv tick=(\d+) .*actor=(\w+) unit=\w+ type=(\d+) pos=([-\d.]+),([-\d.]+),([-\d.]+) '
                     r'mode=(\d+) action=(\d+) combat=(\d+) moving=(\d) complete=(\d) thwarted=(\d) .* target=(-?\d+) '
                     r'.* dtype=(-?\d+) dfp=(-?\d+)')
metrics = ['arrive', 'path', 'moving', 'holds', 'thwart', 'thw+', 'fpchg', 'fire']


def measure(path):
    if os.path.isdir(path):
        path = os.path.join(path, 'trace.txt')
    per = {}
    for line in open(path, errors='replace'):
        if ' actor=' not in line:
            continue
        m = line_re.search(line)
        if not m or int(m.group(3)) != kind:
            continue
        tick = int(m.group(1))
        per.setdefault(m.group(2), {})[tick] = (float(m.group(4)), float(m.group(5)), int(m.group(12)),
                                                int(m.group(13)), int(m.group(14)), int(m.group(15)), int(m.group(7)))
    samples = []
    for actor, ticks in per.items():
        for w in range(windows):
            start = first + w * window
            rows = [(t, ticks.get(t)) for t in range(start, start + window)]
            if any(r is None for _, r in rows):
                continue
            if skip_alert and all(r[6] == 2 for _, r in rows):
                continue
            moves = [math.dist(rows[i - 1][1][:2], rows[i][1][:2]) for i in range(1, len(rows))]
            moving = [d > 0.01 for d in moves]
            last = max([i + 1 for i, mv in enumerate(moving) if mv], default=0)
            holds, run, seen = 0, 0, False
            for mv in moving:
                if mv:
                    if seen and run >= 30:
                        holds += 1
                    run, seen = 0, True
                else:
                    run += 1
            thw = [r[2] for _, r in rows]
            fp = [r[5] for _, r in rows if r[4] == 3]
            samples.append({
                'arrive': last,
                'path': sum(d for d in moves if d > 0.01),
                'moving': sum(moving) / len(moves),
                'holds': holds,
                'thwart': sum(thw),
                'thw+': sum(1 for i in range(1, len(thw)) if thw[i] and not thw[i - 1]),
                'fpchg': sum(1 for i in range(1, len(fp)) if fp[i] != fp[i - 1]),
                'fire': sum(1 for _, r in rows if r[3] != 0),
            })
    return samples


everything = []
for path in args:
    s = measure(path)
    everything += s
    if per_run and s:
        print('%-34s n=%3d ' % (os.path.basename(path.rstrip('/\\')), len(s)) +
              ' '.join('%s %.2f' % (k, sum(x[k] for x in s) / len(s)) for k in metrics))
n = len(everything)
if n:
    out = []
    for k in metrics:
        v = [x[k] for x in everything]
        mean = sum(v) / n
        sd = math.sqrt(sum((a - mean) ** 2 for a in v) / max(n - 1, 1))
        out.append('%s %.3f±%.3f' % (k, mean, sd / math.sqrt(n)))
    print('runs %d samples %d: ' % (len(args), n) + '  '.join(out))
