#!/bin/bash
# run.sh <map> <rate> <label>: a scripted run of the game with a delta time
# trace (docs/delta-time-plan.md, "Harness"; scripts/delta/README.md).
#
#   <map>   a10, b30, ... (levels\<map>\<map>)
#   <rate>  old    HALO_DELTA_TIME=0: the old 30 Hz path
#           clock  delta mode stepped by the clock
#           <hz>   delta mode, every frame one step of 30/<hz> ticks (HALO_DELTA_TIME_FIXED)
#   <label> the run's folder under $DELTA_OUT (default: the temporary folder's halo_delta)
#
# Writes <out>/trace.txt (the trace), log.txt (the game's output) and env.txt.
# The game runs alone, hidden, without audio (VIEWER=1: through the viewer,
# target/release/halo_rt.exe, as a playtest runs) and quits once tick TICKS
# is traced.
#
# Environment (all optional):
#   TICKS=900            the last tick traced
#   TELEPORT=x,y,z,yaw   the player moved there (HALO_SIM_TELEPORT) at TELEPORT_TIME (300)
#   TELEPORT_COMMAND=... an HS command with the teleport (default with TELEPORT:
#                        invulnerable, the AI erased; empty for none)
#   WEAPON=<tag name>    a weapon put in the player's hands with the teleport
#                        (HALO_SIM_GIVE_WEAPON: "weapons\assault rifle\assault rifle")
#   HS=... HS_TIME=...   an HS command at a tick (HALO_SIM_HS_COMMAND[_TIME])
#   TEST_INPUT=...       HALO_TEST_INPUT (bot[:seed], walk:<seed>, ...)
#   SIM=...              HALO_RUST_SIMULATION: "all", names, or "check" (every system
#                        with :check: the C runs and the Rust is compared)
#   SYSTEMS=...          HALO_DELTA_TIME_SYSTEMS
#   VSYNC=1              keep the display's vsync (default: unsynced, frames as fast as they go)
#   MAX_FPS=<n>          HALO_MAX_FPS
#   TIMEOUT=600          seconds before the run is stopped
#   EXTRA_ENV="A=1 B=2"  more environment for the game
#   SHOTS="--screenshot-every 50 --screenshot-from 3000 --screenshot-after 4000"
#                        with VIEWER=1: the viewer's captures (x_<frame>.png in the run's folder)
set -u
map=${1:?map}; rate=${2:?rate: old, clock or a rate in hz}; label=${3:?label}
REPO="$(cd "$(dirname "$0")/../.." && pwd)"
DELTA_OUT=${DELTA_OUT:-"${TEMP:-/tmp}/halo_delta"}
out="$DELTA_OUT/$label"
mkdir -p "$out"
rm -f "$out/trace.txt" "$out/log.txt"
winpath() { if command -v cygpath > /dev/null; then cygpath -w "$1"; else echo "$1"; fi; }

export HALO_MAPS=${HALO_MAPS:-'C:\Users\hyrum\Downloads\halo-windows-release\maps'}
# (a scratch settings file and saved-games folder: the player's own left alone)
mkdir -p "$out/appdata"
export APPDATA="$(winpath "$out/appdata")"
export HALO_CONFIG_FILE="$(winpath "$out/appdata")\\config.toml"
export HALO_DELTA_TIME_TRACE="$(winpath "$out")\\trace.txt"
export HALO_DELTA_TIME_TRACE_TICKS=${TICKS:-900}
unset HALO_DELTA_TIME HALO_DELTA_TIME_FIXED HALO_DELTA_TIME_SYSTEMS
case "$rate" in
    old) export HALO_DELTA_TIME=0 ;;
    clock) export HALO_DELTA_TIME=1 ;;
    *) export HALO_DELTA_TIME=1 HALO_DELTA_TIME_FIXED="$rate" ;;
esac
[ -n "${SYSTEMS:-}" ] && export HALO_DELTA_TIME_SYSTEMS="$SYSTEMS"
if [ -n "${TELEPORT:-}" ]; then
    export HALO_SIM_TELEPORT="$TELEPORT" HALO_SIM_TELEPORT_TIME=${TELEPORT_TIME:-300}
    export HALO_SIM_TELEPORT_COMMAND="${TELEPORT_COMMAND-"(begin (object_cannot_take_damage (players)) (ai_erase_all))"}"
    [ -z "$HALO_SIM_TELEPORT_COMMAND" ] && unset HALO_SIM_TELEPORT_COMMAND
