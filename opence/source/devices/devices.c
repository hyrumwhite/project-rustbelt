/*
DEVICES.C

symbols in this file:
000846D0 0040:
	_devices_initialize (0000)
00084710 0010:
	_devices_dispose (0000)
00084720 0010:
	_devices_dispose_from_old_map (0000)
00084730 0050:
	_device_new (0000)
00084780 0200:
	_device_export_function_values (0000)
00084980 0160:
	_device_preprocess_node_orientations (0000)
00084AE0 0030:
	_device_get_position (0000)
00084B10 0030:
	_device_get_power (0000)
00084B40 0040:
	_device_set_never_appears_locked (0000)
00084B80 00e0:
	_device_group_set_actual_value (0000)
00084C60 0040:
	_device_one_sided_set (0000)
00084CA0 0040:
	_device_operates_automatically_set (0000)
00084CE0 0040:
	_device_group_change_only_once_more_set (0000)
00084D20 0020:
	_device_group_get_value (0000)
00084D40 0050:
	_device_touched (0000)
00084D90 0080:
	_device_can_change_position (0000)
00084E10 00b0:
	_device_effect_new (0000)
00084EC0 0070:
	_device_group_new (0000)
00084F30 0040:
	_device_group_delete (0000)
00084F70 00e0:
	_create_initial_device_groups (0000)
00085050 0020:
	_devices_initialize_for_new_map (0000)
00085070 0090:
	_device_delete (0000)
00085100 02e0:
	_device_update (0000)
000853E0 01b0:
	_device_render_debug (0000)
00085590 0120:
	_device_group_set_desired_value (0000)
000856B0 0040:
	_device_set_actual_position (0000)
000856F0 0120:
	_device_add_scenario_information (0000)
00085810 0080:
	_device_frontfacing (0000)
00085890 0040:
	_device_set_desired_position (0000)
000858D0 0050:
	_device_set_power (0000)
00259660 0013:
	??_C@_0BD@NKDNFDBG@device_groups_data?$AA@ (0000)
00259674 0021:
	??_C@_0CB@OENHPILN@c?3?2halo?2SOURCE?2devices?2devices?4c@ (0000)
00259698 000e:
	??_C@_0O@ICMOFGNG@device?5groups?$AA@ (0000)
002596A8 001b:
	??_C@_0BL@ILKEPPAG@no?5more?5free?5device?5groups?$AA@ (0000)
002596C4 001d:
	??_C@_0BN@DNCPCHGG@new_group_index?$DN?$DNgroup_index?$AA@ (0000)
002596E4 0019:
	??_C@_0BJ@GNCMHNPF@?$HMnposition?5?$CF?42f?1vel?5?$CF?42f?$AA@ (0000)
00259700 0019:
	??_C@_0BJ@JFHLBPID@?5?$CIgroup?5?$CFd?5desired?5?$CF?42f?$CJ?$AA@ (0000)
0025971C 0014:
	??_C@_0BE@JLADPBDO@power?5?$CF?42f?1vel?5?$CF?42f?$AA@ (0000)
*/

/* ---------- headers */

#include "cseries/cseries.h"
#include "devices.h"
#include "device_controls.h"
#include "device_definitions.h"
#include "device_machines.h"
#include "cache/cache_files.h"
#include "effects/effect_definitions.h"
#include "effects/effects.h"
#include "memory/data.h"
#include "models/model_animation_definitions.h"
#include "render/render_debug.h"
#include "saved games/game_state.h"
#include "scenario/scenario.h"
#include "scenario/scenario_definitions.h"
#include "sound/game_sound.h"
#include "sound/sound_definitions.h"
#include "network_coop.h" /* port: port/linux/game/network_coop.c */
#include "game/game_allegiance.h"
#include "halo_sim.h" /* port: port/linux/game/halo_sim.c */
#include "game/game.h" /* port: (delta time: game_time_step_scale) */
#include "delta_time.h" /* port: port/linux/game/delta_time.c */

/* ---------- constants */

enum
{
	_device_position_reversed_bit = 0,
	_device_not_usable_bit = 1,
	_device_position_changed_bit = 2,
	_device_group_can_change_only_once_bit = 0,
	_device_group_changed_once_bit = 1,
	_device_group_runtime_bit = 2,
	_scenario_device_group_can_change_only_once_bit = 0,
};

/* port: the group flags network_coop.c syncs */
#define DEVICE_GROUP_NETWORK_FLAGS \
	(FLAG(_device_group_can_change_only_once_bit) | FLAG(_device_group_changed_once_bit))

enum
{
	_device_function_none = 0,
	_device_function_power,
	_device_function_change_in_power,
	_device_function_position,
	_device_function_change_in_position,
	_device_function_locked,
	_device_function_delay,
	NUMBER_OF_DEVICE_FUNCTION_MODES,
};

enum
{
	_device_animation_position = 0,
	_device_animation_power,
	NUMBER_OF_DEVICE_ANIMATIONS,
};

/* ---------- macros */

/* ---------- structures */

struct device_group_datum
{
	short identifier;
	word flags;
	real actual_value;
};

struct scenario_device_group
{
	char name[32];
	real initial_value;
	unsigned long flags;
	long unused[3];
};

struct animation_graph_device_animations
{
	long unused[21];
	struct tag_block animations;
};

typedef char device_group_datum_size_assert[
	sizeof(struct device_group_datum) == 0x8 ? 1 : -1];
typedef char device_group_datum_actual_value_offset_assert[
	offsetof(struct device_group_datum, actual_value) == 0x4 ? 1 : -1];
typedef char scenario_device_group_size_assert[
	sizeof(struct scenario_device_group) == 0x34 ? 1 : -1];
typedef char scenario_device_group_initial_value_offset_assert[
	offsetof(struct scenario_device_group, initial_value) == 0x20 ? 1 : -1];
