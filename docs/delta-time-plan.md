# Delta time: plan

Asked for on 1 December 2026: replace the game's fixed 30 Hz tick with a
simulation that advances by the frame's own time step. Branch `delta-time`.

This file is the plan and the ledger. Each phase ends with the game playable,
the old behaviour behind a switch, and its checks run. The ledger at the end
says which systems have moved.

## The idea

The tick stays the **unit of time** (1/30 s). What changes is the size of a
simulation **step**: a step advances `s` ticks, with `0 < s <= 1`, instead of
always exactly one.

Keeping the unit means the map's baked per-tick fields, the constants in the
code, the scripts' sleeps and the 16-bit tick timers all keep their meaning. No
tag data is converted. Each piece of code is changed only in how it applies its
per-tick quantity to a step:

| Kind of code today | In a step of `s` ticks |
|---|---|
| `position += velocity` | `position += velocity * s` |
| `velocity += acceleration` | `velocity += acceleration * s` |
| `value *= k` (damping) | `value *= step_decay(k, s)`, which is `k^s` and exactly `k` at `s == 1` |
| `value += (target - value) * k` (easing) | `value += (target - value) * (1 - (1-k)^s)` |
| integer countdown `timer--` | decrement only in a step that crosses a tick boundary (`whole == 1`) |
| "every Nth tick" schedule | evaluated only in a boundary step, on the integer tick |
| animation `frame++` | fractional frame position advanced by `s`; events fire when their frame is crossed |
| once-per-tick decisions (AI, scripts, recorded input) | run in boundary steps only |

Two values describe a step, the same for C and Rust:

- `scale` (`s`): ticks this step advances, a real in `(0, 1]`.
- `whole`: 1 if the step crosses an integer tick boundary, else 0. With
  `s <= 1` it is never more than 1. `game_time_get()` (the integer tick) goes up
  by `whole`.

A frame longer than a tick is split into several steps of at most one tick, with
the cap on catch-up the accumulator has today.

### The invariant that keeps the checks

**At `s == 1` every changed line must give bit-for-bit what it gives today.**
`x * 1.0f` is exact; `step_decay(k, 1)` returns `k` by a branch, not by `pow`.
So a run stepped at exactly 30 Hz is the old game, and the 63 Rust-against-C
checks stay valid in that mode as proof against the original behaviour.

At other step sizes there is no original to compare with. There the checks
become:

1. **C against Rust at the same `s`**: check mode still compares the two, since
   both are given the same step. Shared helpers (`step_decay`, the easing form)
   have one implementation so the two cannot differ by a math library.
2. **Rate independence**: scripted scenarios run at fixed 30, 60, 120 and 144
   steps a second and measured quantities are compared with the 30 Hz run
   within a stated tolerance (see "Harness").

### Continuous and boundary systems

Every step of `game_tick` and every per-object update is one of:

- **boundary**: runs only when `whole == 1`, as a full tick. This is today's
  behaviour, and it is where every system starts.
- **continuous**: runs every step, scaled by `s`.

Phase 0 makes everything boundary, which is the old game exactly. Later phases
move systems to continuous one at a time. A system that stays boundary by
design (AI decisions, scripts, recorded cutscene input, the network) is listed
as such; its outputs are consumed by continuous systems.

### Render interpolation

Today the picture blends the last two ticks and is one tick behind. An object
whose state is continuous is drawn from its current state instead; the blend
remains for what is still boundary. When everything drawn is continuous the
blend and its 33 ms are gone.

The camera follows the player, so the two move together in Phase 1.

## Switches

- `HALO_DELTA_TIME=0` turns the stepping off: the untouched old path. On by
  default since 10 December 2026 (Phase 8); before that `=1` turned it on.
- `HALO_DELTA_TIME_FIXED=<hz>` steps at exactly `30/hz` ticks regardless of the
  clock, for repeatable runs. `=30` must reproduce the old game bit for bit.
- `HALO_DELTA_TIME_SYSTEMS=<list>` names the systems that run continuous
  (default: all that have moved); a system left out runs boundary, which is its
  old behaviour. This is the per-system "old" switch.
- `HALO_DELTA_TIME_TRACE=<file>` writes a per-step line (tick, `s`, `whole`,
  the player's position and velocity, a hash of object state) for the harness.

- `HALO_DELTA_TIME_TRACE_TICKS=<n>` quits once tick n is traced;
  `HALO_DELTA_TIME_TRACE_OBJECTS=<from>,<to>` adds a line per object for those
  ticks, to find what two runs differ in.

Network games and film playback force `s == 1` (Phase 7).

## Phases

### Phase 0: the step

- `game_time.c`: in delta mode, turn a frame's time into steps of `s <= 1`;
  expose `game_time_step_scale()`, `game_time_step_whole()`, and the tick phase.
  The fraction render interpolation reads comes from the phase.
- `game.c`: `game_step()` wraps `game_tick()`: with every system boundary it
  calls the tick only when `whole == 1`.
- Rust (`halo_map::game_tick`, `halo_sim`): the same two values handed across
  the bridge; the tick order unchanged.
- `step_decay` and the easing helper, one implementation, unit tests for the
  `s == 1` identity and for `decay(k, a) * decay(k, b) == decay(k, a + b)`
  within rounding.
- The trace and the fixed-rate switch.

Done when: delta mode with everything boundary gives the same trace as the old
path at fixed 30, 60 and 144; all 63 checks agree in check mode with delta on.

### Phase 1: the player and the camera

Player-controlled bipeds: control input applied per step, movement, gravity,
jumping, ground and wall collision, crouch and airborne easing. The camera
(observer, director, first person) and the first-person weapon pose read the
current state. The player's object leaves the render blend.

Done when: walk speed, jump apex and air time, fall speed, crouch time and
strafe acceleration at 60/120/144 are within 1% of 30 Hz (jump apex 2%); 30 Hz
bit-exact; no visible camera/weapon judder against the world in a capture.

### Phase 2: all object physics

AI bipeds, vehicles (suspension, the 0.835 damping, hover), items, projectiles
(flight, gravity, range, detonation timers by distance and time), device
positions, falling and thrown objects. Collision per step. Their transforms
leave the render blend.

Done when: Warthog top speed and stopping distance, Ghost hover height,
grenade landing point and fuse, plasma and bullet time-to-target, a dropped
weapon's rest position, door open time: within 2% (rest positions within
5 cm); 30 Hz bit-exact.

### Phase 3: animation

Fractional frame position per animation channel (base, overlay, replacement,
aim, weapon, first person); the pose sampled between frames; key-frame events
and sounds fired when crossed, once; root motion scaled by `s`; transition
blends by time. Node poses leave the render blend.

Done when: an animation's length and its events' times at any rate equal the
30 Hz ones within a frame of display; root-motion distance within 1%; cutscene
character marks hit (a10 and b30 openings compared by capture).

### Phase 4: timers and rates

Weapons (rate of fire with a fractional carry so the rate is not quantised to
steps, heat, charge, reload, ready), shields and health recharge, damage over
time, camouflage, effect delays, lights' and object functions' values, device
power ramps, HUD timing. Integer tick fields keep their storage; where sub-tick
precision matters a fractional carry is added beside them.

Done when: rounds per second per weapon, overheat and recharge times, shield
stun and recharge: within 1% over 10 s; 30 Hz bit-exact.

### Phase 5: what stays on the boundary, on purpose

AI decisions and its N-tick schedules, the script engine, recorded animations
(cutscene input), game engine rules, save/checkpoint timing. Verified, not
moved: their outputs (desired movement, aim) are applied by the continuous
systems each step. Aim and look targets from the AI are eased per step so
30 Hz decisions do not show as 30 Hz motion.

### Phase 6: the blend removed

Render interpolation off for everything in delta mode; the viewer's bridge
(frame export, camera cuts, motion vectors) given current state; the remaining
30 Hz visuals from the exploration (light colour and intensity, decal spawns,
scripted camera frames) checked.

### Phase 7: network and film

Network games and film playback keep `s == 1` with a logged note. Whether to
go further is a separate decision: inputs, prediction and hit times are
stamped in ticks.

### Phase 8: default

`HALO_DELTA_TIME` on by default only after it has been played and accepted.

Done 10 December 2026, at the user's word after the plays of 2 to 10 December
(the Results sections below): on unless `HALO_DELTA_TIME=0`. A network game and
a film still step the old way. `scripts/delta/run.sh <map> old` sets `=0`.
Scripted game runs that set nothing now run stepped by the clock; `bridge_probe`
still replays a whole tick, so run it with `HALO_DELTA_TIME=0`.

## Harness

`scripts/delta` (new): each scenario is a scripted run (existing
`HALO_SIM_TELEPORT`, `HALO_SIM_HS_COMMAND`, `HALO_TEST_INPUT` hooks) at a fixed
rate with a trace; `compare.py` reads traces and prints a table of measured
quantity by rate with its deviation from 30 Hz, failing over the tolerance.
Scenarios are added with the phase that needs them. The 30 Hz trace of each is
also compared with the old path's, which must match exactly.

## Risks

- **Collision and stability at small steps**: resting contact, stairs and
  vehicle suspension were tuned at one step size. Expect per-case fixes.
- **Non-linear per-tick code missed**: anything not converted runs too fast at
  high rates. The rate-independence table is what finds it.
- **Order within a tick**: a boundary system reading a continuous one sees
  state from mid-tick. Mostly harmless; noted where it matters.
- **Random numbers**: continuous systems that draw per step draw more often at
  high rates; they need a per-tick rule or a scaled probability.
- **Twice the work**: every change is made in C and in Rust so check mode can
  compare them.
- **Cost**: object physics and collision run per frame, not 30 times a second.

## Ledger

| System | State | Phase | Old switch |
|---|---|---|---|
| (everything else) | boundary | 0 | `HALO_DELTA_TIME=0` |
| `player`: a player biped's movement on foot, its camera and drawing | continuous | 1 | `HALO_DELTA_TIME_SYSTEMS` without the name |
| `projectiles`: flight, guidance, bounce | continuous | 2 | the same |
| `items`: weapons, equipment and garbage in free motion (since 5 December the pose made again before a moving item's step, `HALO_DELTA_TIME_ITEM_STALE_NODES=1` the old) | continuous | 2 | the same |
| `bipeds`: other bipeds on foot (AI, bodies): since 4 December the tick kept whole (state noted at its end, put back at the next start), the steps between drawn, a drawn-only correction spreading the difference | continuous in pose, 30 Hz in state | 2 | the same |
| `devices`: machines' positions, lift riders (the tick's note keyed by object and tick, put back before the tick's scripts, taken at its end; group values put back after each step; the ahead copy at the next tick's position) | continuous | 2 | the same |
| `vehicles`: every type, by the devices approach (the tick whole, the next tick worked out ahead with the current input, placed by the phase; since 8 December placed after an unsplit crossing step too, `HALO_DELTA_TIME_PLACE_AFTER_TICK=0` the old; a tick not as guessed drawn from the guess, `HALO_DELTA_TIME_VEHICLE_GUESS=0`; the chase camera's obstruction cuts spread over a tick, `HALO_DELTA_TIME_PRESS_SPREAD=0`; a seat's change spread over a tick, `HALO_DELTA_TIME_SEAT_SPREAD=0`) | continuous in pose, 30 Hz in physics | 2 | the same |
| `animation`: drawn poses of every object and the first-person weapon (the tick whole, the next tick's pose worked out ahead, placed by the phase); frames, events, sounds on the tick; since 6 December a speaking unit's mouth drawn a tick behind (`HALO_DELTA_TIME_MOUTH_BLEND=0` the old) and an AI turning on the spot turned in its ahead pose (`HALO_DELTA_TIME_TURN_AHEAD=0` the old); since 7 December a shotgun's next shell in the first-person ahead copy (`HALO_DELTA_TIME_SHELL_AHEAD=0` the old) and a first-person state the ahead copy did not foresee eased in from the pose drawn (`HALO_DELTA_TIME_FP_CORRECTION=0` the old); since 8 December that correction timed from the phase the pose was drawn at (`HALO_DELTA_TIME_FP_CORRECTION_PHASE=0` the old) and a reload the next tick starts, from empty or a shotgun's next shell, foreseen by the ahead copy from the weapon's magazine (`HALO_DELTA_TIME_FP_RELOAD_AHEAD=0` the old) | continuous in pose | 3 | the same |
| `aim`: the local player's aim and look in the drawn pose from the frame's input | drawn only | 4 | the same |
| `functions`: object function values, change colours, wheels and suspension as drawn | drawn only | 4 | the same |
| `lights`: the lights the viewer is sent, from the drawn values; fades by the phase | drawn only | 4 | the same |
| `cameras`: scripted cameras and animated-shader time current | drawn only | 6 | the same |
| `fuse`: a projectile stopped between ticks starts its timers on the tick the 30 Hz game would | changes ticks at rates other than 30 | 4 | the same |
| timers, fire rate, recharge, AI, scripts, recorded animations, network | boundary, on purpose | 5, 7 | |

## Results

### Phase 0 (1 December 2026)

Built: `delta_time.c/.h`, the step loop in `game_time.c`, `game_step()`,
`halo_map::step` (Rust owns `step_decay`/`step_ease`; the C calls the DLL's and
keeps a libm-free transcription, 352 of 352 grid values agreeing), the step
handed to Rust by a host callback (`HALO_SIM_VERSION` 128), `scripts/delta`.

- a10 (revert at tick 150, teleport, scripted fire, AI active): the old path
  against delta at fixed 30, 60 and 144, 1200 ticks identical each. The player
  does not move in this scenario.
- Check mode with delta at 60, b30, 2000 ticks: all 63 systems agree, 0 left
  out.
- On the clock: 29.99 ticks a second at 144 and 288 steps a second, 30.005
  through the viewer.

Open:

- **b30 does not repeat run to run** on the old path either: identical to tick
  1170, then a grunt's velocity differs in its low bits (same random seed). Not
  caused by this work; cause not found. Later phases need scenarios clear of it
  or the cause.
- Not run: the Rust-only simulation (`--simulation all`, the played mode) in
  delta mode; any capture of the picture.
- Scripted walk/look/drive inputs run on the wall clock; a tick-based walk
  input is needed for Phase 1's measurements.
- In fixed mode the cinematic skip advances `30/hz` ticks per call.


### Phase 1 (1 December 2026)

The system `player`. Between ticks a player biped on foot runs its movement
alone (`biped_movement_step` → `biped_update_moving`, by `s`), after the
frame's input is copied into the unit (`players_port_step_input`); the step
that crosses a tick runs the whole `biped_update`, its movement by that step's
`s`. Everything else of the biped (turning, animation, melee, weapons, jump
trigger, landing, all of the unit update) is once a tick as before. A crossing
step is cut at the tick when a system is continuous. The player's biped and
what it carries are drawn as the last tick's pose moved by the biped's movement
since, and the first-person camera is unblended.

Three things found by measuring: a step moves by
`s*v_new + (v_new - v)(1 - s)/2` so the path passes through the 30 Hz one at
every tick; the velocity after a short step is the slid velocity, not the
clipped move over `s`; a grounded move still reaches 1/128 into the ground.

Scenario: bloodgulch without AI (`scripts/delta/player.sh`), input by
`HALO_TEST_INPUT=move:...` on game time.

- Fixed 30 with `player` continuous against the old path: 1000 ticks identical.
- Fixed 60, 120, 144 against fixed 30: run speed, acceleration, stopping,
  strafe, jump apex, crouch, fall, slope run, crouch-walk all within 0.5%.
- Check mode at 60 and 144: 63 systems agree, 0 left out. Rust-only at 144
  identical to C at 144. `SYSTEMS=none` at 144 identical to the old path.
- On the clock: all within 1% but stopping distance, +1.5% to +2.0% (input is
  sampled at frame starts, not on the tick).
- One viewer run on the clock, 31 captures of a circle with jumps: weapon and
  horizon steady, no 30 Hz pattern in the camera's speed.

Open:

- Not covered: stairs, walking off a ledge, a steep slide, split screen, play.
- An event applied on the tick before that tick's movement (script teleport,
  damage impulse) now acts up to a tick later on the player.
- `bridge_probe` replays biped physics as a whole tick and will disagree for a
  continuous player at `s < 1`.
- Still 30 Hz for the player: body and first-person weapon animation, body
  turning, fire, melee, grenades, jump trigger, vehicles.

### Phase 1, the gaps (1 December 2026)

- Ledges (`scripts/delta/ledge.sh`, prisoner): at 120 and 144 the biped slid
  down an edge's rounding 17% too fast, the 1/128 ground reach being applied
  every step; now `1/128 * max(s, 0.05)`. After it: fall times within 1.9% of
  30 Hz (a 30 Hz tick loses contact half a tick late on average), landing
  within 0.9%, fixed 30 identical for 520 ticks, the checks agree. No stairs
  were found on the maps tried; not covered.
- Knockback (`scripts/delta/knock.sh`, a frag at the feet): distance, apex and
  rest position within 0.1%, air time within 0.4%. The late boundary event
  shows nothing.
- `bridge_probe` left replaying a whole tick (the recording would need the
  step: a protocol change).
- On the clock, stopping distance up to +2.9%.

### Phase 2, first three systems (1 December 2026)

`projectiles`, `items`, `bipeds`. Between ticks `delta_time_objects_step` (from
`game_step`) runs each continuous object's movement step in index order, by one
movement value handed to Rust in the step (`delta_time_movement`); the tick's
own update moves by the crossing step's `s`. The drawn pose of any continuous
object is the last tick's moved by its movement since (an object at rest is
blended as before).

