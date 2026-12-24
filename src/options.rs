//! The viewer's options (ROADMAP phase 6): F10 opens a panel for the
//! ray-tracing and DLSS settings and the light levels, which the viewer saves
//! (`halo_rt\settings.txt` in the user's configuration folder) and applies
//! again at the next start. While the panel is open the mouse is the
//! viewer's, not the game's.

use crate::dynamic_exposure::{apply_dynamic_exposure, dynamic_exposure_override, DynamicExposure, DynamicExposureChoice, ExposureLevel};
use crate::fog::LitFog;
use crate::LightingSettings;
use bevy::core_pipeline::tonemapping::Tonemapping;
use bevy::prelude::*;
use bevy::render::view::ColorGrading;
use bevy_solarik::prelude::SolarikLighting;
use std::path::PathBuf;

#[cfg(feature = "dlss")]
use bevy::anti_alias::dlss::{Dlss, DlssPerfQualityMode, DlssRayReconstructionFeature, DlssRayReconstructionSupported};

pub struct OptionsPlugin;

impl Plugin for OptionsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<OptionsPanel>()
            .init_resource::<PressedButtons>()
            .init_resource::<ToneMapperChoice>()
            .init_resource::<DynamicExposureChoice>()
            .add_systems(Startup, spawn_panel)
            .add_systems(Update, (toggle_panel, test_options, press_buttons, log_test_options, label_rows, apply_saved, show_stats).chain())
            .add_systems(Update, (apply_tone_mapper, apply_dynamic_exposure).after(press_buttons))
            .add_systems(Last, save_settings);
        #[cfg(feature = "nrc")]
        app.add_systems(Update, sync_nrc.after(press_buttons));
    }
}

/// Whether the panel is open, and whether the stats text shows.
#[derive(Resource)]
pub struct OptionsPanel {
    pub open: bool,
    pub show_stats: bool,
    /// Whether the stats row was pressed this run (with [`stats_override`],
    /// only then is its value saved).
    stats_pressed: bool,
    /// Whether a lit fog row was pressed this run (with
    /// `fog::lit_fog_override`, only then is its value saved).
    lit_fog_pressed: bool,
    /// Whether the NRC row was pressed this run (with [`nrc_override`], only
    /// then is its value saved).
    nrc_pressed: bool,
}

impl Default for OptionsPanel {
    fn default() -> Self {
        OptionsPanel {
            open: false,
            show_stats: stats_override().unwrap_or(true),
            stats_pressed: false,
            lit_fog_pressed: false,
            nrc_pressed: false,
        }
    }
}

/// NVIDIA's Neural Radiance Cache answering the GI (F10's NRC row; Solarik's
/// `SolarikNrcEnabled`, which [`sync_nrc`] keeps to it): whether it's on.
/// Present in every build; it switches nothing without the `nrc` feature.
#[derive(Resource, Clone, Copy, Debug, PartialEq)]
pub struct NrcToggle {
    pub on: bool,
}

impl NrcToggle {
    /// The run's start: [`nrc_override`] if given, else the saved choice
    /// (none saved, off: NRC is opt-in).
    pub fn starting(saved: Option<bool>) -> Self {
        NrcToggle { on: nrc_override().unwrap_or(saved.unwrap_or(false)) }
    }
}

/// NRC for this run whatever the saved options say (`SOLARIK_NRC=1` on from
/// the start; `=0` off, and not initialized at all, so the panel can't turn
/// it on; unset, the saved choice). The panel can still turn it, but the
/// value given is not saved as the user's choice (see [`save_settings`]).
/// Read once.
pub fn nrc_override() -> Option<bool> {
    static NRC: std::sync::OnceLock<Option<bool>> = std::sync::OnceLock::new();
    *NRC.get_or_init(|| match std::env::var("SOLARIK_NRC").ok().as_deref().map(str::trim) {
        Some("0") => Some(false),
        Some("1") => Some(true),
        _ => None,
    })
}

/// `HALO_RT_NRC_AT_START=1`, the old: NRC on at start is switched on at the
/// first frame, its pipelines queued then ahead of the start's own, the
/// lighting waiting for them and the loading cover with it (its text and
/// bar showed late, the reveal near 2700 frames rather than 1700). Unset,
/// NRC on at start waits for the first level's reveal and is then switched
/// on as the panel does at run time, compiling in the background while the
/// world cache serves. Read once.
pub fn nrc_at_start() -> bool {
    static AT_START: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *AT_START.get_or_init(|| std::env::var("HALO_RT_NRC_AT_START").is_ok_and(|v| v.trim() == "1"))
}

/// Whether NRC may be switched on yet: once the process's first cover has
/// lifted (always with [`nrc_at_start`]; with no reveal plugin, at once).
fn nrc_released(first_reveal: Option<&crate::reveal::FirstReveal>) -> bool {
    nrc_at_start() || first_reveal.is_none_or(|r| r.0)
}

/// Why the NRC row can't be turned, or `None` when it can.
#[cfg(feature = "nrc")]
fn nrc_unavailable(availability: Option<&bevy_solarik::SolarikNrcAvailability>) -> Option<&'static str> {
    use bevy_solarik::NrcAvailability;
    match availability.map(bevy_solarik::SolarikNrcAvailability::get) {
        None => Some("not initialized (SOLARIK_NRC=0)"),
        Some(NrcAvailability::Unavailable) => Some("unavailable (the SDK or the GPU; the log says why)"),
        Some(NrcAvailability::Starting | NrcAvailability::Ready) => None,
    }
}

#[cfg(not(feature = "nrc"))]
fn nrc_unavailable(_: Option<&()>) -> Option<&'static str> {
    Some("not built (--features nrc)")
}

/// What NRC is doing, as the render world last said (Solarik's
/// `NrcStatus`, present in every build for the row's text).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(feature = "nrc"), allow(dead_code))]
enum NrcPhase {
    /// On, waiting for the first level's reveal ([`nrc_released`]).
    AfterLoading,
    Off,
    Compiling,
    WaitingForScene,
    WarmingUp,
    Serving,
}

#[cfg(feature = "nrc")]
fn nrc_phase(availability: Option<&bevy_solarik::SolarikNrcAvailability>) -> NrcPhase {
    use bevy_solarik::NrcStatus;
    match availability.map(bevy_solarik::SolarikNrcAvailability::status) {
        None | Some(NrcStatus::Off) => NrcPhase::Off,
        Some(NrcStatus::Compiling) => NrcPhase::Compiling,
        Some(NrcStatus::WaitingForScene) => NrcPhase::WaitingForScene,
        Some(NrcStatus::WarmingUp) => NrcPhase::WarmingUp,
        Some(NrcStatus::Serving) => NrcPhase::Serving,
    }
}

/// The NRC row's value: the switch, and while it is on what NRC is doing
/// until it serves (the world cache serves meanwhile).
fn nrc_value(on: bool, phase: NrcPhase) -> &'static str {
    if !on {
        return "off";
    }
    match phase {
        NrcPhase::AfterLoading => "on (after loading)",
        // (switched on this frame, the render world not told yet)
        NrcPhase::Off => "on (starting...)",
        NrcPhase::Compiling => "on (compiling shaders...)",
        NrcPhase::WaitingForScene => "on (waiting for a level)",
        NrcPhase::WarmingUp => "on (warming up)",
        NrcPhase::Serving => "on",
    }
}

/// Solarik's switch kept to the panel's, held off until the first level's
/// reveal ([`nrc_released`]).
#[cfg(feature = "nrc")]
fn sync_nrc(
    toggle: Res<NrcToggle>,
    first_reveal: Option<Res<crate::reveal::FirstReveal>>,
    enabled: Option<ResMut<bevy_solarik::SolarikNrcEnabled>>,
) {
    let on = toggle.on && nrc_released(first_reveal.as_deref());
    if let Some(mut enabled) = enabled
        && enabled.0 != on
    {
        enabled.0 = on;
    }
}

/// The tone mappers F10's tone mapper row offers, in its order: Bevy's
/// TonyMcMapface (Camera3d's default, the look before the row), its
/// AcesFitted, its AgX, and AgX with the reference's "Punchy" look on top
/// ([`AgxPunch`], made with the camera's `ColorGrading`). (TonyMcMapface and
/// AgX read Bevy's look-up tables, its `tonemapping_luts` feature, on
/// through its default `3d` features.)
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ToneMapper {
    #[default]
    TonyMcMapface,
    Aces,
    AgX,
    AgxPunchy,
}

impl ToneMapper {
    const ALL: [ToneMapper; 4] = [ToneMapper::TonyMcMapface, ToneMapper::Aces, ToneMapper::AgX, ToneMapper::AgxPunchy];