typedef char scenario_device_group_flags_offset_assert[
	offsetof(struct scenario_device_group, flags) == 0x24 ? 1 : -1];
typedef char scenario_device_groups_offset_assert[
	offsetof(struct scenario, device_groups) == 0x288 ? 1 : -1];
typedef char animation_graph_device_animations_size_assert[
	sizeof(struct animation_graph_device_animations) == 0x60 ? 1 : -1];
typedef char animation_graph_device_animations_indices_offset_assert[
	offsetof(struct animation_graph_device_animations, animations) == 0x54 ? 1 : -1];
typedef char animation_graph_device_animations_offset_assert[
	offsetof(struct animation_graph, device_animations) == 0x30 ? 1 : -1];
typedef char animation_graph_animations_offset_assert[
	offsetof(struct animation_graph, animations) == 0x74 ? 1 : -1];
typedef char device_animation_size_assert[
	sizeof(struct animation) == 0xB4 ? 1 : -1];
typedef char device_animation_frame_count_offset_assert[
	offsetof(struct animation, frame_count) == 0x22 ? 1 : -1];

/* ---------- prototypes */

void device_group_set_actual_value(
	short group_index,
	real actual_value);
static boolean device_group_change(
	short group_index,
	real desired_value);
static short device_group_new(
	real initial_value,
	unsigned long flags);
static void create_initial_device_groups(
	void);
static void device_group_delete(
	short group_index);

/* ---------- globals */

/* ---------- public code */

void devices_initialize(
	void)
{
	device_groups_data = game_state_data_new(
		"device groups",
		1024,
		sizeof(struct device_group_datum));
	match_assert(
		"c:\\halo\\SOURCE\\devices\\devices.c",
		72,
		device_groups_data);

	return;
}

void devices_initialize_for_new_map(
	void)
{
	data_make_valid(device_groups_data);
	create_initial_device_groups();

	return;
}

void device_delete(
	long device_index)
{
	struct device_datum *device;

	device = device_get(device_index);
	device_group_delete(device->device.power_group_index);
	device_group_delete(device->device.position_group_index);

	return;
}

void devices_dispose(
	void)
{
	return;
}

void devices_dispose_from_old_map(
	void)
{
	data_make_invalid(device_groups_data);

	return;
}

boolean device_new(
	long device_index)
{
	struct device_datum *device;

	device = device_get(device_index);
	device_definition_get(device->definition_index);
	device->device.position_group_index = NONE;
	device->device.power_group_index = NONE;
	device->object.flags |= FLAG(_object_shadowless_bit);

	return TRUE;
}

void device_export_function_values(
	long device_index)
{
	short i;
	struct device_datum *device = device_get(device_index);
	struct device_definition *definition = device_definition_get(device->definition_index);

	for (i = 0; i < NUMBEROF(device->object.incoming_function_values); ++i)
	{
		if (definition->device.function_modes[i] != _device_function_none)
		{
			real value = 0.0f;

			switch (definition->device.function_modes[i])
			{
			case _device_function_power:
				value = device->device.power;
				break;
			case _device_function_change_in_power:
				if (device->device.power_velocity != 0.0f)
				{
					value = fabs(device->device.power_velocity) / definition->device.runtime_maximum_power_velocity;
				}
				break;
			case _device_function_position:
				value = device->device.position;
				break;
			case _device_function_change_in_position:
				if (device->device.position_velocity != 0.0f)
				{
					value = fabs(device->device.position_velocity) / definition->device.runtime_maximum_powered_position_velocity;
				}
				break;
			case _device_function_locked:
				if (device->device.power == 0.0f)
				{
					value = 1.0f;
				}
				if (device->object.type == _object_type_machine && device->device.position_group_index != NONE)
				{
					struct machine_datum *machine = machine_get(device_index);
					struct device_group_datum *group = datum_get(device_groups_data, machine->device.position_group_index);

					if (TEST_FLAG(machine->machine.flags, _machine_does_not_operate_automatically_bit) ||
						TEST_FLAG(machine->machine.flags, _machine_one_sided_bit))
					{
						value = 1.0f;
					}
					if (TEST_FLAG(group->flags, _device_group_can_change_only_once_bit) &&
						TEST_FLAG(group->flags, _device_group_changed_once_bit))
					{
						value = 1.0f;
					}
					if (machine->device.position == 1.0f ||
						TEST_FLAG(machine->machine.flags, _machine_never_appears_locked_bit))
					{
						value = 0.0f;
					}
				}
				break;
			case _device_function_delay:
				if (definition->device.runtime_delay_ticks <= 0.0f ||
					device->device.delay_ticks == definition->device.runtime_delay_ticks)
				{
					value = 0.0f;
				}
				else
				{
					value = device->device.delay_ticks / definition->device.runtime_delay_ticks;
				}
				break;
			}
			device->object.incoming_function_values[i] = value;
		}
	}

	return;
}

void device_preprocess_node_orientations(
	long device_index,
	struct real_orientation *node_orientations)
{
	struct device_datum *device = device_get(device_index);
	struct device_definition *definition = device_definition_get(device->definition_index);
	struct animation_graph *graph = animation_graph_definition_get(
		definition->object.animation_graph.index);

