#!/bin/bash
# b30mig.sh <rate> <label>: a controlled AI scenario on b30's beach (the bipeds question of
# 4 December 2026: do AI bipeds behave differently in kind with `bipeds` continuous?). At 1140,
# once the marines are on the beach, the landing zone's mission script is stopped for good
# ((sleep -1 mission_beach_lz)) and the player and the marines are made invulnerable. From FIRST
# (1200), every WINDOW (250) ticks, the marines (beach_lz_marine) are sent by ai_migrate to the
# landing zone's squads in turn, each squad's firing positions their destinations (rock, camp, base
# attack, base, arch attack, arch, arch back), and the player is moved with them to the spot the
# mission's own volumes put him (b30lz.sh's; actors far from the player go inactive), each spot
# moved by DX along x: the perturbation that samples the runs' chaos (b30 parts run to run from
# about tick 1171 on any path anyway), and SEED (0) draws of the global random seed at tick 100
# ((random_range 0 2), each an item): a perturbation of the whole level from early on, the
# Pelicans' drop included, the same for every path.
#   ENEMY=0  the landing zone's Covenant erased (marines only)
#   ENEMY=1  the Covenant left in place, braindead and invulnerable (targets that do not fight back)
# Every actor is traced a tick (HALO_DELTA_TIME_TRACE_ACTORS=1: place, action, moving, thwarted,
# firing position, destination); `python scripts/delta/actors.py <runs...>` reads them per window.
# Extra environment as run.sh's (SIM, SYSTEMS, EXTRA_ENV, ...).
set -u
rate=${1:?rate}; label=${2:?label}
first=${FIRST:-1200}; window=${WINDOW:-250}
export TICKS=${TICKS:-$((first + 7 * window))}
if [ "${ENEMY:-0}" = 1 ]; then
    enemy="(object_cannot_take_damage (ai_actors beach_lz)) (ai_braindead beach_lz true)"
else
    enemy="(ai_erase beach_lz)"
fi
dx=${DX:-0}
seq=""
for ((i = 0; i < ${SEED:-0}; i++)); do seq="${seq}100:hs:(random_range 0 2)|"; done
seq="${seq}1140:hs:(begin (sleep -1 mission_beach_lz) (object_cannot_take_damage (players)) (object_cannot_take_damage (ai_actors beach_lz_marine)) $enemy)"
t=$first
for item in left_marine_rock:-47.45,14.34,5.5,200 left_marine_camp:-54.74,10.79,5.3,250 \
    left_marine_base_attack:-51.16,7.87,5.9,250 marine_base:-54.19,4.96,4.7,250 \
    marine_arch_attack:-66.59,-16.44,3.6,0 marine_arch:-62.36,-18.38,4.2,0 marine_arch_back:-52.22,-18.09,5.3,180; do
    squad=${item%%:*}; spot=${item#*:}
    x=$(python -c "print(round(${spot%%,*} + $dx, 4))")
    seq="$seq|$t:tp:$x,${spot#*,}|$t:hs:(ai_migrate beach_lz_marine beach_lz_marine/$squad)"
    t=$((t + window))
done
export EXTRA_ENV="HALO_DELTA_TIME_TRACE_ACTORS=1 ${EXTRA_ENV:-}"
export HALO_SIM_SEQUENCE="$seq"
exec bash "$(dirname "$0")/run.sh" b30 "$rate" "$label"