    /// Its name, in the row and in the settings file.
    pub fn name(self) -> &'static str {
        match self {
            ToneMapper::TonyMcMapface => "TonyMcMapface",
            ToneMapper::Aces => "ACES",
            ToneMapper::AgX => "AgX",
            ToneMapper::AgxPunchy => "AgX punchy",
        }
    }

    /// The tone mapper by its [`name`](Self::name) (any case), or `None`.
    fn by_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.name().eq_ignore_ascii_case(name.trim()))
    }

    /// Bevy's tone mapping for it.
    pub fn tonemapping(self) -> Tonemapping {
        match self {
            ToneMapper::TonyMcMapface => Tonemapping::TonyMcMapface,
            ToneMapper::Aces => Tonemapping::AcesFitted,
            ToneMapper::AgX | ToneMapper::AgxPunchy => Tonemapping::AgX,
        }
    }

    /// The row's next choice, after the last the first.
    fn next(self) -> Self {
        let index = Self::ALL.iter().position(|t| *t == self).unwrap_or(0);
        Self::ALL[(index + 1) % Self::ALL.len()]
    }
}

/// F10's tone mapper choice (saved; [`apply_tone_mapper`] puts it on the
/// camera unless [`tonemap_override`] holds one for the run).
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq)]
pub struct ToneMapperChoice(pub ToneMapper);

/// `HALO_RT_TONEMAP`'s tone mapping for this run (see `setup_camera`, which
/// puts it on the camera): while given, the F10 row's choice is shown and
/// saved but not applied, so measuring scripts are unaffected by the user's
/// option. Unset or an unknown name, `None`. Read once.
pub fn tonemap_override() -> Option<Tonemapping> {
    static TONEMAP: std::sync::OnceLock<Option<Tonemapping>> = std::sync::OnceLock::new();
    *TONEMAP.get_or_init(|| std::env::var("HALO_RT_TONEMAP").ok().and_then(|text| crate::tonemapping_by_name(&text)))
}

/// Whether `HALO_RT_TONEMAP` is `agx_punchy`: the [`tonemap_override`] is
/// then AgX and [`apply_tone_mapper`] puts the punchy grading on, as F10's
/// "AgX punchy" does. Read once.
pub fn tonemap_override_punchy() -> bool {
    static PUNCHY: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *PUNCHY.get_or_init(|| std::env::var("HALO_RT_TONEMAP").is_ok_and(|text| crate::tonemap_name_is_agx_punchy(&text)))
}

/// The "AgX punchy" look: the "Punchy" look of Troy Sobotka's AgX
/// (sobotka/AgX's config.ocio: `CDLTransform {power: 1.35, sat: 1.4}` in
/// the process space "AgX Base", the picture after AgX's curve, display
/// encoded, before the display's decoding) on Bevy's AgX.
///
/// Bevy's `ColorGrading` has no power after the tone curve, so the power is
/// moved in front of it: the sections' gamma and gain (the same in all
/// three, so the split by level doesn't matter) give a power law on the
/// linear scene light about mid grey with an offset in stops, the one that
/// through Bevy's AgX table on the grey axis comes closest to the
/// reference's `curve(x)^power` over -5 to +3 stops about mid grey
/// ([`agx_punch_fit`]: for 1.35 an exponent 1.139 and -0.90 stops, within
/// about 10% of the reference's output there). That offset takes mid grey's
/// output from 0.217 to 0.128, too dark for the user (21 December 2026:
/// "agx punchy was a bit too dark"), so by default it is left out
/// ([`pivot`](Self::pivot) 1): the same contrast about mid grey, which comes
/// out as plain AgX's, the lights brighter and the shadows darker than its.
/// The saturation is Bevy's
/// `post_saturation`, after the curve, as the reference's, though it mixes
/// with the luminance of the display's linear values, not the encoded
/// ones' luma (the same for small colour differences, stronger for strong
/// colours).
///
/// `HALO_RT_AGX_PUNCH=<power>[,<saturation>[,<pivot>]]` overrides the
/// numbers for a run (the saturation 1.4 and the pivot 1 if left out; `1,1`
/// is plain AgX, `1.35,1.4,0` the reference's look, the old default), see
/// [`parse_agx_punch`]. Read once.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AgxPunch {
    /// The reference's CDL power on the display-encoded picture.
    pub power: f32,
    /// The saturation after the curve.
    pub saturation: f32,
    /// How far mid grey is held at plain AgX's output, 0 to 1: the share of
    /// the fit's offset in stops left out (0 the reference's darker look).
    pub pivot: f32,
}

impl AgxPunch {
    /// The reference's Punchy look with mid grey held: F10's "AgX punchy".
    pub const DEFAULT: AgxPunch = AgxPunch { power: 1.35, saturation: 1.4, pivot: 1.0 };
}

/// `HALO_RT_AGX_PUNCH`'s text as [`AgxPunch`]:
/// `<power>[,<saturation>[,<pivot>]]`, the power above 0, the saturation 0
/// or more and the pivot 0 to 1, all finite; the default's saturation and
/// pivot when left out. `None` for anything else.
fn parse_agx_punch(text: &str) -> Option<AgxPunch> {
    let mut parts = text.split(',').map(str::trim);
    let power = parts.next()?.parse::<f32>().ok().filter(|p| p.is_finite() && *p > 0.0)?;
    let saturation = match parts.next() {
        None => AgxPunch::DEFAULT.saturation,
        Some(s) => s.parse::<f32>().ok().filter(|s| s.is_finite() && *s >= 0.0)?,
    };
    let pivot = match parts.next() {
        None => AgxPunch::DEFAULT.pivot,
        Some(p) => p.parse::<f32>().ok().filter(|p| (0.0..=1.0).contains(p))?,
    };
    parts.next().is_none().then_some(AgxPunch { power, saturation, pivot })
}

/// The punchy look's numbers for this run: `HALO_RT_AGX_PUNCH`'s, else the
/// default (warned if given and not understood). Read once.
fn agx_punch() -> AgxPunch {
    static PUNCH: std::sync::OnceLock<AgxPunch> = std::sync::OnceLock::new();
    *PUNCH.get_or_init(|| match std::env::var("HALO_RT_AGX_PUNCH") {
        Err(_) => AgxPunch::DEFAULT,
        Ok(text) => parse_agx_punch(&text).unwrap_or_else(|| {
            warn!("HALO_RT_AGX_PUNCH={text}: not <power>[,<saturation>[,<pivot 0 to 1>]]; the default 1.35,1.4,1 kept");
            AgxPunch::DEFAULT
        }),
    })
}

/// Bevy's AgX table (`AgX-default_contrast.ktx2`, 32 entries a side) on its
/// grey axis: the display's linear value at each entry, entry `i` holding
/// the log encoding `i / 31` of `0.18 * 2^(16.5 * i / 31 - 10)`.
const AGX_GREY: [f32; 32] = [
    0.0, 1.13249e-6, 6.73532e-6, 2.37226e-5, 5.71012e-5, 0.000121951, 0.000243664, 0.000506401, 0.000946522, 0.00174427,
    0.00318146, 0.00574493, 0.0109863, 0.0191193, 0.0322266, 0.0521851, 0.0846558, 0.123413, 0.171509, 0.22876, 0.294922,
    0.379883, 0.463135, 0.550293, 0.63623, 0.727051, 0.797852, 0.856934, 0.905273, 0.948242, 0.977051, 1.0,
];

/// Bevy's AgX on grey light `stops` from mid grey: the display's linear
/// value.
fn agx_grey(stops: f32) -> f32 {
    let at = ((stops + 10.0) / 16.5).clamp(0.0, 1.0) * 31.0;
    let i = (at as usize).min(30);
    let t = at - i as f32;
    AGX_GREY[i] + (AGX_GREY[i + 1] - AGX_GREY[i]) * t
}

/// The inverse of [`agx_grey`]: the stops from mid grey that give `value`.
fn agx_grey_stops(value: f32) -> f32 {
    let i = AGX_GREY.iter().rposition(|v| *v <= value).unwrap_or(0).min(30);
    let span = AGX_GREY[i + 1] - AGX_GREY[i];
    let t = if span > 0.0 { ((value - AGX_GREY[i]) / span).clamp(0.0, 1.0) } else { 0.0 };
    (i as f32 + t) / 31.0 * 16.5 - 10.0
}

/// The power law in front of Bevy's AgX nearest to the reference's power
/// after it ([`AgxPunch`]): `(exponent, offset)` such that scene light `s`
/// stops from mid grey taken to `exponent * s + offset` stops comes closest
/// (least squares in stops) to the light whose AgX output is AgX's output
/// to the `power`, over -5 to +3 stops. `(1, 0)` for a power of 1.
fn agx_punch_fit(power: f32) -> (f32, f32) {
    const SAMPLES: usize = 161;
    let (mut sx, mut sy, mut sxx, mut sxy) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
    for k in 0..SAMPLES {
        let s = -5.0 + 8.0 * k as f32 / (SAMPLES - 1) as f32;
        let target = agx_grey_stops(agx_grey(s).powf(power));
        let (x, y) = (s as f64, target as f64);
        sx += x;
        sy += y;
        sxx += x * x;
        sxy += x * y;
    }
    let n = SAMPLES as f64;
    let exponent = (n * sxy - sx * sy) / (n * sxx - sx * sx);
    let offset = (sy - exponent * sx) / n;
    (exponent as f32, offset as f32)
}