	if (graph->device_animations.count != 0)
	{
		struct animation_graph_device_animations *device_animations = TAG_BLOCK_GET_ELEMENT(
			&graph->device_animations,
			0,
			struct animation_graph_device_animations);

		if (device_animations != NULL)
		{
			if (device_animations->animations.count > _device_animation_position)
			{
				short animation_index = animation_graph_animation_index_get(
					&device_animations->animations)[_device_animation_position].animation_index;

				/* port: an animation the graph has (a map's index) */
				if (VALID_INDEX(animation_index, graph->animations.count))
				{
					struct animation *animation = TAG_BLOCK_GET_ELEMENT(
						&graph->animations,
						animation_index,
						struct animation);
					real position = TEST_FLAG(device->device.flags, _device_position_reversed_bit)
						? 1.0f - device->device.position
						: device->device.position;
					real frame_index = position *
						(TEST_FLAG(definition->device.flags, _device_position_loops_bit)
							? (real)animation->frame_count
							: (real)(animation->frame_count - 1));

					if (TEST_FLAG(definition->device.flags, _device_position_animation_not_interpolated_bit))
					{
						overlay_animation_apply(animation, (short)frame_index, node_orientations);
					}
					else
					{
						overlay_animation_apply_continuous(animation, frame_index, node_orientations);
					}
				}
			}

			if (device_animations->animations.count > _device_animation_power)
			{
				short animation_index = animation_graph_animation_index_get(
					&device_animations->animations)[_device_animation_power].animation_index;

				/* port: an animation the graph has (a map's index) */
				if (VALID_INDEX(animation_index, graph->animations.count))
				{
					struct animation *animation = TAG_BLOCK_GET_ELEMENT(
						&graph->animations,
						animation_index,
						struct animation);

					overlay_animation_apply_continuous(
						animation,
						animation->frame_count * device->device.power,
						node_orientations);
				}
			}
		}
	}

	return;
}

long device_call(long device_index, long kind, long object_index, long a, long b, real const *f);

static boolean device_update_internal(
	long device_index)
{
	struct device_datum *device = device_get(device_index);
	struct device_definition *definition = device_definition_get(device->definition_index);
	boolean changed = FALSE;

	if (device->device.power_group_index != NONE)
	{
		struct device_group_datum *group = datum_get(
			device_groups_data,
			device->device.power_group_index);

		if (group->actual_value != device->device.power ||
			device->device.power_velocity != 0.0f)
		{
			real old_power = device->device.power;

			if (!accelerate_to_position(
				&device->device.power,
				&device->device.power_velocity,
				group->actual_value,
				definition->device.runtime_maximum_power_acceleration,
				definition->device.runtime_maximum_power_velocity,
				0.0f,
				1.0f,
				FALSE))
			{
				changed = TRUE;
			}

			if (old_power != device->device.power)
				device->device.flags |= FLAG(_device_position_changed_bit);
		}
	}

	if (device->device.position_group_index != NONE)
	{
		struct device_group_datum *group = datum_get(
			device_groups_data,
			device->device.position_group_index);

		if (group->actual_value != device->device.position ||
			device->device.position_velocity != 0.0f)
		{
			real maximum_acceleration =
				(1.0f - device->device.power) * definition->device.runtime_maximum_depowered_position_acceleration +
				device->device.power * definition->device.runtime_maximum_powered_position_acceleration;
			real maximum_velocity =
				(1.0f - device->device.power) * definition->device.runtime_maximum_depowered_position_velocity +
				device->device.power * definition->device.runtime_maximum_powered_position_velocity;
			boolean moving_forward = device->device.position_velocity > 0.0f;

			if (!(device->device.delay_ticks >= definition->device.runtime_delay_ticks) &&
				device->device.position == 0.0f &&
				!(group->actual_value < device->device.position))
			{
				if (++device->device.delay_ticks == 1)
				{
					device_call(device_index, _device_call_effect, device_index, definition->device.delay_effect.index, 0,
						NULL);
				}
			}
			else
			{
				real old_velocity = device->device.position_velocity;
				real old_position = device->device.position;

				if (fabs(device->device.position_velocity) > maximum_velocity)
				{
					device->device.position_velocity = moving_forward
						? maximum_velocity : -maximum_velocity;
				}

				if (accelerate_to_position(
					&device->device.position,
					&device->device.position_velocity,
					group->actual_value,
					maximum_acceleration,
					maximum_velocity,
					0.0f,
					1.0f,
					TEST_FLAG(definition->device.flags, _device_position_loops_bit)))
				{
					long effect_index = moving_forward
						? definition->device.positive_stop_effect.index
						: definition->device.negative_stop_effect.index;

					device_call(device_index, _device_call_effect, device_index, effect_index, 0, NULL);
				}
				else
				{
					if (device->device.position_velocity != 0.0f &&
						old_velocity * device->device.position_velocity <= 0.0f)
					{
						long effect_index = device->device.position_velocity > old_velocity
							? definition->device.positive_start_effect.index
							: definition->device.negative_start_effect.index;

						device_call(device_index, _device_call_effect, device_index, effect_index, 0, NULL);
					}
					changed = TRUE;
				}

				if (old_position != device->device.position)
					device->device.flags |= FLAG(_device_position_changed_bit);
			}
		}
		else
		{
			device->device.delay_ticks = 0;
		}
	}

	return changed;
}

real device_get_position(
	long device_index)
{
	if (device_index != NONE)
	{
		struct device_datum *device = device_get(device_index);

		return device->device.position;
	}

	return 0.0f;
}

real device_get_power(
	long device_index)
{
	if (device_index != NONE)
	{
		struct device_datum *device = device_get(device_index);

		return device->device.power;
	}

	return 0.0f;
}

void device_set_never_appears_locked(
	long device_index,
	boolean never_appears_locked)
{
	if (device_index != NONE)
	{
		struct machine_datum *machine = machine_try_and_get(device_index);

		if (machine != NULL)
		{
			if (never_appears_locked)
			{
				machine->machine.flags |= FLAG(_machine_never_appears_locked_bit);
			}
			else
			{
				machine->machine.flags &= ~FLAG(_machine_never_appears_locked_bit);
			}
		}
	}

	return;
}

