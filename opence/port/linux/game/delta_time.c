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
#include "objects/object_lights.h"
#include "scenario/scenario.h"
#include "game/game.h"
#include "game/players.h"
#include "units/units.h"
#include "units/bipeds.h"
#include "items/projectiles.h"
#include "items/items.h"
#include "physics/collisions.h"
#include "devices/devices.h"
#include "devices/device_machines.h"
#include "devices/device_definitions.h"
#include "units/vehicle_datum.h"
#include "units/vehicles.h"
#include "delta_time.h"
#include "tag_files/tag_files.h"

#include <math.h>
#include <stdarg.h>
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
	"projectiles",
	"items",
	"bipeds",
	"devices",
	"vehicles",
	"animation",
	"aim",
	"functions",
	"lights",
	"cameras",
	"fuse",
	NULL
};

/* the systems that have moved to continuous, in the enum's order: what runs
continuous when HALO_DELTA_TIME_SYSTEMS is unset */
static unsigned char const delta_time_system_moved[NUMBER_OF_GAME_TIME_SYSTEMS + 1] =
{
	1, /* player */
	1, /* projectiles */
	1, /* items */
	1, /* bipeds */
	1, /* devices */
	1, /* vehicles */
	1, /* animation */
	1, /* aim */
	1, /* functions */
	1, /* lights */
	1, /* cameras */
	1, /* fuse */
	0
};

/* the movement of the object being updated (delta_time.h) */
static struct delta_time_movement delta_time_movement = { 1.0f, 1 };
/* the objects (a bit each, by absolute index) made or let go in this tick,
whose update in it moves them a whole tick */
static unsigned long delta_time_fresh[(MAXIMUM_OBJECTS_PER_MAP + 31) / 32];
/* the objects (a bit each) that hit something between ticks and wait at it
for the next tick (delta_time_object_stall) */
static unsigned long delta_time_stalled[(MAXIMUM_OBJECTS_PER_MAP + 31) / 32];
/* the objects whose movement a step between ticks ran since the last tick
(delta_time_objects_step); one the steps did not run, as one asleep until the
tick woke it (an item at a level's start, made active by the tick), moves a
whole tick in the tick, as the old tick does: by the crossing step's share
alone it ran most of a tick behind the 30 Hz game from then on (b30's
weapons at tick 62, 4 December 2026). HALO_DELTA_TIME_WOKEN_PART=1: the old
(the crossing step's share) */
static unsigned long delta_time_stepped[(MAXIMUM_OBJECTS_PER_MAP + 31) / 32];

static int delta_time_woken_part(
	void)
{
	static int read = -1;

	if (read < 0)
		read = getenv("HALO_DELTA_TIME_WOKEN_PART") && getenv("HALO_DELTA_TIME_WOKEN_PART")[0] == '1';
	return read;
}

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
	/* HALO_DELTA_TIME_TRACE_TYPES=<mask, hex>: each step a line for each
	object of these types (1 << _object_type_...), and their ends */
	unsigned long trace_types;
	long trace_tick;
	float trace_phase;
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

	/* (on unless HALO_DELTA_TIME=0: the default since 10 December 2026, played
	and accepted, docs/delta-time-plan.md's Phase 8) */
	value = getenv("HALO_DELTA_TIME");
	delta_time_globals.enabled = !(value && strcmp(value, "0") == 0);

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

/* ---------- continuous objects */

short object_continuous_system(
	long object_index)
{
	struct object_datum *object = object_try_and_get(object_index);

	if (!object)
		return NONE;
	switch (object->object.type)
	{
	case _object_type_biped:
		if (object->object.parent_object_index != NONE)
			return NONE;
		return unit_get(object_index)->unit.player_index != NONE ? _game_time_system_player : _game_time_system_bipeds;

	case _object_type_projectile:
		return _game_time_system_projectiles;

	case _object_type_weapon:
	case _object_type_equipment:
	case _object_type_garbage:
		return _game_time_system_items;

	case _object_type_machine:
	case _object_type_control:
	case _object_type_light_fixture:
		return _game_time_system_devices;

	case _object_type_vehicle:
		if (object->object.parent_object_index != NONE)
			return NONE;
		return _game_time_system_vehicles;
	}
	return NONE;
}

int object_moves_continuously(
	long object_index)
{
	short system = object_continuous_system(object_index);

	return system != NONE && game_time_system_continuous(system);
}

struct delta_time_movement delta_time_movement_set(
	float scale,
	long whole)
{
	struct delta_time_movement saved = delta_time_movement;

	delta_time_movement.scale = scale;
	delta_time_movement.whole = whole;
	return saved;
}

void delta_time_movement_restore(
	struct delta_time_movement saved)
{
	delta_time_movement = saved;
}

struct delta_time_movement delta_time_movement_get(
	void)
{
	return delta_time_movement;
}

