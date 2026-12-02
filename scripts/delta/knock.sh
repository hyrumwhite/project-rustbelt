#!/bin/bash
# knock.sh <rate> <label>: a frag grenade's knockback on the player, through run.sh on hangemhigh
# (no game engine, no AI): the player spawns facing a wall 0.24 units away, throws a grenade
# into it at tick 60 (it falls at the feet), and stands; compare.py knock reads where the blast
# sends it. Extra environment as run.sh's.
set -u
rate=${1:?rate}; label=${2:?label}
export TICKS=${TICKS:-300}
export TEST_INPUT="move:yaw@30:31=0,0;throw@60"
exec bash "$(dirname "$0")/run.sh" hangemhigh "$rate" "$label"
