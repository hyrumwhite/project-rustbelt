#!/bin/bash
# player.sh <rate> <label>: Phase 1's scenario (the player's movement) through run.sh on
# bloodgulch, no game engine, no AI: the player spawns at 61.3,-65.6,1.7 and, by game ticks
# (HALO_TEST_INPUT=move:, xinput_sdl.c):
#    30 faces west (yaw 180)
#    60-150 runs forward (from rest to steady speed, flat ground going slightly down)
#   150-210 lets go (the stop)
#   210-300 strafes left
#   330     jumps standing
#   400-460 crouches standing
#   500     is moved to 50,-65.6,4.0 (about 3 units above the ground: the fall)
#   590     faces east (yaw 0)
#   600-800 runs east (flat, then up the slope to the east)
#   700     jumps running
#   850-950 walks crouched (the stick at 0.9: a full stick stands a biped up)
# compare.py table reads the quantities of these (scripts/delta/README.md).
# Extra environment as run.sh's (SIM, SYSTEMS, VIEWER, ...).
set -u
rate=${1:?rate}; label=${2:?label}
export TICKS=${TICKS:-1000}
export TELEPORT=50,-65.6,4.0,180 TELEPORT_TIME=500 TELEPORT_COMMAND=""
export TEST_INPUT="move:yaw@30:31=180,180;60:150=1,0;210:300=0,1;jump@330;crouch@400:460;yaw@590:591=0,0;600:800=1,0;jump@700;850:950=0.9,0;crouch@850:950"
exec bash "$(dirname "$0")/run.sh" bloodgulch "$rate" "$label"