struct delta_time_movement delta_time_object_tick_movement(
	long object_index)
{
	struct delta_time_movement movement;

	long absolute_index = DATUM_INDEX_TO_ABSOLUTE_INDEX(object_index);

	movement.scale = game_time_step_scale();
	movement.whole = game_time_step_whole() ? 1 : 0;
	if (absolute_index >= 0 && absolute_index < MAXIMUM_OBJECTS_PER_MAP &&
		(delta_time_fresh[absolute_index >> 5] & (1UL << (absolute_index & 31))))
	{
		delta_time_fresh[absolute_index >> 5] &= ~(1UL << (absolute_index & 31));
		movement.scale = 1.0f;
	}
	/* (one the steps since the last tick did not move: above) */
	if (movement.scale != 1.0f && game_time_delta_active() && !delta_time_woken_part() &&
		object_continuous_system(object_index) != _game_time_system_player &&
		absolute_index >= 0 && absolute_index < MAXIMUM_OBJECTS_PER_MAP &&
		!(delta_time_stepped[absolute_index >> 5] & (1UL << (absolute_index & 31))))
	{
		movement.scale = 1.0f;
	}
	return movement;
}

void delta_time_object_fresh(
	long object_index)
{
	long absolute_index;

	if (object_index == NONE)
	{
		memset(delta_time_fresh, 0, sizeof(delta_time_fresh));
		return;
	}
	/* (only in a tick: one let go between ticks moves from the step it
	is let go in) */
	if (!game_time_delta_active() || !game_time_step_whole())
		return;
	absolute_index = DATUM_INDEX_TO_ABSOLUTE_INDEX(object_index);
	if (absolute_index >= 0 && absolute_index < MAXIMUM_OBJECTS_PER_MAP)
	{
		delta_time_fresh[absolute_index >> 5] |= 1UL << (absolute_index & 31);
		delta_time_stalled[absolute_index >> 5] &= ~(1UL << (absolute_index & 31));
	}
}

void delta_time_object_stall(
	long object_index)
{
	long absolute_index = DATUM_INDEX_TO_ABSOLUTE_INDEX(object_index);

	if (!game_time_delta_active() || delta_time_movement.whole)
		return;
	if (absolute_index >= 0 && absolute_index < MAXIMUM_OBJECTS_PER_MAP)
		delta_time_stalled[absolute_index >> 5] |= 1UL << (absolute_index & 31);
}

static int delta_time_slot_marks_kept(
	void)
{
	static int read = -1;

	if (read < 0)
		read = getenv("HALO_DELTA_TIME_SLOT_MARKS_KEPT") && getenv("HALO_DELTA_TIME_SLOT_MARKS_KEPT")[0] == '1';
	return read;
}

/* (HALO_DELTA_TIME_SLOT_MARKS_KEPT=1: a new object takes over what its
slot's last object left marked, the old) */
void delta_time_object_created(
	long object_index)
{
	long absolute_index = DATUM_INDEX_TO_ABSOLUTE_INDEX(object_index);
	unsigned long bit;

	if (!game_time_delta_active() || delta_time_slot_marks_kept() ||
		absolute_index < 0 || absolute_index >= MAXIMUM_OBJECTS_PER_MAP)
	{
		return;
	}
	bit = 1UL << (absolute_index & 31);
	delta_time_fresh[absolute_index >> 5] &= ~bit;
	delta_time_stalled[absolute_index >> 5] &= ~bit;
	delta_time_stepped[absolute_index >> 5] &= ~bit;
}

short delta_time_note_bsp(
	void)
{
	return global_structure_bsp_index;
}

int delta_time_note_bsp_stale(
	short noted_bsp_index)
{
	static int any = -1;

	if (any < 0)
		any = getenv("HALO_DELTA_TIME_NOTE_ANY_BSP") && getenv("HALO_DELTA_TIME_NOTE_ANY_BSP")[0] == '1';
	return !any && noted_bsp_index != global_structure_bsp_index;
}

int delta_time_object_stalled(
	long object_index,
	int clear)
{
	long absolute_index = DATUM_INDEX_TO_ABSOLUTE_INDEX(object_index);
	int stalled;

	if (absolute_index < 0 || absolute_index >= MAXIMUM_OBJECTS_PER_MAP)
		return FALSE;
	stalled = (delta_time_stalled[absolute_index >> 5] & (1UL << (absolute_index & 31))) != 0;
	if (clear)
		delta_time_stalled[absolute_index >> 5] &= ~(1UL << (absolute_index & 31));
	return stalled;
}

/* (delta_time.h) An item update aligns an item that comes to rest by its
ground point marker, read from the item's node matrices, against the item's
place as it stands (items.c's item_align_to_normal_and_point,
object_align_marker_to_matrix). The tick's update makes the matrices
(objects_update) after the item has moved, so on the old path they always
stand where the item does when the next update reads them. The steps
between ticks move the item and leave the matrices at the last tick's pose:
a landing then took the marker's offset with the steps' move and turn in it,
and the item rested that far off the floor, either way (a spinning weapon
turned most). Made again from the place as it stands before a step's update,
and before the tick's when a step ran since the last; not for an item at
rest, which the steps move only by its spin about its ground point (the
marker's place stays). The Rust port's update reads the same matrices
(halo_sim.c). */
static int delta_time_item_stale_nodes_kept(
	void)
{
	static int read = -1;

	if (read < 0)
		read = getenv("HALO_DELTA_TIME_ITEM_STALE_NODES") && getenv("HALO_DELTA_TIME_ITEM_STALE_NODES")[0] == '1';
	return read;
}

