#!/bin/bash
# item.sh <rate> <label>: Phase 2's item scenario through run.sh on bloodgulch (no game engine, no
# AI): the player is moved to ITEM_XY,ITEM_Z (default 61.3,-65.6,1.75, its spawn) at tick 40 with a weapon
# in its hands (WEAPON, default the assault rifle), and killed at tick KILL (default 100): what it
# held and carried (its weapons, its grenades) drops, falls and bounces to rest. Every step's items
# are traced (HALO_DELTA_TIME_TRACE_TYPES=1c: weapons, equipment, garbage); compare.py item reads
# each free item's rest place and settle time. Extra environment as run.sh's.
set -u
rate=${1:?rate}; label=${2:?label}
export TICKS=${TICKS:-400}
export TELEPORT=${ITEM_XY:-61.3,-65.6},${ITEM_Z:-1.75},180 TELEPORT_TIME=40 TELEPORT_COMMAND=""
export WEAPON="${WEAPON:-weapons\\assault rifle\\assault rifle}"
export HS="(unit_kill (unit (list_get (players) 0)))" HS_TIME=${KILL:-100}
export TEST_INPUT="move:yaw@30:31=180,180"
export EXTRA_ENV="HALO_DELTA_TIME_TRACE_TYPES=1c ${EXTRA_ENV:-}"
exec bash "$(dirname "$0")/run.sh" bloodgulch "$rate" "$label"