fi
[ -n "${WEAPON:-}" ] && export HALO_SIM_GIVE_WEAPON="$WEAPON"
[ -n "${HS:-}" ] && export HALO_SIM_HS_COMMAND="$HS" HALO_SIM_HS_COMMAND_TIME=${HS_TIME:-300}
[ -n "${TEST_INPUT:-}" ] && export HALO_TEST_INPUT="$TEST_INPUT"
[ -z "${VSYNC:-}" ] && export HALO_NO_VSYNC=1
[ -n "${MAX_FPS:-}" ] && export HALO_MAX_FPS="$MAX_FPS"
for assignment in ${EXTRA_ENV:-}; do export "$assignment"; done

dll="$REPO/target/i686-pc-windows-msvc/release/halo_sim.dll"
simulation=${SIM:-}
if [ "$simulation" = check ]; then
    # every system the game names (halo_sim.c's halo_sim_system_names), checked
    simulation=$(sed -n '/^static char const \*const halo_sim_system_names/,/^};/p' "$REPO/opence/port/linux/game/halo_sim.c" \
        | grep -o '"[a-z_0-9]*"' | tr -d '"' | sed 's/$/:check/' | paste -sd, -)
fi

cd "$REPO" || exit 1
if [ -n "${VIEWER:-}" ]; then
    # (the viewer passes --simulation on as HALO_RUST_SIMULATION, and the DLL by HALO_SIM_DLL)
    export HALO_SIM_DLL="$(winpath "$dll")" HALO_RT_STATS=0 HALO_RT_DYNAMIC_EXPOSURE=${HALO_RT_DYNAMIC_EXPOSURE:-0} HALO_RT_DISPLAY=fixed
    env | grep -E '^(HALO_|SOLARIK_|APPDATA)' | sort > "$out/env.txt"
    timeout ${TIMEOUT:-600} ./target/release/halo_rt.exe "$map" --opence 'opence\build\windows\halo.exe' \
        --simulation "${simulation:-none}" ${SHOTS:+--screenshot "$(winpath "$out")\x.png" $SHOTS} > "$out/log.txt" 2>&1
    status=$?
    # the game of a viewer that is gone (only this repo's, and only one whose viewer is gone)
    powershell -NoProfile -ExecutionPolicy Bypass -File "$(winpath "$REPO/scripts/delta/orphans.ps1")"
else
    export HALO_DATA_ROOT="$(winpath "$(dirname "$(cygpath -u "$HALO_MAPS" 2>/dev/null || echo "$HALO_MAPS")")")"
    # (a campaign level's scenario, or a multiplayer map's under levels\test)
    scenario="levels\\$map\\$map"
    case "$map" in a10|a30|a50|b30|b40|c10|c20|c40|d20|d40) ;; *) scenario="levels\\test\\$map\\$map" ;; esac
    export HALO_BEVY_BRIDGE_MAP="$scenario" HALO_HIDDEN_WINDOW=1 HALO_DISPLAY_MODE=windowed \
        HALO_WINDOW_SIZE=640x480 HALO_NO_AUDIO=1
    if [ -n "$simulation" ]; then
        export HALO_RUST_SIMULATION="$simulation" HALO_SIM_DLL="$(winpath "$dll")"
    fi
    env | grep -E '^(HALO_|SOLARIK_|APPDATA)' | sort > "$out/env.txt"
    (cd opence/build/windows && timeout ${TIMEOUT:-600} ./halo.exe > "$out/log.txt" 2>&1)
    status=$?
fi
# (the game's map caches in the run's scratch settings folder, about 600 MB a run: hundreds of
# runs filled the disk)
find "$out/appdata" -type f -name 'cache*.map' -delete 2>/dev/null
lines=$(grep -c '^frame=' "$out/trace.txt" 2>/dev/null || echo 0)
last=$(grep '^frame=' "$out/trace.txt" 2>/dev/null | tail -1 | sed 's/.* tick=\([0-9]*\).*/\1/')
echo "exit $status; $lines trace lines to tick ${last:-none} in $out"