int delta_time_item_nodes_stale(
	long item_index,
	int between)
{
	long absolute_index = DATUM_INDEX_TO_ABSOLUTE_INDEX(item_index);
	struct object_datum *object;

	if (!game_time_delta_active() || delta_time_item_stale_nodes_kept() ||
		absolute_index < 0 || absolute_index >= MAXIMUM_OBJECTS_PER_MAP)
	{
		return FALSE;
	}
	object = object_get(item_index);
	if (object->object.parent_object_index != NONE || TEST_FLAG(object->object.flags, _object_at_rest_bit))
		return FALSE;
	return between || (delta_time_stepped[absolute_index >> 5] & (1UL << (absolute_index & 31))) != 0;
}

void delta_time_objects_step(
	void)
{
	short index;
	unsigned long seed;

	/* (what the movement draws between ticks, the bounces' noise, is
	drawn from the seed the last tick left and given back after: the game's
	random numbers advance by ticks alone, as many a tick at any step) */
	seed = *get_global_random_seed_address();
	for (index = 0; index < object_header_data->count; index++)
	{
		struct object_header_datum *header = (struct object_header_datum *)object_header_data->data + index;
		long object_index;
		short system;

		if (!header->identifier ||
			!TEST_FLAG(header->flags, _object_header_active_bit) ||
			TEST_FLAG(header->flags, _object_header_being_created_bit) ||
			TEST_FLAG(header->flags, _object_header_being_deleted_bit))
		{
			continue;
		}
		object_index = DATUM_INDEX_NEW(index, header->identifier);
		system = object_continuous_system(object_index);
		if (system == NONE || system == _game_time_system_player || !game_time_system_continuous(system))
			continue;
		if (object_get(object_index)->object.parent_object_index != NONE)
			continue;
		delta_time_stepped[index >> 5] |= 1UL << (index & 31);
		switch (system)
		{
		case _game_time_system_projectiles:
			projectile_movement_step(object_index);
			break;

		case _game_time_system_items:
			item_movement_step(object_index);
			break;

		case _game_time_system_bipeds:
			biped_movement_step(object_index);
			break;

		case _game_time_system_devices:
			device_movement_step(object_index);
			break;

		case _game_time_system_vehicles:
			vehicle_movement_step(object_index);
			break;
		}
	}
	*get_global_random_seed_address() = seed;
}

/* The Warthog's frame jumps (8 December 2026): a frame whose step crosses a
tick with less than GAME_TIME_STEP_MINIMUM of the tick before it is not split
(game_time.c: the tick's part would be too short a step for the continuous
movers, which the tick's update moves by the whole step instead), and runs
the tick alone; the vehicles and devices, which only a step between ticks
places by the phase, stood at the tick's pose for that frame although its
phase was a step on (at 144 frames a second on bloodgulch's drive, 56
thousandths of a unit off the neighbours' motion in a frame, then caught up
the next: the vehicle, its riders and the chase camera following it stood
still for a frame; at 60 frames a second about once a tick in 500 while
driving). Here they are placed by the phase as the step after a split tick
places them. Drawing only: the next tick puts them back (vehicle_tick_begin,
the devices' notes). */
int delta_time_objects_place_after_tick(
	void)
{
	static int enabled = -1;
	short index;
	unsigned long seed;

	if (enabled < 0)
	{
		char const *text = getenv("HALO_DELTA_TIME_PLACE_AFTER_TICK");

		enabled = !(text && strcmp(text, "0") == 0);
	}
	if (!enabled || !game_time_systems_continuous())
		return FALSE;
	seed = *get_global_random_seed_address();
	for (index = 0; index < object_header_data->count; index++)
	{
		struct object_header_datum *header = (struct object_header_datum *)object_header_data->data + index;
		long object_index;
		short system;

		if (!header->identifier ||
			!TEST_FLAG(header->flags, _object_header_active_bit) ||
			TEST_FLAG(header->flags, _object_header_being_created_bit) ||
			TEST_FLAG(header->flags, _object_header_being_deleted_bit))
		{
			continue;
		}
		object_index = DATUM_INDEX_NEW(index, header->identifier);
		system = object_continuous_system(object_index);
		if ((system != _game_time_system_vehicles && system != _game_time_system_devices) ||
			!game_time_system_continuous(system) || object_get(object_index)->object.parent_object_index != NONE)
		{
			continue;
		}
		if (system == _game_time_system_vehicles)
			vehicle_movement_step(object_index);
		else
			device_movement_step(object_index);
	}
	*get_global_random_seed_address() = seed;
	return TRUE;
}

