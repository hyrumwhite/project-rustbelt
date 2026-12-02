/*
DELTA_TIME.H

The simulation stepped by the frame's own time (bevy-rt-test's
docs/delta-time-plan.md): a step advances `s` ticks, 0 < s <= 1, and the
tick (1/30 s) stays the unit of time. game_time.c turns a frame's time into
steps (game_time_step_scale, game_time_step_whole, game_time_step_phase in
game.h); this file holds the switches, the registry of systems that run
every step ("continuous") rather than only in a step that crosses a tick
("boundary"), the shared step helpers and the trace.

HALO_DELTA_TIME=1                stepping on (off: the old 30 Hz path, untouched)
HALO_DELTA_TIME_FIXED=<hz>       every frame one step of 30/hz ticks, whatever the clock (hz >= 30)
HALO_DELTA_TIME_SYSTEMS=<list>   the systems that run continuous ("all", "none", or names
                                 separated by commas; unset: every system that has moved)
HALO_DELTA_TIME_TRACE=<file>     a line a step (a tick on the old path) for scripts/delta
HALO_DELTA_TIME_TRACE_TICKS=<n>  with the trace: the game quits once tick n is traced
*/

#ifndef __DELTA_TIME_H
#define __DELTA_TIME_H

/* ---------- systems */

/* the systems that can run continuous; later phases add theirs here and
their names to delta_time.c's delta_time_system_names (none has moved yet:
every system is boundary, which is the old game exactly) */
enum game_time_system
{
	/* player-controlled bipeds on foot: their movement every step
	(bipeds.c's biped_movement_step), their camera and their drawing from
	their state as it stands (render_interpolation.c) */
	_game_time_system_player,

	NUMBER_OF_GAME_TIME_SYSTEMS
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

#endif
