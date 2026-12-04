#!/bin/bash
# b40bsp.sh <rate> <label>: a BSP switch with AI moving beside it (playtest of 4 December 2026: an
# EXCEPTION halt on b40 at tick 22848, "#40 is not a valid <unknown> index in [#0,#31)", the
# clusters of BSP 8 asked for cluster 40 of BSP 1). b40's corridor at 266,-560..-567 joins BSP 1
# (b40_b, cluster 40 there) and BSP 8 (b40_b3, 31 clusters). BSP 8 is loaded at 1290, the player
# (invulnerable, the AI erased) stands in the corridor at 1300, b3_bottom_cov/grunts_a are placed
# in their room at 1305 and made to see the player (they come to fight), one of them is moved into
# the corridor at 1395, and the player steps into the corridor's switch volumes, 1 -> 8 (y -569..-565) and 8 -> 1 (y
# -561..-557), every SWITCH ticks (40) from 1400: players.c's trigger, the switch made between
# ticks (main.c), as in play (a script's switch_bsp switches inside the tick, after the notes are
# put back, and tests nothing here). A biped whose tick is kept
# (bipeds.c, biped_tick_begin) noted in one BSP was put back with that BSP's location in the
# other: read `grep -a -E "EXCEPTION|halt" log.txt`. Extra environment as run.sh's.
set -u
rate=${1:?rate}; label=${2:?label}
export TICKS=${TICKS:-1800} TIMEOUT=${TIMEOUT:-300}
seq="1290:hs:(switch_bsp 8)|1300:tp:266.4,-566.0,22.9,270"
seq="$seq|1301:hs:(begin (object_cannot_take_damage (players)) (ai_erase_all))"
seq="$seq|1305:hs:(begin (ai_place b3_bottom_cov/grunts_a) (ai_magically_see_players b3_bottom_cov/grunts_a))"
seq="$seq|1395:hs:(object_teleport (unit (list_get (ai_actors b3_bottom_cov/grunts_a) 0)) b3_teleport_flag)"
step=${SWITCH:-40}
t=1400; b=1
while [ $t -lt $TICKS ]; do
    if [ $b = 8 ]; then seq="$seq|$t:tp:266.4,-567.0,22.9,270"; else seq="$seq|$t:tp:266.4,-559.0,22.9,90"; fi
    if [ $b = 8 ]; then b=1; else b=8; fi
    t=$((t + step))
done
export HALO_SIM_SEQUENCE="${SEQUENCE:-$seq}"
exec bash "$(dirname "$0")/run.sh" b40 "$rate" "$label"