/* the continuous vehicles (delta_time.h), each by `f` */
static void delta_time_vehicles_each(
	void (*f)(long vehicle_index))
{
	short index;

	if (!game_time_system_continuous(_game_time_system_vehicles))
		return;
	for (index = 0; index < object_header_data->count; index++)
	{
		struct object_header_datum *header = (struct object_header_datum *)object_header_data->data + index;
		long object_index;

		if (!header->identifier || header->type != _object_type_vehicle ||
			TEST_FLAG(header->flags, _object_header_being_deleted_bit))
		{
			continue;
		}
		object_index = DATUM_INDEX_NEW(index, header->identifier);
		if (object_moves_continuously(object_index))
			f(object_index);
	}
}

/* the continuous devices (devices.c's device_tick_begin/_end), each by `f`:
every one that exists, active or not (a note is used only by the object and
the tick it was made for) */
static void delta_time_devices_each(
	void (*f)(long device_index))
{
	short index;

	if (!game_time_system_continuous(_game_time_system_devices))
		return;
	for (index = 0; index < object_header_data->count; index++)
	{
		struct object_header_datum *header = (struct object_header_datum *)object_header_data->data + index;
		long object_index;

		if (!header->identifier || !TEST_FLAG(_object_mask_device, header->type) ||
			TEST_FLAG(header->flags, _object_header_being_deleted_bit))
		{
			continue;
		}
		object_index = DATUM_INDEX_NEW(index, header->identifier);
		if (object_moves_continuously(object_index))
			f(object_index);
	}
}

/* the bipeds of the bipeds system (bipeds.c's biped_tick_begin/_end, which
choose those whose tick is kept), each by `f` */
static void delta_time_bipeds_each(
	void (*f)(long biped_index))
{
	short index;

	if (!game_time_system_continuous(_game_time_system_bipeds))
		return;
	for (index = 0; index < object_header_data->count; index++)
	{
		struct object_header_datum *header = (struct object_header_datum *)object_header_data->data + index;

		if (!header->identifier || header->type != _object_type_biped ||
			TEST_FLAG(header->flags, _object_header_being_deleted_bit))
		{
			continue;
		}
		f(DATUM_INDEX_NEW(index, header->identifier));
	}
}

void delta_time_objects_tick_begin(
	void)
{
	delta_time_vehicles_each(vehicle_tick_begin);
	delta_time_devices_each(device_tick_begin);
	delta_time_bipeds_each(biped_tick_begin);
}

void delta_time_objects_tick_end(
	void)
{
	delta_time_vehicles_each(vehicle_tick_end);
	delta_time_devices_each(device_tick_end);
	delta_time_bipeds_each(biped_tick_end);
	memset(delta_time_stepped, 0, sizeof(delta_time_stepped));
}

static long delta_time_ahead_index = NONE;

long delta_time_object_ahead_set(
	long object_index)
{
	long saved = delta_time_ahead_index;

	delta_time_ahead_index = object_index;
	return saved;
}

int delta_time_object_ahead(
	long object_index)
{
	return delta_time_ahead_index != NONE && delta_time_ahead_index == object_index;
}

