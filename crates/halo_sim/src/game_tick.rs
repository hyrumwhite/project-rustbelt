//! The game's tick in Rust: the order of its steps and the questions that
//! choose them are `halo_map::game_tick`'s; each step is the game's (or a
//! system handed over behind it), through game.c's `game_tick_call`
//! ([`GameTickCallbacks`]).
//!
//! In check mode the game's own tick runs, recording each step and answer;
//! Rust's replay must make the same steps in the same order.

use std::cell::Cell;

use halo_map::game_tick::{GameTickHost, game_tick};
use halo_map::step::Step;

/// The game's side of the tick (halo_sim.c).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct GameTickCallbacks {
    /// A step: a question's answer.
    pub call: unsafe extern "C" fn(kind: i32, f: f32) -> i32,
    /// The simulation step being run (game.h's `game_time_step_*`).
    pub step: unsafe extern "C" fn(out: *mut StepC),
}

/// The simulation step being run, as the game hands it (halo_sim.c's
/// `struct halo_sim_step`; `halo_map::step::Step`).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct StepC {
    pub scale: f32,
    pub whole: i32,
    pub phase: f32,
    pub delta: i32,
    pub continuous: u32,
    pub movement_scale: f32,
    pub movement_whole: i32,
}

/// The step the game is running (a whole tick when no game is there): what
/// every system ported to delta time reads, the same values the C reads.
pub fn current_step() -> Step {
    let Some(host) = crate::world::host() else { return Step::TICK };
    let mut out = StepC::default();
    // SAFETY: the game's callback fills `out`
    unsafe { (host.game_tick.step)(&mut out) };
    Step {
        scale: out.scale,
        whole: out.whole != 0,
        phase: out.phase,
        delta: out.delta != 0,
        continuous: out.continuous,
        // (bit 0 whole, bit 1 the lag's rule: the game's halo_sim_step)
        movement: halo_map::step::Movement {
            scale: out.movement_scale,
            whole: out.movement_whole & 1 != 0,
            lag_all: out.movement_whole & 2 != 0,
        },
    }
}

/// `halo_map::step::step_decay` for the game (delta_time.c's `step_decay`):
/// the one implementation.
#[unsafe(no_mangle)]
pub extern "C" fn halo_sim_step_decay(k: f32, s: f32) -> f32 {
    halo_map::step::step_decay(k, s)
}

/// `halo_map::step::step_ease` for the game (delta_time.c's `step_ease`).
#[unsafe(no_mangle)]
pub extern "C" fn halo_sim_step_ease(k: f32, s: f32) -> f32 {
    halo_map::step::step_ease(k, s)
}

/// A step of the game's tick, recorded in check mode.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct GameTickEventC {
    pub kind: i32,
    pub f: f32,
    pub result: i32,
}

/// The tick: in check mode the game's steps, and the first that differs
/// (-1 for none) and why (1 its kind, 2 its time, 4 more steps than the
/// game's, 5 fewer).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct GameTickC {
    pub events: *const GameTickEventC,
    pub event_count: u32,
    pub difference_event: i32,
    pub difference_reason: i32,
}

struct LiveHost {
    callbacks: GameTickCallbacks,
}

impl GameTickHost for LiveHost {
    fn call(&self, kind: i32, f: f32) -> i32 {
        // SAFETY: the game's callback
        unsafe { (self.callbacks.call)(kind, f) }
    }

    fn step(&self) -> Step {
        current_step()
    }
}

struct CheckHost<'a> {
    events: &'a [GameTickEventC],
    next: Cell<usize>,
    difference: Cell<Option<(usize, i32)>>,
}

impl CheckHost<'_> {
    fn differ(&self, event: usize, reason: i32) {
        if self.difference.get().is_none() {
            self.difference.set(Some((event, reason)));
        }
    }
}

impl GameTickHost for CheckHost<'_> {
    fn call(&self, kind: i32, f: f32) -> i32 {
        let index = self.next.get();
        let Some(event) = self.events.get(index) else {
            self.differ(index, 4);
            return 0;
        };
        self.next.set(index + 1);
        if event.kind != kind {
            self.differ(index, 1);
        } else if event.f.to_bits() != f.to_bits() {
            self.differ(index, 2);
        }
        event.result
    }

    // (the game's step: the check replays the tick the game just ran, in
    // the same step)
    fn step(&self) -> Step {
        current_step()
    }
}

/// The game's tick, in place of the game's: its steps through the game's
/// callback. Returns 0, or -1 if it can't run (the game then runs its own;
/// nothing was done).
///
/// # Safety
/// `call` must be valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn halo_sim_game_tick(call: *mut GameTickC) -> i32 {
    if call.is_null() {
        return -1;
    }
    let Some(host) = crate::world::host() else { return -1 };
    game_tick(&LiveHost { callbacks: host.game_tick });
    0
}

/// The check of a tick the game ran: Rust's replay of its steps. Returns 0,
/// or -1.
///
/// # Safety
/// `call` must be valid; the events hold their count.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn halo_sim_game_tick_check(call: *mut GameTickC) -> i32 {
    if call.is_null() {
        return -1;
    }
    // SAFETY: the caller's call
    let call = unsafe { &mut *call };
    // SAFETY: the game's recording, as described
    let events = if call.events.is_null() || call.event_count == 0 {
        &[][..]
    } else {
        unsafe { std::slice::from_raw_parts(call.events, call.event_count as usize) }
    };
    let checker = CheckHost { events, next: Cell::new(0), difference: Cell::new(None) };
    game_tick(&checker);
    if checker.difference.get().is_none() && checker.next.get() < events.len() {
        checker.differ(checker.next.get(), 5);
    }
    (call.difference_event, call.difference_reason) = checker.difference.get().map_or((-1, 0), |(e, r)| (e as i32, r));
    0
}
