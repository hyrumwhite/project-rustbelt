#!/bin/bash
# a10drops.sh <rate> <label>: dropped plasma pistols on a10's metal floor (the fourth session's
# report of 5 December 2026: a plasma pistol of a killed Grunt hovering at -95.25,34.22 in
# containment_2, BSP 4, floor at 2.0). At BSP_TIME (300) BSP 4 is loaded and the player moved to
# TP (-90,30,2.1 facing the room) and made invulnerable; at PLACE (330) the encounter
# containment_2_anti is placed; at KILL (420) its forward squad is killed, at KILL2 (480) the rest
# (each Grunt drops its plasma pistol and grenades), and the run traced to TICKS (800). FIGHT=1
# leaves them alive to KILL (default then 700) with the player firing an assault rifle at them
# (FIRE, from 440). Every step's free items are traced (HALO_DELTA_TIME_TRACE_TYPES=1c with the
# floor under each) and the items' drawn poses (POSES=1c). SEED=n: n global random draws at tick
# 100 (the perturbation). CYCLES=n: n rounds of placing and killing, PERIOD (200) ticks apart. Read with `python scripts/delta/drops.py --after 330 <runs...>`.
# Extra environment as run.sh's.
set -u
rate=${1:?rate}; label=${2:?label}
bsp_time=${BSP_TIME:-300}; place=${PLACE:-330}
if [ "${FIGHT:-0}" = 1 ]; then kill=${KILL:-700}; kill2=${KILL2:-760}; ticks=${TICKS:-1000}
else kill=${KILL:-420}; kill2=${KILL2:-480}; ticks=${TICKS:-800}; fi
seq=""
for ((i = 0; i < ${SEED:-0}; i++)); do seq="${seq}100:hs:(random_range 0 2)|"; done
seq="${seq}${bsp_time}:hs:(switch_bsp 4)"
# (CYCLES (default 1) rounds: the encounter placed and killed again every PERIOD (200) ticks)
cycles=${CYCLES:-1}; period=${PERIOD:-200}
for ((c = 0; c < cycles; c++)); do
    o=$((c * period))
    seq="${seq}|$((place + o)):hs:(ai_place containment_2_anti)"
    seq="${seq}|$((kill + o)):hs:(ai_kill containment_2_anti/forward_grunt)|$((kill2 + o)):hs:(ai_kill containment_2_anti)"
done
ticks=$((ticks + (cycles - 1) * period))
export HALO_SIM_SEQUENCE="$seq" TICKS=$ticks
export TELEPORT=${TP:--90.0,30.0,2.1,110} TELEPORT_TIME=$((bsp_time + 2)) TELEPORT_COMMAND="(object_cannot_take_damage (players))"
if [ "${FIGHT:-0}" = 1 ]; then
    export WEAPON="weapons\\assault rifle\\assault rifle"
    export TEST_INPUT="${INPUT:-move:fire@${FIRE:-440}:$((kill - 20))}"
fi
export EXTRA_ENV="HALO_DELTA_TIME_TRACE_TYPES=1c HALO_DELTA_TIME_TRACE_POSES=1c ${EXTRA_ENV:-}"
exec bash "$(dirname "$0")/run.sh" a10 "$rate" "$label"