/// The power law a punch asks for: [`agx_punch_fit`]'s, with its offset (in
/// stops, mid grey's) taken out by the pivot.
fn agx_punch_law(punch: AgxPunch) -> (f32, f32) {
    let (exponent, offset) = agx_punch_fit(punch.power);
    (exponent, offset * (1.0 - punch.pivot))
}

/// The sections' `(gamma, gain)` for [`agx_punch_law`]'s power law: Bevy's
/// section grade is `(colour * gain + lift)^(1 / gamma)` (lift left at 0),
/// so `gamma = 1 / exponent` and `gain = 0.18^((1 - e) / e) * 2^(offset / e)`
/// (mid grey taken `offset` stops, the rest scaled about it).
fn agx_punch_section(punch: AgxPunch) -> (f32, f32) {
    let (exponent, offset) = agx_punch_law(punch);
    let gain = 0.18f32.powf((1.0 - exponent) / exponent) * 2f32.powf(offset / exponent);
    (1.0 / exponent, gain)
}

/// The camera grading fields the punchy look changes, as they were before
/// it, put back when it goes off.
#[derive(Clone, Copy)]
struct GradingBeforePunch {
    /// Shadows, midtones and highlights: gamma and gain.
    sections: [(f32, f32); 3],
    post_saturation: f32,
}

impl GradingBeforePunch {
    fn of(grading: &ColorGrading) -> Self {
        let mut sections = [(1.0, 1.0); 3];
        for (kept, section) in sections.iter_mut().zip(grading.all_sections()) {
            *kept = (section.gamma, section.gain);
        }
        GradingBeforePunch { sections, post_saturation: grading.global.post_saturation }
    }

    /// The grading with these fields put back, the others untouched.
    fn restore(&self, grading: &mut ColorGrading) {
        for (kept, section) in self.sections.iter().zip(grading.all_sections_mut()) {
            (section.gamma, section.gain) = *kept;
        }
        grading.global.post_saturation = self.post_saturation;
    }
}

/// The grading with the punchy look's fields set (gamma and gain in every
/// section, the post saturation), the others untouched.
fn punch_grading(grading: &ColorGrading, punch: AgxPunch) -> ColorGrading {
    let (gamma, gain) = agx_punch_section(punch);
    let mut punched = grading.clone();
    for section in punched.all_sections_mut() {
        section.gamma = gamma;
        section.gain = gain;
    }
    punched.global.post_saturation = punch.saturation;
    punched
}

/// The scene camera's tone mapping kept to F10's choice, at once when it
/// changes (Bevy specializes the tonemapping pass by the camera's
/// `Tonemapping` each frame; the camera is HDR, so the mesh pipelines don't
/// key on it). With `HALO_RT_TONEMAP` given, the camera keeps that value.
/// "AgX punchy" (or `HALO_RT_TONEMAP=agx_punchy`) also sets the camera's
/// `ColorGrading` fields of [`punch_grading`], which Bevy's tonemapping pass
/// applies (the sections in front of the curve, the post saturation after
/// it), and puts those fields back as they were when another is chosen.
/// Logs which is in force at the start and at each change.
fn apply_tone_mapper(
    choice: Res<ToneMapperChoice>,
    mut cameras: Query<&mut Tonemapping, With<SolarikLighting>>,
    mut gradings: Query<(Entity, &mut ColorGrading), With<SolarikLighting>>,
    mut before_punch: Local<bevy::ecs::entity::EntityHashMap<GradingBeforePunch>>,
    mut logged: Local<Option<ToneMapper>>,
) {
    if cameras.is_empty() {
        return;
    }
    let chosen = choice.0;
    let first = logged.is_none();
    let punchy = match tonemap_override() {
        Some(_) => tonemap_override_punchy(),
        None => chosen == ToneMapper::AgxPunchy,
    };
    if *logged != Some(chosen) {
        *logged = Some(chosen);
        match tonemap_override() {
            Some(given) => info!(
                "tone mapping: HALO_RT_TONEMAP's {}{given:?} for this run (F10's tone mapper, {}, {})",
                if punchy { "punchy " } else { "" },
                chosen.name(),
                if first { "not applied" } else { "saved, not applied" }
            ),
            None => info!("tone mapping: {} (F10's tone mapper{})", chosen.name(), if first { "" } else { ", changed" }),
        }
        if punchy && (first || tonemap_override().is_none()) {
            let punch = agx_punch();
            let (exponent, offset) = agx_punch_law(punch);
            let (gamma, gain) = agx_punch_section(punch);
            info!(
                "tone mapping: AgX punchy, power {}, saturation {}, pivot {} (in front of the curve: exponent {exponent:.3}, {offset:+.2} stops at mid grey, shown at {:.3} to plain AgX's {:.3}; sections gamma {gamma:.4}, gain {gain:.4}; HALO_RT_AGX_PUNCH{})",
                punch.power,
                punch.saturation,
                punch.pivot,
                agx_grey(offset),
                agx_grey(0.0),
                if punch == AgxPunch::DEFAULT { " unset or the default's" } else { "" }
            );
        }
    }
    // (the punchy grading on or off, its earlier fields put back)
    before_punch.retain(|entity, _| gradings.contains(*entity));
    for (entity, mut grading) in &mut gradings {
        if punchy {
            let kept = *before_punch.entry(entity).or_insert_with(|| GradingBeforePunch::of(&grading));
            let mut base = grading.clone();
            kept.restore(&mut base);
            let wanted = punch_grading(&base, agx_punch());
            if *grading != wanted {
                *grading = wanted;
            }
        } else if let Some(kept) = before_punch.remove(&entity) {
            kept.restore(&mut grading);
        }
    }
    if tonemap_override().is_some() {
        return;
    }
    let wanted = chosen.tonemapping();
    for mut tonemapping in &mut cameras {
        if *tonemapping != wanted {
            *tonemapping = wanted;
        }
    }
}

/// What the viewer saves between runs.
#[derive(Clone, PartialEq)]
pub struct SavedSettings {
    pub lighting: LightingSettings,
    pub restir: bool,
    pub dlss_rr: bool,
    /// `DlssPerfQualityMode` by name.
    pub dlss_quality: String,
    pub show_stats: bool,
    /// Lit fog ([`LitFog`]) on, and its strength (its sun and only flags
    /// aren't saved).
    pub lit_fog: bool,
    pub lit_fog_strength: f32,
    /// NRC on ([`NrcToggle`]).
    pub nrc: bool,
    /// The tone mapper ([`ToneMapperChoice`]; `tone_mapper` in the file, by
    /// [`ToneMapper::name`]).
    pub tone_mapper: ToneMapper,
    /// Dynamic exposure ([`DynamicExposureChoice`]; `dynamic_exposure` in the
    /// file, by [`ExposureLevel::name`]).
    pub dynamic_exposure: ExposureLevel,
}

/// Lit fog's strength before any is chosen.
pub const LIT_FOG_STRENGTH: f32 = 3.0;

/// The strengths the panel steps lit fog through.
const LIT_FOG_STRENGTHS: [f32; 8] = [0.5, 1.0, 2.0, 3.0, 5.0, 8.0, 12.0, 20.0];

/// Lit fog's strength a step down (`direction` < 0) or up: the next of
/// [`LIT_FOG_STRENGTHS`] below or above it (from one not in the list too),
/// and none past the ends, the same.
fn step_lit_fog_strength(strength: f32, direction: i8) -> f32 {
    let next = if direction < 0 {
        LIT_FOG_STRENGTHS.into_iter().rev().find(|s| *s < strength)
    } else {
        LIT_FOG_STRENGTHS.into_iter().find(|s| *s > strength)
    };
    next.unwrap_or(strength)
}

/// A strength as the panel shows it: whole, or to a tenth.
fn strength_text(strength: f32) -> String {
    if strength.fract() == 0.0 { format!("{strength:.0}") } else { format!("{strength:.1}") }
}

pub(crate) fn settings_path() -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA").or_else(|| std::env::var_os("XDG_CONFIG_HOME"))?;
    Some(PathBuf::from(base).join("halo_rt").join("settings.txt"))
}

impl SavedSettings {
    /// The viewer's settings before any are changed.
    fn defaults() -> Self {
        SavedSettings {
            lighting: LightingSettings::default(),
            restir: true,
            dlss_rr: true,
            dlss_quality: "Auto".into(),
            show_stats: true,
            lit_fog: false,
            lit_fog_strength: LIT_FOG_STRENGTH,
            nrc: false,
            tone_mapper: ToneMapper::default(),
            dynamic_exposure: ExposureLevel::default(),
        }
    }

