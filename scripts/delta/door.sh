#!/bin/bash
# door.sh <rate> <label>: Phase 2's door scenario through run.sh on b40, as the level plays (its
# opening, its AI and scripts left alone): an outer door (b40_outerdoor at 44.80,26.13,48.01)
# opens by itself at about tick 657 for those near it, and closes about 160 ticks later. Every
# step's bipeds and machines are traced (HALO_DELTA_TIME_TRACE_TYPES=81); compare.py device reads
# each moving machine's travels (a door's opening and closing). Extra environment as run.sh's.
set -u
rate=${1:?rate}; label=${2:?label}
export TICKS=${TICKS:-1000}
export EXTRA_ENV="HALO_DELTA_TIME_TRACE_TYPES=81 ${EXTRA_ENV:-}"
exec bash "$(dirname "$0")/run.sh" b40 "$rate" "$label"
