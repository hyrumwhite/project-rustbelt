# scripts/delta

The harness of the delta time conversion (`docs/delta-time-plan.md`). The game
writes a trace (`HALO_DELTA_TIME_TRACE`, OpenCE's `port/linux/game/delta_time.c`):
one line per simulation step in delta mode, one per tick on the old path, with
the frame, the integer tick, the step's size `s` and `whole`, the tick phase,
the wall clock, the global random seed, player 0's position and velocity (in
decimal and as float bits), a hash over every object's position, orientation
and velocities, and player 0's biped's crouch and airborne flag.
`HALO_DELTA_TIME_TRACE_OBJECTS=<from>,<to>` adds a line per object at those
ticks (to find what two runs differ in).

## run.sh

    scripts/delta/run.sh <map> <old|clock|hz> <label>

runs the game alone (hidden, unsynced, no audio; `VIEWER=1` through the
viewer) on the map with the old path, delta mode on the clock, or delta mode at
a fixed rate (`HALO_DELTA_TIME_FIXED=<hz>`), and quits once tick `TICKS`
(900) is traced. A campaign map is `levels\<map>\<map>`, any other
`levels\test\<map>\<map>` (multiplayer, no game engine: the player spawns at
once, no AI). Output goes to `$DELTA_OUT/<label>` (default the temporary
folder's `halo_delta`), never the repo: `trace.txt`, `log.txt`, `env.txt`,
and with `VIEWER=1 SHOTS="--screenshot-every N --screenshot-from F
--screenshot-after A"` the viewer's captures. Scripted state:
`TELEPORT`/`TELEPORT_TIME`/`TELEPORT_COMMAND`, `WEAPON`, `HS`/`HS_TIME`,
`TEST_INPUT`; the simulation: `SIM=all|<names>|check` (check: every system
with `:check`, the C kept and the Rust compared; the DLL is
`target/i686-pc-windows-msvc/release/halo_sim.dll`); `SYSTEMS` is
`HALO_DELTA_TIME_SYSTEMS`. See the script's header.

`HALO_TEST_INPUT=move:<items>` (OpenCE's `xinput_sdl.c`) is a scripted player
on game time, so that runs repeat at any rate: items separated by `;`,
`<from>:<to>=<forward>,<left>` the stick, `jump@<tick>`,
`crouch@<from>:<to>`, `fire@<from>:<to>`, `yaw@<from>:<to>=<a>,<b>` the
facing turned from a to b degrees (a == b for runs compared exactly: a turn
read at a frame's own time is not on the tick), `action@<from>:<to>` the
action button held (getting into a vehicle). A full stick stands a crouched
biped up; crouch-walk at 0.9. While a yaw item holds the facing, the vehicle
camera's pitch autolevel and limits are left out (player_control.c: they eased
the pitch by each frame's time and clamped it by the vehicle's tilt as each
frame found it, and old-path runs in a vehicle did not repeat).
`HALO_TEST_INPUT_TICKS=1` reads the items on the tick alone (no phase), so
that the ticks see the same input at any rate (the vehicles system's
tick-for-tick comparison).

## player.sh

    scripts/delta/player.sh <old|clock|hz> <label>

Phase 1's scenario on bloodgulch (see its header for the ticks): a run, the
stop, a strafe, a standing jump, a crouch, a fall from 3 units, a run up a
slope with a running jump, a crouched walk.

`ledge.sh` (prisoner: two walk-offs of 1.8 units, `compare.py ledge`) and
`knock.sh` (hangemhigh: a frag thrown into a wall at the feet, the blast's
knockback, `compare.py knock`; `throw@<tick>` in `move:`) are run the same way.

Phase 2's scenarios (each traces its objects every step with
`HALO_DELTA_TIME_TRACE_TYPES=<object type mask, hex>`: an `obj` line per
object, and `event=hit` / `event=end` lines for a projectile's hits and its
end, at the point hit):

    scripts/delta/proj.sh <rate> <label>   # bloodgulch: one shot (WEAPON, PITCH) at 100, a grenade at 200
    scripts/delta/item.sh <rate> <label>   # bloodgulch: the player killed at KILL (100): its weapon and grenades drop (ITEM_XY, ITEM_Z: where)
    scripts/delta/ai.sh <rate> <label>     # a campaign level's AI left alive (AI_MAP=b30 TELEPORT= TICKS=1100: the beach)

    scripts/delta/vehicle.sh <rate> <label> # bloodgulch: VEHICLE=warthog|tank driven (see its header)

    scripts/delta/lift.sh <rate> <label>   # b40: the player on lift d (BSP 11 loaded at 1290, moved at 1300), the lift sent down at 1360
    scripts/delta/door.sh <rate> <label>   # b40 as it plays: an outer door opens at about 657 and closes about 160 ticks later

The playtest of 3 December 2026's:

    scripts/delta/a10door.sh <rate> <label>      # a10's airlock door blown open by script (power 1, set open at once, power 0) with BSP 2 loaded
    scripts/delta/leveldevices.sh <map> <rate> <label>  # a level as it plays, every device traced (TYPES=380)
    python scripts/delta/devices.py <reference trace> <other trace> [--to T]  # the devices whose positions part
    scripts/delta/b30hog.sh <rate> <label>       # b30's Warthog delivery by test commands; `sound` lines (HALO_DELTA_TIME_TRACE_SOUNDS=1)
    scripts/delta/b30lz.sh <rate> <label>        # b30's landing zone by the mission script: the player walked through its volumes (HALO_SIM_SEQUENCE), the delivery's and boarding's lines in `sound` lines

`HALO_SIM_SEQUENCE="<tick>:tp:x,y,z,yaw|<tick>:hs:<command>|..."` (halo_sim.c) moves the player or evaluates a command at each tick in turn.

The bipeds question of 4 December 2026 (do AI bipeds behave differently in kind?):

    scripts/delta/b30mig.sh <rate> <label>       # b30's marines sent through the landing zone's squads by ai_migrate, the mission script stopped (SEED=n: n global random draws at tick 100, the perturbation; DX; ENEMY=1)
    python scripts/delta/actors.py [--skip-alert] [--per-run] <runs...>  # per migration window: arrival, path, moving share, holds, thwarted, firing-position changes

Sample by SEED, not DX alone: the Pelicans' drop (tick ~1200) comes before any DX teleport, so
DX-only samples share one drop. `actor=` lines now carry `fp=` (current firing position),
`dtype=` and `dfp=` (the path's destination type and firing position).

The drawn pops of tick-kept bipeds (5 December 2026):

    python scripts/delta/pops.py <trace> [--from T] [--worst N]   # per unit class, the drawn root's move on tick-crossing frames off the neighbours' (thousandths of a unit; p50/p90/p99/max, against other frames), along/vertical parts, rotation
    scripts/delta/b30nade.sh <rate> <label>    # b30: the player in the camp throwing frags at the Grunts from 1230, the AI fighting back; poses and projectiles traced
    scripts/delta/b30push.sh <rate> <label>    # b30: braindead marines, the player walking into one from 1210 (player jitter against a tick-kept biped)

`b30lz.sh` takes `SEED=n` (n random draws at tick 100) for perturbed samples of the delivery line.

`HALO_DELTA_TIME_TRACE_CONVERSATIONS=1` adds `conv` lines at each conversation's start
(ai_communication.c): per participant the player's head and aim, each candidate actor's place,
player rating, distance, sight (`blocked`), facing and the test that rejected it
(`not-near-player` is a rating under 2.0 for the first participant found: no marine within about 9
units of a player looking away), the result, and the conversation's lines with each variant's
sound. `HALO_DELTA_TIME_TRACE_ACTORS=1` adds an `actor=` line a tick per actor (place, mode,
action, combat status, moving/complete/thwarted/at destination, throttle, fire state, speech).
On b30lz.sh: `grep ' conv ' <trace> | grep 'jeep_delivery participant=2'`.

`HALO_DELTA_TIME_TRACE_SOUNDS=1` adds a `sound` line for each impulse sound started (tick, wall
clock in ms, class, tag; class 44 is scripted dialogue). Fixed-rate runs part from the old path
where the game counts by frames rather than ticks (a checkpoint save's `ticks_until_next_save_check`
in main.c runs a frame at a time; a10 at tick 2477 at any fixed rate, 30 included, the old path
having many frames a tick): compare such levels to before the first save (`devices.py --to`).

(vehicle.sh traces bipeds and vehicles, `=3`: a vehicle's `veh=` speed,
slide, turn, `thr=` and `face=` its control's throttle and facing, `fwd=`,
`up=`, `spin=` and `air=` its airborne ticks.)

(both trace bipeds and machines, `HALO_DELTA_TIME_TRACE_TYPES=81`: a
device's `device=<position>,<velocity> power=`, a machine's `elev=` (its
elevator node as last carried) and `enode=` (the node as it stands)).
`compare.py proj` (`--distance` for the shot's time to a distance),
`compare.py item` and `compare.py device` (`--start 1300` for the lift: the
machines that move after it) read them. A level whose player dies reverts about 92
ticks later: keep `TICKS` under it. The AI's paths are its decisions', which
part at any difference in where a biped stands: ai.sh is read for walk speeds
and the move over each tick against the velocity, not for where each one
ends.

Phase 3's (the `animation` system) drawn poses: `HALO_DELTA_TIME_TRACE_POSES=<object type mask,
hex>` adds a `pose` line a frame for each object of those types (the way it was drawn, `ahead`,
`blend`, `offset` or `none:...`; `lag=` its distance from the tick's pose, 0 at a phase of 0
when the pose is current; every node in the drawn root node's frame), and
`HALO_DELTA_TIME_TRACE_FP=1` an `fp` line a frame (the first-person weapon's nodes in the
camera's frame).

    scripts/delta/fpw.sh <rate> <label>    # bloodgulch: an assault rifle; walk, fire, reload, strafe, a burst, walk
    python scripts/delta/poses.py <trace> [--fp | --index <hex>] [--from T --to T] [--bound B]
    python scripts/delta/poses_shift.py <current trace> <other trace> [--fp] --from T --to T

Each `pose` line also carries `fn=`, the object's four function values as drawn (the
`functions` system's blend, else the tick's). `HALO_DELTA_TIME_TRACE_LIGHTS=1` (with
`HALO_DELTA_TIME_TRACE_POSES` set) adds a `light` line a frame for each light the viewer is sent
(position, colour, radius: the `lights` system's), and `HALO_DELTA_TIME_TRACE_CAMERA=1` a
`camera` line a frame for the drawn camera and the way it went (`blend`, `now`, `anim`, `rel`,
`cut`, ...; `anim` the `cameras` system's). In fixed-rate runs the observer and the scripted
camera's timer still go by the wall clock's frame time: a camera drawn as the observer has it is
uneven frame to frame there (about 10% on a10's opening). `scratchpad cam.py`-style reading: the
share of the camera's motion on tick-crossing frames and its evenness frame to frame.

The animation survey (3 December 2026): a unit's `pose` line also carries `rf=` (the drawn root
node's forward and left), `u=` (its animation state, base seat, seat, desired state, base
animation:frame, replacement, overlay, soft ping, emotion, transition frame:count) and `def=`
(its definition's name).

    python scripts/delta/states.py <trace> [--world] [--changes keep|skip|only] [--from T --to T]

per unit and animation state (and per channel: `act`, `ovl`, `ping`, `interp`) the share of
drawn node motion on tick-crossing frames, the share an even motion gives (the crossing frames'
share of game time, so on-the-clock runs read right) and their ratio (1 even, large stepped);
`--world` measures the nodes in the world (the body's turn and travel), `--changes skip` leaves
out the frames where an animation changed (a state's first frame is a one-frame correction: the
ahead pose could not know it). A fight with fleeing Grunts on b30: `AI_MAP=b30 TICKS=1100
HS="(begin (object_cannot_take_damage (players)) (ai_kill beach_lz/camp_elite) (ai_kill
beach_lz/arch_elite) (ai_kill beach_lz/last_elite))" HS_TIME=600
EXTRA_ENV=HALO_DELTA_TIME_TRACE_POSES=1 scripts/delta/ai.sh 144 <label>` (ai.sh's TELEPORT
default applies when TELEPORT is empty: the player stands at -35,-21 out of the fight); the
player in the camp: `TELEPORT=-52.0,16.0,3.2,90 TELEPORT_TIME=450
TELEPORT_COMMAND="(object_cannot_take_damage (players))"`. A/B of a drawn-only switch: two runs
at 144 with and without it are tick for tick the same (`compare.py exact`), so the same states.

`poses.py`: per object the largest node move a frame, at tick-crossing frames against the
others (a pose held to the tick or a tick behind moves at the crossing frames alone), the frames
over the bound (pops), the lag at a phase of 0. `poses_shift.py`: how many frames one series
runs behind another (the old blend is a tick behind).

`run.sh` deletes the game's map caches (`cache*.map`, about 600 MB) from the run's scratch
settings folder after each run: hundreds of runs filled the disk.

The drawn-only systems (`aim`, `functions`, `lights`, `cameras`) change no tick: each is checked
by a run at 144 with and without its name (`SYSTEMS=...`) compared with `compare.py exact`, and
measured by the share of change on tick-crossing frames (21% is even at 144).

The playtest of 4 December 2026's:

    scripts/delta/b40bsp.sh <rate> <label>   # b40: Grunts fighting the player in the corridor joining BSPs 1 and 8, the player stepping into its switch volumes every 40 ticks (the halt at tick 22848: `grep -a EXCEPTION log.txt`; a halted game is stopped by TIMEOUT, 300)
    python scripts/delta/lift_drawn.py <trace> [--index <hex>] [--from T --to T]     # a lift's rider as drawn: the camera's height over the drawn platform and each one's evenness (HALO_DELTA_TIME_TRACE_POSES=80 HALO_DELTA_TIME_TRACE_CAMERA=1)
    python scripts/delta/camera_in_object.py <trace> [--index <hex>] [--type N] [--from T --to T]  # the drawn camera in a drawn object's frame (a30's lifepod: --from 460 --to 620 with POSES=3, CAMERA=1)

The fourth session's report of 5 December 2026 (floating dropped weapons):

    scripts/delta/a10drops.sh <rate> <label>  # a10's containment_2 (BSP 4, metal floor at 2.03): the encounter placed and killed by ai_kill, CYCLES (4 in the tables) rounds 200 ticks apart; FIGHT=1 the player firing instead
    scripts/delta/drops.sh <rate> <label>     # b30's beach: the landing zone's Covenant killed at 1230, the marines at 1300 (NADES=1: frags thrown first)
    python scripts/delta/drops.py [--after T] [--tol D] [--list] <runs...>  # per run and per arm (folder name without _s<n>): dropped items, floating (gap > D), sunk (gap < -D), still moving, |gap| p50/p90/max, drawn lag

Both take `SEED=n` and trace every step's free items with `floor=` (structure, scenery or a device
straight under the item), `ground=` (its ground point marker's height), `iflags=`, `cl=` (cluster)
and `active=` (delta_time.c, with `HALO_DELTA_TIME_TRACE_TYPES` naming items), and their drawn
poses. The gap is ground point minus floor: within 0.011 of 0 for every item on the old path. a10
loads another BSP late in the run (items then cluster -1): drops.py reads an item at rest at the
last tick with a floor under it. Use `--after 330` for a10drops, the default 1200 for drops.sh.

The fifth session's report of 6 December 2026 (a talking crewman's jitter):

    scripts/delta/a10talk.sh <rate> <label>   # a10 reset at 30 (map_reset), the cryo tutorial's technician speaking a10_010 (246), a10_020 (366), a10_040 (577), to 700; ESCAPE=1: the tutorial stopped at 700, mission_cryo_explosion's a10_450 (701, he talks, runs to the door, turns), the player moved into cryo_explosion_trigger_1 at 1300, a10_460 at about 1305 (he turns as he speaks), to 1900
    python scripts/delta/talk.py <trace> [--index <hex>] [--from T --to T] [--nodes 16,12] [--states 0|2,3|28]  # a speaking unit's face nodes as drawn: the share of their turn on tick-crossing frames against even, the ratio (1 even), frames held through a tick, reversals

The technician is `e3f80001` in these runs; his jaw is node 16 and node 12 moves with it.
`HALO_DELTA_TIME_TRACE_AXES=1` adds `axes=` to each `pose` line (every node's forward and up in the
drawn root node's frame: a node turning in place moves no node's position), unit `pose` lines carry
`m=` (the mouth aperture as the datum stands), and `HALO_DELTA_TIME_TRACE_POSES_FROM=<tick>` and
`HALO_DELTA_TIME_TRACE_POSES_DEF=<name>` (a definition's last name part, `crewman`) keep a long
run's trace small. `HALO_SIM_SEQUENCE` takes `<tick>:skip` (halo_sim.c: the cinematic skipped
as the accept button does, when the script allows it). "Old drawing" is delta mode with `SYSTEMS=none` (everything blended a tick
behind, as the old path draws; the old path writes no `pose` lines).

The sixth session's reports of 7 December 2026 (the shotgun reload; the Warthog's start):

    scripts/delta/shotgun.sh <rate> <label>   # bloodgulch: WEAPON (the shotgun) given at 30; four shots (60-150), a reload (200: enter, three shells, exit), a shot (330), a one-shell reload (360), a melee (450), a grenade (500), to 560; the first-person weapon traced a frame (HALO_DELTA_TIME_TRACE_FP=1); INPUT replaces the input
    python scripts/delta/fpstates.py <trace> [--from T --to T] [--events] [--worst N]  # the first-person weapon's crossing frames by state and by change of state: the excess of the crossing frame's move over its neighbours', whether the ahead copy guessed the new state; --events: each change with its peak (largest move a frame through the tick after it) against the tick before
    scripts/delta/hogstart.sh <rate> <label>  # a Warthog the player drives started from rest, forward and in reverse; MAP=bloodgulch (no riders, starts 130,300,460) or MAP=b30 (b30's jeep at beach_lz_banshee_flag with two marines seated by vehicle_load_magic, starts 1400,1560,1720); poses of bipeds and vehicles and the camera traced a frame
    python scripts/delta/hogstart.py <trace> [--index <hex>] [--starts a,b,c] [--window -5,20] [--frames]  # the jump (a frame's move off its neighbours' velocities, by game time) of the vehicle, the camera, the camera in the vehicle's frame and each rider in the vehicle's frame, per start window against steady driving

`fp` lines now carry `st=` (the tick's state:animation:frame), `ip=` (its interpolation
frame:count), `ah=` (the ahead copy's valid:state:animation:frame) and `mv=` (the moving
animation); unit `pose` lines carry `sa=` and `sd=` (the seat's acceleration as shown and as last
wanted: the seated sway, units.c's unit_seat_update). `HALO_TEST_INPUT=move:` takes
`melee@<tick>` (B held 3 ticks). Weapon tags for `WEAPON` with spaces are passed whole, as
`WEAPON='weapons\sniper rifle\sniper rifle'`. b30 runs part run to run (object indices differ),
so hogstart.py picks the vehicle the player's cyborg sits in.

The seventh session's report of 8 December 2026 (the Warthog's frame jumps at start, stop and
turns):

    MAX_FPS=144 scripts/delta/hogdrive.sh clock <label>  # bloodgulch's Warthog driven alone: throttle changed between ticks (start 130.37, stop 230.61, reverse 260.43, let go 300.52, start 330.29, stop 450.83), steering by the right stick (look@), a hard turn at 350-359 that presses the chase camera into the ground; on the clock with a frame cap, as in play (at a fixed rate the observer still goes by the wall clock); `old` for the old path
    python scripts/delta/hogdrawn.py <trace> [--events a,b,...] [--series ...] [--frames a:b]  # per drawn frame: the vehicle and its forward in the world, the camera and its forward, the vehicle in the camera's frame, the driver in the vehicle's frame, the driver's and the vehicle's own nodes (largest node) in their roots' frames; jumps per event window against the steady 99th percentile, and the largest jumps
    scripts/delta/hogseat.sh <rate> <label> + hogseat.py  # seats taken and left (b30), as before

`HALO_TEST_INPUT=move:` takes `look@<from>:<to>=<x>,<y>` (the right stick: a turn as a player's, by
the frame's time) and, with `HALO_TEST_INPUT_FACING_FREE=1`, a `yaw@` item holds the facing only
until a tick after its end (the vehicle camera's pitch autolevel and limits as in play; by default a
yaw item holds the facing from its start on, and test_input_facing_scripted leaves them out). The
old path now writes `pose` lines too (game_time.c: trace only), so hogdrawn.py reads both paths.
`camera` lines carry `focus=<placed>,<own>,<check>`: the observer's focus distance as placed, as
its command asks, and as the obstruction check allows. `HALO_DELTA_TIME_TEST_SPLIT_MINIMUM=0.05`
(harness only) makes a crossing step's part before its tick shorter than 0.05 ticks run unsplit, as
those under 0.001 do in play now and then: `unsplit` frames to measure
HALO_DELTA_TIME_PLACE_AFTER_TICK by.

The playtest of 8 December 2026 (the shotgun's reload from empty):

    scripts/delta/shotgun_empty.sh <rate> <label>  # bloodgulch: WEAPON (the shotgun) given at 30; SHOTS (12) single shots 30 ticks apart from 60, the last at 390; the reload the game starts on empty (392 for the shotgun: enter, shells, exit) left to run, to 650; HOLD=1 holds the trigger 60-520 instead; `old` with MAX_FPS for the old path at a rate
    python scripts/delta/fpjump.py <trace> [--from T --to T] [--events] [--series T0:T1]  # the drawn first-person nodes' jump per frame (the second difference by game time: a frame's move off its neighbours' velocities, largest node, thousandths of a unit), on either path; --events: each change of the tick's state with the largest jump from 2 ticks before to 3 after; --series: every frame's state, guess, move and jump

Jumps by fpjump.py are per frame, so they compare at one rate only (a steady animation's own kinks
measure larger at 60 than at 144); compare delta against the old path at the same rate (`old`
with `MAX_FPS`).

`lift.sh` takes `BSP` (default 11): b40's shaft lift of the playtest is `BSP=4 TICKS=1700
TELEPORT=22.7,-103.88,49,180 LIFT_COMMAND="(device_group_set lift_a_position 1)"` (b40_lift4800,
its platform the root node, 34 units down).

## compare.py

    python scripts/delta/compare.py exact <old trace> <delta trace>   # identical tick by tick
    python scripts/delta/compare.py rate <clock trace>                # ticks a second by the wall clock
    python scripts/delta/compare.py table <30 Hz> <60> <120> <144>    # player.sh's quantities by rate
    python scripts/delta/compare.py proj <30 Hz> <60> ...             # proj.sh's (places judged by 5 cm)
    python scripts/delta/compare.py item <30 Hz> <60> ...             # item.sh's
    python scripts/delta/compare.py device <30 Hz> <60> ... [--start T] # lift.sh's and door.sh's (each moving machine's travels; a lift's rider)
    python scripts/delta/compare.py vehicle <30 Hz> <60> ...           # vehicle.sh's (speed, stop, sit, jump, slalom; places by 5 cm, the slalom's by 2% of the way)

## Through the viewer, by the wall clock (9 December 2026)

    scripts/delta/hogplay.sh <old|clock|hz> <label>   # b30's jeep with a gunner and a passenger, through the viewer
    python scripts/delta/hogplay.py <out> [--keys F] [--show a:b] [--top N]

`hogplay.sh` plays as the user does: the viewer, the game's sound, the real clock, the user's own
`settings.txt` and `config.toml` copied into a scratch APPDATA, the window at 2560x1440; the throttle
3 s on and 2 s off, forward and reverse in turn (by `HALO_TEST_INPUT`, or with `KEYS=<viewer frame>`
by W and S through the viewer's own input, `HALO_RT_TEST_KEYS`). It writes the game's `G` lines
(`HALO_FRAME_TRACE`), the viewer's `V` lines (`HALO_RT_FRAME_TRACE`: the game frame shown, the camera,
the nearest vehicle) and the game's `frame_parts.txt` (`HALO_FRAME_PARTS_LOG`, below). The delta
trace is OFF by default (`TRACE=none`: written to NUL): its writes alone made game frames of 5 to
70 ms every second or so (`TRACE=light`, `TRACE=full` keep it, for game-time readings with
hogdrawn.py). `hogplay.py` reads a run (or a `HALO_RT_PLAY_TRACE` folder): per viewer frame the
camera's and the vehicle's jumps by the viewer's clock and by the game time shown, repeats and
skips, game frames run with the pacing off, steps off the viewer's interval, and per event window
the largest; its top list names the game's long frame near each jump and its longest section.

`HALO_FRAME_PARTS_LOG=<path>` (game; `HALO_FRAME_PARTS_LOG_MS`, default 8, 0 every frame): a frame's
parts (input, simulation, camera, sound, draw, export, render, present) and sections (each of the
tick's calls `tick.*`, `step.whole`/`step.between`, `steps`, `trace_step`, `trace_frame`,
`interpolation_tick`, `game_frame`, `player_control`). `HALO_BEVY_PACE_TEST_HITCH=<ms>,<s>` makes a
frame that much longer every that many seconds (a hitch to test the pacing with).

`HALO_RT_PLAY_TRACE=1` (viewer): all of the above for a play session, in
`target/release/captures/trace_<ms>/`, and each F9 note names the folder and the traces' clock.

A played session (the user's trace of 9 December 2026):

    python scripts/delta/hogplay.py <trace folder> --f9 notes [--before 3] [--rows 1]
    python scripts/delta/hogplay.py <out> --f9 <clock>,<clock>,...   # clocks in microseconds (a scripted run: the V line at the capture's frame)

groups the F9 captures into bursts (presses within a second), and for each burst gives how long after
the throttle went on and off its first press came (from the `in` field when the trace has it, else
from the vehicle's acceleration by game time), the 3 s before it (longest viewer frame, repeats,
skips, frames whose game step is off the viewer's interval by 3 ms, main-thread stalls, the largest
camera / vehicle / vehicle-in-camera / vehicle's nodes / riders' nodes jumps by the wall clock) and
the frames from `--rows` s before to 0.3 s after, frame by frame (the capture's own stall marked
CAPTURE); then the session by place (in a vehicle: the chase camera 1.5 to 4.5 units from it;
elsewhere), paused frames and the 0.6 s after each F9 left out.

Since 9 December 2026 the viewer's `V` line ends with `in <forwarded> <W><S><A><D> <mouse x> <y> <pad
left x> <left y> <left trigger> <right trigger>` (the throttle as played), and `viewer_trace.txt.nodes`
has, while the camera is within 8 units of the nearest vehicle, an `N` line a frame: the vehicle's
nodes and every node of each object attached to it, in the vehicle root's frame
(`HALO_RT_FRAME_TRACE_NODES=0`: none; about 10 MB a minute of driving). A node more than 5 units from
the root (the Warthog's gun's weapon object keeps a stale world position 60 units away) is left out.

The riders' and the driver's poses through the tick (9 December 2026, the share of the motion in a
tick's last quarter):

    MAP=b30 EXTRA_ENV="HALO_TEST_INPUT_FACING_FREE=1" scripts/delta/hogstart.sh 120 <label>   # a fixed rate that divides the tick: the ticks drawn at phase 0
    MAP=b30 MAX_FPS=144 EXTRA_ENV="HALO_TEST_INPUT_FACING_FREE=1" scripts/delta/hogstart.sh clock <label>   # (or `old`)
    python scripts/delta/hogphase.py <trace> [--windows name:from:to,...] [--no-events] [--vehicle <index>]
    python scripts/delta/hogphase.py <hogplay.sh folder or HALO_RT_PLAY_TRACE folder> [--events on,off,...]

`hogphase.py` reads the `pose` lines of the vehicle the riders sit in (found by itself; b30's indices
differ run to run) and of everything attached to it, puts every node in the vehicle root's frame as
drawn, and gives per window (b30's drive by default: the second after the throttle goes on, steady,
the second after it is let go, ...) and object (the vehicle's own nodes; each rider by definition and
seat): the share of the nodes' motion in frames ending at a phase of 0.75 or later against those
frames' share of the game time (equal when the motion is even through the tick), the one-frame
jump (a frame's largest node off the line through its neighbours at its game time, thousandths of a
unit) at the 99th percentile and largest, and, where the ticks were drawn at phase 0 (a fixed rate
of 60, 90, 120, ...), each phase's distance off the straight line between the two ticks' poses.
`--no-events` leaves out a rider's frames from a tick before to a tick after a change of its action,
overlay or soft ping animation (b30's beach fire flinches the riders now and then, which no ahead
can foresee, and which otherwise dominate a window's largest jumps). `HALO_TEST_INPUT_FACING_FREE=1`
matters: with the facing held still, the vehicle's ahead values do not change after a tick's first
step and its riders are worked out again only once a tick. Given a folder, the same share and
jumps from the viewer's own `viewer_trace.txt.nodes` by the game time of each frame shown (repeats
left out), in windows from the throttle events (hogplay.sh's drive by default).

The game time shown against the wall clock (9 December 2026):

    python scripts/delta/timeerr.py <hogplay.sh folder or HALO_RT_PLAY_TRACE folder> [--from s --to s]

per viewer frame showing a new game frame, (game time shown) - (the viewer's look), detrended over 80 frames, in
ms, and the same for the frame's start (where the game reads its clock) and for the look the pacing aimed it at
(start + lead): a world moving at v units a second is seen off by v times it, the wall-clock jumps that game time
has not. `--from/--to` (the viewer's clock, seconds) leave out a session's menus, loads and pauses.

Since 9 December 2026 the `V` line's vehicle also carries, after its forward, `left <root left>` and `lt <place>
<forward>`: the first light attached to the vehicle (the Warthog's headlight) in its root's frame (`lt none`
without one), the roll and the headlight as the viewer was sent them.

The camera's pitch on the tick (`HALO_DELTA_TIME_IMPULSE_SPREAD`, player_control.c): `MAP=b30 MAX_FPS=90
EXTRA_ENV="HALO_TEST_INPUT_FACING_FREE=1" scripts/delta/hogstart.sh clock <label>` and `hogdrawn.py`'s `camera fwd`
row (b30's events 1400.37,1460.37,...: on the old path p99 0.18, delta with the switch at 0 1.73, fixed 0.02-0.10).

Harness artifact: `hogplay.sh` with `KEYS=` gives 160 to 200 one-frame camera yaw or pitch blips of
0.1 to 0.3 degrees (out and back) in 3300 frames of driving, on the old path and delta alike, which
the user's play has not (1 in 5200 frames); its camera jumps are not the play's.

## Checks

    # Phase 0: the old path against delta mode, every system on the tick
    for r in old 30 60 144; do SYSTEMS=none TELEPORT=... scripts/delta/run.sh a10 $r p0_$r; done
    python scripts/delta/compare.py exact $DELTA_OUT/p0_old/trace.txt $DELTA_OUT/p0_144/trace.txt
    # Phase 1: the player continuous (the default)
    for r in old 30 60 120 144; do scripts/delta/player.sh $r p1_$r; done
    python scripts/delta/compare.py exact $DELTA_OUT/p1_old/trace.txt $DELTA_OUT/p1_30/trace.txt
    python scripts/delta/compare.py table $DELTA_OUT/p1_30/trace.txt $DELTA_OUT/p1_60/trace.txt ...
    SIM=check scripts/delta/player.sh 60 p1_check    # then grep "halo_sim:" in its log.txt
    # Phase 2's vehicles: every tick the old game's at any rate (input on the tick, vehicles alone)
    scripts/delta/vehicle.sh old v_old
    SYSTEMS=vehicles EXTRA_ENV=HALO_TEST_INPUT_TICKS=1 scripts/delta/vehicle.sh 144 v_q144
    python scripts/delta/compare.py exact $DELTA_OUT/v_old/trace.txt $DELTA_OUT/v_q144/trace.txt --ticks 900
