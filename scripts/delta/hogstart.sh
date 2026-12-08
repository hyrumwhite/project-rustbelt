#!/bin/bash
# hogstart.sh <rate> <label>: the sixth session's Warthog starts (7 December 2026): a Warthog the
# player drives started from rest, forward and in reverse, through run.sh. Traced a frame: the
# drawn poses of bipeds and vehicles (HALO_DELTA_TIME_TRACE_POSES=3, from POSES_FROM) and the drawn
# camera (HALO_DELTA_TIME_TRACE_CAMERA=1), every step's objects (TYPES=3); read with
# `python scripts/delta/hogstart.py <trace> --starts <the starts below>`.
#   MAP=bloodgulch (the default; no AI, no riders): the player gets into the map's Warthog as
#     vehicle.sh does (moved beside it at 30, action held 40-80, facing its heading at 90), then
#     forward 130-200, let go 200-300, reverse 300-360, let go 360-460, forward 460-520, let go
#     520-620 (to tick 640): starts 130,300,460.
#   MAP=b30 (riders, the user's case): the player made invulnerable at 1250, b30's `jeep` created
#     at beach_lz_banshee_flag at 1290 with the player driving (the beach's mission script
#     stopped), two of beach_lz_marine seated by vehicle_load_magic at 1300 (gunner and
#     passenger), facing its heading (-138.8) from 1360, the Warthog at rest from about 1350;
#     forward 1400-1460, let go 1460-1560, reverse 1560-1620, let go 1620-1720, forward
#     1720-1780 (to tick 1800): starts 1400,1560,1720.
# INPUT replaces the drive (after the boarding). Extra environment as run.sh's.
set -u
rate=${1:?rate}; label=${2:?label}
map=${MAP:-bloodgulch}
if [ "$map" = b30 ]; then
    export TICKS=${TICKS:-1800}
    seq="1250:hs:(object_cannot_take_damage (players))"
    seq="$seq|1290:hs:(begin (sleep -1 mission_beach_lz) (object_create_anew jeep) (object_teleport jeep beach_lz_banshee_flag) (unit_enter_vehicle (unit (list_get (players) 0)) jeep \"w-driver\"))"
    seq="$seq|1300:hs:(vehicle_load_magic jeep \"\" (ai_actors beach_lz_marine))"
    export HALO_SIM_SEQUENCE="${SEQUENCE:-$seq}"
    drive=${INPUT:-"1400:1460=1,0;1560:1620=-1,0;1720:1780=1,0"}
    export TEST_INPUT="move:yaw@1360:1361=-138.8,-138.8;$drive"
    from=${POSES_FROM:-1380}
else
    x=29.14 y=-90.83 yaw=-48.6
    read -r px py face <<< "$(python -c "
import math
x, y, yaw = $x, $y, $yaw
a = math.radians(yaw + 90)
print(f'{x + math.cos(a):.3f} {y + math.sin(a):.3f} {yaw - 90:.1f}')")"
    export TICKS=${TICKS:-640}
    export TELEPORT=$px,$py,1.2,$face TELEPORT_TIME=30 TELEPORT_COMMAND=""
    drive=${INPUT:-"130:200=1,0;300:360=-1,0;460:520=1,0"}
    export TEST_INPUT="move:yaw@31:32=$face,$face;action@40:80;yaw@90:91=$yaw,$yaw;$drive"
    from=${POSES_FROM:-0}
fi
export EXTRA_ENV="HALO_DELTA_TIME_TRACE_TYPES=3 HALO_DELTA_TIME_TRACE_POSES=3 HALO_DELTA_TIME_TRACE_POSES_FROM=$from HALO_DELTA_TIME_TRACE_CAMERA=1 ${EXTRA_ENV:-}"
exec bash "$(dirname "$0")/run.sh" "$map" "$rate" "$label"