int delta_time_any_object_ahead(
	void)
{
	return delta_time_ahead_index != NONE;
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
				if (getenv("HALO_DELTA_TIME_TRACE_TYPES"))
					delta_time_globals.trace_types = strtoul(getenv("HALO_DELTA_TIME_TRACE_TYPES"), NULL, 16);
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
	delta_time_globals.trace_tick = tick;
	delta_time_globals.trace_phase = phase;
	if (delta_time_globals.trace_types)
	{
		object_iterator_new(&iterator, delta_time_globals.trace_types, 0);
		while ((object = (struct object_datum *)object_iterator_next(&iterator)) != NULL)
		{
			if (TEST_FLAG(object_header_get(iterator.index)->flags, _object_header_being_deleted_bit))
				continue;
			/* (a device's position and power, a machine's elevator node as
			last carried: the devices system's measures) */
			char extra[512];

			extra[0] = 0;
			/* (a vehicle's speed, slide, turn, its control's throttle and
			facing, its up and spin: the vehicles system's measures) */
			if (object->object.type == _object_type_vehicle)
			{
				struct vehicle_datum *vehicle = vehicle_datum_get(iterator.index);

				sprintf(extra, " veh=%.9g,%.9g,%.9g thr=%.9g,%.9g face=%.9g,%.9g,%.9g fwd=%.9g,%.9g,%.9g up=%.9g,%.9g,%.9g"
					" spin=%.9g,%.9g,%.9g air=%d",
					vehicle->vehicle.speed, vehicle->vehicle.slide, vehicle->vehicle.turn,
					vehicle->unit.throttle.i, vehicle->unit.throttle.j,
					vehicle->unit.desired_facing_vector.i, vehicle->unit.desired_facing_vector.j,
					vehicle->unit.desired_facing_vector.k,
					object->object.forward.i, object->object.forward.j, object->object.forward.k,
					object->object.up.i, object->object.up.j, object->object.up.k,
					object->object.angular_velocity.i, object->object.angular_velocity.j, object->object.angular_velocity.k,
					(int)vehicle->vehicle.airborne_ticks);
			}
			if (object->object.type == _object_type_machine || object->object.type == _object_type_control ||
				object->object.type == _object_type_light_fixture)
			{
				struct device_datum *device = device_get(iterator.index);

				sprintf(extra, " device=%.9g,%.9g power=%.9g", device->device.position, device->device.position_velocity,
					device->device.power);
				if (object->object.type == _object_type_machine)
				{
					struct machine_datum *machine = machine_get(iterator.index);

					sprintf(extra + strlen(extra), " elev=%.9g,%.9g,%.9g", machine->machine.elevator_position.x,
						machine->machine.elevator_position.y, machine->machine.elevator_position.z);
					/* (and the elevator node as it stands, as drawn) */
					{
						struct machine_definition *definition = machine_definition_get(machine->definition_index);

						if (definition->machine.elevator_node_index != NONE &&
							TEST_FLAG(definition->machine.flags, _machine_is_elevator_bit))
						{
							real_matrix4x3 *node = object_get_node_matrix(iterator.index,
								(unsigned short)definition->machine.elevator_node_index);

							sprintf(extra + strlen(extra), " enode=%.9g,%.9g,%.9g", node->position.x, node->position.y,
								node->position.z);
						}
					}
				}
			}
			/* (a free item's floor: the structure, scenery or a device straight
			under it, its ground point marker, its at-rest flags, its cluster and
			whether it is active: the floating dropped weapons of 5 December
			2026; looked at only, nothing changed) */
			if (TEST_FLAG(_object_mask_item, object->object.type) && object->object.parent_object_index == NONE)
			{
				struct item_datum *item = (struct item_datum *)object;
				struct collision_result collision;
				struct object_marker marker;
				real_point3d top = object->object.position;
				real_point3d bottom = object->object.position;
				real floor = -10000.0f;
				real ground = object->object.position.z;

				top.z += 0.5f;
				bottom.z -= 20.0f;
				if (collision_test_line(
						FLAG(_collision_test_front_facing_surfaces_bit) | FLAG(_collision_test_ignore_invisible_surfaces_bit) |
							FLAG(_collision_test_structure_bit) | FLAG(_collision_test_objects_bit) |
							FLAG(_collision_test_objects_scenery_bit) | FLAG(_collision_test_objects_machines_bit) |
							FLAG(_collision_test_objects_controls_bit) | FLAG(_collision_test_objects_light_fixtures_bit),
						&top, &bottom, iterator.index, &collision))
				{
					floor = collision.point.z;
				}
				if (object_get_marker_by_name(iterator.index, "ground point", &marker, 1))
					ground = marker.matrix.position.z;
				sprintf(extra + strlen(extra), " floor=%.6f ground=%.6f iflags=%lx cl=%d active=%d",
					floor, ground, (unsigned long)item->item.flags, (int)object->object.location.cluster_index,
					TEST_FLAG(object_header_get(iterator.index)->flags, _object_header_active_bit) ? 1 : 0);
			}
			fprintf(delta_time_globals.trace,
				"  obj tick=%ld phase=%.9g whole=%d index=%08lx type=%d definition=%08lx parent=%08lx "
				"pos=%.9g,%.9g,%.9g vel=%.9g,%.9g,%.9g rest=%d%s\n",
				tick, phase, whole, (unsigned long)iterator.index, (int)object->object.type,
				(unsigned long)object->definition_index, (unsigned long)object->object.parent_object_index,
				object->object.position.x, object->object.position.y, object->object.position.z,
				object->object.translational_velocity.i, object->object.translational_velocity.j,
				object->object.translational_velocity.k,
				TEST_FLAG(object->object.flags, _object_at_rest_bit) ? 1 : 0, extra);
		}
	}
	{
		static int actors_wanted = -1;

		if (actors_wanted < 0)
			actors_wanted = getenv("HALO_DELTA_TIME_TRACE_ACTORS") && atoi(getenv("HALO_DELTA_TIME_TRACE_ACTORS")) ? 1 : 0;
		if (whole && actors_wanted)
			delta_time_trace_actors();
	}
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

	if (delta_time_globals.trace_ticks > 0 && tick >= delta_time_globals.trace_ticks && !delta_time_globals.trace_quit && delta_time_globals.trace)
	{
		delta_time_globals.trace_quit = TRUE;
		fprintf(delta_time_globals.trace, "# end at tick %ld\n", tick);
		fclose(delta_time_globals.trace);
		delta_time_globals.trace = NULL;
		platform_log("delta time: traced to tick %ld; quitting", tick);
		platform_request_quit();
	}
}

/* render_interpolation.c's */
real_matrix4x3 *render_interpolation_object_trace(long object_index, char *state, short state_size);
real render_interpolation_fraction(void);
boolean render_interpolation_object_functions(long object_index, real *values, real_rgb_color *colors);

/* The drawn poses, a line a frame for each object of the types
HALO_DELTA_TIME_TRACE_POSES=<object type mask, hex> names (the animation
system's measures): the way it was drawn (render_interpolation_object_trace),
its drawn root node's place, and every node's place in the drawn root node's
frame; and with HALO_DELTA_TIME_TRACE_FP=1 the first-person weapon's nodes
in the camera's frame (delta_time_trace_first_person). After the frame's
steps, at the fraction the frame is drawn at. */
static long delta_time_trace_frame_index;

