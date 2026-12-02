#!/bin/bash
# vehicle.sh <rate> <label>: Phase 2's vehicle scenario through run.sh on bloodgulch (no game
# engine, no AI; the map's vehicles are placed and at rest). VEHICLE picks one (default warthog):
#   warthog  vehicles\warthog\warthog at 29.14,-90.83 facing -48.6
#   ghost    vehicles\ghost\ghost_mp at 51.11,-89.98 facing -120.7 (not got into by any SIDE/AROUND tried)
#   tank     vehicles\scorpion\scorpion_mp at 40.38,-63.96 facing -92.3
# By game ticks (HALO_TEST_INPUT=move:, xinput_sdl.c), Y the vehicle's facing:
#    30     the player is moved SIDE units off the vehicle's centre, AROUND degrees from its facing
#           (90: its left; the ghost from behind), facing it
#    40-80  holds action: gets in, driving
#    90     faces Y
#   100-250 full throttle straight (from rest to top speed)
#   250-400 lets go (the stop)
#   400-550 sits (the rest height and its spread: 420-550)
#   550-790 full throttle in a slalom: the facing swung Y -> Y+30 -> Y-30 -> Y+30 -> Y, 60 ticks each
#   790-900 lets go
# Every step's bipeds and vehicles are traced (HALO_DELTA_TIME_TRACE_TYPES=3); compare.py vehicle
# reads the vehicle the player drives. Extra environment as run.sh's.
set -u
rate=${1:?rate}; label=${2:?label}
case "${VEHICLE:-warthog}" in
    warthog) x=29.14 y=-90.83 yaw=-48.6 side=${SIDE:-1.0} around=${AROUND:-90} ;;
    ghost) x=51.11 y=-89.98 yaw=-120.7 side=${SIDE:-1.0} around=${AROUND:-180} ;;
    tank) x=40.38 y=-63.96 yaw=-92.3 side=${SIDE:-1.5} around=${AROUND:-90} ;;
    *) echo "VEHICLE: warthog, ghost or tank"; exit 1 ;;
esac
read -r px py face y1 y2 <<< "$(python -c "
import math
x, y, yaw, side, around = $x, $y, $yaw, $side, $around
a = math.radians(yaw + around)
print(f'{x + side * math.cos(a):.3f} {y + side * math.sin(a):.3f} {yaw + around - 180:.1f} {yaw + 30:.1f} {yaw - 30:.1f}')")"
export TICKS=${TICKS:-900}
export TELEPORT=$px,$py,1.2,$face TELEPORT_TIME=30 TELEPORT_COMMAND=""
export TEST_INPUT="move:yaw@31:32=$face,$face;action@40:80;yaw@90:91=$yaw,$yaw;100:250=1,0;550:790=1,0;yaw@550:610=$yaw,$y1;yaw@610:670=$y1,$y2;yaw@670:730=$y2,$y1;yaw@730:790=$y1,$yaw"
export EXTRA_ENV="HALO_DELTA_TIME_TRACE_TYPES=3 ${EXTRA_ENV:-}"
exec bash "$(dirname "$0")/run.sh" bloodgulch "$rate" "$label"
