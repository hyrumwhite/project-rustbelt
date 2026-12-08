#!/bin/bash
# hogseat.sh <rate> <label>: getting in and out of b30's Warthog with riders aboard (the Warthog's
# start, 8 December 2026: no new jump at a seat's entry or exit), through hogstart.sh's b30 setup
# (the jeep at beach_lz_banshee_flag with the player driving at 1290, two of beach_lz_marine
# seated by vehicle_load_magic at 1300, facing its heading from 1360), then:
#   1400-1440 forward, let go (at rest by about 1500)
#   1530      (ai_exit_vehicle beach_lz_marine): the marines get out
#   1600      (ai_go_to_vehicle beach_lz_marine jeep ""): they walk back and get in
#   1720      action pressed (1720-1726): the player gets out
#   1800      action pressed (1800-1806): the player gets back in
# (to tick 1900). Read with `python scripts/delta/hogseat.py <trace>`: each biped's drawn root, in
# the world and in the vehicle's frame, around each change of its parent (a seat's entry or
# exit). EXIT, BACK, OUT, IN move the four events. Extra environment as run.sh's.
set -u
rate=${1:?rate}; label=${2:?label}
exit_tick=${EXIT:-1530}; back=${BACK:-1600}; out=${OUT:-1720}; in=${IN:-1800}
seq="1250:hs:(object_cannot_take_damage (players))"
seq="$seq|1290:hs:(begin (sleep -1 mission_beach_lz) (object_create_anew jeep) (object_teleport jeep beach_lz_banshee_flag) (unit_enter_vehicle (unit (list_get (players) 0)) jeep \"w-driver\"))"
seq="$seq|1300:hs:(vehicle_load_magic jeep \"\" (ai_actors beach_lz_marine))"
seq="$seq|$exit_tick:hs:(ai_exit_vehicle beach_lz_marine)"
seq="$seq|$back:hs:(ai_go_to_vehicle beach_lz_marine jeep \"\")"
export SEQUENCE="$seq"
export INPUT="1400:1440=1,0;action@$out:$((out + 6));action@$in:$((in + 6))"
export TICKS=${TICKS:-1900}
export MAP=b30
exec bash "$(dirname "$0")/hogstart.sh" "$rate" "$label"
