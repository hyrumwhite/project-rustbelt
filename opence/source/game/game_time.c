/*
GAME_TIME.C

symbols in this file:
000A4D00 0020:
	_game_time_initialized (0000)
000A4D20 0030:
	_game_time_initialize (0000)
000A4D50 0050:
	_game_time_initialize_for_new_map (0000)
000A4DA0 0020:
	_game_time_dispose_from_old_map (0000)
000A4DC0 0010:
	_game_time_dispose (0000)
000A4DD0 0040:
	_game_time_end (0000)
000A4E10 0040:
	_game_time_get (0000)
000A4E50 0040:
	_game_time_get_elapsed (0000)
000A4E90 0040:
	_local_time_get (0000)
000A4ED0 0040:
	_local_time_get_elapsed (0000)
000A4F10 0040:
	_game_predicting (0000)
000A4F50 0050:
	_game_in_progress (0000)
000A4FA0 0040:
	_game_time_get_paused (0000)
000A4FE0 0050:
	_game_time_set_paused (0000)
000A5030 0040:
	_game_time_get_speed (0000)
000A5070 0050:
	_game_time_set_speed (0000)
000A50C0 0010:
	_game_time_statistics_new (0000)
000A50D0 01e0:
	_game_time_statistics_frame (0000)
000A52B0 00e0:
	_game_time_start (0000)
000A5390 0360:
	_game_time_update (0000)
0025C480 0012:
	??_C@_0BC@ENHAGKAA@game?5time?5globals?$AA@ (0000)
0025C494 0035:
	??_C@_0DF@KKMNPDPK@game_time_globals?5?$CG?$CG?5?$CBgame_time_@ (0000)
0025C4CC 0020:
	??_C@_0CA@INLHHDGN@c?3?2halo?2SOURCE?2game?2game_time?4c?$AA@ (0000)
0025C4EC 0012:
	??_C@_0BC@NOJBGBLH@game_time_globals?$AA@ (0000)
0025C500 0034:
	??_C@_0DE@PPGKJIJK@game_time_globals?5?$CG?$CG?5game_time_g@ (0000)
0025C534 001b:
	??_C@_0BL@DECMFGMD@?$CBgame_time_globals?9?$DOactive?$AA@ (0000)
0025C550 0021:
	??_C@_0CB@OIFBECDL@ticks_elapsed?5?$DM?$DN?5maximum_actions@ (0000)
0025C578 004c:
	??_C@_0EM@FOLKNDLG@game_time_globals?9?$DOleftover_dt?$DO?$DN@ (0000)
0025C5C8 004c:
	??_C@_0EM@FBBKPKLD@update?5server?5is?5too?5far?5ahead?5o@ (0000)
0043EE04 002c:
	_bss_0043ee04 (0000)
*/

/* ---------- headers */

#include "cseries.h"
#include "cseries_windows.h"
#include "real_math.h"
#include "game.h"
#include "player_queues_new.h"
#include "networking/network_client_manager.h"
#include "networking/network_game_globals.h"
#include "networking/network_server_manager.h"
#include "saved games/game_state.h"
/* port/linux/game/network_distributed.c's */
void network_distributed_tick(void);

/* ---------- constants */

enum
{
	SOME_LARGE_NUMBER_OF_TICKS = 1000, // 0x03E8
};

/* ---------- macros */

/* ---------- structures */

struct game_time_globals_struct
{
	boolean initialized;
	boolean active;
	boolean paused;
	/* (these three unused: kept for the game state's layout) */
	short monitor_state;
	short monitor_counter;
	short monitor_latency;
	long local_time;
	short last_local_time_elapsed;
	long server_time;
	real speed;
	real leftover_dt;
};

/* ---------- prototypes */

/* ---------- globals */

static struct game_time_globals_struct *game_time_globals;

#include "hs_game_fields.h" /* port: port/linux/game */
#include "bevy_bridge.h" /* port: port/linux/game/bevy_bridge.c */
#include "delta_time.h" /* port: port/linux/game/delta_time.c */
/* port/linux/src/xbox_kernel.c */
void platform_log(char const *format, ...);

