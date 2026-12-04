#!/bin/bash
# b30nade.sh <rate> <label>: a fight with explosions on b30's beach (5 December 2026, the drawn pops of
# tick-kept bipeds): after the insertion (TELEPORT_TIME 1200) the player is moved into the
# Covenant camp facing its Grunts (TP, default -52,16,3.2 at 52 degrees), made invulnerable, and
# throws a frag every 60 ticks from 1230 (INPUT); the AI fights back (grenades, plasma). Bipeds'
# drawn poses (HALO_DELTA_TIME_TRACE_POSES=1) and bipeds and projectiles (TRACE_TYPES=21) traced;
# read with `python scripts/delta/pops.py <trace> --from 1200`. Extra environment as run.sh's.
set -u
rate=${1:?rate}; label=${2:?label}
export AI_MAP=b30 TICKS=${TICKS:-1600}
export EXTRA_ENV="HALO_DELTA_TIME_TRACE_POSES=1 HALO_DELTA_TIME_TRACE_TYPES=21 ${EXTRA_ENV:-}"
export TELEPORT=${TP:--52.0,16.0,3.2,52} TELEPORT_TIME=1200 TELEPORT_COMMAND="(object_cannot_take_damage (players))"
export TEST_INPUT="${INPUT:-move:throw@1230;throw@1290;throw@1350;throw@1410;throw@1470}"
exec bash "$(dirname "$0")/ai.sh" "$rate" "$label"
