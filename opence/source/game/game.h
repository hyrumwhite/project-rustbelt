/*
GAME.H

header included in hcex build.
*/

#ifndef __GAME_H
#define __GAME_H
#pragma once

/* ---------- headers */

#include "math/real_math.h"

/* ---------- constants */

enum
{
	_game_connection_local = 0,
	_game_connection_network_client,
	_game_connection_network_server,
	_game_connection_film_playback,
	NUMBER_OF_GAME_CONNECTIONS,
};

enum
{
	_game_difficulty_level_easy = 0,
	_game_difficulty_level_normal,
	_game_difficulty_level_hard,
	_game_difficulty_level_impossible,
	NUMBER_OF_GAME_DIFFICULTY_LEVELS
};

enum
{
	_game_team_default = 0x0,
	_game_team_player,
	_game_team_human,
	_game_team_covenant,
	_game_team_flood,
	_game_team_sentinel,
	_game_team_unused6,
	_game_team_unused7,
	_game_team_unused8,
	_game_team_unused9,
	NUMBER_OF_SOLO_CAMPAIGN_TEAMS,
	_team_red = 0,
	_team_blue,
	MAXIMUM_MULTIPLAYER_GAME_TEAMS,
};


/* ---------- macros */

/* ---------- structures */

struct slayer_statistics
{
	short ignored;
};

struct ctf_statistics
{
	short flag_grabs;
	short flag_returns;
	short flag_scores;
};

struct oddball_statistics
{
	short time_with_the_ball;
	short ball_carrier_kills;
	short kills_as_ball_carrier;
};

struct king_statistics
{
	short time_on_hill;
};

struct race_statistics
{
	short last_lap_time;
	short laps;
	short best_lap_time;
};

union multiplayer_statistics
{
	struct slayer_statistics slayer_statistics;
	struct ctf_statistics ctf_statistics;
	struct oddball_statistics oddball_statistics;
	struct king_statistics king_statistics;
	struct race_statistics race_statistics;
};

struct game_statistics
{
	short sort_key;
	short games_played;
	short games_won;
	short kills_in_a_row;
	short multiple_kills;
	short last_kill_time;
	short kills[4];
	short assists[4];
	short friendly_fire_kills;
	short deaths;
	short suicides;
	long shots_fired;
	long shots_hit;
	long seconds_online;
	short killed_teammate_since_last_death;
	short custom_data_size;
	union multiplayer_statistics multiplayer_statistics;
};


/* ---------- prototypes/GAME_STATISTICS.C */

void game_statistics_start(
	void);
void game_statistics_record_kill(
	long dead_unit_index,
	long killing_player_index,
	long killing_object_index,
	short killing_team_index);

/* ---------- prototypes/GAME.C */

void game_initialize(
	void);
void game_dispose(void);
void game_precache_new_map(char *map_name, boolean blocking);
boolean game_map_loading_in_progress(real *progress);
void game_unload(
	void);
void game_dispose_from_old_map(void);
void game_frame(real dt);
void remove_quitting_players_from_game(
	void);
void game_tick(void);
/* port: a step of the simulation stepped by the frame's time (delta mode,
port/linux/game/delta_time.h): the tick when the step crosses one; every
system is boundary yet */
void game_step(void);
void game_options_new(struct game_options *options);
boolean game_options_verify(struct game_options *options);
void game_initial_pulse(void);
void game_set_players_are_double_speed(boolean players_are_double_speed);
boolean game_players_are_double_speed(void);
void game_difficulty_level_set(short difficulty);
short game_difficulty_level_get(void);
short game_difficulty_level_get_ignore_easy(void);
void game_set_game_variant(struct game_variant *variant);
/* port: the PC options the game plays by (game_engine.h): the variant's
defaults once it is set, then the network game's */
struct game_variant_options;
void game_set_game_variant_options(struct game_variant_options const *options);
struct game_variant_options const *game_variant_options_get(void);
void game_set_game_engine_index(short index);
boolean game_all_quiet(
	void);
boolean game_safe_to_save(
	void);
boolean game_safe_to_speak(
	void);
boolean game_is_cooperative(void);
boolean game_load(
	struct game_options *options);
void game_initialize_for_new_map(
	void);
void game_set_game_variant_from_name(
	const char *name);

/* ---------- prototypes/GAME_TIME.C */

boolean game_time_initialized(void);
void game_time_initialize(void);
void game_time_initialize_for_new_map(void);
void game_time_dispose_from_old_map(void);
void game_time_dispose(void);
void game_time_end(void);
long game_time_get(void);
short game_time_get_elapsed(void);
long local_time_get(void);
short local_time_get_elapsed(void);
boolean game_predicting(void);
boolean game_in_progress(void);
boolean game_map_loaded(void);
boolean game_time_get_paused(void);
/* whether a client's clock waits for the host's first game update */
boolean game_time_held(void);
void game_time_set_paused(boolean paused);
real game_time_get_speed(void);
void game_time_set_speed(real speed);
void game_time_start(void);
/* the game time set, before the first tick (a distributed game joined in
progress: the host's) */
void game_time_set_distributed(long time);
void game_time_update(real time_delta_sec);
/* port: the simulation stepped by the frame's time (HALO_DELTA_TIME,
port/linux/game/delta_time.h): whether this frame is stepped so (on, and
neither a network game nor a film); the step being run (or the last): the
ticks it advances, 0 to 1 (1 on the old path); whether it crosses a tick,
which game_time_get() goes up by (1 on the old path); and how far the game
clock is into the next tick, 0 to 1 */
int game_time_delta_active(void);
real game_time_step_scale(void);
short game_time_step_whole(void);
real game_time_step_phase(void);
/* port: delta time's animation system: game_time_get() moved by `ticks`
(1 while the next tick's pose is worked out ahead, objects.c's
object_animation_ahead; -1 after), nothing else of the clock touched */
void game_time_port_shift(long ticks);

/* ---------- prototypes/MAIN.C */

short game_connection(void);

/* ---------- globals */

/* ---------- public code */

#endif // __GAME_H
