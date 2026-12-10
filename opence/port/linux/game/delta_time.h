/*
DELTA_TIME.H

The simulation stepped by the frame's own time (bevy-rt-test's
docs/delta-time-plan.md): a step advances `s` ticks, 0 < s <= 1, and the
tick (1/30 s) stays the unit of time. game_time.c turns a frame's time into
steps (game_time_step_scale, game_time_step_whole, game_time_step_phase in
game.h); this file holds the switches, the registry of systems that run
every step ("continuous") rather than only in a step that crosses a tick
("boundary"), the shared step helpers and the trace.

HALO_DELTA_TIME=0                stepping off: the old 30 Hz path, untouched (on by default
                                 since 10 December 2026; a network game and a film keep the old path)
HALO_DELTA_TIME_FIXED=<hz>       every frame one step of 30/hz ticks, whatever the clock (hz >= 30)
HALO_DELTA_TIME_SYSTEMS=<list>   the systems that run continuous ("all", "none", or names
                                 separated by commas; unset: every system that has moved)
HALO_DELTA_TIME_TRACE=<file>     a line a step (a tick on the old path) for scripts/delta
HALO_DELTA_TIME_TRACE_TICKS=<n>  with the trace: the game quits once tick n is traced
*/

#ifndef __DELTA_TIME_H
#define __DELTA_TIME_H

/* ---------- systems */

/* the systems that can run continuous; later phases add theirs here, their
names to delta_time.c's delta_time_system_names and whether they have moved
to its delta_time_system_moved, and their objects to object_continuous_system
and delta_time_objects_step. Each is drawn from its state as it stands, not
blended a tick behind (render_interpolation.c), and moves a whole tick in the
update of the tick that made it or let it go (delta_time_object_fresh). */
enum game_time_system
{
	/* player-controlled bipeds on foot: their movement every step
	(bipeds.c's biped_movement_step), their camera and their drawing from
	their state as it stands (render_interpolation.c) */
	_game_time_system_player,
	/* projectiles (grenades among them): their flight every step
	(projectiles.c's projectile_movement_step), the timers and detonation by
	time on the tick */
	_game_time_system_projectiles,
	/* free items (dropped weapons, equipment, garbage): their fall and
	bounce every step (items.c's item_movement_step) */
	_game_time_system_items,
	/* bipeds on foot other than players' (an AI's, a dead one's): their
	movement every step (bipeds.c's biped_movement_step), the AI's decisions
	on the tick */
	_game_time_system_bipeds,
	/* devices (machines, controls, light fixtures): their position's ramp
	every step, a machine's pose made again and an elevator's riders carried
	(devices.c's device_movement_step), the counts and the power on the tick */
	_game_time_system_devices,
	/* vehicles not inside another object: the tick runs whole from the
	tick's state, as the old game's; between ticks the next tick is worked
	out ahead on the vehicle with the input as it stands (the datum put back
	after, delta_time_object_ahead) and the vehicle placed between the two
	poses by the phase (vehicles.c's vehicle_movement_step) */
	_game_time_system_vehicles,
	/* animation, as drawn: every object's frames, state changes, events and
	sounds stay on the tick, as the old game's; after each tick the next
	tick's pose is worked out ahead on the object (its frames a frame on, its
	transition, aim, look and turning a tick on: objects.c's
	object_animation_ahead, units.c's unit_animation_ahead), the datum put
	back after, and between ticks the pose is drawn between the tick's and
	that one by the phase (render_interpolation.c), the first-person weapon's
	so too (first_person_weapons.c): the pose current, not a tick behind */
	_game_time_system_animation,

	/* a local player's aim and look as drawn, with animation: in a frame
	whose input has turned since the tick, the unit's root is worked out again
	with the unit pointed as the input points it now, the tick's pose and the
	next tick's (render_interpolation.c's render_interpolation_local_facing,
	objects.c's object_animation_ahead_frame, units.c's
	unit_animation_frame_facing): the head, arms and body follow the view
	every frame, not on the tick. Also, in the next tick's pose, a seated
	unit's sway with its seat's acceleration eased a tick on (units.c's
	unit_animation_ahead), and the first-person weapon's turning sway from the
	turn the tick took (first_person_weapons.c's ahead). Nothing of the tick
	changes */
	_game_time_system_aim,

