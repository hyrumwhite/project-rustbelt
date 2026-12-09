#!/bin/bash
# hogplay.sh <old|clock|hz> <label>: the Warthog's jumps "about a second after the throttle goes on
# and just after letting off" (playtest of 9 December 2026), through the viewer as played: b30's jeep
# at the beach with a gunner and a passenger (hogstart.sh MAP=b30's setup), the game's sound on, the
# real clock, the user's display settings (Borderless 2560x1440, vsync off, limit 288, DLSS Auto),
# then the throttle on for 3 s and off for 2 s, forward and reverse in turn, straight:
#   forward 1400.37-1490.61, reverse 1550.29-1640.83, forward 1700.43-1790.52, reverse 1850.21-1940.66,
#   forward 2000.37-2090.61, reverse 2150.29-2240.83, forward 2300.43-2390.52 (to tick 2450)
# Traces, all in <out> ($DELTA_OUT/<label>, default the temporary folder's halo_delta):
#   trace.txt         the delta trace: a step line per step, pose lines (vehicles; TRACE=full: bipeds
#                     too, and every step's objects) and the camera a frame, sound lines (impulse sounds)
#   game_trace.txt    HALO_FRAME_TRACE: a G line a game frame (wall clock: shared, ended, swap, pace)
#   viewer_trace.txt  HALO_RT_FRAME_TRACE: a V line a viewer frame (the game frame shown, the camera
#                     and the nearest vehicle's root as received), .cpu and .gpu beside it
#   frame_parts.txt   HALO_FRAME_PARTS_LOG: each game frame's parts (simulation, sound, drawing, export,
#                     present), every frame (PARTS_MS=0, the default here) or those over PARTS_MS of work
#   log.txt           the viewer's output (the game's own, with its frame timing lines every 5 s, in
#                     %TEMP%\halo_rt_opence-<viewer pid>.log, named in log.txt)
# Read with `python scripts/delta/hogplay.py <out>`.
# Environment: as run.sh's (VIEWER is set; SETTINGS=<dir> the folder of the viewer's settings.txt and
# the game's config.toml to copy, default the user's %APPDATA%\halo_rt; INPUT replaces the drive).
set -u
rate=${1:?rate}; label=${2:?label}
DELTA_OUT=${DELTA_OUT:-"${TEMP:-/tmp}/halo_delta"}
out="$DELTA_OUT/$label"
mkdir -p "$out/appdata/halo_rt"
winpath() { if command -v cygpath > /dev/null; then cygpath -w "$1"; else echo "$1"; fi; }
settings=${SETTINGS:-"$(cygpath -u "$APPDATA" 2>/dev/null || echo "$APPDATA")/halo_rt"}
# (the user's options: the viewer's settings.txt in <appdata>\halo_rt, the game's config.toml where
# run.sh points HALO_CONFIG_FILE)
[ -f "$settings/settings.txt" ] && cp "$settings/settings.txt" "$out/appdata/halo_rt/settings.txt"
[ -f "$settings/config.toml" ] && cp "$settings/config.toml" "$out/appdata/config.toml"
rm -f "$out/frame_parts.txt" "$out/game_trace.txt" "$out/viewer_trace.txt" "$out/viewer_trace.txt.cpu" "$out/viewer_trace.txt.gpu"
drive="1400.37:1490.61=1,0;1550.29:1640.83=-1,0;1700.43:1790.52=1,0;1850.21:1940.66=-1,0"
drive="$drive;2000.37:2090.61=1,0;2150.29:2240.83=-1,0;2300.43:2390.52=1,0"
export INPUT="${INPUT:-$drive}"
# KEYS=<viewer frame>: the throttle by the keyboard as played instead, through the viewer (W and S,
# HALO_RT_TEST_KEYS, by the viewer's frames: on 270, off 180, forward and reverse in turn, six times,
# from that frame; about 6000 is tick 1400 on b30 here); the game's scripted input off (the facing as
# the seat left it)
keys=""
if [ -n "${KEYS:-}" ]; then
    f=$KEYS
    for k in 26 22 26 22 26 22; do keys="$keys${keys:+,}$k@$f+270"; f=$((f + 450)); done
    keys="HALO_RT_TEST_KEYS=$keys HALO_TEST_INPUT="
fi
export MAP=b30 TICKS=${TICKS:-2450} VIEWER=1 VSYNC=${VSYNC:-1}
w="$(winpath "$out")"
# (the delta trace off by default, TRACE=none: written to NUL, the game still quits at TICKS; TRACE=light
# keeps the steps, the vehicles' poses, the camera and the sounds; TRACE=full is hogstart.sh's, every
# step's objects and every biped's pose. The trace costs the game about 3 ms a tick when full, and its
# writes, every second or so, a frame of 5 to 70 ms: frames the play has not, each of which turns the
# overlay's pacing off for a while; frame_parts.txt's trace_step section shows them)
light="HALO_DELTA_TIME_TRACE_TYPES=0 HALO_DELTA_TIME_TRACE_POSES=2"
[ "${TRACE:-none}" = full ] && light=""
[ "${TRACE:-none}" = none ] && light="$light HALO_DELTA_TIME_TRACE=NUL"
export EXTRA_ENV="$light HALO_TEST_INPUT_FACING_FREE=1 HALO_DELTA_TIME_TRACE_SOUNDS=1 HALO_FRAME_TIMING_LOG=1 \
HALO_FRAME_TRACE=$w\\game_trace.txt HALO_RT_FRAME_TRACE=$w\\viewer_trace.txt HALO_RT_GPU_LOG=1 \
HALO_RT_UNFOCUSED_60=1 HALO_RT_TEST_FOCUS=1 HALO_RT_TEST_RESIZE=5:2560x1440 HALO_RT_LIT_FOG=0 \
HALO_RT_CUT_LOG=1 HALO_CAMERA_CUT_LOG=1 HALO_FRAME_PARTS_LOG=$w\\frame_parts.txt \
HALO_FRAME_PARTS_LOG_MS=${PARTS_MS:-0} $keys ${EXTRA_ENV:-}"
echo "events (on/off): 1400.37,1490.61,1550.29,1640.83,1700.43,1790.52,1850.21,1940.66,2000.37,2090.61,2150.29,2240.83,2300.43,2390.52"
exec bash "$(dirname "$0")/hogstart.sh" "$rate" "$label"
