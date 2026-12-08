#!/bin/bash
# shotgun.sh <rate> <label>: the sixth session's first-person reload scenario on bloodgulch through
# run.sh: the player, given WEAPON (default the shotgun) at tick 30, standing, fires four single
# shots (60, 90, 120, 150), reloads (the action button at 200: a shotgun's enter, four shells,
# exit), fires once (330) and reloads again (360: one shell, the enter going straight to the
# exit), then melees (450) and throws a grenade (500). The first-person weapon's drawn pose is
# traced a frame (HALO_DELTA_TIME_TRACE_FP=1, with the weapon's state and animations); read with
# scripts/delta/fpstates.py. Extra environment as run.sh's; INPUT replaces the input.
set -u
rate=${1:?rate}; label=${2:?label}
export TICKS=${TICKS:-560}
export TELEPORT=50,-65.6,4.0,180 TELEPORT_TIME=30 TELEPORT_COMMAND=""
export WEAPON=${WEAPON:-'weapons\shotgun\shotgun'}
export TEST_INPUT=${INPUT:-"move:yaw@31:32=180,180;fire@60:61;fire@90:91;fire@120:121;fire@150:151;action@200:202;fire@330:331;action@360:362;melee@450:451;throw@500:501"}
export EXTRA_ENV="HALO_DELTA_TIME_TRACE_FP=1 ${EXTRA_ENV:-}"
exec bash "$(dirname "$0")/run.sh" bloodgulch "$rate" "$label"