	/* object function values, change colours and a vehicle's wheels,
	suspension and steering as drawn: worked out for the next tick in the
	animation's ahead (objects.c's object_functions_values_ahead, the game
	time a tick on; object_functions_ahead for an object with no pose of its
	own to work out), a vehicle's from the values its own ahead between ticks
	leaves (vehicles.c's vehicle_animation_ahead_apply), and drawn between the
	tick's and those by the phase (render_interpolation.c's
	render_interpolation_object_functions, what bevy_bridge.c sends): a
	function that jumps (square wave, steps) held to the tick's, an additive
	one blended round 1; the tick's values untouched */
	_game_time_system_functions,

	/* lights as the viewer is sent them, with functions: an object light's
	colour and radius made from its object's function values and change
	colours as drawn, a transition light's fade by the tick plus the phase
	(object_lights.c's lights_port_drawn_light, lights_port_list); the
	game's own light state, which the tick reads, untouched */
	_game_time_system_lights,

	/* scripted cameras as drawn, current, not blended a tick behind the
	characters (render_interpolation.c's render_interpolation_blended_camera):
	one at a point not placed by an object as the observer has it in the
	frame (the scripted camera's timer and the observer go by frame time), an
	animated one between the frames of its animation by its timer
	(camera_scripting.c's scripted_camera_port_animation_pose);
	and the animated shaders' time the tick's and the phase since, not a tick
	behind (render_interpolation_game_time_sec) */
	_game_time_system_cameras,

	/* a projectile's fuse that starts at rest: a stop found in a step
	between ticks is not seen by the next tick's timers, as a 30 Hz tick finds
	it after its own (projectiles.c's PROJECTILE_PORT_STOPPED_BETWEEN_TICKS_BIT,
	the Rust port's alike): the fuse starts on the tick the 30 Hz game starts
	it. Changes ticks at other rates, towards the 30 Hz game's */
	_game_time_system_fuse,

	NUMBER_OF_GAME_TIME_SYSTEMS
};

/* the step the object being updated moves by (delta_time_movement_set):
`scale` ticks, and `whole` whether its update counts ticks (its timers, its
decisions), which only an update in a step that crosses a tick does. 1 and
1 outside a continuous object's update: the old game. halo_sim.c hands it to
the Rust port with the step (crates/halo_map's step::Movement). */
struct delta_time_movement
{
	float scale;
	long whole;
};

/* ---------- prototypes */

/* HALO_DELTA_TIME (read once) */
int delta_time_enabled(void);
/* HALO_DELTA_TIME_FIXED's rate, or 0 */
long delta_time_fixed_rate(void);
/* whether a system runs every step, scaled by game_time_step_scale(): in
delta mode, and named by HALO_DELTA_TIME_SYSTEMS (or moved, when that is
unset); FALSE on the old path */
int game_time_system_continuous(short system);
/* the systems game_time_system_continuous answers TRUE for, a bit each (the
Rust port's, halo_sim.c) */
unsigned long game_time_systems_continuous(void);

/* the system an object's movement belongs to (a player's biped on foot:
the player system; a projectile: projectiles; ...), or NONE for one that
moves only on the tick whatever is continuous */
short object_continuous_system(long object_index);
/* whether an object moves every step: its system continuous */
int object_moves_continuously(long object_index);