void device_group_set_actual_value(
	short group_index,
	real actual_value)
{
	struct device_group_datum *group;
	struct device_datum *device;
	struct object_iterator iterator;

	if (actual_value < 0.0f)
		actual_value = 0.0f;
	else if (actual_value > 1.0f)
		actual_value = 1.0f;

	group = datum_get(device_groups_data, group_index);
	group->actual_value = actual_value;
	network_coop_note_device_snap(group_index);

	object_iterator_new(&iterator, _object_mask_device, 0);
	while ((device = object_iterator_next(&iterator)) != NULL)
	{
		if (device->device.power_group_index == group_index)
		{
			device->device.flags |= FLAG(_device_position_changed_bit);
			device->device.power = actual_value;
			device->device.power_velocity = 0.0f;
		}

		if (device->device.position_group_index == group_index)
		{
			device->device.flags |= FLAG(_device_position_changed_bit);
			device->device.position = actual_value;
			device->device.position_velocity = 0.0f;
		}
	}

	return;
}

void device_render_debug(
	long device_index)
{
	struct device_datum *device = device_get(device_index);

	if (debug_objects_devices)
	{
		char string[512];
		real_point3d origin;

		csstrcpy(string, "");
		sprintf(
			string+csstrlen(string),
			"power %.2f/vel %.2f",
			device->device.power,
			device->device.power_velocity);
		if (device->device.power_group_index != NONE)
		{
			struct device_group_datum *group = datum_get(
				device_groups_data,
				device->device.power_group_index);

			sprintf(
				string+csstrlen(string),
				" (group %d desired %.2f)",
				DATUM_INDEX_TO_ABSOLUTE_INDEX(device->device.power_group_index),
				group->actual_value);
		}

		sprintf(
			string+csstrlen(string),
			"|nposition %.2f/vel %.2f",
			device->device.position,
			device->device.position_velocity);
		if (device->device.position_group_index != NONE)
		{
			struct device_group_datum *group = datum_get(
				device_groups_data,
				device->device.position_group_index);

			sprintf(
				string+csstrlen(string),
				" (group %d desired %.2f)",
				DATUM_INDEX_TO_ABSOLUTE_INDEX(device->device.position_group_index),
				group->actual_value);
		}

		object_get_origin(device_index, &origin);
		/* Preserve January's inline schedule without owning point_from_line3d here. */
		origin.x = global_up3d->i*0.4f + origin.x;
		origin.y = global_up3d->j*0.4f + origin.y;
		origin.z = global_up3d->k*0.4f + origin.z;
		render_debug_string_at_point(FALSE, &origin, string, global_real_argb_white);
	}

	return;
}

boolean device_group_set_desired_value(
	short group_index,
	real desired_value)
{
	/* port: on a co-op client only the host moves devices (network_coop.c) */
	if (network_coop_devices_remote())
		return FALSE;

	return device_group_change(group_index, desired_value);
}

/* port: reads a group for network_coop.c; FALSE if it doesn't exist */
boolean device_group_network_get(
	short group_index,
	real *value,
	word *flags,
	boolean *runtime)
{
	struct device_group_datum *group = group_index != NONE ? datum_try_and_get(device_groups_data, group_index) : NULL;

	if (!group)
		return FALSE;
	*value = group->actual_value;
	*flags = group->flags & DEVICE_GROUP_NETWORK_FLAGS;
	*runtime = TEST_FLAG(group->flags, _device_group_runtime_bit);

	return TRUE;
}

/* port: the flags a group's network state carries and its runtime bit, for
co-op's Rust port (network_coop.c's host_send_device_groups) */
void device_group_network_masks(
	word *network_flags,
	short *runtime_bit)
{
	*network_flags = DEVICE_GROUP_NETWORK_FLAGS;
	*runtime_bit = _device_group_runtime_bit;
}

/* port: a co-op client applies the host's group state. snap jumps the
devices to the value; otherwise they move there as usual. */
void device_group_network_set(
	short group_index,
	real value,
	word flags,
	boolean snap)
{
	struct device_group_datum *group = group_index != NONE ? datum_try_and_get(device_groups_data, group_index) : NULL;

	if (!group)
		return;
	if (snap)
		device_group_set_actual_value(group_index, value);
	else
	{
		group->flags &= ~FLAG(_device_group_changed_once_bit);
		device_group_change(group_index, value);
	}
	group->flags = (word)((group->flags & ~DEVICE_GROUP_NETWORK_FLAGS) | (flags & DEVICE_GROUP_NETWORK_FLAGS));
}

void device_port_set_state(
	long device_index,
	real power,
	boolean move_to_position,
	real position)
{
	struct device_datum *device = device_get(device_index);

	device->device.power = PIN(power, 0.0f, 1.0f);
	if (move_to_position)
	{
		device->device.position = PIN(position, 0.0f, 1.0f);
		device->device.position_velocity = 0.0f;
		device->device.flags |= FLAG(_device_position_changed_bit);
	}
}

static boolean device_group_change(
	short group_index,
	real desired_value)
{
	boolean changed = FALSE;

	if (desired_value < 0.0f)
		desired_value = 0.0f;
	else if (desired_value > 1.0f)
		desired_value = 1.0f;

	if (group_index != NONE)
	{
		struct device_group_datum *group = datum_get(device_groups_data, group_index);

		if (group->actual_value != desired_value &&
			(!TEST_FLAG(group->flags, _device_group_can_change_only_once_bit) ||
				!TEST_FLAG(group->flags, _device_group_changed_once_bit)))
		{
			struct object_iterator iterator;
			struct device_datum *device;

			group->actual_value = desired_value;
			group->flags |= FLAG(_device_group_changed_once_bit);
			changed = TRUE;

			object_iterator_new(&iterator, _object_mask_device, 0);
			while ((device = object_iterator_next(&iterator)) != NULL)
			{
				struct device_definition *definition =
					device_definition_get(device->definition_index);

				if (device->device.power_group_index == group_index)
				{
					long effect_index = desired_value > 0.0f
						? definition->device.repowered_effect.index
						: definition->device.depowered_effect.index;

					device_effect_new(iterator.index, effect_index);
				}
			}
		}
	}

	return changed;
}

