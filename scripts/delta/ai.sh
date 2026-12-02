#!/bin/bash
# ai.sh <rate> <label>: Phase 2's biped scenario through run.sh on a campaign level (AI_MAP,
# default a10) with its AI left alive: the player is moved to TELEPORT (default a10's -35,-21,0.35,
# as Phase 0's) at tick 300 and made invulnerable, and stands; the level's AI and scripts run.
# Every step's bipeds are traced (HALO_DELTA_TIME_TRACE_TYPES=1); compare.py ai reads the bipeds
# that walk (their speed and where they end) and those that fall. HS/HS_TIME as run.sh's for a
# command of the scenario's own. Extra environment as run.sh's.
set -u
rate=${1:?rate}; label=${2:?label}
export TICKS=${TICKS:-900}
export TELEPORT=${TELEPORT:--35.0,-21.0,0.35,0} TELEPORT_TIME=${TELEPORT_TIME:-300}
export TELEPORT_COMMAND="${TELEPORT_COMMAND-"(object_cannot_take_damage (players))"}"
export EXTRA_ENV="HALO_DELTA_TIME_TRACE_TYPES=1 ${EXTRA_ENV:-}"
exec bash "$(dirname "$0")/run.sh" "${AI_MAP:-a10}" "$rate" "$label"
