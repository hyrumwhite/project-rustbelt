/*
DELTA_TIME.C

The switches, the systems' registry, the shared step helpers and the trace
of the simulation stepped by the frame's own time (delta_time.h; bevy-rt-
test's docs/delta-time-plan.md). The stepping itself is game_time.c's.
*/

/* ---------- headers */

#include "cseries.h"
#include "cseries/cseries_windows.h"
#include "math/real_math.h"
#include "objects/objects.h"
#include "game/game.h"
#include "game/players.h"
#include "units/units.h"
#include "units/bipeds.h"
#include "delta_time.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

/* port/linux/src/xbox_kernel.c */
void platform_log(char const *format, ...);
/* port/linux/src/sdl_platform.c */
void platform_request_quit(void);
/* halo_sim.c: halo_sim.dll's step helpers, when it is loaded */
int halo_sim_step_helpers(float (**decay)(float k, float s), float (**ease)(float k, float s));

/* ---------- globals */

/* (in the enum's order) */
static char const *const delta_time_system_names[NUMBER_OF_GAME_TIME_SYSTEMS + 1] =
{
	"player",
	NULL
};

/* the systems that have moved to continuous, in the enum's order: what runs
continuous when HALO_DELTA_TIME_SYSTEMS is unset */
static unsigned char const delta_time_system_moved[NUMBER_OF_GAME_TIME_SYSTEMS + 1] =
{
	1, /* player */
	0
};

static struct
{
	int read;
	int enabled;
	long fixed_rate;
	unsigned char continuous[NUMBER_OF_GAME_TIME_SYSTEMS + 1];

	/* the step helpers: halo_sim.dll's or this file's */
	int helpers_read;
	float (*decay)(float k, float s);
	float (*ease)(float k, float s);

	/* the trace */
	int trace_read;
	FILE *trace;
	long trace_ticks;
	/* HALO_DELTA_TIME_TRACE_OBJECTS=<from>,<to>: each object's line too at
	the ticks between (finding what two runs differ in) */
	long trace_objects_from;
	long trace_objects_to;
	int trace_quit;
	unsigned long trace_start;
} delta_time_globals;

/* ---------- switches */

static void delta_time_read_switches(
	void)
{
	char const *value;
	short system;

	if (delta_time_globals.read)
		return;
	delta_time_globals.read = TRUE;

	value = getenv("HALO_DELTA_TIME");
	delta_time_globals.enabled = value && value[0] && strcmp(value, "0") != 0;

	value = getenv("HALO_DELTA_TIME_FIXED");
	if (value && value[0])
	{
		long rate = atol(value);

		if (rate >= TICKS_PER_SECOND)
			delta_time_globals.fixed_rate = rate;
		else
			platform_log("delta time: HALO_DELTA_TIME_FIXED=%s is not a rate of 30 or more; the clock steps", value);
	}

	value = getenv("HALO_DELTA_TIME_SYSTEMS");
	for (system = 0; system < NUMBER_OF_GAME_TIME_SYSTEMS; system++)
		delta_time_globals.continuous[system] = delta_time_system_moved[system];
	if (value)
	{
		char list[512];
		char *name;

		for (system = 0; system < NUMBER_OF_GAME_TIME_SYSTEMS; system++)
			delta_time_globals.continuous[system] = FALSE;
		strncpy(list, value, sizeof(list) - 1);
		list[sizeof(list) - 1] = 0;
		for (name = strtok(list, ", "); name; name = strtok(NULL, ", "))
		{
			boolean found = FALSE;

			if (!strcmp(name, "none"))
				continue;
			for (system = 0; system < NUMBER_OF_GAME_TIME_SYSTEMS; system++)
			{
				if (!strcmp(name, "all") || !strcmp(name, delta_time_system_names[system]))
				{
					delta_time_globals.continuous[system] = TRUE;
					found = TRUE;
				}
			}
			if (!found && strcmp(name, "all") != 0)
				platform_log("delta time: HALO_DELTA_TIME_SYSTEMS names %s, which is no system; left out", name);
		}
	}

	if (delta_time_globals.enabled)
	{
		long continuous = 0;

		for (system = 0; system < NUMBER_OF_GAME_TIME_SYSTEMS; system++)
			continuous += delta_time_globals.continuous[system] ? 1 : 0;
		if (delta_time_globals.fixed_rate)
			platform_log("delta time: on, every frame a step of 30/%ld ticks; %ld of %d systems continuous",
				delta_time_globals.fixed_rate, continuous, NUMBER_OF_GAME_TIME_SYSTEMS);
		else
			platform_log("delta time: on, stepped by the clock; %ld of %d systems continuous",
				continuous, NUMBER_OF_GAME_TIME_SYSTEMS);
	}
}

