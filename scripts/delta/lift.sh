#!/bin/bash
# lift.sh <rate> <label>: Phase 2's lift scenario through run.sh on b40 (its AI erased): the
# level's BSP 11 is loaded at tick 1290 (the opening's Pelican is gone by then), the player is
# moved onto lift d (b40_lift1600, its platform up at 264.61,-710.59,70.36) at tick 1300, made invulnerable, and
# stands; at tick LIFT (1360) the lift's group is set to 1 and it carries the player down 16 units (about 180 ticks). Every
# step's bipeds and machines are traced (HALO_DELTA_TIME_TRACE_TYPES=81: a machine's position,
# velocity and elevator node); compare.py lift reads the lift's travel and the rider's height
# on it. Extra environment as run.sh's.
set -u
rate=${1:?rate}; label=${2:?label}
export TICKS=${TICKS:-1600}
export HS="(switch_bsp ${BSP:-11})" HS_TIME=1290
export TELEPORT=${TELEPORT:-264.61,-710.59,70.75,180} TELEPORT_TIME=1300
export TELEPORT_COMMAND="${TELEPORT_COMMAND-"(begin (object_cannot_take_damage (players)) (ai_erase_all))"}"
export HALO_SIM_HS_COMMAND_LATER="${LIFT_COMMAND:-(device_group_set lift_d_position 1)}" HALO_SIM_HS_COMMAND_LATER_TIME=${LIFT:-1360}
export EXTRA_ENV="HALO_DELTA_TIME_TRACE_TYPES=81 ${EXTRA_ENV:-}"
exec bash "$(dirname "$0")/run.sh" b40 "$rate" "$label"