/* port: the simulation stepped by the frame's time (HALO_DELTA_TIME,
port/linux/game/delta_time.h; bevy-rt-test's docs/delta-time-plan.md). Kept
out of the game state: a revert or a saved game restores the tick, and the
phase within it carries on. */
static struct
{
	/* whether this frame is stepped so (on, a local game) */
	boolean active;
	/* whether the old path forced by a network game or a film was logged */
	boolean noted_old_path;
	/* the step being run, or the last: the ticks it advances, and whether
	it crosses a tick */
	real scale;
	short whole;
	/* how far the game clock is into the next tick, 0 to 1 */
	double phase;
	/* the frames game_time_update has run (the trace's) */
	long frame;
	/* the clock's ticks of frames too short to step, carried */
	double carry;
} game_time_steps = { FALSE, FALSE, 1.0f, 1, 0.0, 0, 0.0 };

/* (a step that reaches this close to a tick crosses it: the fixed rates'
steps, as 30/144, add up to whole ticks only within rounding) */
#define GAME_TIME_STEP_EPSILON 1e-9
/* (the shortest step a continuous system is given, in ticks, 33
microseconds: a movement's clipped move is turned back into a velocity by
dividing by its step, which no shorter step should amplify; a frame shorter
is carried into the next, and a crossing step is split at its tick only
when both parts are longer) */
#define GAME_TIME_STEP_MINIMUM 1e-3

/* port: the shortest part of a crossing step split at its tick
(GAME_TIME_STEP_MINIMUM; HALO_DELTA_TIME_TEST_SPLIT_MINIMUM=<ticks> a longer
one, for the harness: a crossing step's part before its tick shorter than it
runs unsplit, as GAME_TIME_STEP_MINIMUM's do in play only now and then;
scripts/delta/hogdrive.sh) */
static double game_time_step_split_minimum(
	void)
{
	static double minimum = -1.0;

	if (minimum < 0.0)
	{
		char const *text = getenv("HALO_DELTA_TIME_TEST_SPLIT_MINIMUM");

		minimum = GAME_TIME_STEP_MINIMUM;
		if (text && atof(text) > GAME_TIME_STEP_MINIMUM && atof(text) < 0.5)
			minimum = atof(text);
	}
	return minimum;
}

/* port: the speed the Rust port's game_speed sets (hs_runtime_port_game_fields) */
void game_time_port_game_fields(
	unsigned long *fields)
{
	fields[_hs_game_field_game_time_speed] = game_time_globals ? (unsigned long)&game_time_globals->speed : 0;
}

/* ---------- public code */

boolean game_time_initialized(
	void)
{
	return (game_time_globals && game_time_globals->initialized);
}

void game_time_initialize(
	void)
{
	game_time_globals = (struct game_time_globals_struct *)game_state_malloc("game time globals", NULL, sizeof(*game_time_globals));
	memset(game_time_globals, 0, sizeof(*game_time_globals));

	return;
}

void game_time_initialize_for_new_map(
	void)
{
	match_assert("c:\\halo\\SOURCE\\game\\game_time.c", 131, game_time_globals && !game_time_globals->initialized);
	memset(game_time_globals, 0, sizeof(*game_time_globals));
	game_time_globals->initialized = TRUE;
	game_time_steps.phase = 0.0;
	/* port: the Bevy renderer's hold on the new map's ticks
	(port/linux/game/bevy_bridge.c) */
	bevy_bridge_note_map_load();

	return;
}

void game_time_dispose_from_old_map(
	void)
{
	if (game_time_globals)
	{
		game_time_globals->initialized = FALSE;
		game_time_globals->active = FALSE;
	}

	return;
}

void game_time_dispose(
	void)
{
	return;
}

void game_time_end(
	void)
{
	match_assert("c:\\halo\\SOURCE\\game\\game_time.c", 196, game_time_globals);
	game_time_globals->active = FALSE;

	return;
}

void game_time_set_distributed(
	long time)
{
	match_assert("c:\\halo\\SOURCE\\game\\game_time.c", 0, game_time_globals && game_time_globals->initialized);

	game_time_globals->local_time = time;
	game_time_globals->server_time = time;
	game_time_globals->leftover_dt = 0.f;

	return;
}

long game_time_get(
	void)
{
	match_assert("c:\\halo\\SOURCE\\game\\game_time.c", 463, game_time_globals && game_time_globals->initialized);

	return game_time_globals->local_time;
}

short game_time_get_elapsed(
	void)
{
	match_assert("c:\\halo\\SOURCE\\game\\game_time.c", 471, game_time_globals && game_time_globals->initialized);

	return game_time_globals->last_local_time_elapsed;
}

long local_time_get(
	void)
{
	match_assert("c:\\halo\\SOURCE\\game\\game_time.c", 479, game_time_globals && game_time_globals->initialized);

	return game_time_globals->local_time;
}