Rules found by measuring:

- An object created or released in a tick moves a whole tick in it, as the old
  tick does (a thrown grenade ran a tick behind without it).
- An item that hits something between ticks waits at the hit until the tick,
  with the rest of the tick's gravity applied before the response.
- For `bipeds` the lag term of the move applies only to a velocity change held
  to the acceleration cap (an AI start or stop moved 25% too far at 144). The
  player keeps Phase 1's rule; it should probably take this one.
- Random draws between ticks come from the seed the last tick left, and the
  seed is put back after the step.

Measured, each against fixed 30 at 60/120/144, scenarios proven to repeat on
the old path:

| System | Fixed 30 against old | Rates | Checks at 60 and 144 | Rust-only at 144 |
|---|---|---|---|---|
| projectiles (bloodgulch: rifle, plasma, rocket, needler, frag) | identical, 420 ticks | times within 0.3%, impact and rest points within 0.1 cm | agree, 0 left out | identical |
| items (7 dropped on death) | identical, 188 ticks | rest places within 1.6 cm, settle ticks equal | agree, 0 left out | identical |
| bipeds (b30 beach AI to tick 1100; a body's fall) | identical, 1100 ticks | walk speed within 0.03%, fall time -1.7%, rest within 0.6 cm | 70 lines agree, 0 left out | identical |

Cost on b30's beach, game alone at 144 frames a second: 0.72 to 1.12 ms of work
a frame on the old path, 0.87 to 1.27 ms with the four systems (about +0.15 ms).

Open:

- Not verified: needler homing, the plasma grenade, where an AI's path ends
  (its decisions part as soon as a biped stands slightly differently), any
  capture of an AI biped walking, clock-mode tables.
- A frag that comes to rest between ticks starts its fuse a tick early
  (knockback -1.9% at 120/144); for Phase 4's fractional timers.
- With `player` continuous the random sequence at 144 leaves the 30 Hz one at
  tick 34 on bloodgulch (rifle spread differs); cause not found.

### Phase 2, devices and the leftovers (1 December 2026)

- **Devices** (`devices`, in the defaults). The tick runs whole from the
  state the last tick left (`device_tick_begin`/`_end`), so starts, stops,
  delays and power are the 30 Hz path exactly; between ticks
  `device_movement_step` works out the next tick's ramp ahead on copies and
  places the device at the tick's place plus that motion by the phase. Lift
  riders are carried by the node's motion scaled by the step's share. Door
  (b40): open and close times equal at every rate. Lift (b40, the player
  riding 16 units): travel within 0.5%, the rider's height above the floor
  steady to 3 mm. Fixed 30 identical to old (1000 and 1600 ticks), the checks
  agree at 60 and 144, Rust-only at 144 identical. No scenario for platforms
  or looping devices; riders were past the check's buffer in check mode.
- **The player takes the bipeds' lag rule** (`HALO_DELTA_TIME_PLAYER_LAG_ALL=1`
  the old) and the fresh-object rule; tables as before.
- **The random sequence at tick 34: found.** A turn animation's per-frame yaw
  was applied whole on every step between ticks, so a standing turn spun 4.8
  times too fast at 144 and the turn animations alternated, each drawing a
  permutation. The yaw is scaled by `s` now (AI bipeds turned too fast before
  too). Rule: an animation frame's root motion is scaled by `s` between ticks.
- **Other falling objects:** there is no other path (garbage is `items`,
  bodies `bipeds`, wrecks vehicles; scenery only animates).
- Ledge fall time stays +1.7% to +1.9% and the frag knockback -1.9%, as
  recorded. `ai.sh` was not rerun after the yaw fix. No viewer runs.

### Phase 2, vehicles (2 December 2026)

**True per-step physics was tried on the Warthog and dropped.** Fixed 30 was
identical, and 60, 120 and 144 agreed with each other within a few cm, but
they sat away from 30: top speed +1.9% to +2.4%, stop distance up to +2.1%,
a jump's air time 13 ticks to 9 to 12, the slalom's place up to 64 cm off.
The step converges; it is the 30 Hz integration that stands 2 to 3% from the
limit on bumpy ground. Driving would feel different from the original at any
rate but 30, so the code was reverted.

**What is in: the devices approach, one mechanism for every type.** The tick
runs whole from the tick's state (`delta_time_objects_tick_begin`/`_end`,
`vehicle_tick_begin`/`_end`). Between ticks `vehicle_movement_step` works the
whole `vehicle_update_internal` out ahead on the vehicle from the tick's pose
with the local player's current throttle and facing, puts the datum back, and
places the vehicle at the phase between the two poses; effects, damage,
sounds, map reconnects and check recording are left out of the ahead copy. A
unit seated in a continuous vehicle gets the unblended camera.

- Warthog (bloodgulch, `vehicle.sh`), tank, AI Banshees (b30): fixed 30
  identical to old; at 60 and 144 every tick identical to the same build with
  `vehicles` left out, so continuous vehicles change no tick. Checks agree at
  60 and 144, 0 left out; Rust-only at 144 identical. No Rust changed.
- The drawn path at 144 has no 30 Hz seam in speed (change at a tick 0.00003
  units a tick against 0.0004 inside one); the heading has small seams (at
  most 0.6 degrees of turn rate at a tick).
- One viewer run on the clock, a driven Warthog: steady against the chase
  camera through a jump; paired one-frame spikes of camera and vehicle
  together every 15 to 20 ticks, not looked into.
- Cost, b30 with Banshees, game alone at 144: +0.07 ms a frame for vehicles,
  +0.13 ms for everything moved.
- The old path did not repeat in a vehicle: powered mass points read from
  stack garbage (zeroed now), and the vehicle camera's autolevel eased by
  frame time (left out while a scripted yaw holds the facing).

Open: no Ghost scenario (bloodgulch's could not be entered by script), a
rocket's impulse on a vehicle, a biped standing on one, the gunner's seat and
first-person seat views, the ahead copies not compared in check mode.

**What this says about the plan:** physics that was tuned at one step size
does not give the same game at another. Where the 30 Hz result is the game's
feel (vehicles), the tick is kept as the physics and only the pose and the
input are per frame.

### Phase 3, animation (2 December 2026)

Built by the ahead approach, not the fractional frames the Phase 3 text above
plans: frames, state changes, permutation draws, key-frame events, sounds and
root motion stay on the tick, so event timing is the 30 Hz game's exactly.
After each tick `object_animation_ahead` saves the object's and its children's
datums, sets the next tick's animation state (each channel a frame on, aim and
turning a tick on), builds the poses and restores everything; the frames
between ticks draw from the tick's pose to that one by the phase, moved by the
root's movement since. The first-person weapon the same
(`first_person_weapon_ahead_pose`). Drawn poses are now current, not a tick
behind.

- Fixed 30 identical to old (first-person scenario 650 ticks, b30 1100,
  Warthog 900); at 60 and 144 every tick identical with and without
  `animation` (b30 but for its known run-to-run variation); checks agree at
  60 and 144, 0 left out; Rust-only at 144 identical. No Rust changed.
- At 144, the share of node motion landing on tick-crossing frames (21% is
  even) and the frames with a pop, new against the old drawing of a
  continuous object:

| | Share, new | Share, old | Pops, new | Pops, old |
|---|---|---|---|---|
| First-person weapon | 21% | 20% | 17 | 19 |
| Player's body | 22% | 100% | 7 | 300 |
| b30 AI, 30 bipeds | 27% | 85% | 80 | 708 |
| a10 cutscene characters | 23% | 97% | 10 | 27 |
| Chief seated in the Warthog | 69% | 63% | 3 | 75 |

- The first-person weapon was smooth before but a tick late; it is current
  now (the old blend matches the new one shifted by 5 frames at 144).
- Viewer on the clock: first-person walk, fire and reload, a10's Keyes
  walking with clean cuts. No AI walking on foot was in view on b30.
- Cost about +0.15 ms a tick on b30's beach.

Open:

- A player's aim and look in the ahead pose use the tick's vector, so a
  seated Chief's head and arms follow the view on ticks.
- First-person firing starts on its tick; vehicles' wheels and suspension
  (object functions) change on the tick; a state change the ahead pose could
  not know shows as a one-frame correction.
- Still a tick behind: objects moved on the tick alone, scripted cameras,
  animated-shader time.
- Not run: 120 Hz, the checks on the final defaults build, split screen,
  a revert during play.

**The disk filled during this phase.** Each scripted run left a 290 MB map
cache in its scratch APPDATA; 785 of them (229 GB) took C: to 0 bytes free.
Deleted, and `scripts/delta/run.sh` now deletes its run's cache.

### Phases 4 and 6 as rescoped, and the defaults build (2 December 2026)

Phase 4's text above (fractional carries for fire rate and timers) was not
built: after the vehicles' result, timers and rates stay on the tick and the
work was on what is drawn. "Share" is the share of motion or change landing on
tick-crossing frames at 144; 21% is even.

- `aim`: seated Chief with the view turning, share 70% to 45% (the aim-driven
  nodes 21%); in a slalom 97% to 53% (the seat's own acceleration noise); the
  body on foot while turning 91% to 38%; the first-person weapon while turning
  44% to 35%. A turret's aim from a local driver or gunner still on the tick.
- `functions`: the Warthog's nodes 91% to 27% (wheels 21%), pops 40 to 0;
  function values 100% to 21%. Square and stepped functions held to the tick.
- `lights`: a frag's fade light 100% to 21%. The game's own light state is
  left alone (ticks read it).
- First-person firing left on the tick on purpose: the kick before the flash
  and the projectile would be wrong, and easing it in would delay it.
- `cameras`: a10's opening through the viewer on the clock, the camera's speed
  varies 0.2% frame to frame, cuts clean; the menu 0.9% against 2.4% blended.
  The animated-camera branch was exercised by no run. Still a tick behind:
  objects moved by scripts or recorded animations alone, cameras placed by an
  object, HUD elements.
- `fuse`: the blast is on the same tick at every rate (a tick early before).
  The knockback's -1.9% stays, so it was not the fuse; not looked into.
- Input on the clock: inherent. A frame's input is sampled once a frame (mean
  latency about 3.5 ms at 144 against 16.7 ms on the old path); the stopping
  distance figure comes of the scripted release seen half a frame late.

The defaults build, every moved system on:

| Scenario | Fixed 30 = old | Tables 60/120/144 | Check 60/120/144 | Rust-only 144 = C |
|---|---|---|---|---|
| player | 1000 ticks | within 0.5% | agree, 0 left out | identical |
| first-person weapon | 650 | | agree, 0 left out | identical |
| vehicle | 900 | fails as before by the scripted yaw read at frame times; identical tick for tick with the new systems out | agree, 0 left out | identical |
| b30 AI | 1100 | | agree, 0 left out | parts at tick 932, as C alone does run to run |
| knock | 300 | pass | agree at 144 | identical |
| ledge | 520 | east fall time +1.7% to +1.9%, as recorded | not run | not run |
| proj, item, door, lift | 420, 400, 1000, 1600 | pass | not run | not run |
| a10 with a revert | 1200 | | not run | not run |

- A save and revert on a10 at 144 and on the clock, and a level change (a10
  won, a30 loads and plays): no halt, no pops.
- Through the viewer on the clock: the menu and a10's start, no halt.
- Cost, game alone at 144: b30's beach 0.96 ms of work a frame on the old
  path, 1.41 ms with the defaults; b30 with Banshees 0.68 to 1.02.
- b30's run-to-run variation shows at tick 932 too (C alone, old path).
- a30's lifepod draws snapped to the tick (a node moves over 0.4 units a
  tick), with or without the new systems.

Pitfalls: on the clock frames differ in length, so the per-frame share needs
dividing by game time; in fixed-rate runs the observer still uses wall-clock
frame time.

**Not done by anyone: play.** Split screen not run. `HALO_DELTA_TIME` is off
by default (Phase 8).

### The first playtest's reports (3 December 2026)

The user played the defaults build through the viewer on 2 December: movement,
aiming and actions "feel much more responsive", and four reports. Two are
fixed here, two investigated with nothing found, one not started.

- **A scripted door that did not open (a10's airlock, fixed).** The script
  opens it in one tick: power 1, `device_set_position_immediate` 1, power 0.
  The device's note of the last tick was put back inside the device's own
  update, which runs after the tick's scripts, so the door was put back shut
  and, unpowered, stayed shut. The note also carried neither its object nor
  its tick, so one left from a reused slot, a map load or a revert could be
  put back too. Now the note is keyed by object and tick, put back at the very
  start of the tick before scripts (`delta_time_objects_tick_begin`) and taken
  at the tick's end; `device_update` and `machine_update` do neither.
  `scripts/delta/a10door.sh`: shut for good at 144 before, opens at tick 401
  as on the old path after.
- **A platform turning 1.65 times too fast (found by the device survey,
  fixed).** A machine's between-tick steps wrote its group's value, and the
  tick's ramp went on from there (a10's `e4170042`: 0.0137 a tick against
  0.00833 at 144). The group's value is put back after each step.
- **"Doors that do open open at 30hz" (fixed).** The animation's ahead copy
  kept the tick's device position, so panels were drawn moving only on frames
  that crossed a tick. `device_animation_ahead` sets the next tick's position
  in the ahead copy. b40's door at 144: moving frames 76 (all on crossings)
  before, 365 after, the crossing frames' motion 0.96 of the others'.
- **Audio "a hint faster" (no difference found).** The sound manager runs on
  the wall clock and pitch has no game speed in it. Game alone on b30, capped
  at 115 fps: 29.928 ticks a second on the old path, 29.930 in delta mode;
  first to last dialogue line 40512 ms against 40507 ms. Through the viewer
  29.998 ticks a second.
- **Dialogue missed at b30's Warthog drop (not reproduced).**
  `scripts/delta/b30hog.sh` replays the delivery by test commands with
  `HALO_DELTA_TIME_TRACE_SOUNDS=1`: every line starts on the same tick on the
  old path, at 144 and on the clock. The real script's gates and the marines'
  `jeep_load` and `jeep_go` conversations were not exercised.
- **The Grunts' flee animation at 30 Hz: not started.**

| Check | Result |
|---|---|
| Fixed 30 against the old path | identical: a10door 800 ticks, door 1000, lift 1600 |
| Rates (`compare.py device`) | door open and close 44 ticks at 30 and 144; lift travel +0.00%, rider 0.2 mm spread |
| Check mode: a10door at 60 and 144, lift at 144 | agree, 0 left out |
| Rust alone at 144 against C at 144 | identical: a10door, lift |
| Every device, 144 against the old path (`devices.py`) | a10 to tick 2476: 184 devices, none parting |
| Viewer on the clock, the user's spot | door shut at frame 2560, open at 2760 |

Not verified: the real script's walk to the airlock (the door was opened by
test commands); the blast doors of the user's second capture (tick 16276),
which `mission_bsp` may close behind the player on purpose; b30 and c10 had no
device moving in their first 2000 ticks with the player idle, so they test
nothing of this class.

Pitfall: main.c's checkpoint-save countdown counts frames, not ticks, so a
fixed-rate run parts from the old path at a level's first save (a10 at tick
2477, at fixed 30 too, with every system out). Compare levels up to there.

### The playtest's reports, second pass (3 December 2026)

- **Grunts fleeing "at 30 Hz" (fixed).** The flee animation itself was
  already even (ratio 1.00 to 1.04, where 1 is motion spread evenly over
  frames). What stepped was the body in the world, by two causes. A turn on
  the spot: `biped_update_moving` applies the turn animation's yaw per step,
  while the ahead pose is made without the steps' movement and was carried by
  translation alone, so the yaw jumped on each tick.
  `render_interpolation_body_turn` carries a non-player biped's drawn pose by
  its whole move since the snapshot (`HALO_DELTA_TIME_BODY_TURN=0` the old).
  And a biped stopping between ticks flipped from the ahead pose to the blend
  (a tick behind) and back: `render_interpolation_still_stepped` draws an
  object its steps moved from where it stands
  (`HALO_DELTA_TIME_STILL_STEPPED=0` the old).
- Measured with `scripts/delta/states.py` on b30's beach, the Elites killed so
  the Grunts flee, 144, world space: turns 2.3 to 6.2 before, 0.9 to 1.75
  after, over Grunts, Elites and Jackals in every seat; Jackal idle 1.98 to
  0.67; blended frames 1901 to 0. Through the viewer on the clock (Rust
  alone, about 105 fps) every steady row 0.49 to 1.08. Already even and
  unchanged: every move state, dives, hard pings, grenade throws, deaths,
  overlays, marines entering and leaving seats, stunned.
- Drawn only: the switches' A/B at 144 identical tick for tick over 1100
  ticks; check mode at 60 and 144 agrees with 0 left out; Rust alone at 144
  identical to C. Fixed 30 against the old path identical to tick 1034, where
  two fixed-30 runs with the same settings also part.
- Left: a state's first frame is a one-frame correction the ahead pose
  cannot foresee (a turn's start up to 0.17 m in a frame; the old blend
  spread it over a tick). The player's own body is left out (land_hard 4.2,
  seen in shadows and reflections). Not seen in any run: melee, berserk,
  leap, flaming.
