#!/bin/bash
# b30push.sh <rate> <label>: the player walking into a marine on b30's beach (5 December 2026: the
# per-step player against tick-kept bipeds). At 1140 the landing zone's script is stopped, the
# Covenant erased, the marines made braindead and invulnerable; at 1200 the player is moved to TP
# (default -62.9,39.31,0.9 facing east, 1.6 units west of marine e6000005) and walks east from 1210
# to 1340 (INPUT), into and around him. Bipeds traced every step (TRACE_TYPES=1), poses, actors.
# Player jitter: the second difference of `pos=` per frame on tick-crossing frames against others.
set -u
rate=${1:?rate}; label=${2:?label}
export TICKS=${TICKS:-1400}
seq="1140:hs:(begin (sleep -1 mission_beach_lz) (object_cannot_take_damage (players)) (object_cannot_take_damage (ai_actors beach_lz_marine)) (ai_erase beach_lz) (ai_braindead beach_lz_marine true))"
seq="$seq|${TPT:-1200}:tp:${TP:--62.9,39.31,0.9,0}"
export HALO_SIM_SEQUENCE="$seq"
export EXTRA_ENV="HALO_DELTA_TIME_TRACE_TYPES=1 HALO_DELTA_TIME_TRACE_POSES=1 HALO_DELTA_TIME_TRACE_ACTORS=1 ${EXTRA_ENV:-}"
export TEST_INPUT="${INPUT:-move:yaw@1201:1202=0,0;1210:1340=1,0}"
exec bash "$(dirname "$0")/run.sh" b30 "$rate" "$label"