short local_time_get_elapsed(
	void)
{
	match_assert("c:\\halo\\SOURCE\\game\\game_time.c", 487, game_time_globals && game_time_globals->initialized);

	return game_time_globals->last_local_time_elapsed;
}

boolean game_predicting(
	void)
{
	match_assert("c:\\halo\\SOURCE\\game\\game_time.c", 495, game_time_globals && game_time_globals->initialized);

	return FALSE;
}

boolean game_in_progress(
	void)
{
	match_assert("c:\\halo\\SOURCE\\game\\game_time.c", 505, game_time_globals);

	if (game_time_globals->initialized)
	{
		if (game_time_globals->active)
		{
			return TRUE;
		}

		/* bug? */
		if (game_time_globals->paused)
		{
			return TRUE;
		}
		else
		{
			return FALSE;
		}
	}

	return FALSE;
}

boolean game_time_get_paused(
	void)
{
	match_assert("c:\\halo\\SOURCE\\game\\game_time.c", 533, game_time_globals);

	return game_time_globals->paused;
}

void game_time_set_paused(
	boolean paused)
{
	match_assert("c:\\halo\\SOURCE\\game\\game_time.c", 541, game_time_globals);

	if (game_time_globals->initialized)
	{
		game_time_globals->active = !paused;
	}

	game_time_globals->paused = paused;

	return;
}

/* how far the clock has run into the next tick, 0 to 1: the native ports
draw frames between ticks (port/linux/game/render_interpolation.c) */
real game_time_get_tick_fraction(
	void)
{
	real fraction;

	if (!game_time_globals || !game_time_globals->active || game_time_globals->paused)
		return 1.0f;
	/* port: stepped by the frame's time, the phase its steps left */
	if (game_time_steps.active)
		return PIN((real)game_time_steps.phase, 0.0f, 1.0f);
	fraction = game_time_globals->leftover_dt * game_time_globals->speed * TICKS_PER_SECOND;
	return PIN(fraction, 0.0f, 1.0f);
}

real game_time_get_speed(
	void)
{
	match_assert("c:\\halo\\SOURCE\\game\\game_time.c", 555, game_time_globals);

	/* port: a client of another's game runs at the host's speed (its own
	set before it joined too: cheats_network_client_enforce) */
	if (network_game_distributed_client())
		return 1.0f;
	return game_time_globals->speed;
}

void game_time_set_speed(
	real speed)
{
	match_assert("c:\\halo\\SOURCE\\game\\game_time.c", 562, game_time_globals);

	game_time_globals->speed = speed;

	return;
}

/* port: the game's own speed put back; whether it was another
(cheats_network_client_enforce) */
boolean game_time_reset_speed(
	void)
{
	boolean changed;

	if (!game_time_globals)
		return FALSE;
	changed = game_time_globals->speed != 1.0f;
	game_time_globals->speed = 1.0f;

	return changed;
}

/* whether a client's clock waits for the host's first game update, which
brings the host's time (the host ticks only once every machine has
loaded) */
boolean game_time_held(
	void)
{
	struct network_game_client *client;

	if (game_connection() != _game_connection_network_client)
		return FALSE;
	client = global_network_game_client_get();
	return client && !network_game_client_server_has_started_game(client);
}

void game_time_start(
	void)
{
	short connection;

	match_assert("c:\\halo\\SOURCE\\game\\game_time.c", 162, game_time_globals && game_time_globals->initialized);
	match_assert("c:\\halo\\SOURCE\\game\\game_time.c", 163, !game_time_globals->active);

	match_assert("c:\\halo\\SOURCE\\game\\game_time.c", 562, game_time_globals);

	game_time_globals->speed = 1.f;
	game_time_globals->leftover_dt = 0;
	game_time_globals->active = TRUE;
	game_time_steps.phase = 0.0;

	connection = game_connection();

	switch (connection)
	{
	case _game_connection_local:
	case _game_connection_network_server:
	{
		update_server_start();
		break;
	}
	case _game_connection_network_client:
	case _game_connection_film_playback:
	{
		update_client_start();
		break;
	}
	}

	return;
}

/* port: the step accessors (game.h) */
int game_time_delta_active(
	void)
{
	return game_time_steps.active;
}

real game_time_step_scale(
	void)
{
	return game_time_steps.active ? game_time_steps.scale : 1.0f;
}

short game_time_step_whole(
	void)
{
	return game_time_steps.active ? game_time_steps.whole : 1;
}

