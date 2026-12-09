#!/bin/bash
# hogdrive.sh <rate> <label>: the Warthog's frame jumps (8 December 2026): bloodgulch's Warthog
# driven alone, its throttle and steering changed between ticks as a player's are, the steering by
# the right stick (a turn by the frame's time, as a mouse or stick turns it), the camera's pitch
# autolevel and limits as in play (HALO_TEST_INPUT_FACING_FREE=1). Through hogstart.sh's bloodgulch
# setup (moved beside it at 30, action held 40-80, facing its heading at 90), then:
#   130.37-230.61  forward (a start, then a stop between ticks)
#   160.2-172.7    turned with the stick right (0.6), 185.5-197.9 left (0.6), while driving
#   260.43-300.52  reverse
#   330.29-450.83  forward; 350.1-358.6 a hard turn (stick 1.0), 380.3-388.8 back (-1.0),
#                  410.6-430.4 the stick held right at 0.3
#   (to tick 560)
# Events for hogdrawn.py: 130.37,160.2,172.7,185.5,197.9,230.61,260.43,300.52,330.29,350.1,358.6,
# 380.3,388.8,410.6,430.4,450.83 (`python scripts/delta/hogdrawn.py <trace> --events "$EVENTS"`;
# printed at the end). For a fair camera, run it on the clock with a frame cap (rate `clock`,
# MAX_FPS=60/90/144): at a fixed rate the observer still goes by the wall clock. Extra environment
# as run.sh's; INPUT replaces the drive.
set -u
rate=${1:?rate}; label=${2:?label}
drive="130.37:230.61=1,0;look@160.2:172.7=0.6,0;look@185.5:197.9=-0.6,0;260.43:300.52=-1,0"
drive="$drive;330.29:450.83=1,0;look@350.1:358.6=1,0;look@380.3:388.8=-1,0;look@410.6:430.4=0.3,0"
export INPUT="${INPUT:-$drive}"
export TICKS=${TICKS:-560}
export EXTRA_ENV="HALO_TEST_INPUT_FACING_FREE=1 ${EXTRA_ENV:-}"
echo "events: 130.37,160.2,172.7,185.5,197.9,230.61,260.43,300.52,330.29,350.1,358.6,380.3,388.8,410.6,430.4,450.83"
exec bash "$(dirname "$0")/hogstart.sh" "$rate" "$label"
