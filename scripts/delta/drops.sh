#!/bin/bash
# drops.sh <rate> <label>: dropped weapons on b30's beach (the fourth session's report of
# 5 December 2026: weapons left floating where a killed Grunt dropped them). The player is made
# invulnerable and moved into the Covenant camp at TP_TIME (1180, after the insertion: the AI near
# him stay active), the Covenant of the landing zone killed at KILL (1230: each drops what it
# held), the marines at KILL2 (1300: their rifles), and the run traced to TICKS (1700). Every
# step's free items are traced (HALO_DELTA_TIME_TRACE_TYPES=1c: their place, velocity, at-rest flag,
# the floor straight under them, their ground point marker, cluster, active), and the weapons'
# drawn poses (HALO_DELTA_TIME_TRACE_POSES=1c: lag= is the drawn root's distance from the tick's).
# SEED=n: n global random draws at tick 100, the perturbation that samples the level's chaos
# (b30mig.sh's). Read with `python scripts/delta/drops.py <runs...>`. Extra environment as run.sh's.
set -u
rate=${1:?rate}; label=${2:?label}
seq=""
for ((i = 0; i < ${SEED:-0}; i++)); do seq="${seq}100:hs:(random_range 0 2)|"; done
seq="${seq}${TP_TIME:-1180}:tp:${TP:--52.0,16.0,3.2,52}|${TP_TIME:-1180}:hs:(object_cannot_take_damage (players))"
if [ "${NADES:-0}" = 1 ]; then KILL=${KILL:-1530} KILL2=${KILL2:-1600} TICKS=${TICKS:-1900}; fi
seq="${seq}|${KILL:-1230}:hs:(ai_kill beach_lz)|${KILL2:-1300}:hs:(ai_kill beach_lz_marine)"
export HALO_SIM_SEQUENCE="$seq" TICKS=${TICKS:-1700}
# NADES=1: before the kill, the player throws a frag every 60 ticks from 1230 into the camp (b30nade.sh's):
# deaths by explosion, the dropped items flung and blasted again (KILL then 1530, TICKS 1900)
if [ "${NADES:-0}" = 1 ]; then
    export TEST_INPUT="${INPUT:-move:throw@1230;throw@1290;throw@1350;throw@1410;throw@1470}"
fi
export EXTRA_ENV="HALO_DELTA_TIME_TRACE_TYPES=1c HALO_DELTA_TIME_TRACE_POSES=1c ${EXTRA_ENV:-}"
exec bash "$(dirname "$0")/run.sh" b30 "$rate" "$label"