void device_one_sided_set(
	long device_index,
	boolean one_sided)
{
	struct machine_datum *machine = machine_try_and_get(device_index);

	if (machine != NULL)
	{
		if (one_sided)
		{
			machine->machine.flags |= FLAG(_machine_one_sided_bit);
		}
		else
		{
			machine->machine.flags &= ~FLAG(_machine_one_sided_bit);
		}
	}

	return;
}

real device_group_get_value(
	short group_index)
{
	struct device_group_datum *group;

	group = datum_get(device_groups_data, group_index);

	return group->actual_value;
}

void device_group_change_only_once_more_set(
	long group_index,
	boolean change_only_once_more)
{
	if (group_index != NONE)
	{
		struct device_group_datum *group;

		group = datum_get(device_groups_data, group_index);
		if (change_only_once_more)
		{
			group->flags |= FLAG(_device_group_can_change_only_once_bit);
		}
		else
		{
			group->flags &= ~FLAG(_device_group_can_change_only_once_bit);
		}

		group->flags &= ~FLAG(_device_group_changed_once_bit);
	}

	return;
}

void device_operates_automatically_set(
	long device_index,
	boolean operates_automatically)
{
	struct machine_datum *machine = machine_try_and_get(device_index);

	if (machine != NULL)
	{
		SET_FLAG(
			machine->machine.flags,
			_machine_does_not_operate_automatically_bit,
			!operates_automatically);
	}

	return;
}

void device_touched(
	long device_index,
	long unit_index)
{
	struct device_datum *device = device_get(device_index);

	switch (device->object.type)
	{
		case _object_type_machine:
			machine_bumped(device_index, unit_index);
			break;

		case _object_type_control:
			control_touched(device_index, unit_index);
			break;
	}

	return;
}

boolean device_can_change_position(
	long device_index)
{
	struct device_datum *device = device_get(device_index);
	boolean can_change = FALSE;

	if (device->device.position_group_index != NONE)
	{
		struct device_group_datum *position_group = datum_get(
			device_groups_data,
			device->device.position_group_index);
		struct device_group_datum *power_group = datum_get(
			device_groups_data,
			device->device.power_group_index);

		can_change = TRUE;
		if (TEST_FLAG(position_group->flags, _device_group_can_change_only_once_bit) &&
			TEST_FLAG(position_group->flags, _device_group_changed_once_bit))
		{
			can_change = FALSE;
		}
		if (TEST_FLAG(device->device.flags, _device_not_usable_bit))
		{
			can_change = FALSE;
		}
		if (power_group->actual_value != 1.0f)
		{
			can_change = FALSE;
		}
	}

	return can_change;
}

void device_effect_new(
	long device_index,
	long effect_index)
{
	if (effect_index != NONE)
	{
		struct device_datum *device = device_get(device_index);
		long group_tag = tag_get_group_tag(effect_index);

		if (group_tag != EFFECT_DEFINITION_TAG)
		{
			match_dassert(
				"c:\\halo\\SOURCE\\devices\\devices.c",
				761,
				group_tag == SOUND_DEFINITION_TAG,
				NULL);

			if (group_tag == SOUND_DEFINITION_TAG)
			{
				object_impulse_sound_new(
					device_index,
					effect_index,
					NONE,
					global_origin3d,
					global_forward3d,
					1.0f);
			}
		}
		else
		{
			effect_new_from_object(
				effect_index,
				device_index,
				device_index,
				NONE,
				device->device.position,
				device->device.power,
				NULL,
				NULL);
		}
	}

	return;
}

void device_set_actual_position(
	long device_index,
	real position)
{
	if (device_index != NONE)
	{
		struct device_datum *device = device_get(device_index);

		if (device->device.position_group_index != NONE)
		{
			device_group_set_actual_value(
				device->device.position_group_index,
				position);
		}
	}

	return;
}

boolean device_set_desired_position(
	long device_index,
	real position)
{
	if (device_index != NONE)
	{
		struct device_datum *device = device_get(device_index);

		if (device->device.position_group_index != NONE)
		{
			return device_group_set_desired_value(
				device->device.position_group_index,
				position);
		}
	}

	return FALSE;
}

void device_set_power(
	long device_index,
	real power)
{
	if (device_index != NONE)
	{
		struct device_datum *device = device_get(device_index);

		device->device.flags |= FLAG(_device_position_changed_bit);
		device->device.power = power;
		device_group_set_desired_value(device->device.power_group_index, power);
	}

	return;
}

void device_add_scenario_information(
	long device_index,
	struct scenario_device_datum *scenario_device)
{
	struct device_datum *device = device_get(device_index);

	device_definition_get(device->definition_index);
	device->device.power_group_index = scenario_device->power_group_index != NONE
		? scenario_device->power_group_index
		: device_group_new(
			TEST_FLAG(scenario_device->flags, _scenario_device_initially_off_bit) ? 0.0f : 1.0f,
			FLAG(_device_group_runtime_bit));
	device->device.position_group_index = scenario_device->position_group_index != NONE
		? scenario_device->position_group_index
		: device_group_new(
			TEST_FLAG(scenario_device->flags, _scenario_device_initially_open_bit) ? 1.0f : 0.0f,
			FLAG(_device_group_runtime_bit) |
			(TEST_FLAG(scenario_device->flags, _scenario_device_changes_only_once_bit)
				? FLAG(_device_group_can_change_only_once_bit) : 0));

	{
		struct device_group_datum *group = datum_get(
			device_groups_data,
			device->device.power_group_index);

		device->device.power = group->actual_value;
	}
	{
		struct device_group_datum *group = datum_get(
			device_groups_data,
			device->device.position_group_index);

		device->device.position = group->actual_value;
	}

	/* January revalidates both assigned groups after copying their values. */
	datum_get(device_groups_data, device->device.power_group_index);
	datum_get(device_groups_data, device->device.position_group_index);