- **b30's delivery dialogue (reproduced, not fixed).** `scripts/delta/
  b30lz.sh` lets the real `mission_beach_lz` run (the new `HALO_SIM_SEQUENCE`
  hook: timed teleports and commands). Old path, 4 runs of 4: 020_bisenti,
  030_pilot, 031_fitzgerald, 032_pilot. At 144, 2 runs of 4: 020 is Cortana's
  and 031, the marine's line, is missing. The marine is picked in
  `ai_conversation_find_participant` by distance and sight to the player;
  with none the conversation falls to Cortana's variant, as the original
  does. Why none qualifies in half the runs is not traced (the rejection
  reasons could not be logged). Not run on the clock, through the viewer or
  with Rust alone.
- **a10's shut doors.** `mission_bsp` shuts and unpowers the door behind the
  player after each BSP change (bsp0 to bsp5 doors, tunnel doors 1 and 2) in
  the original too; not confirmed that the capture's doors are these.
- **Audio.** By reading only: the sound backend has no doppler, and looping
  sounds' pitch takes its scale from function values that change on ticks in
  both modes. Nothing found.
- Not run: another level's moving doors; a10's real walk to the airlock.

### b30's delivery dialogue, traced (4 December 2026)

No behaviour changed; trace lines only (`HALO_DELTA_TIME_TRACE_CONVERSATIONS=1`
for `conv` lines at each participant decision, `HALO_DELTA_TIME_TRACE_ACTORS=1`
for `actor=` lines).

`jeep_delivery` starts once, at tick 2321, as the Pelican's recording begins.
Its marine (participant 2, "a marine not in a vehicle") must be the first
participant found, with a player rating of at least 2.0
(`ai_conversation_find_participant`, "not-near-player"): within about 9 units
of a player looking away, about 12 of one looking at the marine. Otherwise
Cortana's alternate speaks 020, and 031 drops with it (the line is
participant 2's; participant 3 fails the same test). Every rejection seen was
distance; sight, state, vehicle and variant never rejected anyone.

`b30lz.sh` sits on that edge on the old path too (best ratings 2.002 to
2.36). With the first two teleports perturbed by 0.03 to 0.18 units:

| Mode | Runs with the marine line out | Mean marine distance at 2321 |
|---|---|---|
| Old path | 0 of 11 | 10.1 |
| 144, all systems | 3 of 9 (and 2 of 4 before) | 12.0 |
| 144, `bipeds` alone | 2 of 6 | 11.4 |
| 144, all but `bipeds` | 1 of 9 | 10.5 |
| 144, no systems | 0 of 3 | 10.9 |
| Fixed 30 | 0 of 4 | 10.6 |
| Fixed 60 | 0 of 3 | 11.1 |

With `bipeds` on the marines are 1.5 to 2 units further off on average. They
walk at the same speed (0.0612 against 0.0621 units a tick) with the same
start and stop profiles, but stood longer in one pair of runs (moving 77.7%
of ticks against 83.1%, mostly long holds at firing positions). **The
mechanism is not found**, and the samples are small.

Every path parts run to run from about tick 1171, fixed 30 against fixed 30
included (old against old at 1389, C against C at 144 at 1052 and 1182): an
input that varies with the wall clock, in the old game too, source not found
(the time-seeded local random seed is the untested suspect). So shares need
perturbed samples, not repeats.

`jeep_load` (060_cortana, 070_*) never begins on any path: its participant 2
matches no living marine's dialogue variant. `jeep_go` (080, 040) plays at
3714 and 3767 on both.

Checks with the trace built in: fixed 30 identical to the old path to tick
1170; check mode at 60 and 144 to tick 1400 agrees, 0 left out; Rust alone
identical to C at 144 to tick 1211.

Not done: a10's real walk to the airlock (the x10 intro outlasts tick 6085;
needs a cinematic skip) and another level's moving doors.

### The bipeds question: other bipeds keep the tick (4 December 2026)

**A change of design for the `bipeds` system** (the player's is unchanged):
other bipeds on foot now keep the 30 Hz tick, by the devices approach. Their
movement state is noted at a tick's end (`biped_tick_end`), put back at the
next tick's start (`biped_tick_begin`) and moved a whole tick; the steps
between ticks still move them, for drawing and between-tick collisions, with
falling damage, melee impact and aborted animations left to the tick.
`HALO_DELTA_TIME_BIPEDS_STEPPED=1` is the per-step movement of before.

Why: per-step bipeds parted from the 30 Hz game at tick 62 on b30, and AI
amplifies any difference. Found by trace: each tick saw the other bipeds
(1 - s) of a tick ahead and moved them only the crossing step's s, so
`biped_fix_position` fitted a marine leaving the Pelican 0.036 up instead of
0.36, onto another marine, where both froze and went alert for good.

Also: an object woken by a tick moved only the crossing step's share in it
and ran most of a tick behind from then on (b30's weapons, active at tick
62). One no step moved since the last tick now moves a whole tick
(`HALO_DELTA_TIME_WOKEN_PART=1` the old; players excluded). Items still part
at tick 63 by their own per-step physics.

Measured with `scripts/delta/b30mig.sh` and `actors.py` (the mission script
stopped, the marines sent by `ai_migrate` through the landing zone's squads,
samples perturbed by `SEED=n` random draws at tick 100, before the drop):

| Mode | Runs | Path | Holds | Thwart edges |
|---|---|---|---|---|
| Fixed 30 (the old) | 6 | 8.80 | 0.110 | 0.60 |
| 144, as before | 6 | 9.08 | 0.127 | 0.79 |
| 144, bipeds keeping the tick | 4 | 8.97 | 0.12 | 0.61 |

Holds are the same in every mode: "marines stand longer" is not supported.
Before, they walked about 3% further and stopped to turn somewhat more often
(about two standard errors). The earlier samples perturbed by player
teleports all shared one Pelican drop and misled.

Checks: fixed 30 identical to the old path, 1195 ticks; 144 with `bipeds`
alone identical to the old path, 1195 ticks (tick 62 before); check mode at
60 and 144 to tick 1400 agrees, 0 left out; Rust alone identical to C at 144
to 1150; item.sh and knock.sh as recorded; both cargo test sets pass.

**Open.** b30lz at 144 with all systems still loses the marine's line in 3 of
9 runs (0 of 13 on the old path); with `bipeds` alone now identical to the
old path, another system does it (the player and items are the untested
suspects). **Not verified:** ai.sh, player.sh, ledge.sh tables; the drawn
pose (pops at the tick where the steps' sum differs from the whole tick);
fixed 60, the clock, the viewer; device coverage.

### Bipeds keeping the tick, verified and its drawing corrected (4 December 2026)

- The older tables at 30/60/120/144 are as recorded (player within 0.30%
  but jump air time and fall time as before, ledge +1.74 to +1.89%, knock
  -1.86%, proj, item, door, lift pass, vehicle fails as before); fixed 30
  identical to the old path on all ten scenarios; check mode on ai.sh and
  item.sh at 60 and 144 agrees with 0 left out; Rust alone at 144 identical
  to C on ai, item, player.
- **The kept tick had broken the drawing.** `scripts/delta/pops.py` measures
  a tick-crossing frame's root move against the speed of the frames either
  side, in thousandths of a world unit. The steps between ticks use the last
  tick's control and the tick redoes the move with the new heading, start or
  stop, so the body jumped sideways at every tick. A drawn-only correction
  (`HALO_DELTA_TIME_BIPED_CORRECTION=0` the old) guesses where the steps
  would have reached, and spreads the difference from the tick's place over
  the next tick. Crossing-frame p90 at 144 on b30's flee scenario:

| Class | Per step (before the kept tick) | Kept tick | Kept tick, corrected |
|---|---|---|---|
| Grunt run | 1.8 | 6.9 | 1.8 |
| Grunt stop | 1.4 | 7.0 | 1.5 |
| Grunt start | 4.1 | 7.1 | 4.7 |
| Jackal walk | 0.8 | 4.9 | 0.8 |
| Elite run (fight with grenades) | 2.0 | 18.3 | 2.4 |
| Grunt run, viewer on the clock | 2.7 | 7.0 | 2.7 |

- Tick state identical with the correction on or off. The body turn and
  still-stepped fixes are still needed (turn ratios 1.2 to 6.6 without the
  first; blended frames 11 to 186 without the second).
- Left: animation state changes and root-animated deaths (an Elite dying, 97
  to 140), in every arm.
- **An impulse given between ticks to a kept biped was lost** at the
  put-back (`biped_accelerate` from a projectile's damage). It is queued and
  given again after it (`HALO_DELTA_TIME_KEEP_IMPULSES=0` the old). Not
  exercised by a large impulse (needs an explosive that detonates on impact
  near AI).
- The player walking into a still marine (`b30push.sh`): as the old path,
  deflected round; per-step bipeds had held the player. No tick pattern in
  the player's drawn motion in contact.
- Cost, game alone at 144 on b30's beach: 0.79 ms of work a frame on the old
  path, 1.29 now, 1.25 with per-step bipeds.
- **The delivery line.** Each system alone at 144 against the old path:
  devices, vehicles, fuse, bipeds identical; player parts at tick 2 (0.18
  thousandths in its settle), items at 63, projectiles at 846, each by
  per-step rounding, none a defect. Perturbed by SEED: old path 4 of 4 with
  the line, delta arms 18 of 21; every loss within 0.12 of the 2.0 rating,
  which the old path clears by only 0.08 to 0.16. Undecided; no fix.
- Not verified: a large between-tick impulse; an AI rider on a lift; a Grunt
  running into the player; the correction with `animation` left out; device
  coverage on another level; play.

### The second playtest's reports (4 December 2026)

The user played the build of fc0f2a8f: vehicles (Warthog, tank, Ghost) "feel
good"; a halt, and three drawing reports.

- **A halt on b40 at tick 22848 (fixed).** `tag_groups.c #3089: #40 is not a
  valid index in [#0,#31)`, from `ai_update` ... `scenario_location_underwater`
  → `scenario_get_fog_region_index`: an AI's biped had cluster 40 in its
  location while the loaded BSP has 31 clusters. A BSP switch from a trigger
  volume runs between ticks and reconnects every object; the kept biped's
  tick note then put back its location from the old BSP (`biped_tick_begin`).
  The vehicles' ahead pose had the same flaw. Notes now carry their BSP and a
  stale location is found again (`HALO_DELTA_TIME_NOTE_ANY_BSP=1` the old).
  `scripts/delta/b40bsp.sh` halts at tick 1441 with the same message and
  stack before, runs to 1800 after. Audit of every per-slot note and queue:
  all keyed by datum index and tick already; the fresh, stalled and stepped
  marks were by slot alone and are cleared for a new object now
  (`HALO_DELTA_TIME_SLOT_MARKS_KEPT=1` the old). Not traced: three "marine
  fell outside world and was erased" lines a minute before the halt.
- **b40's lift shaft "super jittery" (fixed, drawn only).** A device's ahead
  pose already moves its root node by the phase and was then carried by the
  root's whole move again: a lift whose platform is the root drew at twice
  its speed and jumped back at each tick (`HALO_DELTA_TIME_DEVICE_AHEAD_POSE=1`
  the old). Camera to drawn platform, peak to peak in thousandths of a unit
  (`scripts/delta/lift_drawn.py`): 134.8 to 0.5 at 144, 130.2 to 0.6 on the
  clock capped at 100, 136.7 to 0.7 through the viewer; lift d 169.6 to 2.4.
  Doors unchanged (365 moving frames, 0.96). lift.sh's pass had measured tick
  state, not the drawing.
- **a30's opening, "the camera leaves the drop pod" (fixed, drawn only).**
  The shot is `camera_set_first_person` on the Chief seated in a pod playing
  a recording; the scripted first-person camera was blended a tick behind a
  pod drawn current. It is placed now, its direction still blended
  (`HALO_DELTA_TIME_FIRST_PERSON_CAMERA_BLEND=1` the old). Camera in the
  pod's drawn frame (`scripts/delta/camera_in_object.py`): forward -0.16 to
  0.66 before, 0.664 to 0.665 after; through the viewer steady to 1.4
  thousandths. a30's relative-camera part, b30's insertion and a50's intro
  were even already. Not checked: a10's launch, c10's helmet camera.
- **a30's beam pulse "much too fast" (not reproduced as a delta fault).** A
  machine (`levels\a30\devices\beam emitter`) whose looping position carries
  a light up 2.42 units a tick, period 450 ticks; position identical tick for
  tick and drawn identically frame for frame on the old blend and at 144,
  snapped to the tick in both. Whether the port is faster than the original
  in both modes is not checked. The audit of per-tick counters was not done.
- Checks: fixed 30 identical on b40bsp (1800 ticks), lift (1600), b30 ai
  (1100); a30 parts at tick 316 with or without these changes (not
  investigated); drawn-only switches A/B identical tick for tick; check mode
  at 60 and 144 agrees with 0 left out and Rust alone at 144 identical to C
  on b40bsp, lift, a30.

Reading a halt's stack: the report prints no load base. Take
`display_assert`'s address from the block of function starts, its address in
the pdb (`llvm-pdbutil dump --symbols halo.pdb`), the difference is the
slide; `llvm-symbolizer --obj=halo.exe -f -C -p <address - slide - 1>`.

### The user's third session (4 December 2026)

Played on 096f7d66, delta mode and the old path both: b40's lift fixed; a30's
drop pod camera fixed; a30's beam pulse confirmed correct (the same speed on
the old path); doors working on b40. Vehicles: "I think 30hz is ok for
vehicles" (the question of Phase 2 closed: they keep the tick's physics);
Warthog, tank, Ghost and Banshee played with nothing wrong noticed. Nothing
new reported; more play to come.

Still open: the b30 marine line (undecided), doors on a level other than a10
and b40 by script, the audit of per-tick counters, the unverified items of
the sections above. `HALO_DELTA_TIME` stays off by default.

### The fourth session's report: floating dropped weapons (5 December 2026)

The user, at about 90 to 120 game frames a second: "I think I'm noticing
more floating weapons after they've been discarded in the Delta time mode".
Their a10 capture (tick 28270) had a Grunt's plasma pistol at z 2.215 where
weapons rest at about 2.04 on that floor.

**A delta fault, fixed.** An item that comes to rest is aligned by its
ground point marker (items.c's `item_align_to_normal_and_point`, objects.c's
`object_align_marker_to_matrix`): the marker is read from the item's node
matrices and taken relative to the item's place as it stands. The matrices
are made in the tick's object update, after the item moves, so on the old
path they always stand where the item does when its next update reads them.
The steps between ticks (`item_movement_step`) move and turn the item and
left the matrices at the last tick's pose: a landing in a step, or in the
tick after steps had run, took the steps' move and turn into the marker's
offset, and the item came to rest that far off the floor, above or below (a
spinning weapon turned most). Now a moving free item's pose is made again
(`object_movement_nodes`) before each step's update, and before the tick's
when a step ran since the last tick (delta_time.c's
`delta_time_item_nodes_stale`, items.c's `item_update` and
`item_movement_step`). `HALO_DELTA_TIME_ITEM_STALE_NODES=1` is the old. An
item at rest is left alone: the steps only spin it about its ground point,
whose place they keep. The Rust port reads the same matrices (handed over at
the update), so it needs no change and `HALO_SIM_VERSION` stays.

Example, a10, seed 0, at 144: a plasma grenade's last step before the tick
is the same in both arms; at the tick it rests at z 2.057 with the pose made
again (where every grenade rests on that floor) and at 2.111 without.

**Measured.** The trace's `obj` line for a free item now carries `floor=`
(structure, scenery or a device straight under it), `ground=` (its ground
point marker's height), `iflags=`, `cl=` and `active=`; the gap is ground
point minus floor, read at the end for each item dropped in the run and at
rest (on bloodgulch 12 to 20 of the 72 were still bouncing when the run ended, as the
game removes them soon after) (`scripts/delta/drops.py`). Three scenarios: `a10drops.sh` (a10's
containment_2, the user's room, metal floor: the encounter placed and killed
by `ai_kill` four times, 4 seeds), `drops.sh` (b30's beach, sand and rock:
the Covenant and the marines killed, 3 seeds) and `item.sh` with the player
killed 2 to 3 units in the air (bloodgulch, 12 places and heights). Seeds are
`SEED=n` random draws at tick 100. "Clock" is delta mode on the clock with a
frame cap that held at about 140 frames a second, steps from 0.013 to 0.67
of a tick. |gap| p50 / p90 / max in world units; then items over 0.05 above
the floor and under 0.05 below it:

| Scenario | Arm | Items dropped | abs gap (at rest) p50 / p90 / max | over +0.05 | under -0.05 |
|---|---|---|---|---|---|
| a10 | old path | 95 | 0.000 / 0.000 / 0.010 | 0 | 0 |
| a10 | 60, before | 92 | 0.001 / 0.016 / 0.028 | 0 | 0 |
| a10 | 90, before | 92 | 0.005 / 0.019 / 0.046 | 0 | 0 |
| a10 | 120, before | 91 | 0.008 / 0.021 / 0.046 | 0 | 0 |
| a10 | 144, before | 92 | 0.008 / 0.022 / 0.054 | 1 | 0 |
| a10 | clock, before | 91 | 0.006 / 0.022 / 0.046 | 0 | 0 |
| a10 | 60, 90, 120, 144, clock, now | 91 to 92 each | 0.000 / 0.000 / 0.006 (0.046 once, below) | 0 | 0 |
| b30 | old path | 90 | 0.001 / 0.008 / 0.011 | 0 | 0 |
| b30 | 144, before | 81 | 0.006 / 0.031 / 0.057 | 0 | 2 |
| b30 | clock, before | 81 | 0.007 / 0.026 / 0.061 | 1 | 1 |
| b30 | 144, now | 81 | 0.001 / 0.007 / 0.009 | 0 | 0 |
| b30 | clock, now | 81 | 0.001 / 0.009 / 0.010 | 0 | 0 |
| bloodgulch | old path | 72 | 0.002 / 0.008 / 0.010 | 0 | 0 |
| bloodgulch | 120 / 144 / clock, before | 72 each | 0.005 to 0.006 / 0.020 to 0.027 / 0.036 to 0.040 | 0 | 0 |
| bloodgulch | 120 / 144 / clock, now | 72 each | 0.002 / 0.010 / 0.013 to 0.014 | 0 | 0 |

Over 0.03 either way, before: a10 2 to 4 per arm at 90 and above, b30 7 or 8
of 81 at each rate, bloodgulch 1 to 3; now none outside the one a10 item below.
The largest gap of all, before the fix, was 0.085 above the floor (b30 with
frags, 144, one run). The a10 item at -0.046 "now" is one plasma pistol of
seed 1 lying across a lip of the floor at -93.5,38.6, the same in every rate:
the ray under its origin hits the lip, not where it lies. The same reading on
the old path gave -0.09 and -0.11 for two grenades on b30's rocks (the
grenade run): the measure's limit on uneven ground, not floating. The
drawn position of every item at rest is the tick's (lag 0 in every arm), so
nothing drawn-only adds to it.