    /// The saved settings, or `None` before any were saved.
    pub fn load() -> Option<Self> {
        Some(Self::parse(&std::fs::read_to_string(settings_path()?).ok()?))
    }

    /// The settings a file's text holds: a key it hasn't, or whose value
    /// doesn't parse, the default.
    fn parse(text: &str) -> Self {
        let mut settings = Self::defaults();
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else { continue };
            let (key, value) = (key.trim(), value.trim());
            let number = value.parse::<f32>().ok().filter(|v| v.is_finite());
            let flag = value == "true";
            match key {
                "emissive" => settings.lighting.emissive_scale = number.unwrap_or(settings.lighting.emissive_scale),
                "sun" => settings.lighting.sun_scale = number.unwrap_or(settings.lighting.sun_scale),
                "sky" => settings.lighting.sky_scale = number.unwrap_or(settings.lighting.sky_scale),
                "exposure" => settings.lighting.exposure_ev100 = number.unwrap_or(settings.lighting.exposure_ev100),
                "restir" => settings.restir = flag,
                "dlss_rr" => settings.dlss_rr = flag,
                "dlss_quality" => settings.dlss_quality = value.to_string(),
                "stats" => settings.show_stats = flag,
                "lit_fog" => settings.lit_fog = flag,
                "lit_fog_strength" => settings.lit_fog_strength = number.filter(|s| *s > 0.0).unwrap_or(settings.lit_fog_strength),
                "nrc" => settings.nrc = flag,
                "tone_mapper" => settings.tone_mapper = ToneMapper::by_name(value).unwrap_or(settings.tone_mapper),
                "dynamic_exposure" => settings.dynamic_exposure = ExposureLevel::by_name(value).unwrap_or(settings.dynamic_exposure),
                _ => {}
            }
        }
        settings
    }

    /// The file's text.
    fn text(&self) -> String {
        let l = &self.lighting;
        format!(
            "# halo_rt's options (F10 in the viewer)\nemissive = {}\nsun = {}\nsky = {}\nexposure = {}\nrestir = {}\ndlss_rr = {}\ndlss_quality = {}\nstats = {}\nlit_fog = {}\nlit_fog_strength = {}\nnrc = {}\ntone_mapper = {}\ndynamic_exposure = {}\n",
            l.emissive_scale,
            l.sun_scale,
            l.sky_scale,
            l.exposure_ev100,
            self.restir,
            self.dlss_rr,
            self.dlss_quality,
            self.show_stats,
            self.lit_fog,
            self.lit_fog_strength,
            self.nrc,
            self.tone_mapper.name(),
            self.dynamic_exposure.name()
        )
    }

    fn save(&self) -> std::io::Result<()> {
        let path = settings_path().ok_or_else(|| std::io::Error::other("no configuration folder"))?;
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        std::fs::write(path, self.text())
    }
}

#[cfg(feature = "dlss")]
const QUALITIES: [DlssPerfQualityMode; 6] = [
    DlssPerfQualityMode::Auto,
    DlssPerfQualityMode::Dlaa,
    DlssPerfQualityMode::Quality,
    DlssPerfQualityMode::Balanced,
    DlssPerfQualityMode::Performance,
    DlssPerfQualityMode::UltraPerformance,
];

#[cfg(feature = "dlss")]
fn quality_by_name(name: &str) -> Option<DlssPerfQualityMode> {
    QUALITIES.into_iter().find(|q| format!("{q:?}") == name)
}

/// A row of the panel.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
enum Row {
    DlssRr,
    DlssQuality,
    Sun,
    Sky,
    Emissive,
    Exposure,
    ToneMapper,
    DynamicExposure,
    LitFog,
    LitFogStrength,
    Nrc,
    Stats,
    Reset,
}

/// A button: its row, and which way it moves the setting (-1, +1, or 0 to
/// toggle or cycle).
#[derive(Component, Clone, Copy, Debug, PartialEq)]
struct OptionButton(Row, i8);

/// The text of a row's value.
#[derive(Component)]
struct RowLabel(Row);

#[derive(Component)]
struct PanelRoot;

const BUTTON: Color = Color::srgba(0.2, 0.3, 0.45, 0.9);
const BUTTON_HOVER: Color = Color::srgba(0.3, 0.45, 0.65, 0.95);

fn spawn_panel(mut commands: Commands) {
    let rows = [
        Row::DlssRr,
        Row::DlssQuality,
        Row::Sun,
        Row::Sky,
        Row::Emissive,
        Row::Exposure,
        Row::ToneMapper,
        Row::DynamicExposure,
        Row::LitFog,
        Row::LitFogStrength,
        Row::Nrc,
        Row::Stats,
        Row::Reset,
    ];
    let panel = commands
        .spawn((
            PanelRoot,
            Name::new("options"),
            Node {
                position_type: PositionType::Absolute,
                left: percent(50),
                top: percent(50),
                margin: UiRect { left: px(-210.0), top: px(-200.0), ..default() },
                width: px(420.0),
                flex_direction: FlexDirection::Column,
                row_gap: px(6.0),
                padding: px(14.0).all(),
                border_radius: BorderRadius::all(px(8.0)),
                display: Display::None,
                ..default()
            },
            BackgroundColor(Color::srgba(0.05, 0.07, 0.10, 0.92)),
            GlobalZIndex(10),
        ))
        .id();
    commands.spawn((
        Text::new("Options  (F10 closes)"),
        TextFont { font_size: FontSize::Px(18.0), ..default() },
        ChildOf(panel),
    ));
    for row in rows {
        let line = commands
            .spawn((
                Node { flex_direction: FlexDirection::Row, align_items: AlignItems::Center, column_gap: px(6.0), ..default() },
                ChildOf(panel),
            ))
            .id();
        commands.spawn((
            RowLabel(row),
            Text::default(),
            TextFont { font_size: FontSize::Px(14.0), ..default() },
            Node { flex_grow: 1.0, ..default() },
            ChildOf(line),
        ));
        let buttons: &[(i8, &str)] = match row {
            Row::Sun | Row::Sky | Row::Emissive | Row::Exposure | Row::LitFogStrength => &[(-1, "-"), (1, "+")],
            Row::Reset => &[(0, "Reset")],
            _ => &[(0, "Change")],
        };
        for &(direction, caption) in buttons {
            commands
                .spawn((
                OptionButton(row, direction),
                Node {
                    padding: UiRect::axes(px(10.0), px(3.0)),
                    border_radius: BorderRadius::all(px(4.0)),
                    ..default()
                },
                BackgroundColor(BUTTON),
                ChildOf(line),
                children![(Text::new(caption), TextFont { font_size: FontSize::Px(14.0), ..default() }, Pickable::IGNORE)],
            ))
                .observe(|click: On<bevy::picking::events::PointerClick>, buttons: Query<&OptionButton>, mut pressed: ResMut<PressedButtons>| {
                    if let Ok(button) = buttons.get(click.entity) {
                        pressed.0.push(*button);
                    }
                })
                .observe(|over: On<bevy::picking::events::PointerOver>, mut colors: Query<&mut BackgroundColor>| {
                    if let Ok(mut color) = colors.get_mut(over.entity) {
                        color.0 = BUTTON_HOVER;
                    }
                })
                .observe(|out: On<bevy::picking::events::PointerOut>, mut colors: Query<&mut BackgroundColor>| {
                    if let Ok(mut color) = colors.get_mut(out.entity) {
                        color.0 = BUTTON;
                    }
                });
        }
    }
}

/// F10: open or close the panel.
fn toggle_panel(
    keys: Res<ButtonInput<KeyCode>>,
    mut panel: ResMut<OptionsPanel>,
    mut root: Single<&mut Node, With<PanelRoot>>,
    window: Single<(&mut Window, &mut bevy::window::CursorOptions), With<bevy::window::PrimaryWindow>>,
) {
    if !keys.just_pressed(KeyCode::F10) {
        return;
    }
    let (_, mut cursor) = window.into_inner();
    flip_panel(&mut panel, &mut root, &mut cursor);
}

/// The panel opened or closed (F10's, and `HALO_RT_TEST_OPTIONS`' `panel`).
fn flip_panel(panel: &mut OptionsPanel, root: &mut Node, cursor: &mut bevy::window::CursorOptions) {
    panel.open = !panel.open;
    root.display = if panel.open { Display::Flex } else { Display::None };
    if panel.open {
        // (the mouse is the viewer's while the panel is open)
        cursor.grab_mode = bevy::window::CursorGrabMode::None;
        cursor.visible = true;
    }
}