void game_time_port_shift(
	long ticks)
{
	if (game_time_globals)
		game_time_globals->local_time += ticks;
}

real game_time_step_phase(
	void)
{
	return game_time_steps.active ? (real)game_time_steps.phase : game_time_get_tick_fraction();
}

/* port: whether a step of `scale` ticks from `*phase` crosses a tick; the
phase moved on by it */
static boolean game_time_step_crosses(
	double *phase,
	double scale)
{
	if (*phase + scale >= 1.0 - GAME_TIME_STEP_EPSILON)
	{
		*phase = *phase + scale - 1.0;
		if (*phase < GAME_TIME_STEP_EPSILON)
			*phase = 0.0;
		return TRUE;
	}
	*phase = *phase + scale;
	return FALSE;
}

/* port: a local game's frame stepped by its time (delta mode): the frame's
ticks (HALO_DELTA_TIME_FIXED's 30/hz, or the clock's, at the game's speed,
caught up no more than the old path's 7) split into equal steps of at most
one; each step runs game_step, and a step that crosses a tick runs the tick
with everything the old path runs with it. The frame's input is queued for
all its ticks before the first, as the old path queues it. Returns the game
time game_frame advances by. */
static real game_time_update_steps(
	real time_delta_sec,
	real ticks_per_second)
{
	long fixed_rate = delta_time_fixed_rate();
	double frame_ticks;
	double scale;
	double phase;
	long step_count;
	long step_index;
	long whole_count = 0;
	long final_server_time = game_time_globals->server_time;

	if (fixed_rate)
		frame_ticks = (double)game_time_globals->speed * (double)TICKS_PER_SECOND / (double)fixed_rate;
	else
	{
		frame_ticks = (double)time_delta_sec * (double)ticks_per_second + game_time_steps.carry;
		game_time_steps.carry = 0.0;
		if (frame_ticks > 0.0 && frame_ticks < GAME_TIME_STEP_MINIMUM && game_time_systems_continuous() != 0)
		{
			game_time_steps.carry = frame_ticks;
			return 0.0f;
		}
	}
	if (frame_ticks > 7.0)
		frame_ticks = 7.0;
	if (!(frame_ticks > 0.0))
		return 0.0f;
	step_count = (long)frame_ticks;
	if ((double)step_count < frame_ticks)
		step_count++;
	scale = frame_ticks / (double)step_count;

	/* the frame's ticks */
	phase = game_time_steps.phase;
	for (step_index = 0; step_index < step_count; step_index++)
	{
		if (game_time_step_crosses(&phase, scale))
			whole_count++;
	}
	if (whole_count > 0)
	{
		long final_local_time = game_time_globals->local_time + whole_count;
		long maximum_possible_server_time;

		update_client_local_ticks((short)whole_count);
		maximum_possible_server_time = update_client_get_maximum_possible_server_time();
		if (maximum_possible_server_time > game_time_globals->server_time)
			final_server_time = MIN(maximum_possible_server_time, final_local_time);
	}

	for (step_index = 0; step_index < step_count; step_index++)
	{
		double phase_before = game_time_steps.phase;
		boolean whole = game_time_step_crosses(&game_time_steps.phase, scale);
		double phase_after = game_time_steps.phase;
		/* A step that crosses a tick and runs on past it, while a system runs
		every step, is split at the tick: the part up to it is the tick's
		step (its continuous systems move up to the tick, the tick's
		decisions are made there), the rest a step after it, which moves on
		from what the tick decided. With no system continuous, or a step that
		ends on the tick (30 Hz, 60 Hz), one step: Phase 0's. */
		boolean split = whole && phase_after >= GAME_TIME_STEP_MINIMUM && 1.0 - phase_before >= game_time_step_split_minimum() &&
			game_time_systems_continuous() != 0;
		short part;

		/* (a tick the input queue has no update for is not run) */
		if (whole && game_time_globals->server_time >= final_server_time)
		{
			whole = FALSE;
			split = FALSE;
		}
		for (part = 0; part < (split ? 2 : 1); part++)
		{
			double part_scale = scale;
			boolean part_whole = whole;

			if (split)
			{
				part_scale = part == 0 ? 1.0 - phase_before : phase_after;
				part_whole = part == 0;
				game_time_steps.phase = part == 0 ? 0.0 : phase_after;
			}
			unsigned long long section_started = frame_parts_clock();

			game_time_steps.scale = (real)part_scale;
			game_time_steps.whole = part_whole ? 1 : 0;
			game_step();
			frame_parts_section(part_whole ? "step.whole" : "step.between", section_started);
			if (part_whole)
			{
				section_started = frame_parts_clock();
				render_interpolation_tick();
				frame_parts_section("interpolation_tick", section_started);
				game_time_globals->server_time++;
				game_time_globals->local_time++;
				/* the distributed netcode's per-tick state */
				network_distributed_tick();
				/* (a crossing step not split, run on past the tick: what only a
				step between ticks places, placed by the phase it left;
				delta_time.c) */
				if (!split && game_time_steps.phase >= GAME_TIME_STEP_MINIMUM)
					delta_time_objects_place_after_tick();
			}
			if (delta_time_trace_enabled())
			{
				section_started = frame_parts_clock();
				delta_time_trace_step(game_time_steps.frame, game_time_globals->local_time, (real)part_scale,
					part_whole ? 1 : 0, (real)game_time_steps.phase);
				frame_parts_section("trace_step", section_started);
			}
		}
	}
	game_time_globals->last_local_time_elapsed = (short)whole_count;
	/* (the old path's leftover kept in step, should a frame take it) */
	game_time_globals->leftover_dt = (real)(game_time_steps.phase / (double)ticks_per_second);

	return (real)(frame_ticks / (double)TICKS_PER_SECOND);
}

