#!/bin/bash
# ledge.sh <rate> <label>: Phase 1's ledge scenario through run.sh on prisoner, no game engine,
# no AI: the player spawns on the raised floor at -5.55,2.17,1.39 and, by game ticks:
#    30 faces east (yaw 0)
#    60-220 runs east, off the floor's edge near x -0.7 (a drop of 1.8 units), on across the floor below
#   300     is moved back to the spawn, facing west (yaw 180)
#   330-480 runs west, off the other edge near x -6.3, and into the low lip at x -9.8 (a small step up
#           the pill rides over and back)
# compare.py ledge reads the quantities of these. Extra environment as run.sh's.
set -u
rate=${1:?rate}; label=${2:?label}
export TICKS=${TICKS:-520}
export TELEPORT=-5.55,2.17,1.45,180 TELEPORT_TIME=300 TELEPORT_COMMAND=""
export TEST_INPUT="move:yaw@30:31=0,0;60:220=1,0;yaw@300:301=180,180;330:480=1,0"
exec bash "$(dirname "$0")/run.sh" prisoner "$rate" "$label"
