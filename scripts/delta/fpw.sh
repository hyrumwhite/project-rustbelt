#!/bin/bash
# fpw.sh <rate> <label>: the animation system's first-person scenario on bloodgulch through run.sh:
# the player, given an assault rifle at tick 30, walks forward (60-200), fires (220-260), reloads
# (the action button at 300), strafes (330-450), fires a burst (470-480) and walks again
# (500-600). With HALO_DELTA_TIME_TRACE_FP=1 (and HALO_DELTA_TIME_TRACE_POSES) the drawn poses
# are traced; scripts/delta/poses.py reads them. Extra environment as run.sh's.
set -u
rate=${1:?rate}; label=${2:?label}
export TICKS=${TICKS:-650}
export TELEPORT=50,-65.6,4.0,180 TELEPORT_TIME=30 TELEPORT_COMMAND=""
export WEAPON=${WEAPON:-'weapons\assault rifle\assault rifle'}
export TEST_INPUT="move:yaw@31:32=180,180;60:200=1,0;fire@220:260;action@300:302;330:450=0,1;fire@470:480;500:600=1,0"
exec bash "$(dirname "$0")/run.sh" bloodgulch "$rate" "$label"
