#!/bin/bash
# a10talk.sh <rate> <label>: a10's cryo technician (a `crewman` biped) speaking while he stands
# (the fifth session's report of 6 December 2026: "the crewman who escorts chief out of the
# initial wake room ... jitters as he speaks"). The level is reset at tick 30 (map_reset: the
# x10 intro is not played again) and the intro skipped at 100 if it plays; the tutorial then
# runs on its own: a10_011_cryoassist at about 63, the technician's a10_010 at about 246 and
# a10_020 at about 366 (standing at the Chief's cryotube, his mouth driven by the lines' mouth
# data), the assistant's a10_030 at about 434, the technician's a10_040 at about 577 (the
# tutorial then waits for the player to look about). ESCAPE=1 instead goes on to the escort of
# the report: at ESCAPE_TIME (700) the tutorial's scripts are stopped, its mark set (the main
# script wakes mission_cryo_explosion: game_save, the technician's a10_450 and his walk to the
# door, cryo_explosion_1) and the Chief taken out of the tube; at WAIT_TIME (1300) the player
# is moved into cryo_explosion_trigger_1 facing the door (TP), where the technician waits for
# the Chief to see him and says a10_460. Bipeds' drawn poses are traced with every node's axes
# (HALO_DELTA_TIME_TRACE_POSES=1, HALO_DELTA_TIME_TRACE_AXES=1, the unit's mouth aperture as
# `m=`; only crewmen, DEF, from POSES_FROM: 0, with ESCAPE ESCAPE_TIME) and sounds (class 44
# the dialogue). Read with
# `python scripts/delta/talk.py <trace> [--def crewman]`. Extra environment as run.sh's.
set -u
rate=${1:?rate}; label=${2:?label}
seq="30:hs:(map_reset)|100:skip"
if [ "${ESCAPE:-0}" = 1 ]; then
    e=${ESCAPE_TIME:-700}; w=${WAIT_TIME:-1300}
    seq="$seq|$e:hs:(begin (sleep -1 tutorial_setup) (sleep -1 tutorial_looking) (sleep -1 tutorial_introduction) (set mark_tutorial_setup true) (unit_exit_vehicle (player0)) (object_cannot_take_damage (players)))"
    seq="$seq|$w:tp:${TP:--52.6,3.2,0.1,-90}"
    export TICKS=${TICKS:-1900}
    from=${POSES_FROM:-$e}
else
    export TICKS=${TICKS:-700}
    from=${POSES_FROM:-0}
fi
export HALO_SIM_SEQUENCE="${SEQUENCE:-$seq}"
export EXTRA_ENV="HALO_DELTA_TIME_TRACE_POSES=1 HALO_DELTA_TIME_TRACE_POSES_DEF=${DEF:-crewman} HALO_DELTA_TIME_TRACE_POSES_FROM=$from HALO_DELTA_TIME_TRACE_AXES=1 HALO_DELTA_TIME_TRACE_SOUNDS=1 ${EXTRA_ENV:-}"
exec bash "$(dirname "$0")/run.sh" a10 "$rate" "$label"
