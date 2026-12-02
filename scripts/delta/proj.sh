#!/bin/bash
# proj.sh <rate> <label>: Phase 2's projectile scenario through run.sh on bloodgulch (no game
# engine, no AI): the player stands at its spawn, 61.3,-65.6,1.7, is given a weapon at tick 40
# (WEAPON, default the assault rifle) and, by game ticks:
#    30     faces west (yaw 180) at pitch PITCH degrees (default -3: the shot meets the ground)
#   100     fires one shot (the trigger held one tick; FIRE_TICKS=<n> for longer)
#   150     takes the plasma grenades (PLASMA=1; else the frag)
#   180     faces west at pitch THROW_PITCH (default 20)
#   200     throws a grenade (THROW=0 for none)
# Every step's projectiles are traced (HALO_DELTA_TIME_TRACE_TYPES=20, with their hits and ends);
# compare.py proj reads the flight of the first shot and of the grenade. Extra environment as
# run.sh's.
set -u
rate=${1:?rate}; label=${2:?label}
export TICKS=${TICKS:-420}
export TELEPORT=${TELEPORT:-61.3,-65.6,1.75,180} TELEPORT_TIME=40 TELEPORT_COMMAND=""
export WEAPON="${WEAPON:-weapons\\assault rifle\\assault rifle}"
fire_to=$((100 + ${FIRE_TICKS:-1}))
items="yaw@30:31=180,180,${PITCH:--3};fire@100:$fire_to"
[ "${PLASMA:-0}" = 1 ] && items="$items;grenade@150"
[ "${THROW:-1}" != 0 ] && items="$items;yaw@180:181=180,180,${THROW_PITCH:-20};throw@200"
export TEST_INPUT="move:$items"
export EXTRA_ENV="HALO_DELTA_TIME_TRACE_TYPES=20 ${EXTRA_ENV:-}"
exec bash "$(dirname "$0")/run.sh" bloodgulch "$rate" "$label"