Not reproduced: a gap as large as the user's 0.17. These drops are gentle
(`ai_kill`, or a fall of 2 to 3 units with little spin); the error was the
item's move and turn over the steps since the last tick, so a weapon flung
and spinning from a kill by gunfire or a blast would show more. That is
inferred, not measured: the player's fire in the scenario (`FIGHT=1`) killed
nobody and b30's thrown frags killed nobody before the scripted kill.

**Also seen, and on the old path too:** an item now and then falls through
the floor and away (a10: 1 of 95 items on the old path, 1 per arm in delta
mode; b30: 1 of 90 on the old path; it leaves the world with cluster -1, as
in the user's a50 note). In the one traced (a10, 144), a plasma pistol 1.2
cm above the floor bounced off something with a downward normal between
ticks and was pushed 0.05 along it (items.c's bounce, `point_from_line3d`
after `collision_test_point`), under the floor. Not changed.

**Checks.** Fixed 30 identical to the old path on a10drops (1400 ticks) and
item.sh (400 ticks). b30's drops.sh at fixed 30 parts from the old path at
tick 1171, and two fixed-30 runs part from each other there (two old-path
runs are identical to 1700), with the switch either way: the fixed path's
own, not this change, which never runs at a step of a whole tick (no step
between ticks). Not investigated. Check mode on a10drops at 60 and 144: item
update 131072 of 131072 agree, 0 left out; one biped movement and update
differs (a body falling at 501,-145,-44, a flag), the same at 60 with the
switch on and on the old path, so it is not this change. compare.py item at
30, 60, 144: rest places within 0.1 cm of 30 Hz, settle times as before; at
144 with the switch, within 1.4 cm.

`scripts/delta/a10drops.sh`, `drops.sh` (with `NADES=1`) and `drops.py`
added; `item.sh` takes `ITEM_XY`.

Not verified: a weapon flung by a kill in combat; the user's own spot at
tick 28270; play.

### The user's fifth session (6 December 2026)

Played a10 and a50 with `HALO_DELTA_TIME=1` after the fix above: "I saw no instances of floating weapons." (Two viewer changes unrelated to delta time were confirmed in the same session: the Autumn's hull in a10's opening and the light inside a50's gravity lift.)

### The fifth session's report: a talking crewman's jitter (6 December 2026)

The user, at about 115 to 130 game frames a second: the crewman who leads the
Chief out of a10's cryo room "jitters as he speaks" when he waits by the door
and says his line, the talking face.

**Reproduced by script** (`scripts/delta/a10talk.sh`): a10 reset at tick 30
(`map_reset`, so the intro does not play), the cryo tutorial left to run (the
technician, a `crewman` AI biped, speaks a10_010, a10_020 and a10_040 while
he stands and turns at the tube, to tick 700). With `ESCAPE=1` the tutorial's
scripts are stopped at 700 and its mark set, so the level's own
`mission_cryo_explosion` runs: a10_450 at tick 701 (he speaks standing, then
runs to the door still speaking), he waits by the door, the player is moved
into `cryo_explosion_trigger_1` at 1300 and at 1305 he says a10_460 while he
turns on the spot to face the Chief (turn_left, frames 0 to 9 at ticks 1309 to
1318), then runs off. That is the report's moment; which of the two lines is
"we've got to get out of here" was not checked by ear.

**Measured** with `scripts/delta/talk.py`: each node's turn from frame to
frame in the drawn root node's frame (new trace fields `axes=` and `m=`),
over the frames where his mouth is open; the share of that turn on
tick-crossing frames against the crossing frames' share of game time (ratio 1
is even, about 4.8 is everything on the tick), and the share of frames
between crossings on which the node did not move. Node 16 is the jaw (the
"talk" overlay), node 12 moves with it. "Old drawing" is delta mode with
`SYSTEMS=none` (everything blended a tick behind, as the old path draws).

**Two causes, both in the drawing between ticks:**

1. **The mouth on the tick.** A unit's `mouth_aperture` (units.c, the
   one-frame "talk" overlay scaled by it in the node preprocess) is set each
   frame by the sound manager from the line's mouth data
   (sound_manager.c's `game_sound_set_mouth_aperture`) and eased towards 0 by
   0.1 each tick (unit_update). The tick's pose and the ahead pose made just
   after it (render_interpolation.c's `render_interpolation_tick`) both take
   the aperture the tick left, so between ticks the jaw stood still and
   jumped at each tick, while the old blend moved it from one tick's
   aperture to the next. The next tick's aperture cannot be known at the tick
   (the sound decides it), so the mouth is now drawn a tick behind, as the
   old blend drew it: when the aperture changed since the snapshot before,
   the tick's pose is made again with that snapshot's aperture
   (`object_animation_ahead_frame`, the datum put back) and drawn in place
   of the latest (`render_interpolation_mouths`), so the jaw goes from the
   last tick's aperture to this one's by the phase while the body stays
   current. A local player's unit is left alone.
   `HALO_DELTA_TIME_MOUTH_BLEND=0` is the old.
2. **A turn on the spot.** A turn animation turns the biped by its frame's
   yaw in the next tick's movement (bipeds.c's `biped_update_moving`; the
   steps between ticks a share each, drawn by the body turn of 3 December).
   The ahead pose was made with the body not turned, so the aim, look and
   talk overlays were pointed against the tick's facing, the next tick's
   against the turned body: in the body's frame the head and arms lagged
   through each tick and jumped back at the crossing. The ahead pose of an
   AI's biped now turns the body as its next tick will
   (`biped_animation_turn_ahead`, the frame it stands on at the tick, with
   the exact-facing stop) and turns the poses made back by as much about its
   place (objects.c's `object_animation_ahead_turn`), so it is drawn where it
   was and the body turn still carries it. `HALO_DELTA_TIME_TURN_AHEAD=0` is
   the old.

Face (nodes 16 and 12) ratio, then the share of between-tick frames held, and
every node's ratio. Tutorial: the technician's three lines, ticks 0 to 700:

| Arm (144 fixed) | Face, all frames | Face standing | Face turning | All nodes turning |
|---|---|---|---|---|
| Old drawing | 0.97, 0.30 | 0.96, 0.38 | 0.90 | 0.91 |
| Before | 3.95, 0.73 | 4.36, 0.94 | 2.55 | 2.07 |
| Mouth fix alone | 1.23, 0.36 | 0.99, 0.46 | 2.37 | 2.05 |
| Both | 1.01, 0.37 | 0.99, 0.47 | 0.93 | 0.94 |

The report's moment, a10_460 while he turns (ticks 1300 to 1328) and a10_450
(700 to 800, standing then running), "before" being the same build with both
switches at 0; "clock" is delta mode on the clock capped at 125 frames a
second:

| Arm | a10_460 face | a10_460 all nodes | a10_450 face |
|---|---|---|---|
| Old drawing, 144 | 0.98, 0.26 | 0.97 | 0.96 |
| 144, before | 4.30, 0.68 | 2.51 | 2.29 |
| 144, now | 1.02, 0.26 | 1.13 | 1.20 |
| 120, before | 3.59, 0.65 | 2.17 | 1.92 |
| 120, now | 1.00, 0.26 | 1.11 | 1.15 |
| Clock, before | 3.74, 0.66 | 2.21 | 2.29 |
| Clock, now | 0.95, 0.30 | 1.10 | 1.14 |

What is left above 1 is the known one-frame correction at a state's start
(idle to run at tick 727, run to idle, the first frame of a turn: 7 to 10
degrees on the crossing frame), which the ahead pose cannot foresee, and the
jaw's path through the tick values being piecewise linear, as on the old
blend.

**Bisect:** the existing switches (`BODY_TURN`, `STILL_STEPPED`,
`BIPED_CORRECTION`, `BIPEDS_STEPPED`) only place the root in the world; the
measure is in the root node's frame, and the per-node series showed the jaw
held between ticks and the other nodes jumping back on turns, so the two
causes were found from the trace rather than by those switches (not run).

**Checks.** Drawn only: the a10 escape scenario at 144 with and without both
switches tick for tick identical (1900 ticks), and b30's flee scenario the
same (1100 ticks). Fixed 30 against the old path on the escape scenario:
1900 ticks identical. b30's flee at 144, `pops.py`: every root position row
identical; root yaw on crossing frames lower in turns (Grunt turn_left p90
2.17 to 0.49 degrees, turn_right 1.49 to 0.31, Jackal turn_right 2.65 to
1.38), one small class higher (Jackal start move_front, 10 crossing frames,
8.60 to 11.12). `states.py --world --changes skip`: turn rows 1.48 to 1.53
before, 0.97 to 1.03 now (Grunt alert and stand turns), the rest as before.
Not run: check mode and Rust alone (nothing simulated changed, no Rust
touched, `HALO_SIM_VERSION` unchanged), the viewer, play.

Trace additions: `HALO_DELTA_TIME_TRACE_AXES=1`, `m=` on unit pose lines,
`HALO_DELTA_TIME_TRACE_POSES_FROM` and `_POSES_DEF`; `HALO_SIM_SEQUENCE`
takes `<tick>:skip` (the cinematic skipped).

### The sixth session's reports: the shotgun reload and the Warthog's start (7 December 2026)

The user, at about 115 to 130 game frames a second at 2560x1440 (the captures'
notes say 81 frames a second on c40 and about 60 on b40): "The shotgun reload
animation is jumpy" (c40, ticks 39588 to 39601), and "The warthog jumps a
frame or two when you first start moving forward or backward" (b40, three
starts, a gunner and a passenger aboard).

**The shotgun: reproduced, a delta fault, fixed.** `scripts/delta/shotgun.sh`
(bloodgulch, the shotgun given at 30, four shots, a reload of three shells, a
one-shell reload, a melee and a grenade) with the first-person weapon traced a
frame; `fp` lines now carry the tick's state, animation and frame, the
interpolation, and the ahead copy's guess. `scripts/delta/fpstates.py`
measures each crossing frame's move against its neighbours' and, per change of
state, the peak: the largest node move a frame from the crossing through the
tick after it, against the mean move a frame over the tick before
(thousandths of a unit, in the camera's frame).

A shotgun reloads one shell at a time. Each shell after the first is started
by the weapon's message (weapons.c's `weapon_magazine_start_reload` sends
`_first_person_weapon_message_reload_while_*`) on the tick the last shell's
animation ends; the first-person weapon's own update alone goes to idle there
(first_person_weapons.c's `first_person_weapon_next_state`, a shell type of
NONE). The ahead copy (`first_person_weapon_ahead_pose`) runs the update, not
the messages, so for the last tick of every shell it drew the weapon towards
idle (about 12 thousandths a frame against 1 while a shell is steady), and the
next tick's pose, the shell restarting, was drawn at once: 46 to 49 in one
frame. The reload's start has a smaller form of it: the first shell's message
comes before the enter animation ends, and the frames had gone on towards the
enter's next frame (28 to 30 in one frame).

Two changes, both drawing only:

1. **The next shell in the ahead copy** (`HALO_DELTA_TIME_SHELL_AHEAD=0` the
   old). After its update, the ahead copy of a shotgun leaving a shell of type
   NONE for idle starts the next shell as the message will after the tick's
   update (`reload_while_empty`, frame 0, the interpolation from the tick's
   pose). The last shell is `reload_while_full` when rounds are loaded, the
   same animation; the guess check below then finds the state differs and
   changes nothing visible.
2. **A state the ahead copy did not foresee eases in from the pose drawn**
   (`HALO_DELTA_TIME_FP_CORRECTION=0` the old). When the tick's state,
   animation or frame is not the one the last ahead copy guessed, and the
   tick started an interpolation (the game eases the state in itself), the
   frames of that tick go from the pose last drawn to the new ahead pose by
   the phase rather than from the tick's pose, so the difference is spread
   over the tick as the old blend spread every change. Left out: a melee's
   start and a ready (the game snaps to them, no interpolation; the old path
   snaps too), and shots (the kick stays on its tick with its flash and
   projectile, as decided on 2 December). Only when the last frame was drawn
   between ticks with this weapon: a run stepped a whole tick at a time draws
   none, so it is the old game's there.

Shotgun, peak (thousandths, the tick before in brackets):

| Arm | Reload's start (enter to the first shell) | Second shell | Last shell |
|---|---|---|---|
| Old drawing (`SYSTEMS=none`), 144 | 6.3 (1.1) | 6.2 (1.0) | 6.2 (1.0) |
| 144, before | 30.4 (1.0) | 46.4 (11.6) | 48.5 (9.9) |
| 144, now | 9.5 (1.0) | 6.2 (5.9) | 4.8 (5.1) |
| 120, before | 28.0 (1.2) | 44.3 (11.3) | 44.3 (11.3) |
| 120, now | 11.5 (1.2) | 7.4 (5.9) | 6.4 (5.9) |
| Clock capped at 125, before | 29.0 (1.2) | 50.2 (12.6) | 52.2 (13.1) |
| Clock capped at 125, now | 11.1 (1.2) | 6.0 (6.4) | 5.2 (6.6) |

"Before" is the same build with both switches at 0, its `fp` lines identical
to the build before the change. Now the tick before a shell moves as the old
drawing's tick does (about 6 a frame, the drawn pose current rather than a
tick behind) and the shell starts with no step. The reload's start keeps a
spread correction (9.5 to 11.5 over the tick against 30 in one frame): the
first shell's message comes before the enter animation's end, which no guess
foresees. The reload's exit, the one-shell reload, the shots, the melee and the
grenade are unchanged (the melee's start is a snap of 0.40 in one frame on the
old drawing too).

Other weapons, the same scenario (`WEAPON=...`), at 144, crossing frames with a
peak over 3 thousandths:

| Weapon | Before | Now |
|---|---|---|
| Pistol (magazine) | shots 5.6 spread; melee 0.23 snap | the same |
| Assault rifle | melee 0.15 snap | the same |
| Sniper rifle | shots 32.8 in one frame; reload's start after a shot 6.5; melee 0.35 snap | shots the same (left on the tick); reload's start 3.0 |
| Rocket launcher | reload's start after a shot 18.3; grenade throw out of a melee 6.5 | both under 3.2 |
| Needler | shots 24 to 27 in one frame; melee 0.36 snap | the same (shots left on the tick) |
| Plasma rifle, plasma pistol | shots 3.2; melee 0.15, 0.17 snap | the same |

Only the shotgun's shells were large among reloads. The sniper rifle's and the
needler's shots step 25 to 33 in one frame at the tick, which is the 30 Hz
game's own one-tick move (a correction tried for them spread it to 9 to 11
over the tick, and was left out as it puts the kick behind the shot); not
reported. Ready, melee and throw animations were run for every weapon above:
none changed.

**The Warthog: reproduced, the riders, not fixed.** `scripts/delta/hogstart.sh`
starts a driven Warthog from rest forward, in reverse and forward again;
`MAP=b30` uses b30's `jeep` at `beach_lz_banshee_flag` with two of
`beach_lz_marine` seated by `vehicle_load_magic` (the user's case: gunner and
passenger). `scripts/delta/hogstart.py` measures, per drawn frame and by game
time, how far each frame's move is off its neighbours' velocities, for the
vehicle, the camera, the camera in the vehicle's frame, and each rider's root
in the vehicle's frame.

Jump in thousandths of a unit, the largest in each start's window (start - 5
to start + 20 ticks), steady driving's 99th percentile first:

| Run (144) | Series | Steady p99 | Start 1 (forward) | Start 2 (reverse) | Start 3 (forward) |
|---|---|---|---|---|---|
| bloodgulch, delta | vehicle / camera / camera in vehicle | 0.29 / 1.50 / 1.50 | 0.16 / 0.17 / 0.14 | 0.16 / 0.18 / 0.09 | 0.17 / 0.17 / 0.11 |
| bloodgulch, delta | the driver (the player) in vehicle | 1.54 | 1.05 | 1.50 | 0.31 |
| bloodgulch, old drawing | the driver in vehicle | 0.14 | 0.09 | 0.13 | 0.03 |
| b30, old drawing | vehicle / camera / camera in vehicle | 0.38 / 0.41 / 0.84 | 0.20 / 0.22 / 0.40 | 0.12 / 0.13 / 0.92 | 0.20 / 0.18 / 0.08 |
| b30, old drawing | driver / marine / marine in vehicle | 0.95 / 1.56 / 1.79 | 1.48 / 3.78 / 4.74 | 0.59 / 0.97 / 1.09 | 0.09 / 0.53 / 0.39 |
| b30, delta | vehicle / camera / camera in vehicle | 0.37 / 0.40 / 0.83 | 0.25 / 0.26 / 0.48 | 0.21 / 0.20 / 0.72 | 0.21 / 0.19 / 0.09 |
| b30, delta | driver / marine / marine in vehicle | 8.77 / 15.34 / 18.83 | 48.3 / 95.6 / 70.2 | 14.1 / 9.6 / 13.5 | 14.0 / 6.1 / 4.2 |