static void delta_time_trace_nodes(
	real_matrix4x3 const *frame,
	real_matrix4x3 const *nodes,
	short node_count)
{
	real_matrix4x3 inverse;
	short node_index;

	matrix4x3_inverse(frame, &inverse);
	fprintf(delta_time_globals.trace, " nodes=");
	for (node_index = 0; node_index < node_count; node_index++)
	{
		real_point3d local;

		matrix4x3_transform_point(&inverse, &nodes[node_index].position, &local);
		fprintf(delta_time_globals.trace, "%s%.6f,%.6f,%.6f", node_index ? ";" : "", local.x, local.y, local.z);
	}
	/* HALO_DELTA_TIME_TRACE_AXES=1: and each node's forward and up in the
	same frame (a node turning in place, a jaw, moves no node's position) */
	if (getenv("HALO_DELTA_TIME_TRACE_AXES"))
	{
		fprintf(delta_time_globals.trace, " axes=");
		for (node_index = 0; node_index < node_count; node_index++)
		{
			real_vector3d forward, up;

			matrix4x3_transform_vector(&inverse, &nodes[node_index].forward, &forward);
			matrix4x3_transform_vector(&inverse, &nodes[node_index].up, &up);
			fprintf(delta_time_globals.trace, "%s%.6f,%.6f,%.6f,%.6f,%.6f,%.6f", node_index ? ";" : "",
				forward.i, forward.j, forward.k, up.i, up.j, up.k);
		}
	}
	fprintf(delta_time_globals.trace, "\n");
}

