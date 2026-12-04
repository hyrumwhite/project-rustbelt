#!/bin/bash
# b30hog.sh <rate> <label>: b30's Warthog delivery (playtest of 3 December 2026: "missed dialog
# ... where the warthog gets dropped off"). mission_beach_lz's delivery, run by test commands
# (its gates, the beach's fights and volumes, left out): the player is moved beside the landing
# zone (TELEPORT, default -58,-20,6) at 1200 (invulnerable, the level's AI left alive); at DROP
# (1300) the Pelican and the Warthog are made, the Warthog loaded and the recording
# hog_pelican_in played, as the script does; at TALK (1330) the conversation jeep_delivery is
# started (the script's (sleep ...) then (ai_conversation jeep_delivery)). Every impulse sound
# started is traced (HALO_DELTA_TIME_TRACE_SOUNDS=1: `sound` lines with tick, wall clock, class,
# tag), and the bipeds and vehicles (HALO_DELTA_TIME_TRACE_TYPES=3). Extra environment as run.sh's.
set -u
rate=${1:?rate}; label=${2:?label}
export TICKS=${TICKS:-2400}
export TELEPORT=${TELEPORT:--58.0,-20.0,6.0,200} TELEPORT_TIME=${TELEPORT_TIME:-1200}
export TELEPORT_COMMAND="${TELEPORT_COMMAND-"(object_cannot_take_damage (players))"}"
export HS="${DROP_COMMAND:-(begin (object_create hog_pelican) (unit_set_enterable_by_player hog_pelican false) (object_teleport hog_pelican hog_pelican_flag_1) (object_create jeep) (unit_enter_vehicle jeep hog_pelican \"cargo\") (recording_play_and_hover hog_pelican hog_pelican_in))}" HS_TIME=${DROP:-1300}
export HALO_SIM_HS_COMMAND_LATER="${TALK_COMMAND:-(ai_conversation jeep_delivery)}" HALO_SIM_HS_COMMAND_LATER_TIME=${TALK:-1330}
export EXTRA_ENV="HALO_DELTA_TIME_TRACE_SOUNDS=1 HALO_DELTA_TIME_TRACE_TYPES=3 ${EXTRA_ENV:-}"
exec bash "$(dirname "$0")/run.sh" b30 "$rate" "$label"
