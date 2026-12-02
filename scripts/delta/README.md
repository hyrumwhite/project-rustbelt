# scripts/delta

The harness of the delta time conversion (`docs/delta-time-plan.md`). The game
writes a trace (`HALO_DELTA_TIME_TRACE`, OpenCE's `port/linux/game/delta_time.c`):
one line per simulation step in delta mode, one per tick on the old path, with
the frame, the integer tick, the step's size `s` and `whole`, the tick phase,
the wall clock, the global random seed, player 0's position and velocity (in
decimal and as float bits) and a hash over every object's position,
orientation and velocities.

## run.sh

    scripts/delta/run.sh <map> <old|clock|hz> <label>

runs the game alone (hidden, unsynced, no audio; `VIEWER=1` through the
viewer) on the map with the old path, delta mode on the clock, or delta mode at
a fixed rate (`HALO_DELTA_TIME_FIXED=<hz>`), and quits once tick `TICKS`
(900) is traced. Output goes to `$DELTA_OUT/<label>` (default the temporary
folder's `halo_delta`), never the repo: `trace.txt`, `log.txt`, `env.txt`.
Scripted state: `TELEPORT`/`TELEPORT_TIME`/`TELEPORT_COMMAND`, `HS`/`HS_TIME`,
`TEST_INPUT`; the simulation: `SIM=all|<names>|check` (check: every system
with `:check`, the C kept and the Rust compared; the DLL is
`target/i686-pc-windows-msvc/release/halo_sim.dll`). See the script's header.

## compare.py

    python scripts/delta/compare.py exact <old trace> <delta trace>   # must be identical tick by tick
    python scripts/delta/compare.py rate <clock trace>                # ticks a second by the wall clock
    python scripts/delta/compare.py table <30 Hz trace> <60> <144>    # stub: measured quantities by rate

## Phase 0's checks

    for r in old 30 60 144; do TELEPORT=... scripts/delta/run.sh a10 $r p0_$r; done
    python scripts/delta/compare.py exact $DELTA_OUT/p0_old/trace.txt $DELTA_OUT/p0_144/trace.txt
    SIM=check scripts/delta/run.sh a10 60 p0_check    # then grep "halo_sim:" in its log.txt