/* the movement of the object being updated (above): set returns what it
replaces, for restore */
struct delta_time_movement delta_time_movement_set(float scale, long whole);
void delta_time_movement_restore(struct delta_time_movement saved);
struct delta_time_movement delta_time_movement_get(void);
/* the movement an object's update in the tick takes: the step's scale (1 in
the update an object gets in the tick that made it or let it go: a tick of
the old game moves such an object a whole tick at once, and the paths must
meet at every tick), whole */
struct delta_time_movement delta_time_object_tick_movement(long object_index);
/* objects.c: an object made (its first update follows) or let go by its
parent in this tick; NONE at the tick's end, forgetting them */
void delta_time_object_fresh(long object_index);
/* an item that hit something in a step between ticks waits where it hit
until the next tick, as a tick's update leaves an item at what it hit for
the rest of that tick (items.c): stall marks it (in a step between ticks
only), stalled answers whether it waits, and clears it when asked (the
tick's update) */
void delta_time_object_stall(long object_index);
int delta_time_object_stalled(long object_index, int clear);
/* items.c: TRUE if a free item's node matrices are to be made again before
its update, because a step between ticks has moved it since the last tick
made them (the fourth session's report, 5 December 2026: a dropped weapon
landing between ticks was aligned by its ground point marker read from the
last tick's pose, and rested up to 0.09 above or below the floor at 144).
`between`: the update is a step's, not the tick's. HALO_DELTA_TIME_ITEM_
STALE_NODES=1: never (the old) */
int delta_time_item_nodes_stale(long item_index, int between);
/* objects.c's object_new: a new object in a slot forgets the marks above
that the slot's last object left (playtest of 4 December 2026, the class
audit: they are kept by slot alone) */
void delta_time_object_created(long object_index);
/* a note taken at a tick's end and used at the next tick or between ticks
(a kept biped's, a vehicle's) holds a location, a cluster and a leaf of the
structure bsp loaded then; a bsp switch made between ticks (players.c's
trigger volumes, main.c) leaves it naming another bsp's clusters (b40, tick
22848: cluster 40 of b40_b asked of b40_b3's 31, an EXCEPTION halt). TRUE
when the note's bsp (delta_time_note_bsp(), taken with the note) is not
the bsp loaded now: the location is to be found again from the position.
HALO_DELTA_TIME_NOTE_ANY_BSP=1: never (the old) */
short delta_time_note_bsp(void);
int delta_time_note_bsp_stale(short noted_bsp_index);
/* game.c's game_step, a step between ticks: every continuous object's
movement alone (the player's bipeds are moved before it) */
void delta_time_objects_step(void);
/* game_time.c's: after a step that crossed a tick and ran on past it
unsplit (the part before the tick too short to be a step of its own), the
continuous vehicles and devices placed by the phase it left, as a step after
the tick places them; FALSE when nothing was to be done
(HALO_DELTA_TIME_PLACE_AFTER_TICK=0: left at the tick's pose, the old) */
int delta_time_objects_place_after_tick(void);
/* game.c's game_step, around the tick of a step that crosses one: each
continuous object that a step placed between ticks is put back where the
last tick left it (before), and where the tick leaves it is noted (after):
the vehicles' (vehicles.c's vehicle_tick_begin, vehicle_tick_end) */
void delta_time_objects_tick_begin(void);
void delta_time_objects_tick_end(void);
/* the object whose next tick is being worked out ahead (NONE: none): its
moves leave the map's clusters alone (objects.c), and what its update would
do to the rest of the world (effects, sounds, damage, collisions with
others, the bridge's recording) is left out; set returns what it replaces */
long delta_time_object_ahead_set(long object_index);
int delta_time_object_ahead(long object_index);
int delta_time_any_object_ahead(void);

/* k^s, exactly k when s == 1 (a branch, not a power): a per-tick damping
factor applied over a step of s ticks. One implementation: crates/halo_map's
step::step_decay (halo_sim.dll's halo_sim_step_decay) when the DLL is loaded,
and otherwise this file's transcription of its arithmetic, which uses only
IEEE operations that round exactly (no math library) */
float step_decay(float k, float s);
/* 1 - (1-k)^s, exactly k when s == 1: a per-tick easing fraction over a step */
float step_ease(float k, float s);
/* the transcription alone (halo_sim.c compares it with the DLL's) */
float step_decay_c(float k, float s);
float step_ease_c(float k, float s);

/* the trace (HALO_DELTA_TIME_TRACE): a step's line, after the step (on the
old path after each tick, with s 1 and whole 1) */
int delta_time_trace_enabled(void);
void delta_time_trace_step(long frame, long tick, float scale, int whole, float phase);
/* HALO_DELTA_TIME_TRACE_TYPES=<object type mask, hex>: an object's end
(a projectile detonated or gone), its last place, as a trace line */
void delta_time_trace_object_event(long object_index, char const *event);
/* an impulse sound's start traced (HALO_DELTA_TIME_TRACE_SOUNDS) */
void delta_time_trace_sound(long definition_index, short sound_class);
/* HALO_DELTA_TIME_TRACE_CONVERSATIONS=1: a conversation's participant
decisions traced (`conv` lines, printf-style text after the tick) */
int delta_time_trace_conversations(void);
void delta_time_trace_text(char const *format, ...);
/* HALO_DELTA_TIME_TRACE_ACTORS=1: an `actor` line a whole tick for each actor (ai_communication.c) */
void delta_time_trace_actors(void);
/* HALO_DELTA_TIME_TRACE_POSES=<object type mask, hex>: each frame the drawn
poses of those objects (game_time.c, once a frame after its steps), and
HALO_DELTA_TIME_TRACE_FP=1: the first-person weapon's drawn nodes
(first_person_weapons.c, as drawn) */
void delta_time_trace_frame(void);
void delta_time_trace_first_person(struct real_matrix4x3 const *node_matrices, short node_count,
	real_point3d const *camera_position, real_vector3d const *camera_forward, real_vector3d const *camera_up);

#endif