	if (TEST_FLAG(scenario_device->flags, _scenario_device_position_reversed_bit))
		device->device.flags |= FLAG(_device_position_reversed_bit);
	if (TEST_FLAG(scenario_device->flags, _scenario_device_not_usable_bit))
		device->device.flags |= FLAG(_device_not_usable_bit);

	return;
}

boolean device_frontfacing(
	long device_index,
	real_point3d const *position,
	real_vector3d const *facing)
{
	struct control_datum *control = control_try_and_get(device_index);
	struct object_marker front_marker;
	boolean frontfacing = TRUE;

	if (control != NULL &&
		!TEST_FLAG(control->control.flags, _control_usable_from_both_sides_bit) &&
		object_get_marker_by_name(device_index, "front", &front_marker, 1) == 1)
	{
		real facing_dot_front = dot_product3d(facing, &front_marker.matrix.forward);

		frontfacing = !(facing_dot_front > 0.0f);
	}

	return frontfacing;
}

/* ---------- private code */

static short device_group_new(
	real initial_value,
	unsigned long flags)
{
	short group_index = datum_new(device_groups_data);

	if (group_index != NONE)
	{
		struct device_group_datum *group = datum_get(device_groups_data, group_index);

		group->actual_value = initial_value;
		group->flags = flags;
	}
	else
	{
		match_vassert(
			"c:\\halo\\SOURCE\\devices\\devices.c",
			0x311,
			FALSE,
			"no more free device groups");
	}

	return group_index;
}

static void create_initial_device_groups(
	void)
{
	struct scenario *scenario = global_scenario_get();
	short group_index;

	/* port: no more groups than device_groups_data holds (a map's count, which
	the short counter would never reach; retail has up to 26) */
	for (group_index = 0; group_index < MIN(scenario->device_groups.count, device_groups_data->maximum_count); group_index++)
	{
		struct scenario_device_group *definition = TAG_BLOCK_GET_ELEMENT(
			&scenario->device_groups,
			group_index,
			struct scenario_device_group);
		word flags = 0;
		short new_group_index;

		if (TEST_FLAG(definition->flags, _scenario_device_group_can_change_only_once_bit))
			flags |= FLAG(_device_group_can_change_only_once_bit);
		new_group_index = device_group_new(definition->initial_value, flags);
		match_assert(
			"c:\\halo\\SOURCE\\devices\\devices.c",
			0x339,
			new_group_index==group_index);
	}

	return;
}

static void device_group_delete(
	short group_index)
{
	if (group_index != NONE)
	{
		struct device_group_datum *group;

		group = datum_get(device_groups_data, group_index);
		if (TEST_FLAG(group->flags, _device_group_runtime_bit))
			datum_delete(device_groups_data, group_index);
	}

	return;
}

/* ---------- port: device updates' Rust port (halo_sim.c) */

static boolean device_update_dispatch(
	long device_index)
{
	boolean changed;

	/* the Rust port's in place of the game's, or (in check mode) the state
	it is checked from */
	if (halo_sim_device_update(device_index, 0, &changed))
		return changed;
	changed = device_update_internal(device_index);
	halo_sim_device_update_check(device_index, 0, changed);

	return changed;
}

/* delta time (port/linux/game/delta_time.h): with the devices system
continuous a device's position moves every step: between ticks it goes the
way of its next tick's ramp, the ramp's own (accelerate_to_position, from the
tick's position and velocity toward the group's value) found ahead and taken
by the step's share of the tick (device_movement_step), and the tick's update
starts again from the tick's place and runs whole, as the old game's: its
place at every tick is the old game's, its stops and starts, the delay's and
a door's counts, a door's look for who comes near, the power's ramp and the
effects on the tick alone. Between ticks an elevator carries what rides it
and a platform turns by the step's share (machine_update, device_machines.c),
and the pose is made again; the device is drawn from it (render_
interpolation.c). A ramp the tick changes (a door that a biped near it opens)
starts on the tick, as in the old game. */

/* the tick's place and velocity of each device, by absolute index: noted at
the end of a tick (device_tick_end) for the object it was noted for and the
tick that follows (`time`, the game time then); a note for another object or
another tick (a slot used again, a map loaded, a revert, a device that was not
updated) is not used. Playtest of 3 December 2026: the note had neither, and
was put back in the device's own update, after the tick's scripts: a door a
script set open at once (device_set_position_immediate) and unpowered in the
same tick was put back closed, where without power it stayed (a10's airlock),
and a note left from a slot's earlier object closed others. */
static struct
{
	long object_index;
	long time;
	real position;
	real velocity;
} device_tick_state[MAXIMUM_OBJECTS_PER_MAP];

/* (1 while the animation's ahead copy is made, at the end of the tick
before its count goes up: device_animation_ahead) */
static long device_tick_note_ahead = 0;

/* the note of a device for the tick about to run or the steps before it
(NULL: none) */
static void *device_tick_note(
	long device_index)
{
	long absolute_index = DATUM_INDEX_TO_ABSOLUTE_INDEX(device_index);

	if (absolute_index < 0 || absolute_index >= MAXIMUM_OBJECTS_PER_MAP ||
		device_tick_state[absolute_index].object_index != device_index ||
		device_tick_state[absolute_index].time != game_time_get() + device_tick_note_ahead)
	{
		return NULL;
	}
	return &device_tick_state[absolute_index];
}

/* a continuous device at the start of the tick, before anything of the tick
(delta_time.c's delta_time_objects_tick_begin): put back where the last tick
left it, from wherever the steps since have drawn it; whatever the tick then
does to it (a script, a group set, its update) stands */
void device_tick_begin(
	long device_index)
{
	long absolute_index = DATUM_INDEX_TO_ABSOLUTE_INDEX(device_index);
	struct device_datum *device = device_get(device_index);

	if (device_tick_note(device_index))
	{
		device->device.position = device_tick_state[absolute_index].position;
		device->device.position_velocity = device_tick_state[absolute_index].velocity;
	}
}