What was measured:

- **The vehicle and the camera do not jump** at any start, on bloodgulch or
  b30, at 144 (0.2 to 0.3 thousandths, steady driving 0.3 to 0.4); the chase
  camera relative to the vehicle neither (0.5 to 0.9). At fixed 60 on
  bloodgulch the camera alone stepped once after the first start (36.7 in a
  frame at tick 134), the observer's own (camera only, the vehicle smooth; in
  fixed-rate runs the observer goes by the wall clock), not seen at 144.
- **The riders jump against the vehicle**: the player's own cyborg and both
  marines, 48 to 96 thousandths in a frame at the first start in delta mode
  against 1.5 to 4.7 on the old drawing (`SYSTEMS=none`), and 9 to 19 at the
  99th percentile of steady driving against 1 to 2.
- **Bisect:** without `vehicles` the riders are near the old drawing (1.6 to
  8.7 at the start, steady 1.4 to 2.8); without `functions`, `aim` or
  `animation`, or with `HALO_DELTA_TIME_STILL_STEPPED=0` and
  `HALO_DELTA_TIME_WOKEN_PART=1`, as before (35 to 96).
- **The riders' tick state loses whole ticks.** With the vehicles system on,
  at some ticks while the Warthog accelerates, every unit seated in it skips
  its update: the seated animation's frame and the seat's sway
  (`seat_acceleration`, `seat_desired_acceleration`, now traced as `sa=` and
  `sd=`) stay as the tick before. On the b30 run: ticks 1404, 1416, 1417,
  1491, 1524, 1528 and 1549, the same ticks for all three riders; none on the
  old drawing's run. The tick after, the seat measures two ticks of the
  vehicle's motion in one (units.c's `unit_seat_update`: the seat's velocity
  from the vehicle's origin a tick apart), the wanted sway spikes to its
  limits (0.93 against 0.56, then 0.35; 1.0 and 0.0 at 1418 and 1419) and the
  seated body lurches and swings back. The vehicle itself updates on every
  one of those ticks (its velocity changes each tick).

Inferred, not verified: seated units are children of the vehicle and are
updated only by its update's walk over its children (objects.c's
`object_update`), which stops at the first child carrying
`_object_header_do_not_update_bit` and skips the children after it; the
skipped ticks look like that walk being cut, and the only place the bit is set
is attaching a child (objects.c's `object_attach_to_node`). Which child is
attached on those ticks with the vehicles system on, and why, was not found
(a trace of every object type on those ticks is the next step). No change made
for the Warthog.

**Checks.**

| Check | Result |
|---|---|
| shotgun.sh, fixed 30 against the old path, tick state | 600 ticks identical |
| shotgun.sh, fixed 30 with and without both switches, drawn `fp` nodes | identical (only the trace's `ah=` guess field differs at the two shell ends) |
| shotgun.sh at 144, tick state with and without both switches | 560 ticks identical (drawing only) |
| shotgun.sh at 144 with both switches at 0 against the build before | `fp` lines identical |
| vehicle.sh, fixed 30 against the old path | 900 ticks identical |
| b30 flee (ai.sh, POSES=1) at 144 with and without both switches | 1100 ticks identical; `pops.py` output identical |

Not run: check mode and Rust alone (nothing simulated changed and no Rust was
touched: the first-person weapon's pose is the interface's; `HALO_SIM_VERSION`
unchanged), the viewer, play; the reload of the user's own spot on c40.

Trace additions: `fp` lines' `st=`, `ip=`, `ah=`, `mv=`; unit `pose` lines'
`sa=`, `sd=`; `HALO_TEST_INPUT=move:` takes `melee@<tick>`.

### The Warthog's start, closed (8 December 2026)

The riders' missed ticks were needles. A projectile flying every step sticks
to the Warthog in a step between ticks; `object_attach_to_node` sets
`_object_header_do_not_update_bit` on it and `object_reconnect_to_map` puts it
at the head of the parent's child list; `object_update`'s early return on the
bit also skips the sibling walk, so every child behind it (both marines, the
jeep's weapon, the player) missed that tick (b30 at 144: needles at ticks
1403, 1415, 1416; also five marines in the opening's vehicle at 910, and
marines' weapons at 973 and 990). On the old path the needle sticks inside the
tick's loop after the parent's update and the bit is cleared at the loop's
end, so nothing is missed.

Two changes, each behind a switch:

- `HALO_DELTA_TIME_ATTACHED_LAST` (=0 the old; objects.c
  `object_attached_between_ticks`): a child attached between ticks goes to the
  end of its parent's list. Changes tick state at rates other than 30 (on
  purpose); never runs at s == 1.
- `HALO_DELTA_TIME_SEAT_AHEAD` (=0 the old; units.c `unit_seat_ahead`,
  vehicles.c `vehicle_animation_ahead_origin`): the ahead pose eased the seat
  lean toward the lean wanted at the last tick; it now works out the next
  tick's as `unit_seat_update` will, from the vehicle's ahead position.
  Drawing only (bloodgulch 144, 640 ticks identical with and without).

Drawn rider motion relative to the jeep, thousandths of a world unit in one
frame, player / marine / marine (b30 at 144, `hogstart.py --starts
1400,1560,1720`):

| Run | Steady p99 | Start 1 (forward) | Start 2 (reverse) | Start 3 (forward) |
|---|---|---|---|---|
| Old drawing | 0.89 / 1.38 / 1.60 | 1.48 / 3.78 / 4.68 | 0.59 / 0.97 / 1.08 | 1.48 / 0.53 / 0.36 |
| Delta before | 8.77 / 15.34 / 18.83 | 48.33 / 95.57 / 70.19 | 14.09 / 9.58 / 13.45 | 13.90 / 6.12 / 4.48 |
| Attached last only | 6.22 / 10.10 / 13.01 | 13.93 / 13.74 / 3.59 | 5.58 / 9.58 / 11.94 | 1.03 / 6.12 / 4.74 |
| Delta after (both) | 4.58 / 1.32 / 3.09 | 0.91 / 1.50 / 3.30 | 0.82 / 1.44 / 2.66 | 0.11 / 0.66 / 4.83 |

Bloodgulch (driver alone, no needles), steady / three starts: old 0.14 / 0.09,
0.13, 0.03; before 1.54 / 1.05, 1.50, 0.31; after 0.19 / 0.12, 0.15, 0.04.

Checks: `vehicle.sh` old against fixed 30, 900 ticks identical; bloodgulch
`hogstart.sh` old against 30, 640 identical; b30 identical to its usual parting
at 1171; `MAP=b30 SIM=check hogstart.sh 144`, all 75 systems agree, 0 left out.

Open, found on the way (both in the delta drawing before these changes too):

- The driver's remaining steady 4.58: an overlay/action animation starting
  (trace `u=` -1:8 to 105:1), which the ahead copy cannot foresee; 13.9 to 17.2
  in one frame at those ticks.
- Seat entry and exit (`scripts/delta/hogseat.sh`, `hogseat.py`): in the
  world's frame a unit moves 330 to 760 in one frame at an exit and 94 to 142
  at an entry, against 3 to 35 on the old drawing. Not looked into.

Not verified: a Ghost or tank, AI-driven vehicles with riders, a play session.

### Vehicle frame jumps (8 December 2026)

The user, b40 at about 60 game frames a second (55 to 60 drawn), driving in
third person: "warthog start/stop, turning still exhibits frame jumping ...
with or without additional occupants/enemies, and regardless of floor type. It
even happened while airborne off a jump." The captures (b40_17967843* and
b40_17967845*) are 4 to 5 ticks apart and cannot show a single frame; their
notes say 60 game frames against 55 drawn a second.

**Harness: what is drawn.** `scripts/delta/hogdrive.sh` drives bloodgulch's
Warthog alone with the throttle changed between ticks (start 130.37, stop
230.61, reverse 260.43, let go 300.52, start 330.29, stop 450.83) and the
steering by the right stick (`look@`, new in `HALO_TEST_INPUT=move:`; with
`HALO_TEST_INPUT_FACING_FREE=1` the camera's pitch autolevel and limits act as
in play), including a hard turn (350 to 359) that presses the chase camera into
the ground; on the clock with a frame cap (`MAX_FPS`), as in play: at a fixed
rate the observer still goes by the wall clock and the camera is not
comparable. `scripts/delta/hogdrawn.py` reads each drawn frame's `pose` and
`camera` lines and gives the jump (hogstart.py's: a frame's move off its
neighbours' velocities by game time, thousandths of a unit) of the vehicle in
the world and its forward, the camera and its forward, the vehicle in the
camera's frame (what the eye sees), the driver in the vehicle's frame, and the
largest of the driver's and of the vehicle's own nodes (wheels, suspension,
steering, gun) in their roots' frames; and the frames whose step crossed a
tick unsplit (below). The old path now writes `pose` lines too (trace only),
so the old drawing is the old path itself, at the same frame rate; `camera`
lines carry the observer's focus distances (`focus=placed,own,check`).

**What does not jump.** The vehicle's drawn root and the unpressed camera do not
jump at a start, a stop, a reverse or a stick turn: 0.4 to 1.3 thousandths
against 0.1 to 1.5 on the old path at 60, 97 and 144 (table below). A stick
turn's start and end are a step in the camera's turning rate in both (6 to 13
in delta, 4 to 10 old: the old blend smooths it over a tick); not a fault.

**Four faults found, all in the delta drawing; fixed, each behind a switch.**

1. **A crossing step run unsplit left the vehicle at the tick's pose for a
   frame** (`HALO_DELTA_TIME_PLACE_AFTER_TICK`, =0 the old; delta_time.c
   `delta_time_objects_place_after_tick`, called from game_time.c). A frame
   whose step crosses a tick with less than `GAME_TIME_STEP_MINIMUM` (0.001
   tick) of the tick before it is not split (the tick's part would be too
   short a step for the continuous movers; the player's tick moves the player
   by the whole step instead). Vehicles and devices are placed by the phase
   only in a step between ticks (`vehicle_movement_step`,
   `device_movement_step`), so for that frame they stood at the tick's pose
   although the phase was a step on, and caught up the frame after; the chase
   camera, which follows the vehicle as it stands, stood with it: the whole
   picture stops for a frame and jumps. A one-in-several-hundred-ticks event
   on the clock, never at a fixed integer rate (which is why no earlier pass
   saw it): the viewer-paced run had 2 in 560 ticks; the unfixed 97 run below
   had one, at the stop: vehicle 84.5, camera 85.5 thousandths in one frame
   (8.5 cm). At 60 frames a second the stall is up to half a tick of the
   vehicle's travel. Now, after such a step's tick, the continuous vehicles and
   devices are placed by the phase it left, as a step after a split tick places
   them (drawing only; the next tick puts them back). Measured with
   `HALO_DELTA_TIME_TEST_SPLIT_MINIMUM=0.05` (harness only: 77 to 92 such
   frames a run): at those frames vehicle / camera largest 82.1 / 81.7 (mean
   31.5) before, 1.1 / 2.2 (mean 0.3 / 0.4) after at 97; 49.6 / 49.2 (mean 19.4)
   before, 0.8 / 15.3 (mean 0.2 / 0.5; the 15 is the hard turn's press) after
   at 144.
2. **The chase camera's obstruction cuts drawn at once**
   (`HALO_DELTA_TIME_PRESS_SPREAD`, =0 the old; render_interpolation.c
   `render_interpolation_press_spread`). Pressed against the ground, the
   obstruction check's distance goes in steps of 0.04 to 0.08 units every few
   frames (on both paths); `observer_ease_press` takes each cut at once, and
   the delta camera, the observer's as it stands, stepped in with them, where
   the old path blends the camera from snapshots a tick apart. Now the drawn
   distance falls toward the placed one with a time constant of one tick (of
   the observer's time) and follows a release at once (drawing only; steps of
   less than a tick only). Hard turn, the vehicle in the camera's frame,
   largest: 76.2 before, 9.2 after, 12.0 old at 144; 76.6,
   16.1, 19.7 at 97; at 60 (a tick is two frames) 36.3, 32.3, 25.4.
3. **A vehicle's tick not the one guessed** (`HALO_DELTA_TIME_VEHICLE_GUESS`,
   =0 the old; render_interpolation.c `render_interpolation_vehicle_guesses`
   and `render_interpolation_ahead_pose`). When the input changes between the
   last frame before a tick and the tick (a throttle pressed, let go or
   reversed), or the tick does what the ahead copy did not (a rider's action
   or overlay animation), the tick's pose is not the last ahead drawn and the
   vehicle's nodes and its riders jumped the difference in one frame. Now the
   last ahead a frame drew is kept at the snapshot, moved with the root from
   its last snapshot to its latest, and when the tick's pose differs the tick's
   frames go from it to the new ahead by the phase. Not covered: an input
   change in the middle of a tick is still drawn by the phase (the ahead
   worked out again; tried as a fading correction, it fought the ahead's own
   frame-to-frame variation, which follows the vehicle's drawn orientation, and
   made the driver's nodes worse, so left out).
4. **A seat taken or left drawn at once** (`HALO_DELTA_TIME_SEAT_SPREAD`, =0
   the old; render_interpolation.c `render_interpolation_seat_spread_enabled`,
   `render_interpolation_ahead_pose`): open from the last pass. On the tick a
   unit gets out of the jeep its state moves 0.40 units (the player; a marine
   0.33) from the seat to where its animation starts, which the old path blends
   over a tick and delta drew in one frame. Now for the tick after a snapshot
   that finds an object's parent changed, its frames go from the pose last
   drawn (moved back by what moves the drawn pose since the tick) to the ahead,
   from the phase that pose was drawn at to the tick's end; not when they are
   different poses. (From the snapshot before, tried first, an entering marine
   went a tick back.)

Drive (`hogdrive.sh`, clock, bloodgulch), jump in thousandths: steady 99th
percentile, then the largest in each window (start, stop, reverse: event -3 to
+15 ticks; turn: 350 to 362). "Before" is the same build with the four switches
at 0.

| Rate | Run | Vehicle p99 / start / stop / reverse | Vehicle in camera p99 / turn | Driver's nodes p99 / start / reverse | Vehicle's nodes p99 / stop / reverse |
|---|---|---|---|---|---|
| 60 | old | 1.12 / 0.15 / 0.60 / 1.50 | 7.99 / 25.4 | 3.01 / 0.89 / 3.09 | 4.54 / 2.39 / 3.91 |
| 60 | before | 1.16 / 0.57 / 0.75 / 1.12 | 3.76 / 36.3 | 2.72 / 3.95 / 13.2 | 6.26 / 4.83 / 16.2 |
| 60 | now | 0.98 / 0.61 / 0.69 / 0.95 | 3.98 / 32.3 | 2.55 / 1.63 / 8.45 | 3.97 / 2.33 / 7.96 |
| 97 | old | 0.98 / 0.17 / 0.66 / 1.25 | 2.61 / 19.7 | 1.40 / 0.56 / 2.52 | 2.75 / 1.76 / 2.16 |
| 97 | before | 0.95 / 0.47 / **84.7** / 1.15 | 0.99 / 76.6 | 1.77 / 3.28 / 8.90 | 5.97 / 6.96 / 11.2 |
| 97 | now | 1.03 / 0.46 / 0.65 / 1.22 | 0.71 / 16.1 | 2.01 / 3.17 / 7.30 | 2.98 / 1.94 / 10.9 |
| 144 | old | 0.57 / 0.10 / 0.46 / 0.73 | 1.44 / 12.0 | 0.89 / 0.36 / 1.38 | 1.41 / 1.26 / 1.67 |
| 144 | before | 0.60 / 0.37 / 0.42 / 0.57 | 0.28 / 76.2 | 0.97 / 2.20 / 10.5 | 5.49 / 5.21 / 12.9 |
| 144 | now | 0.59 / 0.39 / 0.42 / 0.62 | 0.28 / 9.2 | 1.15 / 2.28 / 4.41 | 1.74 / 1.40 / 9.52 |

(The 84.7 is fault 1, at the one unsplit frame of that run.) The vehicle's nodes
at a reverse stay 2 to 4 times the old path's (fault 3's mid-tick part), about
1 cm in a frame on a wheel.

Seats (`hogseat.sh`, b30's jeep; world jump in one frame at each change of
parent; b30 parts run to run, so the marines' events differ between runs):

| Rate | Run | Player out / in | Marine 1 out / in | Marine 2 out / in |
|---|---|---|---|---|
| 60 | old | 106 / 27 | 83 / 16 | 35 / 23 |
| 60 | before | 428 / 139 | 317 / 33 | 326 / - |
| 60 | now | 90 / 36 | 72 / 37 | 17 / 31 |
| 144 | old | 41 / 10 | 31 / 12 | 14 / 9 |
| 144 | before | 456 / 88 | 332 / 100 | 84 / - |
| 144 | now | 50 / - | 62 / 12 | 58 / - |

The riders' starts on b30 (`MAP=b30 hogstart.sh`, 144, rider in the vehicle's
frame, steady p99 / three starts): now 0.84-1.13 / 0.6-3.3, old 0.83-1.36 /
0.4-2.8, before 0.71-7.20 / 0.6-12.0 (the before run's 12.0 and 8.7 are the
driver's action animation starting and a marine's, the open item of the last
pass, now spread by the guess). The driver's own steady p99 on bloodgulch: 1.15
now at 144 against 0.89 old.

**Checks.** `vehicle.sh` old against fixed 30: 900 ticks identical.
`hogstart.sh` (bloodgulch) old against fixed 30: 640 identical; fixed 30 and
144 with the four switches at 0 against on: 640 identical each (drawing only);
fixed 30's `pose` lines identical with and without the switches (its `camera`
lines differ between two runs of the same build alike: the observer goes by the
wall clock at a fixed rate). The new C checked for implicit declarations.
`hogdrive.sh` itself does not repeat on any path (the camera's autolevel,
which it leaves on, goes by the frame's time). Not run: check mode (no
simulated system changed), the viewer's tests (no Rust changed), a play
session, b40 itself, a scripted jump (airborne).

**What this does and does not explain.** Of the user's words, fault 1 is a
true whole-picture "frame jump" of the vehicle and the chase camera, at random
moments while moving (more often as the game's frames wander near a tick's
end), not tied to starts, stops or turns; faults 3 and 2 are tied to input
changes and to turns near ground or walls; fault 4 to seats. None of the
vehicle's own motion at a start, stop or turn was found to jump on bloodgulch.
Open: a mid-tick input change still moves a wheel's node 2 to 4 times as much
in one frame as the old path; kept AI bipeds are not placed after an unsplit
step (as the vehicles now are); the viewer's own pacing (the notes' 60 game
frames against 55 drawn a second: one game frame in twelve never shown, the
next drawn frame stepping two) is outside this harness and not measured here.

