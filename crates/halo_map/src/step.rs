//! The simulation stepped by the frame's own time (docs/delta-time-plan.md):
//! a step advances `scale` ticks, `0 < scale <= 1`, and the tick (1/30 s)
//! stays the unit of time. The game (OpenCE's `game_time.c`) turns a frame's
//! time into steps; [`Step`] is a step as the C hands it across
//! (`halo_sim`'s `game_tick::current_step`).
//!
//! [`step_decay`] and [`step_ease`] apply a per-tick factor over a step. This
//! is their one implementation: the game calls it in `halo_sim.dll`
//! (`halo_sim_step_decay`, `halo_sim_step_ease`) whenever the DLL is loaded,
//! so the C and the Rust can never differ by a math library in check mode.
//! Its arithmetic uses only operations IEEE 754 rounds exactly (`+ - * /`
//! and conversions; no `powf`, `exp` or `ln` of any library), so the same
//! bits come out on every platform, and the game's transcription of it for
//! a game without the DLL (OpenCE's `port/linux/game/delta_time.c`,
//! `step_power`) gives them too; the game compares the two when it loads
//! the DLL. At `s == 1` both return `k` by a branch: the old game exactly.

/// A step: the ticks it advances and whether it crosses a tick boundary
/// (the integer tick goes up by `whole`); `phase` is how far the game clock
/// is into the next tick, and `delta` whether the game is stepped by its
/// frame's time at all (outside delta mode every step is a whole tick).
/// `continuous` holds the systems that run every step (the game's
/// `enum game_time_system`, a bit each: [`system`]); `movement` is the step
/// the biped being moved moves by (the game's `biped_movement_get`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Step {
    pub scale: f32,
    pub whole: bool,
    pub phase: f32,
    pub delta: bool,
    pub continuous: u32,
    pub movement: Movement,
}

impl Step {
    /// A whole tick, the old game's only step.
    pub const TICK: Step = Step { scale: 1.0, whole: true, phase: 0.0, delta: false, continuous: 0, movement: Movement::TICK };
}

/// The game's systems that can run every step (delta_time.h's `enum
/// game_time_system`), as bits of [`Step::continuous`].
pub mod system {
    /// Player-controlled bipeds on foot.
    pub const PLAYER: u32 = 1 << 0;
}

/// The step a biped's movement is in (delta mode, the player system: a
/// player's biped on foot moves every step): the ticks its per-tick
/// quantities are scaled by (acceleration, gravity, the pull to the ground,
/// the crouch's transition, the move), and whether it counts its ticks (the
/// elevator's, the jump's recovery, the bumps), which only the step that
/// crosses a tick does. [`Movement::TICK`] everywhere else: the old game.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Movement {
    pub scale: f32,
    pub whole: bool,
    /// Whether a step's move follows the ticks' path for every change of
    /// the velocity (the player system's rule), or only for a change held to
    /// the step's share of the acceleration (the bipeds system's: a change
    /// that reaches the velocity wanted at once is reached in a tick at once
    /// too). The game's bipeds.c `biped_movement_lag_all`.
    pub lag_all: bool,
}

impl Movement {
    pub const TICK: Movement = Movement { scale: 1.0, whole: true, lag_all: true };
}

impl Default for Movement {
    fn default() -> Self {
        Movement::TICK
    }
}

impl Default for Step {
    fn default() -> Self {
        Step::TICK
    }
}

/// `k^s` for `k > 0`, in doubles, from the exactly rounded operations alone:
/// `ln k` from `k`'s exponent and an atanh series on its mantissa in
/// `[sqrt(1/2), sqrt(2))`, `e^x` from `x`'s multiple of `ln 2` and a Taylor
/// series on the rest. Line for line the game's `step_power`.
fn power(k: f64, s: f64) -> f64 {
    const LN2_HI: f64 = 6.93147180369123816490e-01;
    const LN2_LO: f64 = 1.90821492927058770002e-10;
    const INVERSE_LN2: f64 = 1.44269504088896338700e+00;
    const SQRT2: f64 = 1.41421356237309514547e+00;

    let bits = k.to_bits();
    let mut exponent = ((bits >> 52) & 0x7ff) as i32 - 1023;
    let mut mantissa = f64::from_bits((bits & 0x000f_ffff_ffff_ffff) | 0x3ff0_0000_0000_0000);
    if mantissa > SQRT2 {
        mantissa = mantissa * 0.5;
        exponent = exponent + 1;
    }
    let t = (mantissa - 1.0) / (mantissa + 1.0);
    let t2 = t * t;
    let mut series = 1.0 / 19.0;
    let mut i = 17;
    while i >= 1 {
        series = series * t2 + 1.0 / i as f64;
        i -= 2;
    }
    let ln_k = exponent as f64 * LN2_HI + (exponent as f64 * LN2_LO + 2.0 * t * series);

    let mut x = s * ln_k;
    if x < -700.0 {
        return 0.0;
    }
    if x > 700.0 {
        x = 700.0;
    }
    // (truncated toward zero, as the C's cast)
    let n = (x * INVERSE_LN2 + if x < 0.0 { -0.5 } else { 0.5 }) as i32;
    let r = (x - n as f64 * LN2_HI) - n as f64 * LN2_LO;
    let mut e_r = 1.0;
    for i in (1..=13).rev() {
        e_r = 1.0 + e_r * r / i as f64;
    }
    if n < -1000 {
        return 0.0;
    }
    e_r * f64::from_bits(((n + 1023) as u64) << 52)
}