/* and its place noted at the end of the tick (delta_time_objects_tick_end) */
void device_tick_end(
	long device_index)
{
	long absolute_index = DATUM_INDEX_TO_ABSOLUTE_INDEX(device_index);
	struct device_datum *device = device_get(device_index);

	if (absolute_index >= 0 && absolute_index < MAXIMUM_OBJECTS_PER_MAP)
	{
		device_tick_state[absolute_index].object_index = device_index;
		/* (the tick's count goes up after it: game_time.c) */
		device_tick_state[absolute_index].time = game_time_get() + 1;
		device_tick_state[absolute_index].position = device->device.position;
		device_tick_state[absolute_index].velocity = device->device.position_velocity;
	}
}

/* the place the next tick's ramp takes a device to from its note (the ramp
device_update_internal makes, with the tick's power and group value: a door's
delay counted and its power ramp on the tick, as the tick's), in *position
from the note's place; FALSE with no note or no group */
static boolean device_next_ramp_position(
	long device_index,
	real *position)
{
	long absolute_index = DATUM_INDEX_TO_ABSOLUTE_INDEX(device_index);
	struct device_datum *device = device_get(device_index);
	struct device_definition *definition;
	struct device_group_datum *group;
	real velocity;

	if (!device_tick_note(device_index) || device->device.position_group_index == NONE)
		return FALSE;
	definition = device_definition_get(device->definition_index);
	group = datum_get(device_groups_data, device->device.position_group_index);
	*position = device_tick_state[absolute_index].position;
	velocity = device_tick_state[absolute_index].velocity;
	if ((group->actual_value != *position || velocity != 0.0f) &&
		!(!(device->device.delay_ticks >= definition->device.runtime_delay_ticks) &&
		*position == 0.0f && !(group->actual_value < *position)))
	{
		real maximum_acceleration =
			(1.0f - device->device.power) * definition->device.runtime_maximum_depowered_position_acceleration +
			device->device.power * definition->device.runtime_maximum_powered_position_acceleration;
		real maximum_velocity =
			(1.0f - device->device.power) * definition->device.runtime_maximum_depowered_position_velocity +
			device->device.power * definition->device.runtime_maximum_powered_position_velocity;

		if (fabs(velocity) > maximum_velocity)
			velocity = velocity > 0.0f ? maximum_velocity : -maximum_velocity;
		accelerate_to_position(position, &velocity, group->actual_value, maximum_acceleration, maximum_velocity,
			0.0f, 1.0f, TEST_FLAG(definition->device.flags, _device_position_loops_bit));
	}
	return TRUE;
}

boolean device_update(
	long device_index)
{
	struct delta_time_movement saved;
	boolean changed;

	if (!object_moves_continuously(device_index))
		return device_update_dispatch(device_index);
	saved = delta_time_movement_set(1.0f, 1);
	changed = device_update_dispatch(device_index);
	delta_time_movement_restore(saved);
	return changed;
}

/* port: (machine_update's, device_machines.c) */
boolean machine_update_dispatch(long machine_index);

/* port: (objects.c's: the pose made again between ticks) */
void object_movement_nodes(long object_index);

/* port: (delta time) each machine's last step's size (0: none yet, a whole
tick) and its position before and after that step, by absolute index: an
elevator's carrying (device_call) */
static struct
{
	real scale;
	real before;
	real after;
} device_step_last[MAXIMUM_OBJECTS_PER_MAP];

/* the share of the elevator node's motion over a machine's last step that
its motion over this one is (an elevator carries what rides it by the
former): its position's move this step over its move in the last, the node
following the position; 1 when this step and the last are whole ticks (the
old game), or outside delta time */
real device_step_ratio(
	long device_index)
{
	long absolute_index = DATUM_INDEX_TO_ABSOLUTE_INDEX(device_index);
	real scale = delta_time_movement_get().scale;
	real last;
	real moved_last;

	if (absolute_index < 0 || absolute_index >= MAXIMUM_OBJECTS_PER_MAP || !object_moves_continuously(device_index))
		return 1.0f;
	last = device_step_last[absolute_index].scale > 0.0f ? device_step_last[absolute_index].scale : 1.0f;
	if (scale == 1.0f && last == 1.0f)
		return 1.0f;
	moved_last = device_step_last[absolute_index].after - device_step_last[absolute_index].before;
	if (moved_last == 0.0f)
		return scale / last;
	return (device_get(device_index)->device.position - device_step_last[absolute_index].after) / moved_last;
}

void device_step_done(
	long device_index)
{
	long absolute_index = DATUM_INDEX_TO_ABSOLUTE_INDEX(device_index);

	if (absolute_index >= 0 && absolute_index < MAXIMUM_OBJECTS_PER_MAP)
	{
		device_step_last[absolute_index].scale = delta_time_movement_get().scale;
		device_step_last[absolute_index].before = device_step_last[absolute_index].after;
		device_step_last[absolute_index].after = device_get(device_index)->device.position;
	}
}