int delta_time_enabled(
	void)
{
	delta_time_read_switches();
	return delta_time_globals.enabled;
}

long delta_time_fixed_rate(
	void)
{
	delta_time_read_switches();
	return delta_time_globals.fixed_rate;
}

int game_time_system_continuous(
	short system)
{
	if (system < 0 || system >= NUMBER_OF_GAME_TIME_SYSTEMS || !game_time_delta_active())
		return FALSE;
	return delta_time_globals.continuous[system];
}

unsigned long game_time_systems_continuous(
	void)
{
	unsigned long mask = 0;
	short system;

	for (system = 0; system < NUMBER_OF_GAME_TIME_SYSTEMS; system++)
	{
		if (game_time_system_continuous(system))
			mask |= 1UL << system;
	}
	return mask;
}

/* ---------- the step helpers */

/* crates/halo_map's step::power, line for line: k^s for k > 0 in doubles,
from the exactly rounded operations alone (+ - * /, conversions), so that
the C and the Rust give the same bits whatever their math libraries. ln k
from k's exponent and an atanh series on its mantissa in [sqrt(1/2),
sqrt(2)); e^x from x's multiple of ln 2 and a Taylor series on the rest */
static double step_power(
	double k,
	double s)
{
	static double const ln2_hi = 6.93147180369123816490e-01;
	static double const ln2_lo = 1.90821492927058770002e-10;
	static double const inverse_ln2 = 1.44269504088896338700e+00;
	static double const sqrt2 = 1.41421356237309514547e+00;
	union { double d; unsigned long long u; } bits;
	long exponent;
	double mantissa;
	double t;
	double t2;
	double series;
	double ln_k;
	double x;
	long n;
	double r;
	double e_r;
	long i;

	bits.d = k;
	exponent = (long)((bits.u >> 52) & 0x7ff) - 1023;
	bits.u = (bits.u & 0x000fffffffffffffULL) | 0x3ff0000000000000ULL;
	mantissa = bits.d;
	if (mantissa > sqrt2)
	{
		mantissa = mantissa * 0.5;
		exponent = exponent + 1;
	}
	t = (mantissa - 1.0) / (mantissa + 1.0);
	t2 = t * t;
	series = 1.0 / 19.0;
	for (i = 17; i >= 1; i -= 2)
		series = series * t2 + 1.0 / (double)i;
	ln_k = (double)exponent * ln2_hi + ((double)exponent * ln2_lo + 2.0 * t * series);

	x = s * ln_k;
	if (x < -700.0)
		return 0.0;
	if (x > 700.0)
		x = 700.0;
	n = (long)(x * inverse_ln2 + (x < 0.0 ? -0.5 : 0.5));
	r = (x - (double)n * ln2_hi) - (double)n * ln2_lo;
	e_r = 1.0;
	for (i = 13; i >= 1; i--)
		e_r = 1.0 + e_r * r / (double)i;
	if (n < -1000)
		return 0.0;
	bits.u = (unsigned long long)(n + 1023) << 52;
	return e_r * bits.d;
}

float step_decay_c(
	float k,
	float s)
{
	if (s == 1.0f)
		return k;
	if (!(s > 0.0f))
		return 1.0f;
	if (!(k > 0.0f))
		return k == 0.0f ? 0.0f : k;
	return (float)step_power((double)k, (double)s);
}