/// Buttons clicked since the last update (and the names of those pressed
/// by [`test_options`], for its log after them).
#[derive(Resource, Default)]
struct PressedButtons(Vec<OptionButton>, Vec<&'static str>);

/// The buttons `HALO_RT_TEST_OPTIONS` names, by name.
const TEST_BUTTONS: [(&str, OptionButton); 7] = [
    ("lit_fog", OptionButton(Row::LitFog, 0)),
    ("lit_fog_strength+", OptionButton(Row::LitFogStrength, 1)),
    ("lit_fog_strength-", OptionButton(Row::LitFogStrength, -1)),
    ("nrc", OptionButton(Row::Nrc, 0)),
    ("stats", OptionButton(Row::Stats, 0)),
    ("tone_mapper", OptionButton(Row::ToneMapper, 0)),
    ("dynamic_exposure", OptionButton(Row::DynamicExposure, 0)),
];

/// What a `HALO_RT_TEST_OPTIONS` entry presses: a button, or F10.
#[derive(Clone, Copy, Debug, PartialEq)]
enum TestPress {
    Button(OptionButton),
    Panel,
}

/// One `HALO_RT_TEST_OPTIONS` entry, `<frame>:<name>`.
fn parse_test_press(entry: &str) -> Result<(u32, &'static str, TestPress), String> {
    let (frame, name) = entry.split_once(':').ok_or("no <frame>:")?;
    let frame = frame.trim().parse::<u32>().map_err(|e| format!("frame {frame:?}: {e}"))?;
    let name = name.trim();
    if name == "panel" {
        return Ok((frame, "panel", TestPress::Panel));
    }
    let &(name, button) = TEST_BUTTONS.iter().find(|(n, _)| *n == name).ok_or_else(|| format!("no button {name:?}"))?;
    Ok((frame, name, TestPress::Button(button)))
}

/// `HALO_RT_TEST_OPTIONS="<frame>:<name>[;<frame>:<name>...]"`: the panel's
/// buttons pressed by script at frames of Bevy's `FrameCount` (names
/// `lit_fog`, `lit_fog_strength+`, `lit_fog_strength-`, `nrc`, `stats`,
/// `tone_mapper`, `dynamic_exposure`), and
/// `panel` the panel opened or closed as F10 does; an entry that doesn't
/// parse is left out with a warning. Read once.
fn test_presses() -> &'static [(u32, &'static str, TestPress)] {
    static PRESSES: std::sync::OnceLock<Vec<(u32, &'static str, TestPress)>> = std::sync::OnceLock::new();
    PRESSES.get_or_init(|| {
        std::env::var("HALO_RT_TEST_OPTIONS")
            .unwrap_or_default()
            .split(';')
            .filter(|entry| !entry.trim().is_empty())
            .filter_map(|entry| match parse_test_press(entry) {
                Ok(press) => Some(press),
                Err(e) => {
                    warn!("HALO_RT_TEST_OPTIONS: {entry:?} left out: {e}");
                    None
                }
            })
            .collect()
    })
}

/// `HALO_RT_TEST_OPTIONS`' buttons at their frames ([`test_presses`]), as
/// clicks are, and the panel as F10 opens it.
fn test_options(
    frames: Res<bevy::diagnostic::FrameCount>,
    mut pressed: ResMut<PressedButtons>,
    mut panel: ResMut<OptionsPanel>,
    mut root: Single<&mut Node, With<PanelRoot>>,
    mut cursor: Single<&mut bevy::window::CursorOptions, With<bevy::window::PrimaryWindow>>,
) {
    for &(frame, name, press) in test_presses() {
        if frame == frames.0 {
            match press {
                TestPress::Button(button) => pressed.0.push(button),
                TestPress::Panel => flip_panel(&mut panel, &mut root, &mut cursor),
            }
            pressed.1.push(name);
        }
    }
}

/// What [`test_options`] pressed, and the state after.
fn log_test_options(
    frames: Res<bevy::diagnostic::FrameCount>,
    mut pressed: ResMut<PressedButtons>,
    panel: Res<OptionsPanel>,
    lit_fog: Option<Res<LitFog>>,
    nrc: Res<NrcToggle>,
    tone_mapper: Res<ToneMapperChoice>,
    dynamic_exposure: Res<DynamicExposureChoice>,
) {
    if pressed.1.is_empty() {
        return;
    }
    let names = std::mem::take(&mut pressed.1).join(", ");
    let lit = lit_fog.map_or("no lit fog (needs the game's fog)".to_string(), |lit| {
        format!("lit fog {}, strength {}", if lit.on { "on" } else { "off" }, strength_text(lit.strength))
    });
    info!(
        "test options at frame {}: pressed {names}: panel {}, {lit}, NRC {}, stats text {}, tone mapper {}, dynamic exposure {}",
        frames.0,
        if panel.open { "open" } else { "closed" },
        if nrc.on { "on" } else { "off" },
        if panel.show_stats { "on" } else { "off" },
        tone_mapper.0.name(),
        dynamic_exposure.0.name()
    );
}

fn press_buttons(
    mut pressed: ResMut<PressedButtons>,
    mut panel: ResMut<OptionsPanel>,
    mut lighting: ResMut<LightingSettings>,
    mut lit_fog: Option<ResMut<LitFog>>,
    mut nrc: ResMut<NrcToggle>,
    mut tone_mapper: ResMut<ToneMapperChoice>,
    mut dynamic_exposure: ResMut<DynamicExposureChoice>,
    #[cfg(feature = "nrc")] nrc_availability: Option<Res<bevy_solarik::SolarikNrcAvailability>>,
    #[cfg(feature = "dlss")] camera: Query<(Entity, Option<&mut Dlss<DlssRayReconstructionFeature>>), With<SolarikLighting>>,
    #[cfg(feature = "dlss")] dlss_supported: Option<Res<DlssRayReconstructionSupported>>,
    mut commands: Commands,
) {
    #[cfg(feature = "dlss")]
    let mut camera = camera;
    #[cfg(feature = "nrc")]
    let nrc_blocked = nrc_unavailable(nrc_availability.as_deref());
    #[cfg(not(feature = "nrc"))]
    let nrc_blocked = nrc_unavailable(None);
    for OptionButton(row, direction) in std::mem::take(&mut pressed.0) {
        let step = if direction < 0 { 1.0 / 1.25 } else { 1.25 };
        match row {
            Row::Sun => lighting.sun_scale *= step,
            Row::Sky => lighting.sky_scale *= step,
            Row::Emissive => lighting.emissive_scale *= step,
            Row::Exposure => lighting.exposure_ev100 += 0.5 * direction as f32,
            Row::Reset => *lighting = LightingSettings::default(),
            // (applied by apply_tone_mapper, unless HALO_RT_TONEMAP holds
            // the run's)
            Row::ToneMapper => tone_mapper.0 = tone_mapper.0.next(),
            // (applied by apply_dynamic_exposure, unless the run has its own)
            Row::DynamicExposure => dynamic_exposure.0 = dynamic_exposure.0.next(),
            Row::Stats => {
                panel.show_stats = !panel.show_stats;
                panel.stats_pressed = true;
            }
            // (none without the game's fog)
            Row::LitFog => {
                if let Some(lit) = lit_fog.as_deref_mut() {
                    lit.on = !lit.on;
                    panel.lit_fog_pressed = true;
                }
            }
            Row::LitFogStrength => {
                if let Some(lit) = lit_fog.as_deref_mut() {
                    lit.strength = step_lit_fog_strength(lit.strength, direction);
                    panel.lit_fog_pressed = true;
                }
            }
            // (none where NRC can't run: not built, not initialized, or
            // failed)
            Row::Nrc => {
                if nrc_blocked.is_none() {
                    nrc.on = !nrc.on;
                    panel.nrc_pressed = true;
                }
            }
            #[cfg(feature = "dlss")]
            Row::DlssRr => {
                if dlss_supported.is_some() {
                    for (entity, dlss) in &camera {
                        set_dlss_rr(&mut commands, entity, dlss.is_none(), None);
                    }
                }
            }
            #[cfg(feature = "dlss")]
            Row::DlssQuality => {
                for (_, dlss) in &mut camera {
                    if let Some(mut dlss) = dlss {
                        let index = QUALITIES.iter().position(|q| *q == dlss.perf_quality_mode).unwrap_or(0);
                        dlss.perf_quality_mode = QUALITIES[(index + 1) % QUALITIES.len()];
                    }
                }
            }
            #[cfg(not(feature = "dlss"))]
            Row::DlssRr | Row::DlssQuality => {}
        }
    }
    let _ = &mut commands;
}

#[cfg(feature = "dlss")]
/// DLSS Ray Reconstruction on or off. (Turning it on again is best done
/// with a restart: a camera that already renders may not take it.)
fn set_dlss_rr(commands: &mut Commands, camera: Entity, on: bool, quality: Option<DlssPerfQualityMode>) {
    use bevy::render::camera::{MipBias, TemporalJitter};
    if on {
        let mut dlss = Dlss::<DlssRayReconstructionFeature>::default();
        if let Some(quality) = quality {
            dlss.perf_quality_mode = quality;
        }
        commands.entity(camera).insert(dlss);
    } else {
        commands.entity(camera).remove::<(Dlss<DlssRayReconstructionFeature>, TemporalJitter, MipBias)>();
    }
}

fn label_rows(
    panel: Res<OptionsPanel>,
    lighting: Res<LightingSettings>,
    lit_fog: Option<Res<LitFog>>,
    nrc: Res<NrcToggle>,
    tone_mapper: Res<ToneMapperChoice>,
    (dynamic_exposure, exposed): (Res<DynamicExposureChoice>, Query<&DynamicExposure>),
    first_reveal: Option<Res<crate::reveal::FirstReveal>>,
    #[cfg(feature = "nrc")] nrc_availability: Option<Res<bevy_solarik::SolarikNrcAvailability>>,
    #[cfg(feature = "dlss")] dlss: Query<Option<&Dlss<DlssRayReconstructionFeature>>, With<SolarikLighting>>,
    #[cfg(feature = "dlss")] dlss_supported: Option<Res<DlssRayReconstructionSupported>>,
    mut labels: Query<(&RowLabel, &mut Text)>,
) {
    if !panel.open {
        return;
    }
    let on_off = |on: bool| if on { "on" } else { "off" };
    #[cfg(feature = "nrc")]
    let nrc_blocked = nrc_unavailable(nrc_availability.as_deref());
    #[cfg(not(feature = "nrc"))]
    let nrc_blocked = nrc_unavailable(None);
    #[cfg(feature = "nrc")]
    let phase = nrc_phase(nrc_availability.as_deref());
    #[cfg(not(feature = "nrc"))]
    let phase = NrcPhase::Off;
    let phase = if nrc_released(first_reveal.as_deref()) { phase } else { NrcPhase::AfterLoading };
    #[cfg(feature = "dlss")]
    let (rr, quality) = match (dlss_supported.is_some(), dlss.iter().next().flatten()) {
        (false, _) => ("not supported on this GPU".to_string(), "-".to_string()),
        (true, Some(dlss)) => ("on".to_string(), format!("{:?}", dlss.perf_quality_mode)),
        (true, None) => ("off".to_string(), "-".to_string()),
    };
    #[cfg(not(feature = "dlss"))]
    let (rr, quality) = ("not built (--features dlss)".to_string(), "-".to_string());
    for (RowLabel(row), mut text) in &mut labels {
        text.0 = match row {
            Row::DlssRr => format!("DLSS Ray Reconstruction: {rr}"),
            Row::DlssQuality => format!("DLSS quality: {quality}"),
            Row::Sun => format!("Sun: {:.0}", lighting.sun_scale),
            Row::Sky => format!("Sky: {:.0}", lighting.sky_scale),
            Row::Emissive => format!("Emissive: {:.0}", lighting.emissive_scale),
            Row::Exposure => format!("Exposure: EV {:.1}", lighting.exposure_ev100),
            Row::ToneMapper => match tonemap_override() {
                None => format!("Tone mapper: {}", tone_mapper.0.name()),
                Some(given) => format!(
                    "Tone mapper: {} (HALO_RT_TONEMAP's {}{given:?} in force)",
                    tone_mapper.0.name(),
                    if tonemap_override_punchy() { "punchy " } else { "" }
                ),
            },
            Row::DynamicExposure => {
                let now = exposed.iter().find_map(DynamicExposure::reading).map(|r| format!(" ({:+.1} stops now)", r.stops)).unwrap_or_default();
                let held = if dynamic_exposure_override().is_some() { " (this run's own in force)" } else { "" };
                format!("Dynamic exposure: {}{held}{now}", dynamic_exposure.0.name())
            }
            Row::LitFog => match lit_fog.as_deref() {
                Some(lit) => format!("Lit fog: {}", on_off(lit.on)),
                None => "Lit fog: - (needs the game's fog)".to_string(),
            },
            Row::LitFogStrength => match lit_fog.as_deref() {
                Some(lit) => format!("Lit fog strength: {}", strength_text(lit.strength)),
                None => "Lit fog strength: -".to_string(),
            },
            Row::Nrc => match nrc_blocked {
                None => format!("NRC (neural radiance cache): {}", nrc_value(nrc.on, phase)),
                Some(why) => format!("NRC: - ({why})"),
            },
            Row::Stats => format!("Stats text: {}", on_off(panel.show_stats)),
            Row::Reset => "Light levels".to_string(),
        };
    }
}

/// The saved settings the camera could not take when it was made: ReSTIR,
/// and DLSS (applied once the camera renders; see `start_camera`).
#[derive(Resource)]
pub struct PendingSettings(pub SavedSettings);

fn apply_saved(
    mut commands: Commands,
    pending: Option<Res<PendingSettings>>,
    mut panel: ResMut<OptionsPanel>,
    solari: Query<(Entity, &Camera), With<SolarikLighting>>,
    #[cfg(feature = "dlss")] dlss_supported: Option<Res<DlssRayReconstructionSupported>>,
    #[cfg(feature = "dlss")] mut dlss: Query<&mut Dlss<DlssRayReconstructionFeature>>,
) {
    let Some(pending) = pending else { return };
    let Some((entity, camera)) = solari.iter().next() else { return };
    if !camera.is_active {
        return;
    }
    let saved = &pending.0;
    // (Solarik has no ReSTIR switch: the saved one is kept, unused)
    panel.show_stats = stats_override().unwrap_or(saved.show_stats);
    // (DLSS is on the camera from the start, as it has to be: added to a
    // camera that already renders, it stays off; so the saved quality is
    // set on it, and turning it off removes it)
    #[cfg(feature = "dlss")]
    if dlss_supported.is_some() {
        if !saved.dlss_rr {
            set_dlss_rr(&mut commands, entity, false, None);
        } else if let (Some(quality), Ok(mut dlss)) = (quality_by_name(&saved.dlss_quality), dlss.get_mut(entity)) {
            dlss.perf_quality_mode = quality;
        }
    }
    let _ = entity;
    commands.remove_resource::<PendingSettings>();
}

/// Whether the stats text shows whatever the saved options say
/// (`HALO_RT_STATS=0` hidden, `=1` shown; unset, the saved choice): for the
/// measuring harness, whose pictures are compared between builds and whose
/// noise measure the stats' changing digits would land in. The panel can
/// still turn it, but the value it was given is not saved as the user's
/// choice (see [`save_settings`]). Read once.
fn stats_override() -> Option<bool> {
    static STATS: std::sync::OnceLock<Option<bool>> = std::sync::OnceLock::new();
    *STATS.get_or_init(|| match std::env::var("HALO_RT_STATS").ok().as_deref().map(str::trim) {
        Some("0") => Some(false),
        Some("1") => Some(true),
        _ => None,
    })
}

/// The exposure for this run in place of the saved one
/// (`HALO_RT_EXPOSURE=<ev100>`; unset or not a number, the saved choice): for
/// measuring, where captures are compared at one exposure whatever the
/// user's options hold. The level's dimming still applies on top
/// (`apply_level_exposure`), and the value is not saved as the user's choice
/// (see [`save_settings`]). Read once.
pub fn exposure_override() -> Option<f32> {
    static EXPOSURE: std::sync::OnceLock<Option<f32>> = std::sync::OnceLock::new();
    *EXPOSURE.get_or_init(|| {
        std::env::var("HALO_RT_EXPOSURE").ok().and_then(|v| v.trim().parse::<f32>().ok()).filter(|v| v.is_finite())
    })
}

/// Marks the stats text, which the panel can hide.
#[derive(Component)]
pub struct StatsText;

fn show_stats(panel: Res<OptionsPanel>, mut texts: Query<&mut Visibility, With<StatsText>>) {
    if !panel.is_changed() {
        return;
    }
    for mut visibility in &mut texts {
        *visibility = if panel.show_stats { Visibility::Inherited } else { Visibility::Hidden };
    }
}

/// Saves the settings when they change (checked once a second).
fn save_settings(
    time: Res<Time>,
    mut since: Local<f32>,
    mut last: Local<Option<SavedSettings>>,
    pending: Option<Res<PendingSettings>>,
    panel: Res<OptionsPanel>,
    lighting: Res<LightingSettings>,
    lit_fog: Option<Res<LitFog>>,
    nrc: Res<NrcToggle>,
    tone_mapper: Res<ToneMapperChoice>,
    dynamic_exposure: Res<DynamicExposureChoice>,
    #[cfg(feature = "dlss")] dlss: Query<Option<&Dlss<DlssRayReconstructionFeature>>, With<SolarikLighting>>,
    #[cfg(feature = "dlss")] dlss_supported: Option<Res<DlssRayReconstructionSupported>>,
) {
    *since += time.delta_secs();
    if *since < 1.0 || pending.is_some() {
        return;
    }
    *since = 0.0;
    // (against what the file holds, or the defaults: nothing is written
    // until something changes)
    let last = last.get_or_insert_with(|| SavedSettings::load().unwrap_or_else(SavedSettings::defaults));
    // (where DLSS can't run, as in a build run without its libraries, or is
    // kept off for the run by HALO_RT_NO_DLSS, the saved choice is kept:
    // off there, it was saved off for every run)
    #[cfg(feature = "dlss")]
    let dlss_can_run = dlss_supported.is_some() && std::env::var_os("HALO_RT_NO_DLSS").is_none();
    #[cfg(feature = "dlss")]
    let (dlss_rr, dlss_quality) = match (dlss.iter().next().flatten(), dlss_can_run) {
        (Some(dlss), _) => (true, format!("{:?}", dlss.perf_quality_mode)),
        (None, true) => (false, last.dlss_quality.clone()),
        (None, false) => (last.dlss_rr, last.dlss_quality.clone()),
    };
    #[cfg(not(feature = "dlss"))]
    let (dlss_rr, dlss_quality) = (last.dlss_rr, last.dlss_quality.clone());
    let mut lighting = lighting.clone();
    // (given by HALO_RT_EXPOSURE: the file's value kept, even if the
    // exposure was turned during the run)
    if exposure_override().is_some() {
        lighting.exposure_ev100 = last.lighting.exposure_ev100;
    }
    // (lit fog from its resource; without the game's fog, or given by
    // --lit-fog and not turned in the panel, the file's values kept)
    let (lit_fog, lit_fog_strength) = match lit_fog.as_deref() {
        Some(lit) if crate::fog::lit_fog_override().is_none() || panel.lit_fog_pressed => (lit.on, lit.strength),
        _ => (last.lit_fog, last.lit_fog_strength),
    };
    let current = SavedSettings {
        lighting,
        restir: last.restir,
        dlss_rr,
        dlss_quality,
        // (given by HALO_RT_STATS and not turned in the panel: the file's
        // value kept)
        show_stats: if stats_override().is_some() && !panel.stats_pressed { last.show_stats } else { panel.show_stats },
        lit_fog,
        lit_fog_strength,
        // (given by SOLARIK_NRC and not turned in the panel: the file's
        // value kept; the panel turns it only where NRC can run)
        nrc: if nrc_override().is_some() && !panel.nrc_pressed { last.nrc } else { nrc.on },
        // (the row's choice, saved even while HALO_RT_TONEMAP holds the
        // run's: the resource starts from the file, so it changes only when
        // the row is turned)
        tone_mapper: tone_mapper.0,
        // (the same: saved, whatever the run's own)
        dynamic_exposure: dynamic_exposure.0,
    };
    if *last == current {
        return;
    }
    if let Err(e) = current.save() {
        warn!("saving the options: {e}");
    }
    *last = current;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file from before lit fog loads it off at the default strength; a
    /// strength that isn't a number above 0 keeps the default.
    #[test]
    fn settings_text_lit_fog() {
        let old = "# halo_rt's options (F10 in the viewer)\nemissive = 2\nsun = 3\nsky = 1\nexposure = 9.5\nrestir = true\ndlss_rr = false\ndlss_quality = Quality\nstats = false\n";
        let settings = SavedSettings::parse(old);
        assert!(!settings.lit_fog);
        assert_eq!(settings.lit_fog_strength, LIT_FOG_STRENGTH);
        // (and NRC off: opt-in)
        assert!(!settings.nrc);
        assert_eq!(settings.dlss_quality, "Quality");
        assert!(!settings.show_stats);
        for bad in ["0", "-2", "nan", "inf", "bright"] {
            let settings = SavedSettings::parse(&format!("lit_fog = true\nlit_fog_strength = {bad}\n"));
            assert!(settings.lit_fog);
            assert_eq!(settings.lit_fog_strength, LIT_FOG_STRENGTH, "{bad}");
        }
    }

    /// A file from before dynamic exposure loads it off, as does a name it
    /// doesn't know; each level reads back the same.
    #[test]
    fn settings_text_dynamic_exposure() {
        let old = "# halo_rt's options (F10 in the viewer)\nexposure = 9.2\nnrc = false\ntone_mapper = AgX punchy\n";
        let settings = SavedSettings::parse(old);
        assert_eq!((settings.tone_mapper, settings.dynamic_exposure), (ToneMapper::AgxPunchy, ExposureLevel::Off));
        assert_eq!(SavedSettings::parse("dynamic_exposure = bright\n").dynamic_exposure, ExposureLevel::Off);
        for level in ExposureLevel::ALL {
            let settings = SavedSettings { dynamic_exposure: level, ..SavedSettings::defaults() };
            assert!(settings.text().contains(&format!("\ndynamic_exposure = {}\n", level.name())));
            assert!(SavedSettings::parse(&settings.text()) == settings);
        }
    }

    /// What is written reads back the same.
    #[test]
    fn settings_text_round_trip() {
        let mut settings = SavedSettings::defaults();
        settings.lit_fog = true;
        settings.lit_fog_strength = 0.5;
        settings.dlss_quality = "Dlaa".into();
        settings.lighting.exposure_ev100 = 8.25;
        settings.nrc = true;
        let text = settings.text();
        assert!(text.contains("\nlit_fog = true\n") && text.contains("\nlit_fog_strength = 0.5\n"));
        assert!(text.contains("\nnrc = true\n"));
        assert!(SavedSettings::parse(&text) == settings);
        assert!(SavedSettings::parse(&SavedSettings::defaults().text()) == SavedSettings::defaults());
    }

    /// A file from before the tone mapper row loads TonyMcMapface, the
    /// look before it; a name it doesn't know keeps the default too.
    #[test]
    fn settings_text_tonemapping_default() {
        let old = "# halo_rt's options (F10 in the viewer)\nemissive = 2\nsun = 3\nsky = 1\nexposure = 9.5\nrestir = true\ndlss_rr = true\ndlss_quality = Auto\nstats = true\nlit_fog = false\nlit_fog_strength = 3\nnrc = false\n";
        let settings = SavedSettings::parse(old);
        assert_eq!(settings.tone_mapper, ToneMapper::TonyMcMapface);
        assert_eq!(settings.tone_mapper.tonemapping(), Tonemapping::default());
        assert_eq!(SavedSettings::defaults().tone_mapper.tonemapping(), Tonemapping::TonyMcMapface);
        for bad in ["", "filmic", "none", "tony"] {
            assert_eq!(SavedSettings::parse(&format!("tone_mapper = {bad}\n")).tone_mapper, ToneMapper::TonyMcMapface, "{bad}");
        }
        assert_eq!(SavedSettings::parse("tone_mapper = agx\n").tone_mapper, ToneMapper::AgX);
        assert_eq!(SavedSettings::parse("tone_mapper =  ACES \n").tone_mapper, ToneMapper::Aces);
        assert_eq!(SavedSettings::parse("tone_mapper = agx PUNCHY\n").tone_mapper, ToneMapper::AgxPunchy);
        assert_eq!(SavedSettings::parse("tone_mapper = agx_punchy\n").tone_mapper, ToneMapper::TonyMcMapface);
    }

    /// Each tone mapper is written by its name and reads back the same.
    #[test]
    fn settings_text_tonemapping_round_trip() {
        for (tone_mapper, name, tonemapping) in [
            (ToneMapper::TonyMcMapface, "TonyMcMapface", Tonemapping::TonyMcMapface),
            (ToneMapper::Aces, "ACES", Tonemapping::AcesFitted),
            (ToneMapper::AgX, "AgX", Tonemapping::AgX),
            (ToneMapper::AgxPunchy, "AgX punchy", Tonemapping::AgX),
        ] {
            let mut settings = SavedSettings::defaults();
            settings.tone_mapper = tone_mapper;
            let text = settings.text();
            assert!(text.contains(&format!("\ntone_mapper = {name}\n")), "{text}");
            assert!(SavedSettings::parse(&text) == settings, "{name}");
            assert_eq!(tone_mapper.tonemapping(), tonemapping);
        }
    }

    /// The row cycles TonyMcMapface, ACES, AgX, AgX punchy and back.
    #[test]
    fn tonemapping_row_cycles() {
        assert_eq!(ToneMapper::TonyMcMapface.next(), ToneMapper::Aces);
        assert_eq!(ToneMapper::Aces.next(), ToneMapper::AgX);
        assert_eq!(ToneMapper::AgX.next(), ToneMapper::AgxPunchy);
        assert_eq!(ToneMapper::AgxPunchy.next(), ToneMapper::TonyMcMapface);
        assert_eq!(parse_test_press("40:tone_mapper"), Ok((40, "tone_mapper", TestPress::Button(OptionButton(Row::ToneMapper, 0)))));
    }

    /// The reference's Punchy look as it was the default before the pivot.
    const REFERENCE_PUNCH: AgxPunch = AgxPunch { pivot: 0.0, ..AgxPunch::DEFAULT };

    /// `HALO_RT_AGX_PUNCH`: a power, and a saturation, and a pivot.
    #[test]
    fn agx_punch_parses() {
        assert_eq!(parse_agx_punch("1.35,1.4"), Some(AgxPunch::DEFAULT));
        assert_eq!(parse_agx_punch("1.35,1.4,1"), Some(AgxPunch::DEFAULT));
        assert_eq!(parse_agx_punch("1.35,1.4,0"), Some(REFERENCE_PUNCH));
        assert_eq!(parse_agx_punch(" 1.2 , 1.6 , 0.5 "), Some(AgxPunch { power: 1.2, saturation: 1.6, pivot: 0.5 }));
        assert_eq!(parse_agx_punch("1.5"), Some(AgxPunch { power: 1.5, saturation: 1.4, pivot: 1.0 }));
        assert_eq!(parse_agx_punch("1,0"), Some(AgxPunch { power: 1.0, saturation: 0.0, pivot: 1.0 }));
        for bad in ["", "x", "0", "-1", "nan", "inf", "1.2,", "1.2,-1", "1.2,nan", "1,2,3", "1,2,-0.1", "1,2,nan", "1,2,", "1,2,1,1", ",1.4"] {
            assert_eq!(parse_agx_punch(bad), None, "{bad}");
        }
    }

    /// The punchy look's power law: none for a power of 1, and for the
    /// reference's 1.35 close to the reference's output on greys.
    #[test]
    fn agx_punch_fits_reference() {
        let (exponent, offset) = agx_punch_fit(1.0);
        assert!((exponent - 1.0).abs() < 1e-3 && offset.abs() < 1e-2, "{exponent} {offset}");
        let (gamma, gain) = agx_punch_section(AgxPunch { power: 1.0, ..REFERENCE_PUNCH });
        assert!((gamma - 1.0).abs() < 1e-3 && (gain - 1.0).abs() < 1e-2, "{gamma} {gain}");
        let (exponent, offset) = agx_punch_fit(1.35);
        assert!((exponent - 1.139).abs() < 0.01 && (offset + 0.897).abs() < 0.02, "{exponent} {offset}");
        for stops in [-4.0f32, -2.0, -1.0, 0.0, 1.0, 2.0, 3.0] {
            let reference = agx_grey(stops).powf(1.35);
            let ours = agx_grey(exponent * stops + offset);
            assert!((ours / reference - 1.0).abs() < 0.12, "{stops}: {ours} against {reference}");
        }
        // (and the section grade does the same as the stops: mid grey and a
        // stop above)
        let (gamma, gain) = agx_punch_section(REFERENCE_PUNCH);
        assert!((gamma - 0.878).abs() < 1e-3 && (gain - 0.714).abs() < 2e-3, "{gamma} {gain}");
        for linear in [0.18f32, 0.36] {
            let graded = (linear * gain).powf(1.0 / gamma);
            let stops = (linear / 0.18).log2();
            assert!(((graded / 0.18).log2() - (exponent * stops + offset)).abs() < 1e-3, "{linear}");
        }
    }

    /// The default holds mid grey at plain AgX's output with the reference's
    /// contrast about it; a pivot between goes between in stops.
    #[test]
    fn agx_punch_holds_mid_grey() {
        let graded = |punch: AgxPunch, stops: f32| {
            let (gamma, gain) = agx_punch_section(punch);
            ((0.18 * 2f32.powf(stops) * gain).powf(1.0 / gamma) / 0.18).log2()
        };
        let (exponent, offset) = agx_punch_fit(1.35);
        assert!(graded(AgxPunch::DEFAULT, 0.0).abs() < 1e-3);
        assert!((agx_grey(graded(AgxPunch::DEFAULT, 0.0)) - agx_grey(0.0)).abs() < 1e-4);
        assert!((graded(AgxPunch { pivot: 0.5, ..AgxPunch::DEFAULT }, 0.0) - offset * 0.5).abs() < 1e-3);
        for stops in [-3.0f32, -1.0, 1.0, 3.0] {
            assert!((graded(AgxPunch::DEFAULT, stops) - exponent * stops).abs() < 1e-3, "{stops}");
            // (darker shadows, brighter lights than plain AgX's)
            assert!((agx_grey(graded(AgxPunch::DEFAULT, stops)) > agx_grey(stops)) == (stops > 0.0), "{stops}");
        }
    }

    /// The punchy grading changes only its fields, and they go back.
    #[test]
    fn agx_punch_grading_restores() {
        let mut grading = ColorGrading::default();
        grading.global.exposure = 0.5;
        grading.midtones.gamma = 1.1;
        grading.shadows.lift = 0.01;
        let before = grading.clone();
        let kept = GradingBeforePunch::of(&grading);
        let mut punched = punch_grading(&grading, REFERENCE_PUNCH);
        assert_eq!(punched.global.post_saturation, 1.4);
        assert_eq!(punched.global.exposure, 0.5);
        assert_eq!(punched.shadows.lift, 0.01);
        assert!(punched.all_sections().all(|s| s.gamma == punched.highlights.gamma && s.gamma < 1.0 && s.gain < 1.0));
        kept.restore(&mut punched);
        assert_eq!(punched, before);
    }

    #[test]
    fn lit_fog_strength_steps() {
        assert_eq!(step_lit_fog_strength(3.0, 1), 5.0);
        assert_eq!(step_lit_fog_strength(3.0, -1), 2.0);
        // (the ends)
        assert_eq!(step_lit_fog_strength(20.0, 1), 20.0);
        assert_eq!(step_lit_fog_strength(0.5, -1), 0.5);
        // (from one not in the list)
        assert_eq!(step_lit_fog_strength(4.0, 1), 5.0);
        assert_eq!(step_lit_fog_strength(4.0, -1), 3.0);
        assert_eq!(step_lit_fog_strength(0.2, -1), 0.2);
        assert_eq!(step_lit_fog_strength(0.2, 1), 0.5);
        assert_eq!(step_lit_fog_strength(30.0, -1), 20.0);
        assert_eq!(strength_text(3.0), "3");
        assert_eq!(strength_text(0.5), "0.5");
    }

    #[test]
    fn test_options_entries() {
        let button = |row, direction| TestPress::Button(OptionButton(row, direction));
        assert_eq!(parse_test_press("120:lit_fog"), Ok((120, "lit_fog", button(Row::LitFog, 0))));
        assert_eq!(parse_test_press(" 5 : lit_fog_strength+"), Ok((5, "lit_fog_strength+", button(Row::LitFogStrength, 1))));
        assert_eq!(parse_test_press("6:lit_fog_strength-"), Ok((6, "lit_fog_strength-", button(Row::LitFogStrength, -1))));
        assert_eq!(parse_test_press("7:stats"), Ok((7, "stats", button(Row::Stats, 0))));
        assert_eq!(parse_test_press("3000:nrc"), Ok((3000, "nrc", button(Row::Nrc, 0))));
        assert_eq!(parse_test_press("9: panel"), Ok((9, "panel", TestPress::Panel)));
        assert!(parse_test_press("9:Panel").is_err());
        assert!(parse_test_press("lit_fog").is_err());
        assert!(parse_test_press("x:lit_fog").is_err());
        assert!(parse_test_press("8:sun").is_err());
    }

    #[test]
    fn nrc_row_says_what_nrc_does() {
        for phase in [NrcPhase::AfterLoading, NrcPhase::Off, NrcPhase::Compiling, NrcPhase::Serving] {
            assert_eq!(nrc_value(false, phase), "off");
        }
        assert_eq!(nrc_value(true, NrcPhase::AfterLoading), "on (after loading)");
        assert_eq!(nrc_value(true, NrcPhase::Compiling), "on (compiling shaders...)");
        assert_eq!(nrc_value(true, NrcPhase::WaitingForScene), "on (waiting for a level)");
        assert_eq!(nrc_value(true, NrcPhase::WarmingUp), "on (warming up)");
        assert_eq!(nrc_value(true, NrcPhase::Serving), "on");
        assert_eq!(nrc_value(true, NrcPhase::Off), "on (starting...)");
    }

    #[test]
    fn nrc_waits_for_the_first_reveal() {
        // (HALO_RT_NRC_AT_START unset in the tests)
        if nrc_at_start() {
            return;
        }
        assert!(!nrc_released(Some(&crate::reveal::FirstReveal(false))));
        assert!(nrc_released(Some(&crate::reveal::FirstReveal(true))));
        assert!(nrc_released(None));
    }
}