### The shotgun's reload from empty (8 December 2026)

The user, c10 at about 64 game frames a second: "Most of the shotgun animation
is fixed, but the first frame of a reload from empty still jumps."

**Harness: what is drawn.** `scripts/delta/shotgun_empty.sh` (bloodgulch, the
shotgun given at 30, twelve single shots 30 ticks apart, the last at 390; the
game starts the reload on empty at 392 and it runs out: enter, six shells,
exit; `HOLD=1` holds the trigger instead) with the drawn first-person nodes
traced a frame. `scripts/delta/fpjump.py` gives each drawn frame's jump: its
move off its neighbours' velocities by game time (the second difference),
largest node, thousandths of a unit, on either path; the old path at the same
rate is `old` with `MAX_FPS`.

**Reproduced, two delta faults.** The reload from empty starts the tick after
the last shot (weapons.c: the trigger idle with no rounds loaded,
`weapon_magazine_start_reload`, whose message starts the first-person enter).

1. **The ahead copy drew the shot's recoil going on.** It sends no messages,
   so for tick 391 it guessed the fire animation's next frame (a fast recoil:
   21.8 thousandths in one frame at 60), while the tick started the enter from
   the tick's pose: on the 30 Hz game the last shot's recoil never shows (the
   old path moves 0.02 a frame there). The same for the first shell after a
   reload from empty: it starts as the enter ends (the magazine's reload timer
   decides, a tick later than on a part-full reload), which the ahead copy
   took for the reload's end and drew towards idle (30 a frame at 60).
2. **The correction of 7 December stopped the weapon for a frame.** It drew a
   tick not foreseen from the pose last drawn, taken as at the tick's start,
   to the new ahead by the phase; that pose was drawn at the tick before's
   last phase, so the corrected tick's first frame moved only part of a
   frame's share, and at 60 or 90 (a frame at phase 0) none: the series at 60
   moves 21.8, **0.00**, 14.5 at the reload's start and 30.3, **0.00**, 25.8 at
   the first shell. That stop after a fast move is the jump reported. A
   part-full reload starts from idle (0.05 a frame), where it does not show.

Two changes, drawing only (first_person_weapons.c):

- `HALO_DELTA_TIME_FP_RELOAD_AHEAD` (=0 the old;
  `first_person_weapon_reload_ahead`, called by `first_person_weapon_ahead_pose`
  after its update): the ahead copy looks at the weapon as the next tick's
  update will. A magazine with no rounds loaded and rounds left, the triggers
  idle, the weapon idle or its state going idle as its animation ends
  (`weapon_state_next`; a pistol's reload starts four ticks after its last
  shot), nothing busy: the reload message (`first_person_weapon_message`, its
  unzoom left out of the copy). A shotgun's magazine whose reload the next
  tick finishes with rounds left to load and the trigger let go: the next
  shell as the message sets it, the last `reload_while_full` (this now covers
  the shells `HALO_DELTA_TIME_SHELL_AHEAD` guessed, and the part-full reload's
  first shell and last shell, which it did not).
- `HALO_DELTA_TIME_FP_CORRECTION_PHASE` (=0 the old): a corrected tick's frames
  go from the pose drawn, at the time it was drawn (a tick before plus its
  phase), to the new ahead at the tick's end.

Shotgun from empty, largest jump in the window (thousandths), and the moves of
the last frame before tick 392 and the first two of it:

| Rate | Run | Last shot to the reload's start (391-395) | First shell (405-409) | Moves around 392's first frame |
|---|---|---|---|---|
| 60 | old path | 3.48 | 9.15 | 0.02 / 0.02 / 0.03 |
| 60 | before | 10.91 | 18.84 | 21.82 / **0.00** / 14.48 |
| 60 | now | 4.19 | 10.96 | 0.03 / 0.03 / 4.62 |
| clock, cap 64 | old path | 3.88 | 8.97 | 0.02 / 0.02 / 0.03 |
| clock, cap 64 | before | 13.15 | 17.19 | 20.83 / 5.49 / 17.25 |
| clock, cap 64 | now | 5.18 | 6.85 | 0.03 / 1.44 / 4.33 |
| 90 | old path | 2.17 | 5.67 | 0.02 / 0.01 / 0.02 |
| 90 | before | 7.45 | 12.80 | 14.90 / **0.00** / 12.03 |
| 90 | now | 2.80 | 7.31 | 0.02 / 0.02 / 3.08 |
| 144 | old path | 1.10 | 2.71 | 0.01 / 0.01 / 0.01 |
| 144 | before | 6.61 | 6.25 | 9.47 / 3.77 / 9.44 |
| 144 | now | 1.05 | 2.80 | 0.02 / 0.77 / 1.92 |