float step_ease_c(
	float k,
	float s)
{
	if (s == 1.0f)
		return k;
	return 1.0f - step_decay_c(1.0f - k, s);
}

static void delta_time_read_helpers(
	void)
{
	if (delta_time_globals.helpers_read)
		return;
	delta_time_globals.helpers_read = TRUE;
	if (!halo_sim_step_helpers(&delta_time_globals.decay, &delta_time_globals.ease) ||
		!delta_time_globals.decay || !delta_time_globals.ease)
	{
		delta_time_globals.decay = step_decay_c;
		delta_time_globals.ease = step_ease_c;
	}
}

float step_decay(
	float k,
	float s)
{
	if (s == 1.0f)
		return k;
	delta_time_read_helpers();
	return delta_time_globals.decay(k, s);
}

float step_ease(
	float k,
	float s)
{
	if (s == 1.0f)
		return k;
	delta_time_read_helpers();
	return delta_time_globals.ease(k, s);
}

/* ---------- the trace */

/* the C runtime's own fopen, for a host path as given: the game's units see
fopen as the port's wrapper, which puts a path under the game's data or save
folder (as bevy_bridge.c's bevy_bridge_host_fopen) */
#ifdef fopen
#pragma push_macro("fopen")
#undef fopen
#define DELTA_TIME_FOPEN_SET_ASIDE
#endif
static FILE *delta_time_host_fopen(
	char const *path,
	char const *mode)
{
	return fopen(path, mode);
}
#ifdef DELTA_TIME_FOPEN_SET_ASIDE
#pragma pop_macro("fopen")
#undef DELTA_TIME_FOPEN_SET_ASIDE
#endif

static unsigned long float_bits(
	float value)
{
	union { float f; unsigned long u; } bits;

	bits.f = value;
	return bits.u;
}

static unsigned long fnv1a(
	unsigned long hash,
	void const *data,
	long size)
{
	unsigned char const *bytes = (unsigned char const *)data;
	long index;

	for (index = 0; index < size; index++)
	{
		hash ^= bytes[index];
		hash *= 16777619UL;
	}
	return hash;
}

int delta_time_trace_enabled(
	void)
{
	if (!delta_time_globals.trace_read)
	{
		char const *path = getenv("HALO_DELTA_TIME_TRACE");
		char const *ticks = getenv("HALO_DELTA_TIME_TRACE_TICKS");

		delta_time_globals.trace_read = TRUE;
		delta_time_read_switches();
		if (path && path[0])
		{
			delta_time_globals.trace = delta_time_host_fopen(path, "w");
			if (!delta_time_globals.trace)
			{
				platform_log("delta time: the trace %s couldn't be opened", path);
			}
			else
			{
				delta_time_globals.trace_start = system_milliseconds();
				delta_time_globals.trace_ticks = ticks && ticks[0] ? atol(ticks) : 0;
				delta_time_globals.trace_objects_from = 1;
				delta_time_globals.trace_objects_to = 0;
				if (getenv("HALO_DELTA_TIME_TRACE_OBJECTS"))
				{
					sscanf(getenv("HALO_DELTA_TIME_TRACE_OBJECTS"), "%ld,%ld",
						&delta_time_globals.trace_objects_from, &delta_time_globals.trace_objects_to);
				}
				fprintf(delta_time_globals.trace, "# delta time trace: mode %s fixed %ld\n",
					delta_time_globals.enabled ? "delta" : "old", delta_time_globals.fixed_rate);
				fflush(delta_time_globals.trace);
				platform_log("delta time: tracing to %s", path);
			}
		}
	}
	return delta_time_globals.trace != NULL;
}

