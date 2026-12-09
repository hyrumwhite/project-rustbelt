#!/bin/bash
# shotgun_empty.sh <rate> <label>: the shotgun's reload from empty (the playtest of 8 December
# 2026: "the first frame of a reload from empty still jumps") on bloodgulch through run.sh: the
# player, given WEAPON (default the shotgun) at tick 30, standing, fires SHOTS (12, the magazine)
# single shots 30 ticks apart from 60 (the last at 390); the game starts the reload on empty the
# tick after the last shot (enter, the shells, exit), left to run out. HOLD=1 holds the trigger
# from 60 to 520 instead (the reload then started and cut by shots until it is let go). The
# first-person weapon's drawn pose is traced a frame (HALO_DELTA_TIME_TRACE_FP=1); read with
# scripts/delta/fpjump.py (or fpstates.py --events). Extra environment as run.sh's;
# INPUT replaces the input.
set -u
rate=${1:?rate}; label=${2:?label}
export TICKS=${TICKS:-650}
export TELEPORT=50,-65.6,4.0,180 TELEPORT_TIME=30 TELEPORT_COMMAND=""
export WEAPON=${WEAPON:-'weapons\shotgun\shotgun'}
input="move:yaw@31:32=180,180"
if [ -n "${HOLD:-}" ]; then
    input="$input;fire@60:520"
else
    for ((k = 0; k < ${SHOTS:-12}; k++)); do input="$input;fire@$((60 + 30 * k)):$((61 + 30 * k))"; done
fi
export TEST_INPUT=${INPUT:-"$input"}
export EXTRA_ENV="HALO_DELTA_TIME_TRACE_FP=1 ${EXTRA_ENV:-}"
exec bash "$(dirname "$0")/run.sh" bloodgulch "$rate" "$label"