void delta_time_trace_frame(
	void)
{
	static int read = FALSE;
	static unsigned long types;
	/* HALO_DELTA_TIME_TRACE_POSES_FROM=<tick>: from that tick on;
	HALO_DELTA_TIME_TRACE_POSES_DEF=<name>: only objects of that definition
	(the tag name's last part: a long run's trace kept small) */
	static long poses_from;
	static char const *poses_definition;
	struct object_iterator iterator;
	struct object_datum *object;

	delta_time_trace_frame_index++;
	if (!read)
	{
		read = TRUE;
		types = getenv("HALO_DELTA_TIME_TRACE_POSES") ? strtoul(getenv("HALO_DELTA_TIME_TRACE_POSES"), NULL, 16) : 0;
		poses_from = getenv("HALO_DELTA_TIME_TRACE_POSES_FROM") ? atol(getenv("HALO_DELTA_TIME_TRACE_POSES_FROM")) : 0;
		poses_definition = getenv("HALO_DELTA_TIME_TRACE_POSES_DEF");
	}
	if (!types || !delta_time_trace_enabled() || game_time_get() < poses_from)
		return;
	object_iterator_new(&iterator, types, 0);
	while ((object = (struct object_datum *)object_iterator_next(&iterator)) != NULL)
	{
		char state[24];
		real_matrix4x3 const *drawn;
		short node_count = (short)(object->object.node_matrices.size / (short)sizeof(real_matrix4x3));

		if (TEST_FLAG(object_header_get(iterator.index)->flags, _object_header_being_deleted_bit) || node_count <= 0)
			continue;
		if (poses_definition)
		{
			char const *name = tag_get_name(object->definition_index);
			char const *slash = name ? strrchr(name, '\\') : NULL;

			if (!name || strcmp(slash ? slash + 1 : name, poses_definition) != 0)
				continue;
		}
		real_matrix4x3 const *latest = (real_matrix4x3 const *)object_header_block_get(iterator.index,
			&object->object.node_matrices);
		real lag = 0.0f;
		short node_index;

		drawn = render_interpolation_object_trace(iterator.index, state, sizeof(state));
		if (!drawn)
			drawn = latest;
		/* (how far the drawn pose is from the pose as it stands, the tick's:
		0 at a phase of 0 when the pose is current) */
		for (node_index = 0; node_index < node_count; node_index++)
		{
			real x = drawn[node_index].position.x - latest[node_index].position.x;
			real y = drawn[node_index].position.y - latest[node_index].position.y;
			real z = drawn[node_index].position.z - latest[node_index].position.z;
			real distance = (real)sqrt(x * x + y * y + z * z);

			if (distance > lag)
				lag = distance;
		}
		fprintf(delta_time_globals.trace, "  pose frame=%ld tick=%ld phase=%.6f index=%08lx type=%d parent=%08lx how=%s lag=%.6f root=%.6f,%.6f,%.6f",
			delta_time_trace_frame_index, game_time_get(), render_interpolation_fraction(), (unsigned long)iterator.index,
			(int)object->object.type, (unsigned long)object->object.parent_object_index, state, lag,
			drawn[0].position.x, drawn[0].position.y, drawn[0].position.z);
		/* (and the function values drawn: the functions system's) */
		{
			real values[NUMBER_OF_OUTGOING_OBJECT_FUNCTIONS];
			real_rgb_color colors[NUMBER_OF_OBJECT_CHANGE_COLORS];

			if (!render_interpolation_object_functions(iterator.index, values, colors))
				memcpy(values, object->object.outgoing_function_values, sizeof(values));
			fprintf(delta_time_globals.trace, " fn=%.6f,%.6f,%.6f,%.6f",
				values[0], values[1], values[2], values[3]);
		}
		/* (the drawn root node's forward and left: the body's turning, which
		the nodes in its own frame leave out) */
		fprintf(delta_time_globals.trace, " rf=%.5f,%.5f,%.5f,%.5f,%.5f,%.5f",
			drawn[0].forward.i, drawn[0].forward.j, drawn[0].forward.k,
			drawn[0].left.i, drawn[0].left.j, drawn[0].left.k);
		/* (a unit's animation state, for the survey of the states drawn:
		state, base seat, seat, the base animation and frame, the replacement,
		the overlay, the soft ping, the emotion, the transition's frames; and
		its definition's name) */
		if (TEST_FLAG(_object_mask_unit, object->object.type))
		{
			struct unit_datum *unit = (struct unit_datum *)object;
			char const *name = tag_get_name(object->definition_index);
			char const *slash = name ? strrchr(name, '\\') : NULL;

			fprintf(delta_time_globals.trace,
				" u=%d,%d,%d,%d,%d:%d,%d:%d,%d:%d,%d:%d,%d,%d:%d def=%s",
				(int)unit->unit.animation.state, (int)unit->unit.animation.base_seat_index,
				(int)unit->unit.animation.seat_index, (int)unit->unit.animation.desired_state,
				(int)object->object.animation.state.index, (int)object->object.animation.state.frame_index,
				(int)unit->unit.animation.action_animation.index, (int)unit->unit.animation.action_animation.frame_index,
				(int)unit->unit.animation.overlay_action_animation.index,
				(int)unit->unit.animation.overlay_action_animation.frame_index,
				(int)unit->unit.animation.soft_ping_animation.index, (int)unit->unit.animation.soft_ping_animation.frame_index,
				(int)unit->unit.animation.emotion_index,
				(int)object->object.animation.interpolation_frame_index, (int)object->object.animation.interpolation_frame_count,
				slash ? slash + 1 : (name ? name : "?"));
			/* (its mouth's aperture as the datum stands: the sound manager's,
			each frame, and the tick's decay) */
			fprintf(delta_time_globals.trace, " m=%.4f", unit->unit.mouth_aperture);
			/* (its seat's acceleration as shown, and as last wanted: the
			seated sway, units.c's unit_seat_update) */
			fprintf(delta_time_globals.trace, " sa=%.4f,%.4f,%.4f sd=%.4f,%.4f,%.4f",
				unit->unit.seat_acceleration.i, unit->unit.seat_acceleration.j, unit->unit.seat_acceleration.k,
				unit->unit.seat_desired_acceleration.i, unit->unit.seat_desired_acceleration.j,
				unit->unit.seat_desired_acceleration.k);
		}
		delta_time_trace_nodes(&drawn[0], drawn, node_count);
	}
	/* HALO_DELTA_TIME_TRACE_LIGHTS=1: the lights as the viewer is sent them
	(object_lights.c's lights_port_list) */
	if (getenv("HALO_DELTA_TIME_TRACE_LIGHTS") && global_scenario_index != NONE)
	{
		static struct lights_port_light lights[64];
		short count = lights_port_list(lights, 64);
		short index;

		for (index = 0; index < count; index++)
		{
			fprintf(delta_time_globals.trace,
				"  light frame=%ld tick=%ld phase=%.6f object=%08lx definition=%08lx position=%.5f,%.5f,%.5f color=%.5f,%.5f,%.5f radius=%.5f\n",
				delta_time_trace_frame_index, game_time_get(), render_interpolation_fraction(),
				(unsigned long)lights[index].object_index, (unsigned long)lights[index].definition_index,
				lights[index].position.x, lights[index].position.y, lights[index].position.z,
				lights[index].color.red, lights[index].color.green, lights[index].color.blue, lights[index].radius);
		}
	}
	fflush(delta_time_globals.trace);
}

/* observer.c's (its parameters' timers: five) */
void observer_get_trace(short local_player_index, real *checked_focus_distance, real *focus_distance, real *timer,
	real parameter_timers[], real *raw_focus_distance);

/* HALO_DELTA_TIME_TRACE_CAMERA=1: the camera drawn each frame
(render_interpolation.c's render_interpolation_camera), with the way it went */
void delta_time_trace_camera(
	short local_player_index,
	char const *branch,
	real_point3d const *position,
	real_vector3d const *forward)
{
	static int read = FALSE;
	static int enabled;

	if (!read)
	{
		read = TRUE;
		enabled = getenv("HALO_DELTA_TIME_TRACE_CAMERA") != NULL;
	}
	if (!enabled || !delta_time_trace_enabled())
		return;
	fprintf(delta_time_globals.trace, "  camera frame=%ld tick=%ld phase=%.6f player=%d way=%s position=%.5f,%.5f,%.5f forward=%.5f,%.5f,%.5f",
		delta_time_trace_frame_index, game_time_get(), render_interpolation_fraction(), (int)local_player_index,
		branch, position->x, position->y, position->z, forward->i, forward->j, forward->k);
	/* (the observer's focus distances: placed, its own, the penetration
		check's; observer.c's observer_get_trace) */
	{
		real checked, own, timer, raw;
		real timers[8];

		observer_get_trace(local_player_index, &checked, &own, &timer, timers, &raw);
		fprintf(delta_time_globals.trace, " focus=%.5f,%.5f,%.5f", checked, own, raw);
	}
	fprintf(delta_time_globals.trace, "\n");
}