/* a step between ticks (delta_time.c's delta_time_objects_step): the
device's movement alone (above), its pose made again if it moved */
void device_movement_step(
	long device_index)
{
	struct device_datum *device;
	struct delta_time_movement saved;
	real old_position;
	real old_power;
	long absolute_index = DATUM_INDEX_TO_ABSOLUTE_INDEX(device_index);

	if (!object_moves_continuously(device_index))
		return;
	device = device_get(device_index);
	old_position = device->device.position;
	old_power = device->device.power;
	/* (the way of the next tick's ramp, from the tick's place: above) */
	if (device_tick_note(device_index))
	{
		real position = device_tick_state[absolute_index].position;
		real next = position;

		/* (a ramp at rest leaves the place as it stands: a platform's turn,
		machine_update's; a looping one's way the short way round) */
		if (device_next_ramp_position(device_index, &next) && next != position)
		{
			struct device_definition *definition = device_definition_get(device->definition_index);
			real way = next - position;

			if (TEST_FLAG(definition->device.flags, _device_position_loops_bit))
			{
				if (way > 0.5f)
					way -= 1.0f;
				else if (way < -0.5f)
					way += 1.0f;
			}
			position += way * game_time_step_phase();
			if (TEST_FLAG(definition->device.flags, _device_position_loops_bit))
			{
				if (position < 0.0f)
					position += 1.0f;
				else if (position >= 1.0f)
					position -= 1.0f;
			}
			device->device.position = position;
		}
	}
	saved = delta_time_movement_set(game_time_step_scale(), 0);
	if (object_get(device_index)->object.type == _object_type_machine)
	{
		/* (a platform sets its group's value to its place as it turns, which
		the next tick's ramp would take for where to go, moving it on from the
		steps' turn a whole tick more: a10's turning machine 1.65 times as fast
		at 144. The groups' values are the tick's: put back after the step) */
		short position_group_index = device->device.position_group_index;
		real position_group_value = 0.0f;

		if (position_group_index != NONE)
			position_group_value = ((struct device_group_datum *)datum_get(device_groups_data, position_group_index))->actual_value;
		machine_update_dispatch(device_index);
		device_step_done(device_index);
		if (position_group_index != NONE)
			((struct device_group_datum *)datum_get(device_groups_data, position_group_index))->actual_value = position_group_value;
	}
	delta_time_movement_restore(saved);
	device = device_get(device_index);
	if (device->device.position != old_position || device->device.power != old_power)
		object_movement_nodes(device_index);
}

/* the next tick's position of a continuous device, worked out from the
tick's note as the step does (above), set in the datum for the animation's
ahead copy (objects.c's object_animation_ahead_state, the datum put back
after): its drawn pose and functions blend to the next tick's, as they stand
between ticks. Playtest of 3 December 2026: the ahead copy kept the tick's
position, so a door's panels were drawn moving on the tick alone ("doors
that do open open at 30hz") */
void device_animation_ahead(
	long device_index)
{
	struct device_datum *device;
	struct device_definition *definition;
	long absolute_index = DATUM_INDEX_TO_ABSOLUTE_INDEX(device_index);
	real next;

	if (!object_moves_continuously(device_index))
		return;
	/* (made in the tick's render_interpolation_tick, before the tick's
	count goes up: game_time.c) */
	device_tick_note_ahead = 1;
	if (!device_tick_note(device_index))
	{
		device_tick_note_ahead = 0;
		return;
	}
	device = device_get(device_index);
	definition = device_definition_get(device->definition_index);
	next = device_tick_state[absolute_index].position;
	if (object_get(device_index)->object.type == _object_type_machine &&
		machine_definition_get(device->definition_index)->machine.type == 2 /* _machine_type_platform, device_machines.c */)
	{
		/* (machine_update's turn, a tick of it) */
		next += (1.0f - device->device.power) * definition->device.runtime_maximum_depowered_position_velocity +
			device->device.power * definition->device.runtime_maximum_powered_position_velocity;
		if (next >= 1.0f)
			next -= 1.0f;
	}
	else if (!device_next_ramp_position(device_index, &next))
	{
		device_tick_note_ahead = 0;
		return;
	}
	device_tick_note_ahead = 0;
	device->device.position = next;
}

/* a device's update's calls of the rest of the game, the game's and the
Rust port's (crates/halo_map's devices::call); `f` three reals */
long device_call(
	long device_index,
	long kind,
	long object_index,
	long a,
	long b,
	real const *f)
{
	static real const no_f[3] = { 0.f, 0.f, 0.f };
	long result = 0;

	if (!f)
		f = no_f;
	halo_sim_device_event_begin(device_index, kind, object_index, a, b, f);
	switch (kind)
	{
	case _device_call_effect:
		device_effect_new(object_index, a);
		break;

	case _device_call_set_group_actual:
		{
			struct device_group_datum *group = (struct device_group_datum *)datum_get(device_groups_data, a);

			group->actual_value = f[0];
		}
		break;

	case _device_call_team_is_enemy:
		result = game_team_is_enemy((short)a, (short)b);
		break;

	case _device_call_set_group_desired:
		result = device_group_set_desired_value((short)a, f[0]);
		break;

	case _device_call_translate:
		{
			real_point3d position;

			set_real_point3d(&position, f[0], f[1], f[2]);
			/* port: (delta time) an elevator carries what rides it by its
			node's motion over its last step, which a step of another size
			than that one (the step cut at a tick, the one after) takes its
			share of: the motion over this step */
			if (object_index != device_index)
			{
				real ratio = device_step_ratio(device_index);

				if (ratio != 1.0f)
				{
					struct object_datum *rider = object_get(object_index);

					position.x = rider->object.position.x + (position.x - rider->object.position.x) * ratio;
					position.y = rider->object.position.y + (position.y - rider->object.position.y) * ratio;
					position.z = rider->object.position.z + (position.z - rider->object.position.z) * ratio;
				}
			}
			object_translate(object_index, &position, NULL);
		}
		break;
	}
	halo_sim_device_event_end(device_index, result);

	return result;
}

/* the bipeds near a machine (objects_in_sphere's), recorded for the Rust
port's check */
short device_bipeds_in_sphere(
	long machine_index,
	struct location const *location,
	real_point3d const *center,
	real radius,
	long *object_indices,
	short maximum_count)
{
	short object_count = objects_in_sphere(
		_object_mask_biped,
		_object_mask_biped,
		location,
		center,
		radius,
		object_indices,
		maximum_count);

	halo_sim_device_bipeds_in_sphere(machine_index, location->cluster_index, center, radius, maximum_count, object_indices,
		object_count);
	return object_count;
}