void game_time_update(
	real time_delta_sec)
{
	match_assert("c:\\halo\\SOURCE\\game\\game_time.c", 205, game_time_globals);

	if (game_time_globals->active)
	{
		long connection;
		long ticks_elapsed;
		real ticks_per_second = game_time_globals->speed*TICKS_PER_SECOND;

		/* port: no game time passes while the Bevy renderer is still
		compiling its shaders and loading the level after a map load: the
		map's opening cutscene must not play unseen behind its cover
		(port/linux/game/bevy_bridge.c). No tick and no game_frame; the
		frames are still drawn and exported, which is how the renderer
		learns of the map and releases the hold. */
		if (bevy_bridge_hold_ticks())
		{
			game_time_globals->last_local_time_elapsed = 0;
			game_time_globals->leftover_dt = 0;
			game_time_steps.phase = 0.0;
			return;
		}

		/* port: the simulation stepped by the frame's time (HALO_DELTA_TIME,
		port/linux/game/delta_time.h): a local game only; a network game and
		a film keep the old path, their inputs and clocks stamped in ticks */
		game_time_steps.frame++;
		game_time_steps.active = FALSE;
		if (delta_time_enabled())
		{
			if (game_connection() == _game_connection_local)
			{
				game_time_steps.active = TRUE;
				game_time_steps.noted_old_path = FALSE;
			}
			else if (!game_time_steps.noted_old_path)
			{
				game_time_steps.noted_old_path = TRUE;
				platform_log("delta time: a network game or a film steps the old way, a tick at a time");
			}
		}
		if (game_time_steps.active)
		{
			real frame_game_time = 0.0f;

			unsigned long long section_started;

			game_time_globals->last_local_time_elapsed = 0;
			section_started = frame_parts_clock();
			if (ticks_per_second > 0.f)
				frame_game_time = game_time_update_steps(time_delta_sec, ticks_per_second);
			frame_parts_section("steps", section_started);
			/* (as below; the frame's game time is its steps') */
			section_started = frame_parts_clock();
			render_interpolation_frame_begin();
			frame_parts_section("interpolation_frame_begin", section_started);
			/* (the drawn poses traced: delta_time.c) */
			section_started = frame_parts_clock();
			delta_time_trace_frame();
			frame_parts_section("trace_frame", section_started);
			{
				unsigned long long section_started = frame_parts_clock();

				game_frame(frame_game_time);
				frame_parts_section("game_frame", section_started);
			}
			render_interpolation_frame_end();
			return;
		}

		/* The native builds draw several frames per tick
		(port/linux/game/render_interpolation.c). A frame that runs no tick has
		elapsed no game time: without this, the ticks of the last frame that
		ran some would count again on every frame after it, and whatever
		advances by game_time_get_elapsed() once a frame (chapter titles, HUD
		messages and flashes, screen flashes, camera shake and impulses) would
		run as many times too fast as there are frames per tick. On the Xbox
		every frame ran at least one tick. */
		game_time_globals->last_local_time_elapsed = 0;

		if (ticks_per_second > 0.f)
		{
			boolean discard_leftover_time;
			real game_time;
			real ticks_elapsed_real;

			connection = game_connection();
			switch (connection)
			{
			case _game_connection_film_playback:
				connection = TICKS_PER_SECOND;
				discard_leftover_time = FALSE;
				goto calculate_elapsed_ticks;
			case _game_connection_network_client:
			case _game_connection_network_server:
				/* (the distributed netcode: every machine ticks on its own
				clock, and the host waits for nobody) */
				connection = TICKS_PER_SECOND;
				break;
			case _game_connection_local:
				connection = 7;
				break;
			default:
				connection = 7;
				break;
			}
			discard_leftover_time = TRUE;

		calculate_elapsed_ticks:
			game_time = time_delta_sec + game_time_globals->leftover_dt;
			ticks_elapsed_real = (real)floor(game_time*ticks_per_second);
			ticks_elapsed = (long)(ticks_elapsed_real <= (real)SOME_LARGE_NUMBER_OF_TICKS ?
				ticks_elapsed_real : (real)SOME_LARGE_NUMBER_OF_TICKS);
			if (ticks_elapsed > connection)
			{
				ticks_elapsed = connection;
				if (discard_leftover_time)
					game_time = ticks_elapsed_real/ticks_per_second;
			}

			game_time_globals->leftover_dt = game_time - ticks_elapsed_real/ticks_per_second;
			if (game_time_globals->leftover_dt < 0.f)
				game_time_globals->leftover_dt = 0.f;
			match_assert("c:\\halo\\SOURCE\\game\\game_time.c", 306,
				game_time_globals->leftover_dt>=0.f && game_time_globals->leftover_dt<100.f);

			if (ticks_elapsed > 0)
			{
				long final_local_time;
				long maximum_possible_server_time;

				final_local_time = game_time_globals->local_time + ticks_elapsed;
				switch (game_connection())
				{
				case _game_connection_local:
					update_client_local_ticks(ticks_elapsed);
					break;
				case _game_connection_network_server:
					network_game_server_update_ticks(global_network_game_server_get(), (short)ticks_elapsed);
					break;
				}

				/* (a client of the distributed netcode ticks on its own clock,
				with its own input and the latest the host relayed, from the
				host's first game update, which brings the host's time: the
				host ticks only once every machine has loaded) */
				if (game_connection() == _game_connection_network_client)
				{
					maximum_possible_server_time = game_time_held() ?
						game_time_globals->server_time : final_local_time;
				}
				else
					maximum_possible_server_time = update_client_get_maximum_possible_server_time();
				if (maximum_possible_server_time > game_time_globals->server_time)
				{
					long final_server_time = MIN(maximum_possible_server_time, final_local_time);
					long server_updates = final_server_time - game_time_globals->server_time;
					long update_index;

					for (update_index = 0; update_index < server_updates; update_index++)
					{
						unsigned long long section_started = frame_parts_clock();

						game_tick();
						frame_parts_section("tick", section_started);
						section_started = frame_parts_clock();
						render_interpolation_tick();
						frame_parts_section("interpolation_tick", section_started);
						game_time_globals->server_time++;
						game_time_globals->local_time++;
						/* the distributed netcode's per-tick state */
						network_distributed_tick();
						/* port: the delta time trace's line a tick
						(port/linux/game/delta_time.c) */
						if (delta_time_trace_enabled())
							delta_time_trace_step(game_time_steps.frame, game_time_globals->local_time, 1.0f, 1, 0.0f);
					}
				}

				/* (none while a client's clock waits: a frame that runs no tick
				reports none) */
				game_time_globals->last_local_time_elapsed = game_time_held() ? 0 : (short)ticks_elapsed;
			}
		}

		/* The effects and the widgets that move every frame (game_frame) hang
		off objects: they read the pose between the last two ticks, as the
		renderer does, and the ticks above have taken their snapshots already
		(port/linux/game/render_interpolation.c). The frames of one tick share
		the fraction, so what they hang off is drawn where they put it. */
		render_interpolation_frame_begin();
		/* port: (the drawn poses traced, as delta mode's above: the old
		drawing measured against it; nothing when not traced) */
		delta_time_trace_frame();
		{
			unsigned long long section_started = frame_parts_clock();

			game_frame(game_time_get_speed()*time_delta_sec);
			frame_parts_section("game_frame", section_started);
		}
		render_interpolation_frame_end();
	}
	else
	{
		game_time_globals->last_local_time_elapsed = 0;
	}

	return;
}

/* ---------- private code */
