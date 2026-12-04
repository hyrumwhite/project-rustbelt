#!/bin/bash
# b30lz.sh <rate> <label>: b30's landing zone as the mission script plays it (playtest of 3 December
# 2026: "missed dialog ... where the warthog gets dropped off"), the script's own gates left in
# charge: the player and the marines made invulnerable after the insertion, the player moved into
# mission_beach_lz's trigger volumes in its order (rock, camp, base attack, base, arch attack,
# arch, arch back; HALO_SIM_SEQUENCE, halo_sim.c), the Covenant of beach_lz killed when the player
# is at the arch's back (the script waits for the arch's to be dead), at NEAR (2750, after the
# delivery's lines) the player moved beside the Warthog's drop (outside the volume the script waits
# for the player to leave: jeep_delivery, -66.5..-63.1, -25.9..-20.6), and at DRIVE (3700) the player
# put in the Warthog's driver's seat (the script's other way on: the player leaving the beach).
# The conversations' console lines are on (ai_print_conversations: log.txt). Every impulse sound
# started is traced (HALO_DELTA_TIME_TRACE_SOUNDS=1); read the dialogue with
# `grep sound <trace> | grep dialog`. Extra environment as run.sh's (SIM, VIEWER, ...).
set -u
rate=${1:?rate}; label=${2:?label}
export TICKS=${TICKS:-4500}
seq="1140:hs:(begin (object_cannot_take_damage (players)) (object_cannot_take_damage (ai_actors beach_lz_marine)) (set ai_print_conversations true))"
seq="$seq|1200:tp:-47.45,14.34,5.5,200|1350:tp:-54.74,10.79,5.3,250|1500:tp:-51.16,7.87,5.9,250"
seq="$seq|1650:tp:-54.19,4.96,4.7,250|1950:tp:-66.59,-16.44,3.6,0|2100:tp:-62.36,-18.38,4.2,0"
seq="$seq|2250:tp:-52.22,-18.09,5.3,180|2260:hs:(ai_kill beach_lz)|${NEAR:-2750}:tp:-60.0,-23.0,4.0,180"
seq="$seq|${DRIVE:-3700}:hs:(unit_enter_vehicle (unit (list_get (players) 0)) jeep \"w-driver\")"
export EXTRA_ENV="HALO_DELTA_TIME_TRACE_SOUNDS=1 ${EXTRA_ENV:-}"
# (SEED=n: n global random draws at tick 100 before the sequence, the perturbation b30mig.sh uses;
# 5 December 2026)
seeds=""; for ((i = 0; i < ${SEED:-0}; i++)); do seeds="${seeds}100:hs:(random_range 0 2)|"; done
export HALO_SIM_SEQUENCE="$seeds${SEQUENCE:-$seq}"
exec bash "$(dirname "$0")/run.sh" b30 "$rate" "$label"
