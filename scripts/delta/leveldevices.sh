#!/bin/bash
# leveldevices.sh <map> <rate> <label>: a campaign level as it plays from its start (no teleport,
# the player standing; its scripts, AI and opening as they run) to TICKS (3000), every device's
# position and power traced each tick (HALO_DELTA_TIME_TRACE_TYPES=380: machines, controls,
# light fixtures). devices.py compares two runs device by device (a door one run opens and the
# other does not, a machine at another speed). Written for the playtest of 3 December 2026.
# Extra environment as run.sh's.
set -u
map=${1:?map}; rate=${2:?rate}; label=${3:?label}
export TICKS=${TICKS:-3000}
export EXTRA_ENV="HALO_DELTA_TIME_TRACE_TYPES=380 ${EXTRA_ENV:-}"
exec bash "$(dirname "$0")/run.sh" "$map" "$rate" "$label"