void delta_time_trace_step(
	long frame,
	long tick,
	float scale,
	int whole,
	float phase)
{
	double seconds;
	real_point3d position = { 0.0f, 0.0f, 0.0f };
	real_vector3d velocity = { 0.0f, 0.0f, 0.0f };
	long player_index;
	struct object_iterator iterator;
	struct object_datum *object;
	unsigned long hash = 2166136261UL;
	long object_count = 0;
	real crouch = 0.0f;
	int airborne = 0;

	if (!delta_time_trace_enabled())
		return;

	/* (the wall clock since the trace began, in milliseconds' steps) */
	seconds = (double)(system_milliseconds() - delta_time_globals.trace_start) / 1000.0;

	player_index = local_player_get_player_index(0);
	if (player_index != NONE && player_get(player_index)->unit_index != NONE)
	{
		object = object_get(player_get(player_index)->unit_index);
		position = object->object.position;
		velocity = object->object.translational_velocity;
		if (object->object.type == _object_type_biped)
		{
			struct biped_datum *biped = biped_get(player_get(player_index)->unit_index);

			crouch = biped->biped.crouch;
			airborne = TEST_FLAG(biped->biped.flags, _biped_airborne_bit) ? 1 : 0;
		}
	}

	/* every object's index, place, orientation and velocities */
	object_iterator_new(&iterator, _object_mask_all, 0);
	while ((object = (struct object_datum *)object_iterator_next(&iterator)) != NULL)
	{
		hash = fnv1a(hash, &iterator.index, sizeof(iterator.index));
		hash = fnv1a(hash, &object->object.position, sizeof(object->object.position));
		hash = fnv1a(hash, &object->object.forward, sizeof(object->object.forward));
		hash = fnv1a(hash, &object->object.up, sizeof(object->object.up));
		hash = fnv1a(hash, &object->object.translational_velocity, sizeof(object->object.translational_velocity));
		hash = fnv1a(hash, &object->object.angular_velocity, sizeof(object->object.angular_velocity));
		object_count++;
	}

	fprintf(delta_time_globals.trace,
		"frame=%ld tick=%ld s=%.9g s_bits=%08lx whole=%d phase=%.9g time=%.3f seed=%08lx "
		"pos=%.9g,%.9g,%.9g pos_bits=%08lx,%08lx,%08lx vel=%.9g,%.9g,%.9g vel_bits=%08lx,%08lx,%08lx "
		"objects=%ld hash=%08lx crouch=%.9g air=%d\n",
		frame, tick, scale, float_bits(scale), whole, phase, seconds, *get_global_random_seed_address(),
		position.x, position.y, position.z, float_bits(position.x), float_bits(position.y), float_bits(position.z),
		velocity.i, velocity.j, velocity.k, float_bits(velocity.i), float_bits(velocity.j), float_bits(velocity.k),
		object_count, hash, crouch, airborne);
	if (whole && tick >= delta_time_globals.trace_objects_from && tick <= delta_time_globals.trace_objects_to)
	{
		object_iterator_new(&iterator, _object_mask_all, 0);
		while ((object = (struct object_datum *)object_iterator_next(&iterator)) != NULL)
		{
			fprintf(delta_time_globals.trace,
				"  object tick=%ld index=%08lx definition=%08lx pos=%.9g,%.9g,%.9g pos_bits=%08lx,%08lx,%08lx "
				"vel_bits=%08lx,%08lx,%08lx forward_bits=%08lx,%08lx,%08lx\n",
				tick, (unsigned long)iterator.index, (unsigned long)object->definition_index,
				object->object.position.x, object->object.position.y, object->object.position.z,
				float_bits(object->object.position.x), float_bits(object->object.position.y), float_bits(object->object.position.z),
				float_bits(object->object.translational_velocity.i), float_bits(object->object.translational_velocity.j),
				float_bits(object->object.translational_velocity.k),
				float_bits(object->object.forward.i), float_bits(object->object.forward.j), float_bits(object->object.forward.k));
		}
	}
	fflush(delta_time_globals.trace);

	if (delta_time_globals.trace_ticks > 0 && tick >= delta_time_globals.trace_ticks && !delta_time_globals.trace_quit)
	{
		delta_time_globals.trace_quit = TRUE;
		fprintf(delta_time_globals.trace, "# end at tick %ld\n", tick);
		fclose(delta_time_globals.trace);
		delta_time_globals.trace = NULL;
		platform_log("delta time: traced to tick %ld; quitting", tick);
		platform_request_quit();
	}
}
