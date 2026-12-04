#!/bin/bash
# a10door.sh <rate> <label>: a10's scripted airlock door (playtest of 3 December 2026: "this
# scripted door did not open", a10 tick 9704). The level's mission_airlock_1 blows the door
# open with (device_set_power d 1) (device_set_position_immediate d 1) (device_set_power d 0)
# in one tick: the door jumps open and stays open without power. BSP 2 (a10c, the airlock's)
# is loaded and the player moved beside the door (-33.86,37.58,0.62) at tick 300
# (invulnerable, the AI erased), and the script's three calls are run at DOOR (400). Before
# the fix of 3 December 2026 the door stayed shut at any rate but 30 (opens at 401 on the old
# path); with BSP 0 left loaded the door is not updated and opened either way. LATER (default
# never) a second command. Every step's machines are traced
# (HALO_DELTA_TIME_TRACE_TYPES=80) and their drawn poses (HALO_DELTA_TIME_TRACE_POSES=80).
# compare.py device reads the door's travel; poses.py the share of its drawn motion on
# tick-crossing frames. Through the viewer (VIEWER=1) the opening's cinematic holds the camera:
# TELEPORT_COMMAND="(begin (switch_bsp 2) (cinematic_stop) (camera_control false) (fade_in 0 0 0 0)
# (unit_suspended (player0) false) (object_cannot_take_damage (players)) (ai_erase_all))" and
# SHOTS from viewer frame about 2560 (tick 400 near frame 2650 after the loading hold).
# Extra environment as run.sh's.
set -u
rate=${1:?rate}; label=${2:?label}
door=${DOOR_NAME:-airlock_1_door_1}
export TICKS=${TICKS:-800}
export TELEPORT=${TELEPORT:--33.86,37.58,0.62,94} TELEPORT_TIME=${TELEPORT_TIME:-300}
export TELEPORT_COMMAND="${TELEPORT_COMMAND-"(begin (switch_bsp 2) (object_cannot_take_damage (players)) (ai_erase_all))"}"
export HS="${DOOR_COMMAND:-(begin (device_set_power $door 1) (device_set_position_immediate $door 1) (device_set_power $door 0))}" HS_TIME=${DOOR:-400}
export HALO_SIM_HS_COMMAND_LATER="${LATER_COMMAND:-(sleep 0)}" HALO_SIM_HS_COMMAND_LATER_TIME=${LATER:-100000}
export EXTRA_ENV="HALO_DELTA_TIME_TRACE_TYPES=80 HALO_DELTA_TIME_TRACE_POSES=80 ${EXTRA_ENV:-}"
exec bash "$(dirname "$0")/run.sh" a10 "$rate" "$label"