/// `k^s`: a per-tick damping factor `k` (`value *= k` each tick) applied
/// over a step of `s` ticks. Exactly `k` when `s == 1`; 1 for `s <= 0`;
/// 0 for `k == 0`; `k` itself for a negative or NaN `k`.
pub fn step_decay(k: f32, s: f32) -> f32 {
    if s == 1.0 {
        return k;
    }
    if !(s > 0.0) {
        return 1.0;
    }
    if !(k > 0.0) {
        return if k == 0.0 { 0.0 } else { k };
    }
    power(k as f64, s as f64) as f32
}

/// `1 - (1-k)^s`: a per-tick easing fraction `k` (`value += (target - value)
/// * k` each tick) over a step of `s` ticks. Exactly `k` when `s == 1`.
pub fn step_ease(k: f32, s: f32) -> f32 {
    if s == 1.0 {
        return k;
    }
    1.0 - step_decay(1.0 - k, s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn factors() -> Vec<f32> {
        let mut v = vec![
            0.0, f32::MIN_POSITIVE, 1e-30, 1e-6, 0.01, 0.1, 0.25, 0.5, 0.835, 0.9, 0.95, 0.99, 0.999, 0.99999, 1.0, 1.5,
            3.0,
        ];
        // and a sweep through (0, 1]
        v.extend((1..=1000).map(|i| i as f32 / 1000.0));
        v
    }

    #[test]
    fn whole_step_is_the_factor_bit_for_bit() {
        for k in factors().into_iter().chain([f32::NAN, -0.5, -0.0, f32::INFINITY, f32::from_bits(1)]) {
            assert_eq!(step_decay(k, 1.0).to_bits(), k.to_bits(), "decay {k}");
            assert_eq!(step_ease(k, 1.0).to_bits(), k.to_bits(), "ease {k}");
        }
    }

    #[test]
    fn decay_matches_a_double_power() {
        for k in factors() {
            if k <= 0.0 {
                continue;
            }
            for s in [1e-6f32, 0.01, 0.125, 30.0 / 144.0, 0.25, 30.0 / 90.0, 0.5, 30.0 / 48.0, 0.75, 0.999] {
                let ours = step_decay(k, s);
                let reference = (k as f64).powf(s as f64) as f32;
                let ulps = (ours.to_bits() as i64 - reference.to_bits() as i64).abs();
                assert!(ulps <= 1, "{k}^{s}: {ours} against {reference} ({ulps} ulps)");
            }
        }
    }

    #[test]
    fn steps_compose() {
        // decay(k, a) * decay(k, b) == decay(k, a + b) within rounding: three
        // f32 roundings and a product's, so a few ulps (a + b summed in
        // doubles: its f32 rounding would move a tiny k's power by more)
        for k in factors() {
            if k <= 0.0 || k > 1.0 {
                continue;
            }
            for (a, b) in [(0.5f32, 0.5f32), (0.25, 0.75), (30.0 / 144.0, 30.0 / 144.0), (0.1, 0.3), (0.4, 0.6), (0.01, 0.99)] {
                let split = step_decay(k, a) * step_decay(k, b);
                let joined = power(k as f64, a as f64 + b as f64) as f32;
                let tolerance = 4.0 * f32::EPSILON * joined.max(f32::MIN_POSITIVE) + 1e-38;
                assert!((split - joined).abs() <= tolerance, "{k}: {a}+{b}: {split} against {joined}");
            }
        }
    }

    #[test]
    fn ease_composes_as_decay_of_the_rest() {
        for k in factors() {
            if !(0.0..=1.0).contains(&k) {
                continue;
            }
            // two half steps of easing toward 1 from 0 reach what one tick does
            let half = step_ease(k, 0.5);
            let mut value = 0.0f32;
            value += (1.0 - value) * half;
            value += (1.0 - value) * half;
            assert!((value - k).abs() <= 4.0 * f32::EPSILON, "{k}: {value}");
        }
    }

    #[test]
    fn edges() {
        assert_eq!(step_decay(0.0, 0.5), 0.0);
        assert_eq!(step_decay(1.0, 0.5), 1.0);
        assert_eq!(step_decay(0.5, 0.0), 1.0);
        assert_eq!(step_decay(0.5, -1.0), 1.0);
        assert!(step_decay(f32::NAN, 0.5).is_nan());
        assert_eq!(step_ease(1.0, 0.5), 1.0);
        assert_eq!(step_ease(0.0, 0.5), 0.0);
    }

    /// The values the game compares its transcription with when it loads
    /// the DLL (halo_sim.c), pinned so a change to the arithmetic shows here.
    /// `step_decay(0.835, 30/144)` (the vehicles' damping at 144 Hz).
    const PINNED_0835_144: u32 = 0x3f76_8fa7;

    #[test]
    fn pinned_values() {
        assert_eq!(step_decay(0.5, 0.5).to_bits(), (0.5f64.sqrt() as f32).to_bits());
        assert_eq!(step_decay(0.25, 0.5).to_bits(), 0.5f32.to_bits());
        assert_eq!(step_decay(0.835, 30.0 / 144.0).to_bits(), PINNED_0835_144);
    }
}