/* the first-person weapon's tick state and its ahead copy's for the next fp
line (first_person_weapons.c): state, animation, frame, interpolation frame
and count, whether the ahead copy is this tick's, its state, animation and
frame, the moving animation */
static long delta_time_trace_first_person_values[10];

void delta_time_trace_first_person_state(
	long const values[10])
{
	memcpy(delta_time_trace_first_person_values, values, sizeof(delta_time_trace_first_person_values));
}

void delta_time_trace_first_person(
	real_matrix4x3 const *node_matrices,
	short node_count,
	real_point3d const *camera_position,
	real_vector3d const *camera_forward,
	real_vector3d const *camera_up)
{
	static int read = -1;
	real_matrix4x3 camera;

	if (read < 0)
		read = getenv("HALO_DELTA_TIME_TRACE_FP") && atoi(getenv("HALO_DELTA_TIME_TRACE_FP")) != 0;
	if (!read || !delta_time_trace_enabled())
		return;
	matrix4x3_from_point_and_vectors(&camera, camera_position, camera_forward, camera_up);
	{
		long const *v = delta_time_trace_first_person_values;

		fprintf(delta_time_globals.trace, "  fp frame=%ld tick=%ld phase=%.6f st=%ld:%ld:%ld ip=%ld:%ld ah=%ld:%ld:%ld:%ld mv=%ld",
			delta_time_trace_frame_index, game_time_get(), render_interpolation_fraction(),
			v[0], v[1], v[2], v[3], v[4], v[5], v[6], v[7], v[8], v[9]);
	}
	delta_time_trace_nodes(&camera, node_matrices, node_count);
	fflush(delta_time_globals.trace);
}

void delta_time_trace_object_event(
	long object_index,
	char const *event)
{
	struct object_datum *object;

	if (!delta_time_globals.trace || !delta_time_globals.trace_types)
		return;
	object = object_try_and_get(object_index);
	if (!object || !TEST_FLAG(delta_time_globals.trace_types, object->object.type))
		return;
	/* (during a step: the tick and phase it began at, and the step's) */
	fprintf(delta_time_globals.trace,
		"  event=%s tick=%ld phase=%.9g step_s=%.9g step_whole=%d index=%08lx pos=%.9g,%.9g,%.9g\n",
		event, game_time_get(), game_time_step_phase(), game_time_step_scale(), game_time_step_whole(),
		(unsigned long)object_index, object->object.position.x, object->object.position.y, object->object.position.z);
}

/* HALO_DELTA_TIME_TRACE_SOUNDS=1 (with the trace): a `sound` line for each
impulse sound started (sound_manager.c's sound_new_impulse), with the tick,
the wall clock in milliseconds, its class and tag, for timing dialogue and
sounds against the old path (playtest of 3 December 2026) */
void delta_time_trace_sound(
	long definition_index,
	short sound_class)
{
	static int wanted = -1;
	char *name;

	if (wanted < 0)
		wanted = getenv("HALO_DELTA_TIME_TRACE_SOUNDS") && atoi(getenv("HALO_DELTA_TIME_TRACE_SOUNDS")) ? 1 : 0;
	if (!wanted || !delta_time_globals.trace)
		return;
	name = definition_index != NONE ? tag_get_name(definition_index) : NULL;
	fprintf(delta_time_globals.trace, "  sound tick=%ld phase=%.6f wall=%lu class=%d tag=%s\n",
		game_time_get(), game_time_step_phase(), (unsigned long)system_milliseconds(), (int)sound_class,
		name ? name : "?");
}

/* HALO_DELTA_TIME_TRACE_CONVERSATIONS=1 (with the trace): a `conv` line for
each participant decision of a conversation's start (ai_communication.c's
ai_conversation_find_participant: each candidate actor, its rating and the
test that rejected it), to find why a conversation picks one variant rather
than another (b30's Warthog delivery, 3 December 2026) */
int delta_time_trace_conversations(void)
{
	static int wanted = -1;

	if (wanted < 0)
		wanted = getenv("HALO_DELTA_TIME_TRACE_CONVERSATIONS") && atoi(getenv("HALO_DELTA_TIME_TRACE_CONVERSATIONS")) ? 1 : 0;
	return wanted && delta_time_globals.trace;
}

void delta_time_trace_text(char const *format, ...)
{
	va_list arguments;

	if (!delta_time_globals.trace)
		return;
	fprintf(delta_time_globals.trace, "  conv tick=%ld phase=%.6f ", game_time_get(), game_time_step_phase());
	va_start(arguments, format);
	vfprintf(delta_time_globals.trace, format, arguments);
	va_end(arguments);
	fputc(10, delta_time_globals.trace); /* (a new line) */
}