Now the reload's start is drawn as the old path draws it, a tick sooner: no
recoil on the last shot, the enter starting from rest. What remains above the
old path at 60 (4.2 against 3.5, 11.0 against 9.2) is the animation's own kink
at a tick falling on a frame (delta's frames at phases 0 and one half, the old
path's at 0.08 and 0.58); the shells measure 10.97 at 60 on every shell, before
and now.

Ahead guesses not met by the tick (144), before / now: shotgun from empty 16 /
13 (the misses at 392, 406 and the last shell gone; the rest are shots, left on
their tick); shotgun with the trigger held 24 / 17; part-full reload
(`shotgun.sh`) 12 / 10 (its first and last shells); assault rifle held 3 / 1
(both reloads); pistol (14 shots) 14 / 13 (the reload at 425); plasma rifle
held 65 / 65. No run has a miss it did not have before.

Other runs, events whose largest jump changed by more than 0.5:

| Run | Before | Now |
|---|---|---|
| Part-full shotgun (`shotgun.sh`) 60 | first shell 17.94, last shell 14.57 | 10.97, 10.97 |
| Part-full shotgun 144 | first shell 7.33 | 4.57 |
| Shotgun, trigger held, 144 | reload's start 6.61; first shell 6.53 | 2.40; 3.66 |
| Pistol from empty (`WEAPON=pistol SHOTS=14`) 60 | reload's start 23.07 (old path 9.71) | 10.62 |
| Pistol from empty 144 | reload's start 9.57 | 3.54 |
| Assault rifle held (`HOLD=1`) 144, plasma rifle held (overheat) 144 | | none changed |

**Checks.** `shotgun_empty.sh` fixed 30 against the old path: 650 ticks
identical; fixed 30 with and without both switches: drawn `fp` lines identical
(the `ah=` guess field aside); fixed 144 with and without: 650 ticks identical
(drawing only); fixed 60 with both switches at 0 against the build before:
`fp` lines identical. The new C checked for implicit declarations. Not run:
check mode and Rust (no simulated system or Rust changed), the viewer, a play
session, c10 itself, the user's captures (three stills, not a frame series).

Not covered: the reload key pressed on an empty magazine (the game reloads on
empty at once, so the key does not start it); other weapons' reloads that start
by a path the predicate does not follow stay with the correction, now without
its stopped frame.

### The Warthog's jumps through the viewer (9 December 2026)

The user, b30 with a gunner and a passenger, third person, on the build with
c86c07c7: "It still jumps a few frames after about the first second of
accelerating. It also jumps just after letting off the gas." The thirteen
captures (b30_17968227* to *809287) come in bursts of three or four within half
a second, each burst while the jeep gathers speed from rest (0.03 to 0.05
units a tick). Their notes have no `frame timing:` line, and every one has more
game frames than drawn frames in its second: 92/89, 97/86, 91/87, 97/91, 95/90,
94/92, 100/90.

**Harness: as played, by the wall clock.** `scripts/delta/hogplay.sh` (and
`hogplay.py`, README): b30's jeep at the beach with two marines, through the
viewer, the game's sound on, the real clock, the user's settings; throttle 3 s
on, 2 s off, forward and reverse, seven times (by the game's scripted input, or
by W and S through the viewer's own key path, `KEYS=`). Both sides traced a
frame: the game's frame times and pacing (`G`), the viewer's look, the game
frame shown, its camera and the jeep (`V`), and a new per-frame split of the
game's frame (`HALO_FRAME_PARTS_LOG`, below).

**Not reproduced.** With the game as the user runs it (no delta trace), in
three drives (two by scripted input, one by the keys), the game's longest frame
of work was 4.4 ms, the viewer's longest interval 14.2 ms, and in the windows
+0.5 to +1.5 s after throttle on and 0 to +0.5 s after letting off nothing
stood out: the camera's largest jump by the wall clock 5 to 19 thousandths of a
unit (steady 99th percentile 1.7 to 8.8), game and viewer frames one for one
in every second (90/90 ... 87/87), 0 frames with the pacing off, no camera cut.
Old path the same within noise. Ruled out on the way: the engine's sound
(sound_render 0.01 to 0.6 ms in every frame, no rise at throttle changes), the
tyres' skid sounds and particles (start about 0.5 s after the throttle, 4 sound
starts a tick, no cost seen), the viewer (no long frame, no false camera cut,
`HALO_RT_CUT_LOG`), step clamping (none outside hitches), the keyboard path.

**What does make "a few frames" jump: a game hitch, made longer by the
pacing.** The first runs had the full delta trace on, and its writes gave game
frames of 5 to 73 ms every second or so (`frame_parts.txt`'s `trace_step`
section, 5 to 10 ms; a 73 ms one at d1's tick 1868). Each was followed, in
the viewer, by a frame shown two or more times and then steps of two to four
game frames at once for 0.1 to 0.4 s (d1 at 1868: one frame shown 7 times, then
a step of 76 ms of game time in one look and steps of 8 to 14 ms after; at 1582
after a 19 ms frame: a frame shown 3 times among steps of 7 to 35 ms). The
cause of the length: `overlay_shared` (d3d8_gl.c) takes the longest frame at
once as the frame time it leads the viewer's look by, and forgets it by a
sixteenth a frame; one 11 ms frame against frames of 3 put the lead (13.8 ms)
over the viewer's interval (11.3), which turns the pacing off: 7 to 40 frames
came back to back at 1 to 3 ms, and the viewer, which shows the frame whose
overlay it has, showed them unevenly. On the old path the same. A hitch in the
user's game would give exactly the notes' extra game frames (d1's seconds with
hitches: 115/92, 103/86; o1's 99/94; clean runs one for one), which is the
one piece of evidence tying the user's jumps to hitches; what hitches the
user's game near throttle changes is not known.

**Fixed (both paths): a hitch no longer turns the pacing off**
(`HALO_BEVY_PACE_HITCH_CAP`, =0 the old; d3d8_gl.c `overlay_shared`): a frame
longer than twice the estimate and a millisecond raises the estimate to that
at most (a load lasting frames still raises it, doubling each frame). Not a
delta drawing change; nothing in the simulation reads it. Measured with
injected hitches (`HALO_BEVY_PACE_TEST_HITCH`, delta on the clock, 700 ticks
of the drive):

| Hitch | Run | Frames run unpaced | Repeats / skips (whole run) | Steps off the viewer's interval by > 3 ms | Skips in the 400 ms after each hitch |
|---|---|---|---|---|---|
| 15 ms every 1.5 s | old | 195 | 86 / 66 | 119 | 63 |
| 15 ms every 1.5 s | capped | 1 | 73 / 17 | 91 | 12 |
| 50 ms every 2.5 s | old | 267 | 106 / 83 | 127 | 83 |
| 50 ms every 2.5 s | capped | 8 | 67 / 9 | 78 | 7 |
| trace's own (5-10 ms) | old (`TRACE=light`) | 12 | 98 / 20 | 112 | |
| trace's own (5-10 ms) | capped | 0 | 35 / 8 | 50 | |

What stays: the hitch frame itself misses its look, so the viewer shows the
frame before it again and then steps over it (the camera's largest jump by the
wall clock at a hitch, median 47 against 56 thousandths at 15 ms, 112 against
108 at 50 ms: unchanged within noise). The cap takes away the tenth to half a
second of uneven frames after it, not the hitch.

**For the next report: `HALO_RT_PLAY_TRACE=1`** (viewer, src/play_trace.rs):
sets, before the game starts, `HALO_RT_FRAME_TRACE`, `HALO_FRAME_TRACE`,
`HALO_FRAME_PARTS_LOG` (frames over 6 ms of work only, with their parts and
sections, and every 5 s the mean and longest) and `HALO_FRAME_TIMING_LOG=1`,
into `target/release/captures/trace_<ms>/` (about 3 MB a minute); each F9
note then has a `play trace:` line with the traces' clock at the capture.
`python scripts/delta/hogplay.py <that folder> --top 20` lists the jumps by the
wall clock with the vehicle's speed and the game's long frame near each (its
work and longest section). `HALO_FRAME_PARTS_LOG` (game, d3d8_gl.c
`frame_parts_mark`, `frame_parts_section`; marks in main.c, render.c,
game.c's `game_tick_call`, game_time.c): parts input, simulation, camera,
sound, draw, export, render, present; sections each tick call, the steps, the
trace, game_frame, player_control.

**Found, not fixed: a soft ping started between ticks jumps the driver.** With
the beach's enemies firing, the driver's soft ping (the flinch, `u=` slot
`-1:8` to `105:0`/`106:0`) starts in a step between ticks (a projectile's hit,
stepped every frame) and the ahead pose takes it at once: the driver's root in
the jeep 11.8 and a node 43.4 thousandths in one frame (b30 1412.85, 1733.77,
1715.53; at 1460.06, a ping starting on a tick, 8.5). The old path starts it
on the tick and blends it over the tick. Not tied to the throttle, and the
user saw jumps on b40 without enemies, so not taken for the report's cause.

**Checks.** `vehicle.sh` old against fixed 30, 900 ticks identical (one old
run of three parted from the others at 553, run to run; the next old run and
fixed 30 identical); fixed 30 with `HALO_FRAME_PARTS_LOG` on (every frame)
against off, 900 identical. The new C checked for implicit declarations. The
viewer's tests: 86 pass. `HALO_RT_PLAY_TRACE` run once end to end (a capture's
note carries the line). Not run: check mode (no simulated system changed), a
play session, b40, the old path with injected hitches (the cap is shared).

### The user's play trace (9 December 2026)

The user played b30 with `HALO_RT_PLAY_TRACE=1` (trace_1796834471263) and
pressed F9 twelve times "right after jumps", in five bursts. Read with the new
`python scripts/delta/hogplay.py <folder> --f9 notes` (README): the bursts,
when each first press came after the throttle went on and off, and the frames
before it.

**The session.** Menus (the viewer at 30 a second), b30's load, the Pelican
opening (32 s), on foot (71 s), then about 60 s in the Warthog: twelve short
hops, the throttle on 1.0 to 2.4 s each (to 1.1 to 4.1 units a second), let go
and coasting to rest. The trace has no throttle input (added since, below):
throttle on and off are found from the vehicle's acceleration by game time.

**First presses against the throttle** (bursts of 2, 5, 3, 1, 1 presses):
1.73 s after on and 0.05 s after let-off; 0.70 s after on; 0.52 s after on;
1.25 s after on; 0.83 s after let-off. That is the user's description; but the
presses come at or before the moments described (one 0.05 s after let-off),
not a reaction time after them.

**Nothing jumps in what the viewer received before any first press.** In the
3 s before each burst (an earlier burst's captures left out): the longest
viewer frame 11.1 to 12.2 ms, no repeat, 2 to 13 skips, no frame whose game
step was off the viewer's interval by more than 3 ms, no main-thread stall;
the largest jumps by the wall clock (thousandths of a unit): camera 1.6 to 3.0
(25.8 once, a mouse turn while stopped), the vehicle 1.6 to 5.8, the vehicle in
the camera's frame 0.2 to 0.3. Steady driving's 99th percentile: vehicle 3.7.
No game frame over 20 ms, no `frame_parts` entry in the vehicle, no viewer
frame over 14.4 ms outside the captures. The vehicle's root and the chase
camera are smooth through every start and let-off, by game time and by the
wall clock.

Burst 1 (368.885), the let-off (columns: viewer interval, game frames stepped,
game step, the shown game frame's interval, speed u/s, acceleration, camera,
vehicle, vehicle-in-camera jumps):

| t-F9 | dv | st | dg | Gint | speed | acc | cam | veh | vic |
|---|---|---|---|---|---|---|---|---|---|
| -0.096 | 11.3 | 1 | 10.8 | 11.2 | 2.54 | 1.13 | 1.6 | 1.6 | 0.1 |
| -0.028 | 11.3 | 1 | 11.6 | 11.3 | 2.58 | 0.13 | 0.6 | 0.7 | 0.2 |
| +0.028 | 10.8 | 1 | 11.7 | 11.1 | 2.57 | -0.71 | 2.6 | 2.7 | 0.2 |
| +0.052 | 12.5 | 1 | 10.4 | 11.9 | 2.55 | -0.97 | 7.5 | 7.4 | 0.2 |
| +0.064 | 11.6 | 2 | 13.6 | 11.1 | 2.54 | -1.10 | 9.6 | 9.6 | 0.1 |
| **+0.103** | **39.2** | **3** | **34.2** | 11.5 | 2.50 | -1.25 | **47.5** | **47.8** | 0.3 |
| +0.110 | 7.3 | 1 | 11.5 | 8.3 | 2.49 | -1.40 | 6.2 | 6.2 | 0.1 |

Burst 4 (393.788), 1.25 s after the throttle went on: every frame from -0.4 s
to +0.04 s 9.6 to 11.0 ms, one game frame each, camera 0.1 to 2.6; then at
+0.089 a viewer frame of 30.8 ms stepping 3 game frames (camera 29.0), the
frame after shown again (19.3).

**The jumps after each first press are the F9 captures themselves.** Each
capture's PNG (2560x1440, 5 MB) was encoded on the viewer's main thread by
Bevy's `save_to_disk`: a main frame of 28 to 39 ms about 0.1 s after every
press, the only main-thread stalls in the vehicle (12 of 12), each a viewer
frame of 28 to 40 ms stepping 2 or 3 game frames (the vehicle 22 to 48
thousandths in one frame), sometimes a frame shown twice after it. Pressing
F9 again "on the next jump" made the next one: bursts of 2 to 5 presses 0.15 s
apart. The notes' game-frames-over-drawn counts (101/89 ...) are those
captures' doing too.

**Fixed: the capture saved off the main thread** (`HALO_RT_CAPTURE_SYNC=1` the
old; main.rs `save_in_background`): an 8-bit window's picture is converted and
encoded on a thread of its own (a floating-point one as before). Level viewer,
four captures at 2560x1440: main frame at the capture 34.3 ms before, 2.6 to
2.8 ms after. `hogplay.sh` drive with four captures (`HALO_RT_CAPTURE_FRAME`,
1.0 s after the throttle and 0.4 s after letting off): before, viewer frames
of 27.7 to 38.4 ms stepping 2 to 3 game frames, camera 10 to 36 in a frame;
after, no stall, the capture frames 11 to 13 ms, camera at most 5.4 (steady).
All PNGs written in both. Viewer only: nothing of the game changed.

**What the trace could not show, now added** (viewer only): the `V` line ends
with the input forwarded (`in`: W, S, A, D, the mouse, the first gamepad's
left stick and triggers: the throttle as played), and
`viewer_trace.txt.nodes` has the nearest vehicle's nodes and every node of its
riders and gun, in its root's frame, a frame (`HALO_RT_FRAME_TRACE_NODES=0`
none). The next play trace answers whether the vehicle's parts or the riders
jump while root and camera do not.

**Found with the new node trace, not fixed: AI riders' poses stepped at 30 Hz
while the vehicle moves.** `hogplay.sh` (`KEYS=6000`, b30's jeep with the
gunner and passenger), share of each object's node motion in frames ending at
phase 0.75 or later within a tick (an even motion gives the time share, 0.24
to 0.25):

| Run | Vehicle (turret nodes) | Passenger (right arm) | Gunner (whole body; arm) | Driver, the player (hand) |
|---|---|---|---|---|
| old path | 0.24 (0.28) | 0.25 (0.25) | 0.24 (0.25) | 0.24 (0.25) |
| delta | 0.27 (0.32) | 0.29 (0.38) | 0.32 (0.40) | 0.26 (0.35) |
| delta, `functions` system off | 0.25 (0.26) | 0.25 (0.25) | 0.25 (0.26) | 0.27 (0.37) |

In delta the turret and the gunner, and the passenger's arm, move about
twice as far in a tick's last frame as in its first: the right hand 15 to 31
thousandths in one frame (riders' 99th percentile 11.9 against 8.0 old), most
while accelerating and in the second after letting off; at rest even (0.26).
The bisect points to the functions system's mid-tick ahead
(render_interpolation.c `render_interpolation_vehicle_aheads`: a moving
vehicle and what it carries worked out again as the next tick in frames whose
vehicle ahead values changed); the player's hand also through the local
facing path. Tried and dropped: working those aheads out with the vehicle held
at its tick pose (the riders' orientation at the tick): no change for the
riders (0.37 / 0.39), and held in the local facing path too, the player's
body went 20 thousandths forward and back each tick. Not the user's whole
report ("with or without riders"), but the turret is the nearest thing to a
chase camera.

**Skips and repeats in play are not a pacing problem.** By place (captures'
0.6 s and paused frames left out): in the vehicle 4849 frames, viewer frame
p50 10.94 / p99 12.63 ms, 4 repeats, 184 skips (3.8%), 4 frames whose game
step was off the viewer's interval by more than 3 ms; on foot 6324 frames, 7
repeats (0.1%), 246 skips (3.9%), 19 off; the Pelican opening 6 repeats,
91 skips. The whole-session 968 skips of the first look were mostly the menus
(258 at the viewer's 30 a second) and loading (422). A skip is two short game
frames between looks (the game runs a few per cent above the looks): the game
time shown still follows the wall clock (the skipped frames' step off the
viewer's interval: median 1.0 to 1.2 ms), so in delta it costs nothing seen;
the old path, which draws each frame by its own tick fraction, is the same. A
repeat is the harmful one on either path, and there were none in the vehicle
outside the captures.

**Harness artifact found:** `hogplay.sh` with `KEYS=` has 160 to 200 one-frame
camera yaw or pitch blips (0.1 to 0.3 degrees out and back) in 3300 frames of
driving, on both paths; the user's play had 1 in 5200. The earlier passes'
hogplay camera jumps include them.

**Checks.** Nothing of the game changed (the tried C reverted, the game
rebuilt from HEAD's sources): 30 Hz and s == 1 untouched. Viewer tests: 86
pass. Not run: a new play session (the trace fields and the capture fix wait
for it), b40.

### The riders' and the driver's poses through the tick (9 December 2026)

The play trace's open item: in delta the turret, the gunner, the passenger's
arm and the player's (driver's) hand moved about twice as far in a tick's last
frame as in its first (share of the motion in frames ending at a phase of 0.75
or later: 0.32 to 0.40 against 0.24 to 0.25 on the old path), most while
accelerating and in the second after letting off.

**Harness: the drawn poses against the straight line between ticks.**
`scripts/delta/hogphase.py` (README) puts every node of the vehicle and of
what is attached to it in the vehicle root's frame as drawn, from the game's
`pose` lines, and gives per window the late share, the one-frame jump, and at
a fixed rate that divides the tick each phase's distance off the straight line
between the two ticks' poses. b30's jeep with the gunner and passenger
(`MAP=b30 hogstart.sh`) with `HALO_TEST_INPUT_FACING_FREE=1`: with the facing
held still (hogstart's default) the vehicle's ahead values stop changing after
a tick's first step, its riders are worked out again only once a tick, and
nothing shows (all phases 0.01 thousandths off the line); with the camera's
autolevel acting, as in play, the facing changes a hair every frame, the
ahead values with it, and the riders are worked out again every frame.

**Mechanism.** Between ticks a vehicle and what it carries are drawn between
the tick's pose and the next tick's, worked out ahead; with the input
changing, `render_interpolation_vehicle_aheads` (render_interpolation.c) works
that next pose out again in each frame (`object_animation_ahead_frame`,
objects.c), and the local facing does the same for the driver. Those poses
are made by the game's own code, which reads node matrices through
`object_get_node_matrices` / `object_get_node_matrix` (objects.c): a rider's
nodes are hung on its parent's seat or turret node
(`object_compute_node_matrices`), its aim is turned against its parent's node
(`object_get_orientation`). While a frame is drawn those calls give the
*drawn* pose (render_interpolation.c's
`render_interpolation_object_node_matrices`, the blend by the phase), not the
datum that the ahead had just set. So the next tick's pose of each rider was
made against the vehicle as drawn at the frame's phase, a target that itself
moved with the phase: at 120 frames a second (b30, accelerating, ticks
1400-1430, `hogphase.py`, largest node off the straight line between ticks,
mean / largest, thousandths of a unit):

| Run | Gunner, phase 0.25 / 0.5 / 0.75 | Passenger | Vehicle's own nodes |
|---|---|---|---|
| facing held (before) | 0.01/0.02, 0.01/0.02, 0.01/0.02 | 0.01/0.01, 0.01/0.02, 0.01/0.02 | 0.01/0.02 ... |
| facing free, before | 2.60/3.70, 2.73/3.71, 0.01/0.02 | 0.47/1.03, 0.46/1.02, 0.01/0.02 | 0.03/0.08, 0.04/0.07, 0.01/0.02 |
| datums only | 0.02/0.06, 0.02/0.06, 0.01/0.01 | 0.05/0.18, 0.05/0.17, 0.01/0.02 | 0.03/0.08, 0.04/0.07, 0.01/0.02 |
| fixed (both parts) | 0.01/0.01, 0.01/0.02, 0.01/0.02 | 0.01/0.01, 0.01/0.01, 0.01/0.02 | 0.01/0.02 ... |

(The ahead itself, traced: the gunner's arm node in the vehicle's frame went
0.0963, 0.0979, 0.1005 at phases 0.25, 0.5, 0.75 within one tick while the
ticks' own poses went 0.0997 to 0.1027: the target moving through the tick.)
The rest, a tenth of it, is the aim: a rider's and the turret's aim, a
driver's look and a seat's marker are world directions taken against the
vehicle's turn as it stands, and the vehicle stood where the frame's step had
put it, part way to the next tick.

**Fixed, drawing only** (`HALO_DELTA_TIME_VEHICLE_AHEAD_PLACE`, =0 the old):
(1) while a pose is worked out ahead in a frame
(`delta_time_any_object_ahead`), `render_interpolation_object_node_matrices`
gives nothing, so the game's code reads the datums' own node matrices as the
ahead has just set them (render_interpolation.c,
`render_interpolation_ahead_datums_enabled`); (2) the vehicle is put where
the next tick, worked out ahead, leaves it for the next tick's pose
(vehicles.c's `vehicle_animation_ahead_apply`, which now also places it; the
ahead values keep its forward and up, and a change of place counts as a
change of the values) and where the tick left it for the local facing's "tick
pose so pointed" (`vehicle_animation_tick_place`, objects.c's
`object_animation_ahead_state` in the `now` mode). Both on datums the ahead
puts back after. (The previous pass's try, the vehicle held at its tick pose,
changed nothing for the riders because the poses were still hung on the drawn
nodes, and rocked the driver because the next tick's pose must be made where
the next tick leaves the vehicle, not at the tick's.)

On the clock (hidden game, frame cap 144, b30 as above; `hogphase.py
--no-events`, which leaves out the frames around a rider's flinch from the
beach's fire, a soft ping that no ahead foresees; late share against the
time share, then one-frame jump p99 / largest, thousandths of a unit):

| Window | Run | Gunner | Passenger | Driver (player) | Vehicle's nodes |
|---|---|---|---|---|---|
| second after throttle on | old path | 0.30/0.25, 3.60 / 5.85 | 0.30/0.25, 3.65 / 5.73 | 0.25/0.25, 0.69 / 0.69 | 0.25, 0.51 / 0.60 |
| | delta, switch 0 | 0.28/0.25, 2.82 / 3.71 | 0.34/0.25, 0.65 / 0.81 | 0.31/0.28, 1.88 / 1.88 | 0.24, 0.85 / 1.23 |
| | delta, fixed | 0.24/0.25, 1.48 / 3.05 | 0.25/0.25, 0.46 / 0.72 | 0.27/0.25, 1.40 / 2.00 | 0.25, 0.61 / 0.85 |
| steady | old path | 0.25, 0.22 / 0.28 | 0.25, 0.38 / 0.52 | 0.27, 0.22 / 1.07 | 0.26, 0.54 / 0.66 |
| | delta, switch 0 | 0.28, 2.34 / 2.44 | 0.35, 0.47 / 0.62 | 0.23, 0.64 / 0.76 | 0.26, 0.57 / 0.72 |
| | delta, fixed | 0.25, 0.31 / 0.38 | 0.25, 0.46 / 0.48 | 0.25, 0.13 / 0.14 | 0.26, 0.59 / 0.99 |
| second after let-off | old path | 0.25, 0.43 / 0.67 | 0.25, 0.41 / 0.47 | 0.25, 0.82 / 1.29 | 0.25, 0.62 / 0.87 |
| | delta, switch 0 | 0.27, 2.81 / 3.25 | 0.31, 0.83 / 0.96 | 0.25, 0.35 / 0.38 | 0.26, 0.59 / 0.62 |
| | delta, fixed | 0.25, 0.49 / 0.96 | 0.25, 0.42 / 0.67 | 0.25, 0.34 / 0.39 | 0.25, 0.69 / 0.75 |

(time share 0.25 in every steady and let-off window; the reverse and the third
start the same: every share 0.25-0.26 fixed against 0.26-0.36 with the switch
at 0.)

Through the viewer by its own `.nodes` trace (`hogplay.sh` by scripted input,
the camera's autolevel acting, the real clock, the user's settings; by the
game time of each frame shown; seven starts and let-offs; share / time, jump
p99 / largest):

| Window | Run | Gunner | Passenger | Driver | Vehicle |
|---|---|---|---|---|---|
| second after on | old | 0.25/0.24, 1.17 / 11.2 | 0.23/0.24, 1.22 / 11.4 | 0.27/0.24, 3.85 / 13.2 | 0.22, 1.14 / 2.18 |
| | switch 0 | 0.27/0.25, 4.95 / 7.28 | 0.35/0.25, 2.15 / 3.64 | 0.27/0.25, 5.64 / 17.0 | 0.26, 1.39 / 7.58 |
| | fixed | 0.26/0.24, 0.72 / 7.23 | 0.26/0.24, 0.96 / 2.16 | 0.28/0.24, 4.28 / 31.4 | 0.25, 1.81 / 7.12 |
| steady | old | 0.26/0.25, 0.94 / 3.12 | 0.26, 0.87 / 2.81 | 0.27, 1.44 / 8.04 | 0.25, 1.05 / 2.52 |
| | switch 0 | 0.26/0.24, 6.78 / 9.88 | 0.31, 1.60 / 3.95 | 0.20, 1.46 / 18.5 | 0.22, 1.38 / 2.55 |
| | fixed | 0.25/0.24, 0.89 / 5.55 | 0.25, 1.22 / 3.67 | 0.24, 0.58 / 1.97 | 0.25, 1.24 / 2.04 |
| second after let-off | old | 0.25/0.24, 1.34 / 5.27 | 0.24, 0.89 / 3.39 | 0.24, 0.96 / 2.68 | 0.25, 1.09 / 2.47 |
| | switch 0 | 0.26/0.24, 4.40 / 5.82 | 0.29, 2.18 / 3.46 | 0.24, 1.13 / 1.89 | 0.24, 1.35 / 2.49 |
| | fixed | 0.26/0.25, 1.50 / 3.69 | 0.24, 1.45 / 2.90 | 0.25, 0.94 / 3.04 | 0.24, 1.65 / 2.49 |

The viewer runs do not leave out the flinches (the driver's largest jumps,
13 to 31, are those, on every path).

**The driver alone** (bloodgulch, no riders, no fire, clock at 144, same
measure): no late share on any path (0.24-0.26), and the driver's one-frame
jump small throughout: start p99 0.57 with the switch at 0, 0.19 fixed, 0.18
old; reverse 0.85, 0.25, 0.24. So this mechanism does not make a jump of the
driver alone that could be seen (under a millimetre a frame before the fix);
on b30 the driver's larger numbers are the riders' and the fire's.

**What this explains, and what not.** With riders, the gunner and the turret
were the visible part: a 5 to 7 thousandths p99 one-frame jump of the gunner
through the viewer (old path about 1), worst steady and while accelerating,
gone now. It does not explain the user's words "with or without riders": alone
the jeep's root, the camera (the last two passes) and now the driver's body
are smooth on the clock. Still open: a flinch (soft ping) started between
ticks jumps the hit rider (13 to 31 thousandths, on the old path too); the
change of the drawn ahead when the input changes mid-tick (each re-worked ahead
drawn at once by the phase).

**Checks.** `vehicle.sh` old against fixed 30: 900 ticks identical;
bloodgulch `hogstart.sh` old against fixed 30: 640 identical; fixed 30 and 144
with the switch at 0 against on: 640 identical each (drawing only; at 30 the
drawn poses differ in the fifth decimal, the delta drawing's local facing
read datum instead of drawn nodes, lag to the datum 1.5e-5 on, 2.3e-5 off); b30
at 144 on, off and on again part at 1269 from one another alike (b30's usual
run-to-run parting); `MAP=b30 SIM=check hogstart.sh 144`: all 75 systems agree,
0 left out. The new C checked for implicit declarations. Not run: the viewer's
tests (no Rust changed), a play session, b40, a Ghost or tank, an AI driver.

### The user's second play trace: the camera's pitch on the tick (9 December 2026)

The user played b30 again on 1d04e2eb's build with `HALO_RT_PLAY_TRACE=1`
(trace_1796842898685) and took one capture per jump, five in all: 1.67, 1.36,
1.35 and 1.42 s after the throttle went on and 0.92 s after it was let go
(the last "a particularly big jump", decelerating at 4 to 6 units/s/s from
6.5 units/s). In their words the jump is tied to gathering speed and slowing,
not to speed ("does not seem to occur once already underway, driving in a
straight line"), and was not there before delta time.

**What the trace holds before each press: nothing that jumps by game time.**
No mouse input in the 1.5 s before any press (the `in` field). In the second
before each press, by the game time of each frame shown: the camera's forward
0.01 to 0.02 thousandths (its pitch held at -16.7 degrees, changing 0.03
milliradians a tick, the beach flat), the camera's place, the vehicle's root
and forward, the vehicle in the camera's frame, the vehicle's and the riders'
nodes all at most 2 thousandths. Bursts 2 to 4 (1 to 1.5 units/s, the
second of reversing in burst 2) are smooth by the wall clock too: camera at
most 1.7 to 4.2 thousandths. Only one node event in the windows: at the
throttle's press (128.36) the four wheel nodes move 8.8 thousandths in one
frame (the mid-tick input change, open since 8 December).

**By the wall clock: the time shown against the look, the same on the old
path.** The camera and the vehicle together (`vicJ` 0.1) jump 5 to 15
thousandths at 5 to 6.5 units/s, entirely from the game time shown against
the viewer's look (`scripts/delta/timeerr.py`, new): the game reads its clock
at its frame's start (the G line's previous `end`, to 0.02 ms) and the
viewer looks at the frame a pacing lead later, so a look that comes early or
late against the pacing's aim, or a lead that rises (a game frame of 1 ms
more), shows the world off by speed times the error. In the drive (3711
frames): frame start minus look sd 0.61 ms (p1 -1.73, p99 1.28), frame to
frame 0.73; burst 5's cluster at -0.58 s (10.0, 14.5, 10.6) is one such, a
lead rising 1.1 ms at 5.9 units/s. It is no larger while accelerating or
slowing than in steady driving (sd 0.45 to 0.79 ms in every window; steady
6.5 units/s has the largest jumps by it), so it does not fit the user's words,
and the old path has it alike (hogplay.sh, user's settings, same build):

| Run | frame start - look, sd / p1 / p99 (ms) | vehicle few-frame lurch p99 by wall / game time (thousandths): on 0.5-1.5 s, on 1.5-3 s, off 0-0.3 s, off 0.3-1 s |
|---|---|---|
| old, run 1 | 0.64 / -1.60 / 1.38 | 1.9/0.2, 5.7/1.3, 6.3/1.2, 4.4/1.0 |
| old, run 2 | 0.63 / -1.63 / 1.32 | 2.6/0.2, 4.5/1.3, 6.1/1.2, 4.7/1.1 |
| delta, run 1 | 0.67 / -1.68 / 1.37 | 1.9/0.2, 5.7/1.3, 5.7/0.7, 5.0/1.0 |
| delta, run 2 | 0.66 / -1.72 / 1.41 | 2.2/0.2, 5.5/1.2, 6.3/0.8, 4.3/1.3 |

(few-frame lurch: a frame's distance off the quadratic through the frames 3
to 9 either side, frames without mouse motion.) Aiming the game's time at the
look it paces for instead of its start would take only the lead's part:
sd 0.61 to 0.55 ms in the play, 0.67 to 0.56 in a scripted drive; the rest
is the viewer's look against the pacing's aim (the viewer GPU bound, below).
Not done: shared by both paths, and not the user's jump.

**Found and fixed, delta only: an impulse's tick of camera autolevel taken in
one frame** (`HALO_DELTA_TIME_IMPULSE_SPREAD`, =0 the old; player_control.c).
In a scripted drive on b30's slope (`MAP=b30 MAX_FPS=90 hogstart.sh clock`,
`HALO_TEST_INPUT_FACING_FREE=1`) the camera's forward jumped 2.6 milliradians
a frame (camera place 6 thousandths) every other tick from 1 s after the
throttle went on and through the second after it was let go: the pitch,
moving 0.05 degrees a frame, took 0.2 degrees in the tick's first frame.
Traced (a temporary pitch line in `player_control_modify_desired_angles`): a
`player_control_permanent_impulse` (player_effects.c, about every other tick
on b30's beach, where the jeep is under fire; of nothing; none on bloodgulch)
runs the pitch autolevel and the pitch limits' easing for a whole tick
(`player_control_angle_step_ticks` 1) on top of the frames' own steps by their
time. The old path does it too (its pitch rate goes 2.4, 3.8, 5.0, 5.0, 3.5,
2.4 milliradians a tick over two ticks) but draws the camera blended between
tick snapshots, which spreads it; delta's camera reads the facing as it
stands. Now with frames of less than a tick the impulse's angles apply at
once and its tick of autolevel and limits is carried and given to the frames
after it, at half their time (an impulse every other tick gives an even rate).
Fixed 30, s == 1 and the old path as before. `hogdrawn.py`, camera forward
p99 / largest (thousandths), b30 at 90:

| Run | camera fwd | camera place | vehicle in camera |
|---|---|---|---|
| old path | 0.18 / 0.22 | 0.54 / 0.61 | 0.14 / 0.17 |
| delta, switch 0 | 1.73 / 3.45 | 3.82 / 7.53 | 1.44 / 2.88 |
| delta, fixed (two runs) | 0.02-0.10 / 0.15-0.16 | 0.93-1.70 / 1.04 (run 2) | 0.16 / 0.19 (run 2) |

(run 1 of the fixed build parted from the drive at 1617 into a bump, b30's
run-to-run parting.) Bloodgulch (no impulses) identical within noise on all
three. This is the user's moments (a second into the throttle, after letting
go) and the user's "not before delta time", but it needs the camera's pitch to
be moving (a slope, a pitching jeep) and impulses arriving: in the second play
trace the pitch did not move before any press, so it is not what this trace
shows. Taken as a fault on its own.

**The camera work A/B** (the coordinator's ask): `HALO_DELTA_TIME_PRESS_SPREAD=0`
the same as delta (camera fwd largest 2.62 at the let-off, the impulse's);
`HALO_CAMERA_PRESS_EASE=0` parted from the drive (the camera pressed into the
ground at 1529: 735 thousandths in a frame, the obstruction pops the ease
was made for). In the user's trace the camera's distance, focus and its
place in the vehicle's frame are smooth (few-frame lurch 0.1 to 1.2
thousandths without mouse), so neither is the user's jump.

**The headlight and the roll, new in the V line** (viewer, trace only): after
the vehicle's forward, `left <root left>` and `lt <place> <forward>` (the
first light attached to the vehicle, its headlight, in its root's frame;
`lt none`). Old and delta through the viewer: the headlight fixed in the
vehicle's frame (0.02 thousandths), the vehicle's roll (left, up) and its
light's spot 6 units ahead the same on both paths (spot by game time p99 0.3
to 5.3 against 0.3 to 4.9 old, by wall 1.5 to 11.8 against 1.5 to 12.9).

**Repeats and frames off by over 3 ms** (question 3). In the drive (to the
pause at 154.99, which with the stops at 123.0 makes up the rest of the
summary's 12 and 23): 4 repeats, all in two viewer hitches at 141.67-141.77
and 142.29-142.51 (main frames 15.4 and 12.9 ms, render work 13.9 ms against
5.5; the game, paced to looks that did not come, ran two frames a look):
camera 100 to 176 thousandths in a frame at 6.9 units/s while turning with
the mouse, 5.8 s into the throttle, no press after it. And at 136.67 (0.81 s
into the throttle) a 12.3 ms main frame, a skip, camera 5.7. The viewer's main
thread has 7 to 9 ms frames (against 2.5) about 3 a second in 0.5 to 1.5 s
after the throttle goes on, 0.4 a second in steady driving (captures left
out); they do not move the look (it comes 0.03 ms into its main frame) and
their cause is not known.

**The frame rate** (question 4): the viewer is GPU bound, 10.5 ms of passes a
frame with its render thread waiting 5.3 ms for the window (89 to 95 frames
a second at 2560x1440, DLSS Auto, vsync off, limit 288, a 144 Hz display).
The game is slaved to its looks (100% of frames paced, `overlay_pace`), so
there is no free beat between the two loops; the game runs a few per cent
more frames than looks (skips 3.6%, each a frame stepping two short game
frames, harmless by game time). The looks themselves come 0.65 ms (sd) off
the pacing's aim, the time error above.

**Image check, inconclusive.** Every frame captured at 1280x720 through the
first start and let-off (hogplay.sh, `SHOTS`), old and delta, the shift of
four regions between frames by phase correlation: the same distributions
(ground p99 6.5 to 8.0 px delta, 7.0 to 13.7 old; the sand too plain for the
method, and capturing every frame changes the timing).

**What is left.** Of the user's jump, nothing in what the viewer receives
from the game differs between the paths in scripted drives, and nothing in
the second trace jumps by game time before the presses; the impulse fault is
the one delta-only jump found at those moments. If the next session still
shows it: a play trace (now with `left` and `lt`), a stretch played with
`HALO_DELTA_TIME=0` on the same ground for the user's own A/B, and a screen
recording at the display's rate would tell a rendering artefact (effects,
denoiser, upscaler) from the game's data.

**Checks.** `vehicle.sh` old against fixed 30: 900 ticks identical;
bloodgulch `hogstart.sh` old against fixed 30: 640 identical; `MAP=b30
SIM=check hogstart.sh 144`: all 63 checked systems agree, 0 left out. The new
C checked for implicit declarations (a planted call fires). Viewer tests: 86
pass. Not run: a play session, b40, a Ghost or tank, the impulse fix with the
camera pitch moving on flat ground (it needs a slope or a pitching jeep).

### The Warthog's jump: a viewer fault at the tyres' change (10 December 2026)

**The jump was not delta time.** The user's screen recording of the jump
(`C:\Users\hyrum\Videos\Captures\Halo RT - b30 2026-12-10 07-47-42.mp4`),
lined up frame by frame with its play trace (trace_1796906724762; the
scripts are `fit.py`, `cmp.py`, `shift.py` and `tyre.py` in the session's
scratchpad `vid\`), shows the Warthog's body drawn one viewer frame (about
11 ms) behind the camera and the world at three instants, 4 to 8 px, the way
a vehicle one frame stale would sit, while the game's data is smooth and the
riders are current. Each instant is the frame where the tyres change between
the treaded and the blurred look: a change of the vehicle's region
permutations, blurred about 0.95 s after the throttle goes on (at about 1.2
units/s) and treaded again about two ticks after it is let go. Delta time on
or off alike.

**Mechanism** (src/bridge.rs `sync_objects`). An object whose permutations
(or definition, camouflage) change has its model made again. The old model
went to `retiring`, no longer posed but still drawn for `RETIRING_FRAMES` (2),
and the new one was spawned at its spawn transforms ("newly spawned entities
take their transforms next frame": the level's origin, out of sight). So at
the change the vehicle was drawn where it was a frame before, and the next
frame doubled, the new model at the frame's pose with the old one two frames
behind. The retiring frames came from 14 October 2026 (e7e0ee19: a recoloured
model missing a frame while its replacement had no transforms); recolouring
is done in place since 4afb5517, which left permutation changes on this path.

**Measured** with the new `HALO_RT_DRAWN_TRACE=<path>` (a line a viewer frame
after transform and visibility propagation: each model of the vehicle nearest
the camera, tracked / waiting / retiring, whether drawn and where its root
node puts it, against the snapshot's root), b30's drive (`hogplay.sh old`,
`TICKS=1900`, `HALO_RT_HIDE_LOG=1`), drawn minus snapshot root in thousandths
and screen px at the chase camera (2560x1440):

| Change (tick) | after the throttle | old path, change frame (stale model alone in view) | next frame (doubled: stale model + current) | handover |
|---|---|---|---|---|
| 1431 | on 1.02 s | 48 / 1.5 px | 96 / 3.1 px | 0, one model |
| 1507 | off 0.55 s | 159 / 3.3 px | 309 / 6.4 px | 0, one model |
| 1581 | on 1.02 s (reverse) | 28 / 2.2 px | 56 / 4.4 px | 0, one model |
| 1617 | on 2.22 s | 75 / 3.0 px | 141 / 5.6 px | 0, one model |
| 1643 | off 0.07 s | 80 / 3.2 px | 158 / 6.3 px | 0, one model |
| 1731 | on 1.02 s | 43 / 1.9 px | 90 / 3.9 px | 0, one model |
| 1757 | on 1.89 s | 109 / 3.8 px | 221 / 7.7 px | 0, one model |
| 1807 | off 0.55 s | 179 / 9.1 px | 344 / 17.6 px | 0, one model |
| 1847 | off 1.88 s | 15 / 0.9 px | 30 / 1.9 px | 0, one model |
| 1881 | on 1.03 s (reverse) | 34 / 1.9 px | 70 / 3.9 px | 0, one model |

Old path: at each of the 11 changes (the first, tick 1379, at rest) a frame
with only the stale model in view (the new one drawn at the origin) and a
frame with two models drawn, 22 doubled frames in all; with the handover none
of either, every drawn model within a thousandth of the snapshot (9 changes
in that run, the drive parting a little run to run).

**Fixed** (`HALO_RT_REMADE_HANDOVER`, =0 the old). The replacement is made
hidden with its nodes given the frame's pose at once; the old model is posed
and drawn that frame as before; the next frame the replacement is shown at
that frame's pose and the old model is despawned in the same frame (a
replacement the object no longer wants, or an object deleted, is dropped).
The tyres change a frame later than before (one viewer frame). The
replacement's raster meshes have the frame before as their previous transform
when first drawn. Their skinned joints (the Warthog's camera meshes are
skinned) get no history before they are first visible: Bevy allocates a skin
the frame it becomes visible, as for any skinned model coming into view, and
the old path's replacement was in the same state; no artefact seen in the
captures. **A second fault the handover first showed**: the first time a
permutation's model is made, its meshes with alpha-tested or blended
materials, extracted while hidden (no ray instance), were built opaque, and
Solarik dropped and built them again the frame they showed, so the Warthog
was missing from the rays for that frame (no shadow under it, its underside
lit purple by the gunner's glow; undercarriage mean 115,90,77 against
87,72,52 the frames after). The replacement now asks for them as non-opaque
while hidden (`SceneGeometryReadiness::request_alpha`, 19 meshes on the
Warthog; `HALO_RT_REMADE_HANDOVER=2` the handover without asking): captures
of every frame at the first blurred change show the replacement shaded and
shadowed from its first frame (87,73,53, as after), and at a later change to
an already-made model likewise.

Checks: viewer tests 86 pass. Not checked: other remade objects (a damaged
or camouflaged biped, a Ghost; the same code path, nothing scripted), the
delta path (the fault is the viewer's and the drives ran the old path).

### The escape pod's launch (15 December 2026)

The user, of a10's ending: "As the escape pod exits the ship, I think it
does so at 30hz. It looks jumpy." Script `x30`, the shot
`minimum_safe_distance`: `lifeboat_x30_double` plays the custom animation
`flight1` and the camera is set relative to it. Alone:
`HALO_SIM_SEQUENCE='90:skip|200:hs:(x30)'`.

**Cause.** The animation moves the vehicle's root node, not the object. The
delta path draws a vehicle from the pose a tick ahead moved back by a map
made from root node 0, which cancelled the animation's travel: the pod was
drawn still between ticks and stepped at each, and the relative camera
(observer + drawn root - tick root) with it. Through the viewer every step
was a camera cut and a history reset.

**Fixed** (`HALO_DELTA_TIME_ANIMATED_ROOT`, =0 the old). The refresh map
(`render_interpolation_store_frame`) and the guess map
(`render_interpolation_vehicle_guesses`) are made from the vehicle's own
frame (the snapshot's position, forward and up) in place of root node 0.
In the fall-away shot the camera's step per drawn frame: median 0.1 m with
5 to 14 m at each tick before, 1 to 3 m every frame after, as with delta
time off; camera cuts to that point 163 to 16. The tick state is the same
in traces (a10 to tick 2450, a30 to 1500). The docked launch, `autumn_ext`
and one pod of `atmos_ext` had the same fault; a30's opening pod did not.
The user after playing: "the launch is fixed".

Not changed: the pod's step per tick goes S, S, 2S, 2S on both paths (the
animation's data; not compared with the original game). Not checked: the
`render_interpolation_local_facing` map of a seated local player, a
one-frame 0.63 jump at tick 2122 in `atmos_ext`.
