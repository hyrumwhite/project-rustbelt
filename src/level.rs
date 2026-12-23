//! A Halo level as Bevy entities: its structure BSPs and the objects its
//! scenario places.

use crate::{
    material::{
        HaloCombinerParams, HaloEnvironment, HaloEnvironmentMaterial, HaloEnvironmentParams, HaloTransparentMaterial,
    },
    textures::{LuminanceGrid, TextureCache},
};
use bevy_solarik::prelude::RaytracingMesh3d;
use bevy::{
    asset::RenderAssetUsages,
    ecs::system::EntityCommands,
    mesh::{
        skinning::{SkinnedMesh, SkinnedMeshInverseBindposes},
        Indices, PrimitiveTopology, VertexAttributeValues,
    },
    math::Affine3A,
    platform::collections::{HashMap, HashSet},
    prelude::*,
};
use halo_map::{
    bsp,
    math::{halo_to_bevy, METERS_PER_WORLD_UNIT},
    model::{self, Model},
    objects::{self, Placement},
    shader::{self, ShaderInfo, ShaderType},
    CacheFile, TagRef,
};
use crate::clusters::{ClusterVisibility, LightPlace};
use std::sync::Arc;

/// An object's model shaders whose self-illumination animates
/// (`shader::ModelSelfIlluminationAnimation`): each its own copy of the
/// shader's material, whose emissive [`animate_self_illumination`] sets
/// every frame, the object's phase, and the object's change colours (as the
/// game gives them, unstepped: a30's crashed lifepod's lights flicker by
/// them). And a glowing surface whose light follows its object (see
/// [`GLOWS_FOLLOWING_OBJECT`]): its own copy of the rays' material.
#[derive(Component, Clone)]
pub struct AnimatedSelfIllumination {
    pub materials: Vec<(Handle<StandardMaterial>, Option<Handle<HaloEnvironmentMaterial>>, IlluminationAnimation)>,
    /// Each material's shader, which [`LevelBuilder::recolour`] colours in
    /// place.
    shaders: Vec<ShaderUse>,
    pub phase: f32,
    pub change_colors: [[f32; 3]; 4],
}

/// What moves an [`AnimatedSelfIllumination`]'s emissive: a model shader's
/// self-illumination, or a glowing surface's light (see
/// [`GLOWS_FOLLOWING_OBJECT`]): its radiance at full colour times its
/// shader's first coloured stage colour as the object has it now, as its
/// picture's (`animate_transparent`); or one that takes its object's change
/// colour (see [`colour_following_stage`]): that stage's colour mixed toward
/// `mix` by the stage's alpha, as its combiner mixes it ([`glow_color`]).
#[derive(Clone, Copy)]
pub enum IlluminationAnimation {
    Model(shader::ModelSelfIlluminationAnimation),
    Glow { stage: shader::StageColorAnimation, radiance: Vec3, mix: Option<[f32; 3]> },
}

/// A glow's colour now (see [`IlluminationAnimation::Glow`]): its stage's
/// colour with the object's functions and change colours, mixed toward
/// `mix` by the stage's alpha where it has one, each channel 0 to 1.
fn glow_color(
    stage: &shader::StageColorAnimation,
    mix: Option<[f32; 3]>,
    values: Option<&[f32; 4]>,
    colors: &[[f32; 3]; 4],
    seconds: f32,
    periodic: impl Fn(i16, f32) -> f32,
) -> Vec3 {
    let [r, g, b, a] = stage.evaluate(values, Some(colors), seconds, periodic);
    let color = Vec3::new(r, g, b);
    let color = mix.map_or(color, |to| color.lerp(Vec3::from(to), a.clamp(0.0, 1.0)));
    color.clamp(Vec3::ZERO, Vec3::ONE)
}

/// A moving object's mesh whose material its change colours can make anew
/// in place ([`LevelBuilder::recolour`]): the object's root, the piece's
/// uncoloured surface and shader, and whether this entity is the rays' (or
/// shares the rays' material) or the camera's alone.
#[derive(Component, Clone)]
pub struct Recolourable {
    pub root: Entity,
    base: Surface,
    shader: Option<ShaderUse>,
    traced: bool,
}

/// A model's shader and its permutation (which of its bitmaps' images it
/// draws with, see [`TextureCache::permuted`]).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct ShaderUse {
    datum: u32,
    permutation: u16,
}

/// The game's periodic functions, for the animations evaluated here.
#[derive(Resource)]
pub struct PeriodicTables(pub [[u8; 1024]; 12]);

impl Default for PeriodicTables {
    fn default() -> Self {
        PeriodicTables(halo_map::object_functions::periodic_function_tables())
    }
}

/// `periodic_function_evaluate`, with the game's tables (made once).
pub fn periodic_function(function: i16, time: f32) -> f32 {
    static TABLES: std::sync::OnceLock<[[u8; 1024]; 12]> = std::sync::OnceLock::new();
    let tables = TABLES.get_or_init(halo_map::object_functions::periodic_function_tables);
    let functions = halo_map::object_functions::FunctionTables {
        periodic: std::array::from_fn(|index| Some(&tables[index])),
        // (the transition functions aren't used here; any table will do)
        transition: std::array::from_fn(|_| Some(&tables[0])),
    };
    functions.periodic(function, time)
}

/// An object's function values (A-D: what its shaders' animations take as
/// sources) and change colours, as the game last shared them.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq)]
pub struct ObjectFunctions {
    pub values: [f32; 4],
    pub colors: [[f32; 3]; 4],
    /// how camouflaged it is (0..1), which fades its transparent surfaces
    pub camouflage: f32,
}

/// Each animated transparent surface's maps and colours at this time
/// (`shader_texture_animation_evaluate`, the generic stages' colour
/// animation), with its object's functions where it has one. Written into
/// the combiner table's slot (one buffer rewritten a frame), not the
/// material (whose every change cost the asset pipeline a frame).
pub fn animate_transparent(
    time: Res<Time>,
    objects: Query<&ObjectFunctions>,
    mut materials: ResMut<Assets<HaloTransparentMaterial>>,
    mut table: ResMut<crate::combiners::CombinerTable>,
) {
    let seconds = if std::env::var_os("HALO_RT_FREEZE_ANIMATION").is_some() { 0.0 } else { time.elapsed_secs() };
    let animated: Vec<_> = materials
        .iter()
        .filter(|(_, m)| m.animation.is_some() || m.meter.is_some() || m.plasma.is_some())
        .map(|(id, _)| id)
        .collect();
    for id in animated {
        let Some(material) = materials.get(id) else { continue };
        let mut functions = material.object.and_then(|object| objects.get(object).ok());
        // (HALO_RT_PLASMA_DEBUG: shields' plasma at full strength, to see it)
        if material.plasma.is_some() && std::env::var_os("HALO_RT_PLASMA_DEBUG").is_some() {
            functions = None;
        }
        let Some(mut params) =
            material.animate(functions.map(|f| &f.values), functions.map(|f| &f.colors), seconds, &periodic_function)
        else {
            continue;
        };
        if let Some(functions) = functions {
            material.camouflage_fade(&mut params, functions.camouflage);
        }
        // (a shield's plasma unseen, as it is but when hit, and already so:
        // its moving noise left be, rather than rewriting the material every
        // frame for each shielded unit)
        let unseen = |p: &crate::material::HaloCombinerParams| p.constant0[0].w <= 0.0 && p.constant0[0].w + p.constant1[0].w <= 0.0;
        let slot = material.slot;
        if material.plasma.is_some() && unseen(&params) && table.params(slot).is_some_and(unseen) {
            continue;
        }
        // a numeric counter's digit, when it changes
        let digit = material
            .numeric
            .as_ref()
            .zip(functions)
            .and_then(|(numeric, functions)| numeric.frame(&functions.values))
            .filter(|frame| **frame != material.map0)
            .cloned();
        if let Some(frame) = digit
            && let Some(mut material) = materials.get_mut(id)
        {
            material.map0 = frame;
        }
        table.set(slot, &params);
    }
}

/// Each animated model shader's emissive: its colour between the bounds by
/// its periodic function (rasterizer_xbox_models.c), times the object's
/// change colour when it says, at the lighting's emissive scale; on the
/// maps in `crate::MODEL_GLOWS_TAKING_LAMPS` (The Maw) at the level's lamps'
/// share too, as `apply_lighting` sets the still ones (which sets these
/// with the share at a change of the lighting, put back here the same
/// frame; `HALO_RT_MODEL_ILLUMINATION_FULL_LAMPS=1` without it, as before).
/// Elsewhere the flickering lamps escape their level's share, left so as
/// their looks were accepted. A glow
/// that follows its object, its stage colour with the object's functions
/// and colours, at the emissive scale and the level's lamps' share, as
/// `apply_lighting`'s emitters (which sets its full colour's at a change of
/// the lighting, put right here the same frame).
pub fn animate_self_illumination(
    time: Res<Time>,
    tables: Res<PeriodicTables>,
    settings: Res<crate::LightingSettings>,
    stats: Res<LevelStats>,
    active_bsp: Res<crate::ActiveBsp>,
    objects: Query<(&AnimatedSelfIllumination, Option<&ObjectFunctions>)>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut raster_materials: ResMut<Assets<HaloEnvironmentMaterial>>,
) {
    let functions = halo_map::object_functions::FunctionTables {
        periodic: std::array::from_fn(|index| Some(&tables.0[index])),
        // (the transition functions aren't used here; any table will do)
        transition: std::array::from_fn(|_| Some(&tables.0[0])),
    };
    // (HALO_RT_FREEZE_ANIMATION, diagnostics: the glow as at the start)
    let seconds = if std::env::var_os("HALO_RT_FREEZE_ANIMATION").is_some() { 0.0 } else { time.elapsed_secs() };
    // (the level's lamps' share, for the glows: see crate::LEVEL_LIGHTING)
    let (_, lamps) = crate::level_lighting(&stats.map_name, active_bsp.0);
    // (the animated model glows' share: The Maw's alone)
    let model_lamps = if crate::model_glows_take_lamps(&stats.map_name) { lamps } else { 1.0 };
    for (object, object_functions) in &objects {
        for (material, raster, animation) in &object.materials {
            // (in steps: each change is two materials through the asset
            // pipeline and the binder's rows, and 70 flickering objects
            // changed every frame in the library; a 32nd of the glow's
            // range is below what the eye picks from a pulsing light)
            let steps = self_illumination_steps();
            let radiance = match animation {
                IlluminationAnimation::Model(animation) => {
                    let phase = if animation.random_phase { object.phase } else { 0.0 };
                    let mut fraction = functions.periodic(animation.function, seconds / animation.period + phase);
                    if steps > 0.0 {
                        fraction = (fraction * steps).round() / steps;
                    }
                    let mut color = Vec3::from(animation.lower) + (Vec3::from(animation.upper) - Vec3::from(animation.lower)) * fraction;
                    if let Some(source) = animation.color_source {
                        color *= Vec3::from(object.change_colors[source]).clamp(Vec3::ZERO, Vec3::ONE);
                    }
                    color * SELF_ILLUMINATION_RADIANCE * settings.emissive_scale * model_lamps
                }
                // (each channel in steps, as above)
                IlluminationAnimation::Glow { stage, radiance, mix } => {
                    let values = object_functions.map(|f| &f.values);
                    let mut color = glow_color(stage, *mix, values, &object.change_colors, seconds, |f, t| functions.periodic(f, t));
                    if steps > 0.0 {
                        color = (color * steps).round() / steps;
                    }
                    *radiance * color * settings.emissive_scale * lamps
                }
            };
            let emissive = LinearRgba::rgb(radiance.x, radiance.y, radiance.z);
            // (only when it changes: each change prepares the material
            // again, and a material changed every frame flickers)
            if materials.get(material).is_some_and(|m| m.emissive != emissive)
                && let Some(mut material) = materials.get_mut(material)
            {
                material.emissive = emissive;
            }
            if let Some(raster) = raster
                && raster_materials.get(raster).is_some_and(|m| m.base.emissive != emissive)
                && let Some(mut raster) = raster_materials.get_mut(raster)
            {
                raster.base.emissive = emissive;
            }
        }
    }
}

/// rasterizer_xbox_models.c's self-illumination phase: the first of the
/// object's random numbers, seeded by its object index.
/// The steps a self-illumination's glow moves in (`HALO_RT_SELF_ILLUMINATION_STEPS`,
/// default 32; 0 for every change of the game's 255).
fn self_illumination_steps() -> f32 {
    static STEPS: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    *STEPS.get_or_init(|| {
        std::env::var("HALO_RT_SELF_ILLUMINATION_STEPS").ok().and_then(|v| v.parse().ok()).unwrap_or(32.0)
    })
}

pub fn self_illumination_phase(object_index: u32) -> f32 {
    let seed = object_index.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
    (seed >> 16) as f32 / 65535.0
}

/// A level material that emits light; its emissive strength follows
/// [`crate::LightingSettings::emissive_scale`].
#[derive(Component, Clone)]
pub struct EmissiveSurface {
    /// Radiosity colour × power from the Halo shader.
    pub radiance: Vec3,
}

/// An object placed from the scenario.
#[derive(Component)]
pub struct HaloObject;

/// The sky model; it keeps its centre on the camera (see [`follow_camera`]).
#[derive(Component)]
pub struct SkyDome;

/// A sky model's index in the scenario's skies: a level's BSPs' clusters
/// name the one drawn over them (a30's second BSP has its own).
#[derive(Component)]
pub struct SkyIndex(pub usize);

/// Metres per sky model unit. A sky is drawn around the camera at no
/// particular size, behind the level (the game draws it first); this puts it
/// far beyond any level. Its domes are ~10⁵ units across, but some of its
/// parts are much smaller (a50's fog band: a ring ~3200 units across), and
/// at a metre per unit, the level beyond them was hidden behind them.
const SKY_SCALE: f32 = 100.0;

fn sky_scale() -> f32 {
    std::env::var("HALO_RT_SKY_SCALE").ok().and_then(|v| v.parse().ok()).unwrap_or(SKY_SCALE)
}
/// Transparent meshes sort back to front by their bounds' centres plus a
/// bias. Sky layers are drawn first (behind every transparent surface of the
/// level), in Halo's part order: each step is larger than the sky is (at
/// `SKY_SCALE`, its layers' centres up to ~2·10⁶ m from its origin: b30's
/// ring's is 1.6·10⁶ m up, and with steps of 10⁶ it sorted after the clouds
/// once the view pitched down, drawn over them). The bias is also the GPU's
/// constant depth bias, an i32: room for 20 layers. The panes' sky masks
/// (`material::GLASS_SKY_MASK_BIAS`) must sort below it.
const SKY_BIAS: f32 = -2.0e9;
const SKY_LAYER_BIAS: f32 = 1.0e8;

/// Light fixtures become point lights, a sphere this size (metres).
const LIGHT_PROXY_RADIUS: f32 = 0.12;
/// How far in front of its fixture (metres) a light sits, clear of the wall.
const LIGHT_PROXY_OFFSET: f32 = 0.3;
/// Radiance per unit of fixture intensity, relative to shader radiosity
/// power (a fixture's sphere is far smaller than a glowing panel).
const LIGHT_PROXY_RADIANCE: f32 = 4000.0;
/// How far a fixture's light reaches (metres): Halo's fixtures give none.
const FIXTURE_LIGHT_RANGE: f32 = 30.0;
/// A fixture's attached spot light (c10's floodlights, `ground_bright`):
/// a sphere this size (metres), as the game's spot lights (`crate::lights`).
const FLOODLIGHT_RADIUS: f32 = 0.15;
/// Its radiance per unit of the light's colour and radius (world units),
/// as the game's spot lights': `RADIANCE_PER_REACH2` × `SPOT_LIGHT_SCALE` ×
/// `SPOT_REFERENCE_REACH`.
const FLOODLIGHT_RADIANCE: f32 = 18000.0;
/// How far it reaches (metres): the game's lights reach their radius, which
/// lights only a fixture's own surroundings; a floodlight throws farther.
const FLOODLIGHT_RANGE: f32 = 15.0;
/// Fixtures whose light shines every way (in the game, the lightmaps' and a
/// lens flare) that get a big spot light at their light's marker: the
/// fixture, the cone's falloff and cutoff (degrees), brightness (times a
/// floodlight's), reach (metres), and the way it shines in the fixture's
/// own Halo space (its tag says none). The foglights (c10's two by the
/// facility's entrance, facing out over the hill and trees; b40's, on its
/// garage's walls, turned on their sides): along the model's -Z, its lens's
/// facing and its volumetric cone's (their own -X, aimed by eye on c10,
/// lit the wall beside b40's; play feedback: light cast to their left).
const LAMP_SPOTLIGHTS: [(&str, f32, f32, f32, f32, [f32; 3]); 1] =
    [("levels\\b40\\devices\\b40_foglight\\b40_foglight", 30.0, 55.0, 6.0, 35.0, [0.0, 0.0, -1.0])];
/// Fixtures whose spot lights are restyled (see [`FixtureSpotLook`]).
/// Truth and Reconciliation's ceiling lamps (a50's ship, 90 of them,
/// flanking every door) lit the wall a hand's breadth below them in a hard
/// bright oval beside each door (aimed straight down, still: the wall is
/// that near); dimmed, with their cones widened to fade out, it is a glow.
/// Their near-white is a soft pink, the ship's own (play feedback: teal
/// first, then pink asked for). Its four big ceiling lamps (three bulbs in
/// an oval, a volumetric cone under each) high over its large rooms lit
/// nothing to see: the floor lay at the floodlights' reach, 15 metres; a
/// strong spot light reaching it (play feedback).
const FIXTURE_SPOT_LOOKS: [(&str, FixtureSpotLook); 2] = [
    (
        "levels\\a50\\devices\\light_ceiling\\light_ceiling",
        FixtureSpotLook { brightness: 0.35, falloff: 0.0, cutoff: 65.0, color: Some([1.10, 0.57, 0.92]), range: None },
    ),
    (
        "levels\\a50\\devices\\light_ceiling_large\\light_ceiling_large",
        FixtureSpotLook { brightness: 6.0, falloff: 6.0, cutoff: 40.0, color: None, range: Some(40.0) },
    ),
];

/// A fixture's spot light restyled: its brightness (times its own), its
/// cone's falloff and cutoff (degrees), colour (`None` its own) and reach
/// (metres, `None` a floodlight's).
#[derive(Clone, Copy)]
struct FixtureSpotLook {
    brightness: f32,
    falloff: f32,
    cutoff: f32,
    color: Option<[f32; 3]>,
    range: Option<f32>,
}

/// A fixture's restyled spot light (see [`FIXTURE_SPOT_LOOKS`]).
/// (tuning: `HALO_RT_FIXTURE_LOOK=brightness,falloff,cutoff[,r,g,b]` for
/// the fixtures listed, keeping each one's reach)
fn fixture_spot_look(fixture: &str) -> Option<FixtureSpotLook> {
    let listed = FIXTURE_SPOT_LOOKS.iter().find(|(name, _)| fixture.eq_ignore_ascii_case(name))?.1;
    let tuned = std::env::var("HALO_RT_FIXTURE_LOOK").ok().and_then(|text| {
        let values: Vec<f32> = text.split(',').map(|v| v.trim().parse().ok()).collect::<Option<_>>()?;
        let look = |color| FixtureSpotLook { brightness: values[0], falloff: values[1], cutoff: values[2], color, range: listed.range };
        match values[..] {
            [_, _, _] => Some(look(None)),
            [_, _, _, r, g, b] => Some(look(Some([r, g, b]))),
            _ => None,
        }
    });
    Some(tuned.unwrap_or(listed))
}
/// Radiance of fully self-illuminated texels, relative to radiosity power
/// (with the default emissive scale and exposure, about display white).
pub(crate) const SELF_ILLUMINATION_RADIANCE: f32 = 2.5;

/// Glowing see-through surfaces light the scene (play feedback: a50's dark
/// ship; its holograms, energy doors and grav lift lit nothing): a
/// transparent shader added to the picture (additively, not a decal) is an
/// emitter the rays alone see, as a level's light cards are, its picture
/// drawn over it as before. Its radiance is its first map's mean colour (by
/// alpha, alpha-multiplied) as self-illumination's, times this: their maps
/// are mostly dark round their bright lines (a hologram's mean is 2%), and
/// at self-illumination's own they lit nothing to see. (Tuning:
/// `HALO_RT_GLOW_LIGHT=<share>`, 0 none.)
const GLOW_LIGHT: f32 = 8.0;
/// The share of a whole-surface emitter's light that one patterned by its
/// card casts (see [`LevelBuilder::weigh_emitter_maps`]).
const EMITTER_MAP_SHARE: f32 = 0.85;
/// Transparent radiosity emitters patterned by their cards (see
/// [`LevelBuilder::emitter_map`]), by shader tag: b40's yellow light cards,
/// taken for its direction markers in play feedback of 9 November (the
/// marker lit to white at its pulse's peak); the markers proper are its door
/// blinker scenery (see [`GLOWS_FOLLOWING_OBJECT`]). Every card is patterned by
/// default since 11 November 2026, the look liked in play (the user's choice),
/// though in the harness a little less steady than the whole surfaces and 0.1
/// to 0.26 ms dearer (10 November, refined, the invisible lights whole: c20's
/// strip hall's stills 0.010 to 0.013, its index hall's noise 0.024 to 0.039,
/// the shaft's stills 0.010 to 0.012). This list is what
/// `HALO_RT_EMITTER_MAPS=listed` patterns, the default until then.
const EMITTER_MAPPED: [&str; 1] = [r"levels\b40\shaders\b40_light_yellow"];
/// A light card whose brightest texel is under this (linear luminance)
/// shows nothing: an invisible light (Bungie's `_inv_` shaders, c10's
/// `1blue`), its card drawing nothing and its radiosity power lighting the
/// room, which emits whole as its shader says (see
/// [`LevelBuilder::emitter_map`]).
const EMITTER_MAP_BLACK: f32 = 0.02;
/// The light cards' share of their cast light, by level (a card: a
/// transparent shader with radiosity power, not a glowing surface's light;
/// see [`LevelBuilder::make_surface`]): the map's name, the share its
/// visible cards cast and the share its hidden ones (a black card, as
/// [`LevelBuilder::emitter_map`] finds it, [`EMITTER_MAP_BLACK`]; a card with
/// no first map counts as visible). By level, not by shader: The Library
/// uses c10's, b30's and b40's cards beside its own. The card the camera
/// sees is as it was; only the light cast changes. The Library (the user on
/// 18 November 2026: "a departure from the original look, but I'd like the
/// level to be a bit darker"). `HALO_RT_CARD_LIGHT=<map>:<cards>[:<hidden>],...`
/// in place of the table (the hidden cards' share the visible ones' if not
/// given); `HALO_RT_CARD_LIGHT=c20:1` the old. Read once.
const CARD_LIGHT: [(&str, f32, f32); 1] = [("c20", 0.6, 0.6)];

/// A level's light cards' shares, (visible, hidden), 1 for a level not in
/// [`CARD_LIGHT`] nor in `HALO_RT_CARD_LIGHT`, which wins.
fn card_light(map: &str) -> (f32, f32) {
    static TUNED: std::sync::LazyLock<Vec<(String, f32, f32)>> =
        std::sync::LazyLock::new(|| parse_card_light(&std::env::var("HALO_RT_CARD_LIGHT").unwrap_or_default()));
    card_light_in(&TUNED, map)
}

/// [`card_light`]'s shares from `tuned` first, then [`CARD_LIGHT`].
fn card_light_in(tuned: &[(String, f32, f32)], map: &str) -> (f32, f32) {
    tuned
        .iter()
        .find(|(name, ..)| map.eq_ignore_ascii_case(name))
        .map(|(_, cards, hidden)| (*cards, *hidden))
        .or_else(|| CARD_LIGHT.iter().find(|(name, ..)| map.eq_ignore_ascii_case(name)).map(|&(_, cards, hidden)| (cards, hidden)))
        .unwrap_or((1.0, 1.0))
}

/// `HALO_RT_CARD_LIGHT`'s entries from its text, each map in lower case: an
/// entry that is not `<map>:<cards>[:<hidden>]` of finite numbers skipped
/// with a warning, a negative share 0.
fn parse_card_light(text: &str) -> Vec<(String, f32, f32)> {
    text.split(',')
        .filter(|entry| !entry.trim().is_empty())
        .filter_map(|entry| {
            let mut parts = entry.split(':').map(str::trim);
            let parsed = (|| {
                let map = parts.next().filter(|map| !map.is_empty())?;
                let share = |text: &str| text.parse::<f32>().ok().filter(|share| share.is_finite()).map(|share| share.max(0.0));
                let cards = share(parts.next()?)?;
                let hidden = match parts.next() {
                    Some(text) => share(text)?,
                    None => cards,
                };
                parts.next().is_none().then(|| (map.to_ascii_lowercase(), cards, hidden))
            })();
            if parsed.is_none() {
                warn!("HALO_RT_CARD_LIGHT: {entry:?} is not <map>:<cards>[:<hidden>]");
            }
            parsed
        })
        .collect()
}
/// Glowing surfaces that light nothing (a shader path's start, or a word
/// in its name): what a weapon or effect holds is its own (its lights are
/// the game's), and the volumetric cones picture a fixture's light, which
/// the fixture already casts; b40's dome is a sky.
const GLOW_UNLIT: [&str; 5] = ["weapons\\", "effects\\", "sky\\", "vol", "levels\\b40\\shaders\\b40_domesky"];
/// The most a glowing surface's light reaches (radiance, before its tint):
/// an energy door's white map, whole, would light like the ship's own lamps
/// (theirs are near 100; a hologram's, mostly dark, under 1).
const GLOW_MOST: f32 = 8.0;
/// Glowing surfaces whose light follows their object, by shader tag, and
/// that light's radiance at full colour (white; in place of the glow's
/// own, [`GLOW_MOST`] at most): each object's copy of the emitter its own
/// material, its emissive this times the shader's first coloured stage
/// colour as the object has it now ([`IlluminationAnimation::Glow`]), so
/// it pulses and goes dark with its picture, each object on its own; the
/// others' light keeps still. b40's direction markers, its door blinkers:
/// the arrow-and-bar card lying on the block before each door, pulsing by
/// its object's change colour A, carries the glyph; the object's game
/// light, a sphere, lit the block's top to white and hid the card, and
/// shines every way but down onto the block now, a cone about straight up
/// a little wider than the hemisphere (`crate::lights`' `UPWARD_LIGHTS`):
/// the walls lit to the floor, the block dark (play feedback, 12 November:
/// a crisp glyph on a dark block, the walls lit, as in the original); the
/// card alone lit the walls hardly at all. (Tuning: `HALO_RT_MARKER_GLOW=<radiance>`;
/// `HALO_RT_MARKER_POINT_LIGHT=1`, the point light and the still glow as
/// before.)
const GLOWS_FOLLOWING_OBJECT: [(&str, f32); 1] = [(r"levels\b40\scenery\b40_doorblinker\doorblinker", MARKER_GLOW)];
/// b40's door blinkers' light at full colour (see [`GLOWS_FOLLOWING_OBJECT`]).
const MARKER_GLOW: f32 = 60.0;

/// Glows that reflections see, by shader tag path (a prefix): Cortana's
/// hologram (her body, hair and teeth; the Anniversary set's too). Drawn
/// additively, a glowing see-through surface ([`GLOW_LIGHT`]), she is an
/// emitter the rays never meet (`RaytracingMask::LIGHT_ONLY`), and nothing
/// reflected her: not the Chief's visor in the cutscenes, not even as a blur
/// (play feedback, 13 November). Each of an object's surfaces with such a
/// shader that is a light-only emitter gets a second ray-traced copy, met by
/// a reflection's first ray alone (`RaytracingMask::REFLECTED`, and no light
/// source: her light stays the light-only copy's), black and emitting her
/// picture: the shader's largest map at the model's own texture coordinates
/// (her body's, hair's, teeth's bitmap; the noise and particle streams Halo
/// scrolls over it are left out), its first map's mean colour where it has
/// none, tinted by the shader's first coloured stage as
/// [`LevelBuilder::glow_radiance`]'s light is, at [`REFLECTED_GLOW_RADIANCE`]
/// times [`REFLECTED_GLOW_SCALE`]. It goes with her: her nodes, her skin as
/// the rays' copy is posed, her visibility and her surface's fade
/// ([`follow_reflected_glows`]). (A rule
/// for every character's glow would take in the armoured marines' visor
/// displays too: untried.) The Jackals' energy shields too, by their
/// shader: in b40's lift room glass the Jackals stood reflected without them
/// (play feedback of 7 December 2026: "Can we make jackal shields reflect
/// in glass"); their picture is the shield mask's alpha turned over (map 3,
/// [`ReflectedPicture::InverseAlpha`]: the combiner weighs the shield's
/// colour by one less it, a bright rim and a half-bright body), and each
/// shield's copy is its own, coloured as its light is (its change colour C
/// mixed toward red by function A when hit, [`colour_following_stage`]),
/// at [`REFLECTED_SHIELD_SCALE`] (`HALO_RT_REFLECTED_SHIELDS`). Cortana's is
/// as it was.
const REFLECTED_GLOWS: [ReflectedGlowRow; 2] = [
    ReflectedGlowRow { prefix: "characters\\cortana\\", picture: ReflectedPicture::Largest, shield: false },
    ReflectedGlowRow { prefix: "characters\\jackal\\shaders\\jackal shield", picture: ReflectedPicture::InverseAlpha(3), shield: true },
];

/// A row of [`REFLECTED_GLOWS`]: the shader tag path (a prefix), its
/// picture, and whether it is a shield's (scaled by
/// [`reflected_shield_scale`], its colour following its object), else
/// scaled by [`reflected_glow_scale`] and still.
#[derive(Clone, Copy)]
struct ReflectedGlowRow {
    prefix: &'static str,
    picture: ReflectedPicture,
    shield: bool,
}

/// Where a reflected glow's picture comes from (see [`REFLECTED_GLOWS`]).
#[derive(Clone, Copy)]
enum ReflectedPicture {
    /// The shader's largest map at the model's own texture coordinates
    /// (the first map's mean colour where it has none).
    Largest,
    /// The map of this index, its alpha turned over as grey
    /// (`textures::Bake::InverseAlphaGrey`).
    InverseAlpha(usize),
}

/// How much brighter than [`REFLECTED_GLOW_RADIANCE`] a Jackal's shield's
/// reflection is (see [`REFLECTED_GLOWS`]): in b40's lift room glass, the
/// Jackals reflected beside the player's spot of the report (frozen, 8
/// December 2026): at 1 a clear see-through shield over the reflected
/// Jackal, as the shield shows when seen directly; at 4 and 8 the shields
/// went near opaque, flat blue and yellow, the Jackal hidden behind them.
/// Unlike Cortana in the visor, the glass is flat and sharp: nothing
/// spreads the picture, so self-illumination's radiance itself.
const REFLECTED_SHIELD_SCALE: f32 = 1.0;

/// The scale of [`REFLECTED_GLOW_RADIANCE`] for the Jackals' shields
/// (`HALO_RT_REFLECTED_SHIELDS=<scale>`, [`REFLECTED_SHIELD_SCALE`] by
/// default; 0 none, as before). Read once.
fn reflected_shield_scale() -> f32 {
    static SCALE: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    *SCALE.get_or_init(|| parse_reflected_scale(std::env::var("HALO_RT_REFLECTED_SHIELDS").ok().as_deref(), REFLECTED_SHIELD_SCALE))
}

/// A reflected glow's scale from its switch's text: unset or not a finite
/// number the default, else that number (none at 0 or under).
fn parse_reflected_scale(text: Option<&str>, default: f32) -> f32 {
    text.and_then(|v| v.trim().parse::<f32>().ok()).filter(|v| v.is_finite()).map_or(default, |v| v.max(0.0))
}

/// A reflected glow's radiance where its picture is full (see
/// [`REFLECTED_GLOWS`]): self-illumination's, about display white, as Halo
/// adds her picture to the screen; raised by [`REFLECTED_GLOW_SCALE`].
const REFLECTED_GLOW_RADIANCE: f32 = SELF_ILLUMINATION_RADIANCE;
/// How much brighter than [`REFLECTED_GLOW_RADIANCE`] a reflected glow is:
/// she is small in the Chief's convex visor and its roughness spreads her,
/// so at self-illumination's radiance her reflection read far below her
/// picture on screen (c40's intro, the Chief facing her, 13 November 2026:
/// at 1 a figure hardly to be found, at 8 a small green-yellow figure in the
/// middle of the visor, readable, at 30 the same brighter, not clipped).
/// (Tuning: `HALO_RT_REFLECTED_GLOW=<scale>` in its place, an absolute
/// scale; =1 the first cut's, =0 no copies, as before.)
const REFLECTED_GLOW_SCALE: f32 = 16.0;
/// Under this fade (the combiner's, by its object's functions and
/// camouflage) a reflected glow's surface counts as gone, and so does the
/// glow (see [`follow_reflected_glows`]).
const REFLECTED_GLOW_FADED: f32 = 0.1;

/// The scale of [`REFLECTED_GLOW_RADIANCE`] (`HALO_RT_REFLECTED_GLOW`,
/// [`REFLECTED_GLOW_SCALE`] by default; 0 no reflected glows). Read once.
fn reflected_glow_scale() -> f32 {
    static SCALE: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    *SCALE.get_or_init(|| {
        std::env::var("HALO_RT_REFLECTED_GLOW").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(REFLECTED_GLOW_SCALE)
    })
}

/// Holograms backed, by shader tag path (a prefix), with the share of the
/// picture behind them taken away, the gain on their own picture and the
/// low and high of their pattern (their picture's brightest channel, 0 to 1
/// in display space): Cortana's (body, hair, teeth) is added to what is
/// behind her (her shaders' framebuffer blend), and with the ray traced
/// lighting what is behind her is brighter than the game drew it, so she
/// washed out (the user on 18 November 2026: "a little more opaque in those
/// cutscenes"). Backed alone she read as a grey shadow by capture: her
/// picture is added in linear light, where the game added it in display
/// space, so over a lit background it shows less than it did; so her
/// picture is raised by the gain too. Backed whole, everywhere inside her
/// silhouette, her limbs, black in her picture but for its violet patterns,
/// went dark (the same day, of the captures: "she now appears to have dark
/// limbs. Is it possible for the opacity changes to just affect her
/// colored patterns?"); so the backing is part of her own blend (blend 11,
/// `halo_transparent.wesl`: what is behind her multiplied by one less the
/// share, her picture added), weighted with the gain by where her picture
/// is bright (a smooth step from the low to the high), so that where it is
/// dark she is as the game's add. Once a pixel only because a
/// self-occluding object's parts are drawn at their nearest surface (the
/// self-occluding depth); a part over another of hers darkens the other's
/// glow under it too. The light she casts and her reflected copy
/// (`REFLECTED_GLOWS`) are as they were.
/// `HALO_RT_HOLOGRAM_BACKING=<share>` in place of every listed shader's
/// share, 0 no darkening; `HALO_RT_HOLOGRAM_GAIN=<gain>` in place of every
/// listed shader's gain, 1 the old picture (the two together the old blend,
/// the plain add); `HALO_RT_HOLOGRAM_PATTERN=<low>,<high>` in place of every
/// listed shader's pattern, a high not over the low (`0,0`) the weight 1
/// everywhere, the backing and the gain whole inside her silhouette. Each
/// read once, and independent of the others.
const BACKED_HOLOGRAMS: [(&str, f32, f32, [f32; 2]); 1] = [("characters\\cortana\\", 0.35, 1.5, [0.1, 0.5])];

/// A backed hologram's blend (see [`BACKED_HOLOGRAMS`]): its share, gain and
/// pattern, the switches applied.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hologram {
    pub share: f32,
    pub gain: f32,
    pub pattern: [f32; 2],
}

/// `HALO_RT_HOLOGRAM_BACKING`'s share, if set (see [`BACKED_HOLOGRAMS`]).
fn hologram_backing_override() -> Option<f32> {
    static SHARE: std::sync::OnceLock<Option<f32>> = std::sync::OnceLock::new();
    *SHARE.get_or_init(|| {
        std::env::var("HALO_RT_HOLOGRAM_BACKING").ok().and_then(|v| v.trim().parse::<f32>().ok()).filter(|share| share.is_finite()).map(|share| share.clamp(0.0, 1.0))
    })
}

/// `HALO_RT_HOLOGRAM_GAIN`'s gain, if set (see [`BACKED_HOLOGRAMS`]).
fn hologram_gain_override() -> Option<f32> {
    static GAIN: std::sync::OnceLock<Option<f32>> = std::sync::OnceLock::new();
    *GAIN.get_or_init(|| parse_hologram_gain(&std::env::var("HALO_RT_HOLOGRAM_GAIN").unwrap_or_default()))
}

/// `HALO_RT_HOLOGRAM_PATTERN`'s low and high, if set (see [`BACKED_HOLOGRAMS`]).
fn hologram_pattern_override() -> Option<[f32; 2]> {
    static PATTERN: std::sync::OnceLock<Option<[f32; 2]>> = std::sync::OnceLock::new();
    *PATTERN.get_or_init(|| parse_hologram_pattern(&std::env::var("HALO_RT_HOLOGRAM_PATTERN").unwrap_or_default()))
}

/// `HALO_RT_HOLOGRAM_GAIN`'s text as a gain: none for one that is not a
/// finite number at least 0 (the table's kept).
fn parse_hologram_gain(text: &str) -> Option<f32> {
    text.trim().parse::<f32>().ok().filter(|gain| gain.is_finite() && *gain >= 0.0)
}

/// `HALO_RT_HOLOGRAM_PATTERN`'s text as a low and high: two finite numbers,
/// each clamped to 0 to 1; none for anything else (the table's kept), with a
/// warning if there was text.
fn parse_hologram_pattern(text: &str) -> Option<[f32; 2]> {
    let parsed = (|| {
        let mut parts = text.split(',').map(|part| part.trim().parse::<f32>().ok().filter(|v| v.is_finite()).map(|v| v.clamp(0.0, 1.0)));
        let low = parts.next()??;
        let high = parts.next()??;
        parts.next().is_none().then_some([low, high])
    })();
    if parsed.is_none() && !text.trim().is_empty() {
        warn!("HALO_RT_HOLOGRAM_PATTERN: {text:?} is not <low>,<high>");
    }
    parsed
}

/// A shader's backed hologram blend, if it is one (see [`BACKED_HOLOGRAMS`]),
/// the switches applied.
pub fn backed_hologram(shader: &str) -> Option<Hologram> {
    BACKED_HOLOGRAMS
        .iter()
        .find(|(prefix, ..)| shader.len() >= prefix.len() && shader.is_char_boundary(prefix.len()) && shader[..prefix.len()].eq_ignore_ascii_case(prefix))
        .map(|&(_, share, gain, pattern)| Hologram {
            share: hologram_backing_override().unwrap_or(share),
            gain: hologram_gain_override().unwrap_or(gain),
            pattern: hologram_pattern_override().unwrap_or(pattern),
        })
}

/// The blend a transparent shader takes: a backed hologram's add (11, see
/// [`BACKED_HOLOGRAMS`]) for an add (3) with a share or a gain, else the
/// tag's (so with neither the old pipeline itself).
fn hologram_blend(tag_blend: u32, share: f32, gain: f32) -> u32 {
    if tag_blend == 3 && (share > 0.0 || gain != 1.0) { 11 } else { tag_blend }
}

/// Light strips added to a level where it has none (play feedback): an
/// emitting rectangle, level with the world's floor, facing up, in a BSP
/// of a level (its scenario's name), its corners (world units), and its
/// radiance. a50's prison block, its cells all but black: a teal strip in
/// the trench under its corridor's grate, lighting the corridor through it.
/// (Tuning: `HALO_RT_ADDED_STRIPS=<gain>`, 0 none.)
const ADDED_LIGHT_STRIPS: [AddedLightStrip; 1] = [AddedLightStrip {
    map: "a50",
    bsp: 3,
    from: [-14.75, -116.85, -21.27],
    to: [-8.15, -116.31, -21.27],
    radiance: [24.0, 80.0, 72.0],
}];

/// See [`ADDED_LIGHT_STRIPS`].
struct AddedLightStrip {
    map: &'static str,
    bsp: usize,
    from: [f32; 3],
    to: [f32; 3],
    radiance: [f32; 3],
}

/// Emitters restyled (by shader tag): their light's gain, and its colour
/// (`None` its own; else this, at its own luminance). Truth and
/// Reconciliation's white light strips (a50's ship, d20's the same) a soft
/// pink, as its ceiling lamps (`FIXTURE_SPOT_LOOKS`; play feedback: the
/// ship's light all white, then teal, then pink); its grav lift's column, a
/// dim purple that lit nothing at night, brighter; a10's bridge console's
/// cyan strip under its holographic panel brighter, for the command
/// display's light left out (`LIGHT_DIMMING`; play feedback: glowing).
const EMITTER_LOOKS: [(&str, f32, Option<[f32; 3]>); 5] = [
    ("levels\\a50\\shaders\\covenant light bright white", 1.0, Some(SHIP_PINK)),
    ("levels\\a50\\shaders\\covenant light dim white", 1.0, Some(SHIP_PINK)),
    ("levels\\d20\\shaders\\covenant light 40 white", 1.0, Some(SHIP_PINK)),
    ("levels\\a50\\shaders\\grav lift energy", 12.0, None),
    ("levels\\a10\\shaders\\monitor glow", 8.0, None),
];
/// Light cards that light both ways, by shader tag: an emitter lights the
/// side its face is turned to (Solarik's, as Halo's lightmapper), and the
/// Library's door lights, a white card each side of its big doors and a
/// warm invisible one behind it, lit the far side alone, the near one
/// barely (play feedback, 4 November: lights flanking a door that cast no
/// light). Their backs are emitters too, for the rays alone (the BSP's,
/// the viewer's scenery's and the game's objects' models). And the
/// volumetric cone under Assault on the Control Room's ceiling spotlights
/// (b40's, 92 of them, the fixture's model), a lamp's light pictured, whose
/// radiosity power lit the floor round its foot and left the foot itself,
/// which sees only its inside, a dark disc (play feedback, 8 November:
/// lights occluded by their base). (Tuning: `HALO_RT_EMITTERS_BOTH_WAYS=0`
/// leaves every back out.)
const EMITTERS_BOTH_WAYS: [&str; 2] = ["levels\\c20\\shaders\\c20 light bright white", "levels\\b40\\shaders\\b40_volumelight"];

/// Whether an unseen emitter (a transparent shader's radiosity emitter,
/// which the rays never see: `SolidSurface::unseen`) is a light-only
/// instance (`RaytracingMask::LIGHT_ONLY`, met by no ray) rather than an
/// alpha-masked surface every ray passes through, paying its any-hit test:
/// b40's 92 spotlight cones, each a room's width of masked triangles in the
/// middle of its corridor, cost the lighting passes 0.8 ms at the user's
/// lamp spot once their backs emitted too. The light is the same either
/// way: rays never met them. (Tuning: `HALO_RT_LIGHT_ONLY_EMITTERS=0`, the
/// masked surfaces.)
fn light_only_emitters() -> bool {
    std::env::var("HALO_RT_LIGHT_ONLY_EMITTERS").map_or(true, |v| v.trim() != "0")
}

/// Whether b40's door blinkers keep their point light, a sphere, and their
/// glow keeps still, as before (`HALO_RT_MARKER_POINT_LIGHT=1`; else the
/// light shines in a cone about straight up, `crate::lights`'
/// `UPWARD_LIGHTS`; see
/// [`GLOWS_FOLLOWING_OBJECT`]). Read once.
pub(crate) fn marker_point_light() -> bool {
    static POINT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *POINT.get_or_init(|| std::env::var("HALO_RT_MARKER_POINT_LIGHT").is_ok_and(|v| v.trim() == "1"))
}

/// A glowing shader's light at full colour, if it follows its object (see
/// [`GLOWS_FOLLOWING_OBJECT`]; `HALO_RT_MARKER_GLOW=<radiance>` for each,
/// read once).
fn followed_glow(shader: &str) -> Option<Vec3> {
    static TUNED: std::sync::OnceLock<Option<f32>> = std::sync::OnceLock::new();
    if marker_point_light() {
        return None;
    }
    let &(_, radiance) = GLOWS_FOLLOWING_OBJECT.iter().find(|(name, _)| shader.eq_ignore_ascii_case(name))?;
    let tuned = *TUNED.get_or_init(|| std::env::var("HALO_RT_MARKER_GLOW").ok().and_then(|v| v.trim().parse().ok()));
    Some(Vec3::splat(tuned.unwrap_or(radiance)))
}

/// A generic shader's first stage with a colour (as [`LevelBuilder::glow_radiance`]'s tint).
fn first_coloured_stage(stages: &[shader::StageColorAnimation]) -> Option<shader::StageColorAnimation> {
    stages.iter().find(|stage| (0..3).any(|c| stage.color0[c].max(stage.color1[c]) > 0.0)).copied()
}

/// Whether a glowing surface whose shader colours it by its object's change
/// colour casts that colour as its object has it now
/// ([`colour_following_stage`]; `HALO_RT_GLOW_FOLLOWS_COLOR=0`: its first
/// coloured stage's colour, still, as before). Read once.
fn glow_follows_color() -> bool {
    static FOLLOWS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *FOLLOWS.get_or_init(|| std::env::var("HALO_RT_GLOW_FOLLOWS_COLOR").map_or(true, |v| v.trim() != "0"))
}

/// A generic stage's colour combiner (NV2A input bytes A, B, C, D) that
/// mixes its constant colour 0 toward its constant colour 1 by colour 0's
/// alpha: (1 - c0.a) × c0 + c0.a × c1.
const STAGE_MIX_INPUTS: u32 = 0x3101_1102;

/// Whether a generic stage's colour combiner is the mix of
/// [`STAGE_MIX_INPUTS`] summed into a register: A×B and C×D discarded, no
/// dot product, mux, shift or bias.
fn stage_mixes_constants(rgb_inputs: u32, rgb_outputs: u32) -> bool {
    rgb_inputs == STAGE_MIX_INPUTS && rgb_outputs & 0xff == 0 && (rgb_outputs >> 8) & 0xf != 0 && rgb_outputs >> 12 == 0
}

/// The stage a glowing surface's light takes its colour from as its object
/// has it now, and the colour that stage mixes toward: the first stage
/// coloured by the object's change colour (source A to D), where its
/// combiner mixes that colour toward its constant colour 1 by its alpha (the
/// object's function A, [`stage_mixes_constants`]). The Jackals' energy
/// shields and the Covenant field generators' (one shader built alike):
/// stage 0's blue, the first coloured stage, which tinted their light blue
/// whatever the Jackal, only weighs two noise maps against each other; the
/// colour drawn is stage 3's, change colour C (a Jackal's blue, a major's
/// orange, a generator's violet) mixed toward red by function A, the shield
/// hit a moment ago, fading back over a second or two (play feedback of 19
/// November 2026: "orange jackal shields emit blue light"). Only this
/// form: on the campaign's maps 16 other lit glowing shaders have a change
/// colour stage (holograms, consoles, the powerups, b40's door blinkers
/// aside), whose combiners multiply it into a map or a stage before, and
/// keep their light as it was.
fn colour_following_stage(
    stages: &[shader::StageColorAnimation],
    program: Option<&halo_map::combiner::CombinerProgram>,
) -> Option<(shader::StageColorAnimation, [f32; 3])> {
    let program = program?;
    let (index, stage) = stages.iter().enumerate().find(|(_, stage)| (1..=4).contains(&stage.source))?;
    (index < program.stage_count && stage_mixes_constants(program.rgb_inputs[index], program.rgb_outputs[index])).then(|| {
        let [r, g, b, _] = program.constant1[index];
        (*stage, [r, g, b])
    })
}

/// The Truth and Reconciliation grav lift's column (a50, under the ship): an
/// open 18-sided cylinder of additive energy, its faces turned outward.
const GRAV_LIFT_SHADER: &str = "levels\\a50\\shaders\\grav lift energy";
/// The grav lift column's light inside it: the share of its light its back
/// faces cast, for the rays alone, its faces turned outward keeping the
/// rest. Its faces turned outward lit the ground round its foot lavender
/// and left the pad inside, which sees only their backs, unlit, a hard edge
/// at the column's wall (play feedback, 5 December 2026: "can we make the
/// soft lavender light from the lift particles also apply inside the lift
/// area, see how it cuts off"). Shared, not added: the column is light-only
/// (met by no ray), so its far wall's backs shine out through it too:
/// backs added at half the front's raised the ground outside by more than
/// 40%, shared at 0.4 it moved 2 to 3% and the pad read as bright as the
/// ground round it (level viewer, linear light, 5 December). (Tuning:
/// `HALO_RT_GRAV_LIFT_INSIDE=<share>`, at most [`GRAV_LIFT_INSIDE_MAX`];
/// `0` none, all outside as before; also none with
/// `HALO_RT_EMITTERS_BOTH_WAYS=0`.)
const GRAV_LIFT_INSIDE_SHARE: f32 = 0.4;
/// The most of the grav lift's light its inside takes (the front keeps a
/// tenth: the back's radiance is set against the front's).
const GRAV_LIFT_INSIDE_MAX: f32 = 0.9;

/// A share from its switch's value: unset the default, `0` none, a number
/// that share (at most `max`); anything else the default, and `false` (a
/// warning).
fn parse_back_share(value: Option<&str>, default: f32, max: f32) -> (Option<f32>, bool) {
    let Some(value) = value.map(str::trim) else { return (Some(default), true) };
    match value.parse::<f32>() {
        Ok(share) if share == 0.0 => (None, true),
        Ok(share) if share.is_finite() && share > 0.0 => (Some(share.min(max)), true),
        _ => (Some(default), false),
    }
}

/// The grav lift's inside share ([`GRAV_LIFT_INSIDE_SHARE`],
/// `HALO_RT_GRAV_LIFT_INSIDE`), if backs are on at all. Read once.
fn grav_lift_inside() -> Option<f32> {
    static SHARE: std::sync::OnceLock<Option<f32>> = std::sync::OnceLock::new();
    *SHARE.get_or_init(|| {
        let value = std::env::var("HALO_RT_GRAV_LIFT_INSIDE").ok();
        let (share, valid) = parse_back_share(value.as_deref(), GRAV_LIFT_INSIDE_SHARE, GRAV_LIFT_INSIDE_MAX);
        if !valid {
            warn!("HALO_RT_GRAV_LIFT_INSIDE={:?} is not a share; {GRAV_LIFT_INSIDE_SHARE} instead", value.unwrap_or_default());
        }
        share.filter(|_| emitter_backs())
    })
}

/// Whether any emitter's back emits (`HALO_RT_EMITTERS_BOTH_WAYS=0`: none).
fn emitter_backs() -> bool {
    std::env::var("HALO_RT_EMITTERS_BOTH_WAYS").map_or(true, |v| v.trim() != "0")
}

/// A shader's emitter's back's radiance against its front's, if its back
/// emits (see [`EMITTERS_BOTH_WAYS`], [`GRAV_LIFT_INSIDE_SHARE`]), given
/// whether backs are on at all and the grav lift's inside share.
fn back_share_for(shader: &str, backs: bool, grav_lift: Option<f32>) -> Option<f32> {
    if !backs {
        None
    } else if EMITTERS_BOTH_WAYS.iter().any(|n| shader.eq_ignore_ascii_case(n)) {
        Some(1.0)
    } else if shader.eq_ignore_ascii_case(GRAV_LIFT_SHADER) {
        grav_lift.map(|share| share / (1.0 - share))
    } else {
        None
    }
}

/// A shader's emitter's front's share of its light: the grav lift's
/// column's what its inside leaves (see [`GRAV_LIFT_INSIDE_SHARE`]), others
/// all.
fn front_share_for(shader: &str, grav_lift: Option<f32>) -> f32 {
    match grav_lift {
        Some(share) if shader.eq_ignore_ascii_case(GRAV_LIFT_SHADER) => 1.0 - share,
        _ => 1.0,
    }
}

/// A shader's emitter's back's radiance against its front's, if its back
/// emits (see [`back_share_for`]).
fn emitter_back_share(shader: &str) -> Option<f32> {
    back_share_for(shader, emitter_backs(), grav_lift_inside())
}

/// A shader's emitter's front's share of its light (see [`front_share_for`]).
fn emitter_front_share(shader: &str) -> f32 {
    front_share_for(shader, grav_lift_inside())
}

/// Whether a model's emitter's back emits, at the front's light: a model's
/// pieces have their materials recoloured and animated by shader later
/// (front and back one copy), so a part share is the BSP's alone (the grav
/// lift's column is the BSP's), and a model's back is left out there.
fn model_emits_back(shader: &str) -> bool {
    emitter_back_share(shader) == Some(1.0)
}

/// An emitter's back's surface: the front's, its light at `share` of the
/// front's (a material of its own then, the emission being the material's:
/// see `apply_lighting`).
fn back_surface(surface: &Surface, share: f32, materials: &mut Assets<StandardMaterial>) -> Surface {
    match surface {
        Surface::Solid(solid) if share != 1.0 => {
            let Some(material) = materials.get(&solid.standard).cloned() else { return surface.clone() };
            Surface::Solid(SolidSurface { standard: materials.add(material), radiance: solid.radiance.map(|r| r * share), ..solid.clone() })
        }
        _ => surface.clone(),
    }
}
/// Whether a light card's emitter is refined to the texels that emit (see
/// [`refined_emitter`]). (Tuning: `HALO_RT_EMITTER_REFINE=0`, the BSP's own
/// triangles as before.)
fn emitter_refine() -> bool {
    std::env::var("HALO_RT_EMITTER_REFINE").map_or(true, |v| v.trim() != "0")
}

/// Whether a light card's emitter, by its shader's tag name, is refined:
/// all, unless `HALO_RT_EMITTER_REFINE_ONLY=<word>` (diagnostics) names a
/// part of the names to refine (any case), the others as with
/// `HALO_RT_EMITTER_REFINE=0`. Read once.
fn emitter_refine_only(shader: &str) -> bool {
    static ONLY: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    let only = ONLY.get_or_init(|| std::env::var("HALO_RT_EMITTER_REFINE_ONLY").ok().map(|v| v.trim().to_lowercase()).filter(|v| !v.is_empty()));
    only.as_ref().is_none_or(|word| shader.to_lowercase().contains(word.as_str()))
}

/// [`EMITTER_DEEPEST`], or `HALO_RT_EMITTER_DEEPEST=<n>` (diagnostics: 0
/// splits nothing, leaving the drop alone to look at). Read once.
fn emitter_deepest() -> u32 {
    static DEEPEST: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *DEEPEST.get_or_init(|| std::env::var("HALO_RT_EMITTER_DEEPEST").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(EMITTER_DEEPEST))
}

/// [`EMITTER_DROP_SHARE`], or `HALO_RT_EMITTER_DROP_SHARE=<share>`
/// (diagnostics: 0 drops nothing). Read once.
fn emitter_drop_share() -> f64 {
    static SHARE: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
    *SHARE.get_or_init(|| std::env::var("HALO_RT_EMITTER_DROP_SHARE").ok().and_then(|v| v.trim().parse::<f32>().ok()).map_or(EMITTER_DROP_SHARE, f64::from))
}

/// A refined emitter's pieces per source triangle, aimed at (see
/// [`refined_emitter`]): its light shared out in this many even parts...
const EMITTER_PIECES_PER_TRIANGLE: usize = 16;
/// ... but at least this many a light...
const EMITTER_FEWEST_TARGET: usize = 32;
/// ... and at most this many.
const EMITTER_MOST_TARGET: usize = 1024;
/// The most times a piece is split in four (a source triangle's finest
/// pieces, a 1024th of it). (Diagnostics: `HALO_RT_EMITTER_DEEPEST=<n>`,
/// see [`emitter_deepest`].)
const EMITTER_DEEPEST: u32 = 5;
/// The share of a refined emitter's light its dropped dark pieces may hold.
/// (Diagnostics: `HALO_RT_EMITTER_DROP_SHARE=<share>`, see
/// [`emitter_drop_share`].)
const EMITTER_DROP_SHARE: f64 = 0.01;
/// A piece is dark where nothing under it reaches this share of its card's
/// brightest texel: one a lit line crosses is kept, whatever its mean.
const EMITTER_DARK: f32 = 0.02;
/// The most pieces one light keeps (its pieces coarsened until it fits;
/// Solarik's limit is 65535).
const EMITTER_MOST_PIECES: usize = 2048;
/// The most pieces a level's refined emitters keep in all: a quarter of
/// Solarik's emissive triangle table (`LIGHT_TRIANGLE_TABLE_CAPACITY`, 1 <<
/// 18), the rest for the other emitters; past it, an emitter keeps its own
/// triangles.
const EMITTER_PIECES_BUDGET: usize = 1 << 16;

/// Truth and Reconciliation's light, a soft pink of luminance one.
const SHIP_PINK: [f32; 3] = [1.55, 0.81, 1.29];

/// Emitters whose light (the rays' emission alone; the camera sees them as
/// before) is raised, by shader tag: Truth and Reconciliation's small blue
/// and green circuit lights, mostly dark texture round their dots, and the
/// long blue strips of its big rooms, self-illuminated at display white,
/// lit nothing to see (play feedback; the circuits down to 3 on 2 November,
/// the ship's rooms having their lamps now: many bright dots made the
/// first-person rifle's lighting jump between states); a10's monitors, its bridge's
/// navigation screens and the rest, for its bridge scenes (play feedback).
/// The Library's holographic panels (c20's own, amber, and b30's tall blue
/// ones stacked under them), mostly dark round their lines: they lit
/// nothing in its dark halls (play feedback, 4 November). (b30's, flush on
/// the wall, some turned to face it, lit it as bright as themselves at 12.)
/// The Pelican's troop bay lamps (`vehicles\pelican\shaders\pelican_bay`,
/// the bay piece's self-illumination) are not in it: raised 32 times they
/// lit the bay, which then boiled while the Pelican flew (play feedback, 24
/// November: "I'd rather turn the lights back off"); the noise of the moving
/// bay's lighting grows with its brightness, in the same proportion with
/// their light shared out over the lamps' texels alone, and frozen there was
/// none. (Tuning: `HALO_RT_SHIP_LIGHT=<gain>` for all of the rows, 1 as
/// Halo's; `HALO_RT_EMITTER_LIGHT=<shader name part>=<gain>;...` for those it
/// names, any emitter, before the table and that, see
/// [`emitter_light_gain`]; `pelican_bay=32` the lamps as they were played.)
const EMITTER_LIGHT_GAINS: [(&str, f32); 13] = [
    ("levels\\a50\\shaders\\covenant circuits", 3.0),
    ("levels\\a50\\shaders\\covenant circuits 0percent", 3.0),
    ("levels\\a50\\shaders\\covenant circuits 25percent", 3.0),
    ("levels\\a50\\shaders\\covenant circuits 50percent", 3.0),
    ("levels\\a50\\shaders\\cov circuits orng 25per", 3.0),
    ("levels\\a50\\shaders\\cov circuits purp 25per", 3.0),
    ("levels\\a50\\shaders\\covenant metal strips wide", 12.0),
    ("levels\\a10\\shaders\\monitors", 16.0),
    ("levels\\c20\\devices\\holo control\\shaders\\c20 holo control", 6.0),
    ("levels\\c20\\devices\\holo control\\shaders\\c20 holo control blink", 6.0),
    ("levels\\c20\\devices\\holo control\\shaders\\c20 holo control blink slow", 6.0),
    ("levels\\b30\\devices\\interior tech objects\\holo control\\shaders\\holo control", 3.0),
    ("levels\\c20\\shaders\\c20 light bright white", 4.0),
];

/// An emitter's light gain: `HALO_RT_EMITTER_LIGHT`'s first entry whose
/// name part the shader's name holds, else its [`EMITTER_LIGHT_GAINS`] row
/// (or `HALO_RT_SHIP_LIGHT` for every row), else 1. Read once.
fn emitter_light_gain(shader: &str) -> f32 {
    static TUNED: std::sync::LazyLock<Vec<(String, f32)>> =
        std::sync::LazyLock::new(|| parse_emitter_light(&std::env::var("HALO_RT_EMITTER_LIGHT").unwrap_or_default()));
    if let Some(gain) = tuned_emitter_light(&TUNED, shader) {
        return gain;
    }
    let Some(&(_, gain)) = EMITTER_LIGHT_GAINS.iter().find(|(name, _)| shader.eq_ignore_ascii_case(name)) else { return 1.0 };
    std::env::var("HALO_RT_SHIP_LIGHT").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(gain)
}

/// The gain of `tuned`'s first entry whose name part `shader` holds,
/// ignoring case.
fn tuned_emitter_light(tuned: &[(String, f32)], shader: &str) -> Option<f32> {
    let shader = shader.to_ascii_lowercase();
    tuned.iter().find(|(part, _)| shader.contains(part.as_str())).map(|&(_, gain)| gain)
}

/// `HALO_RT_EMITTER_LIGHT`'s entries from its text, each name part in lower
/// case: an entry that is not `<shader name part>=<gain>` of a finite number
/// skipped with a warning, a negative gain 0.
fn parse_emitter_light(text: &str) -> Vec<(String, f32)> {
    text.split(';')
        .filter(|entry| !entry.trim().is_empty())
        .filter_map(|entry| {
            let parsed = entry.rsplit_once('=').and_then(|(part, gain)| {
                let part = part.trim();
                let gain = gain.trim().parse::<f32>().ok().filter(|gain| gain.is_finite())?;
                (!part.is_empty()).then(|| (part.to_ascii_lowercase(), gain.max(0.0)))
            });
            if parsed.is_none() {
                warn!("HALO_RT_EMITTER_LIGHT: {entry:?} is not <shader name part>=<gain>");
            }
            parsed
        })
        .collect()
}

/// An emitter's restyling (see [`EMITTER_LOOKS`]).
fn emitter_look(shader: &str) -> Option<(f32, Option<[f32; 3]>)> {
    EMITTER_LOOKS.iter().find(|(name, ..)| shader.eq_ignore_ascii_case(name)).map(|&(_, gain, tint)| (gain, tint))
}

/// A model whose glowing panels cast the light a game light tag gave it (see
/// [`PANEL_LIGHTS`]).
pub(crate) struct PanelLightRow {
    /// The model shader whose self-illuminated texels cast the light.
    shader: &'static str,
    /// The game's light tag it replaces, left out while the panels cast.
    pub light: &'static str,
    /// The light's luminous power to match (lumens, before the emissive
    /// scale): the replaced light's as it was cast, by luminance.
    lumens: f32,
    /// The replaced light's colour, the cast light's hue (unless
    /// `HALO_RT_SPARK_PANELS_TINT=panels`).
    tag_color: [f32; 3],
}

/// Models whose light comes from their glowing panels: 343 Guilty Spark,
/// at the user's request of 10 December 2026 ("would it be possible to make
/// the blue panels on his sides be emitters for a more 'accurate' look?").
/// His light was the game's dynamic light `characters\monitor\monitor
/// dynamic`, a sphere at his centre (dimmed to 0.06 and hollow, see
/// `crate::lights`' `LIGHT_DIMMING` and `HOLLOW_LIGHTS`). Now a light-only
/// copy of his model's lit triangles (since 11 December 2026; those whose
/// self-illumination reaches [`EMITTER_DARK`] of its peak; of rigid parts
/// alone, a bending part's left out; and of those, the ones facing out from
/// his model's middle alone: lit, the eye ring's inner faces blew his core
/// out, 52% of the eye clipped in the tag's hue against 5% with the old
/// light, 19% without them; his eye, the ball in his middle, holds most of
/// his lit texels' light, see `HALO_RT_SPARK_PANELS_NO_CORE`) casts it, met
/// by no ray, so his shell looks as before and pulses as before; the cast
/// light is steady, in the old light's hue (0.122, 0.024, 1.0; the user's
/// "blue panels": the shader's upper colour, his cyan, turned the room teal
/// and the console's red keys green), its power matched by luminance to the
/// old light's (4083, 790, 33588 lm at 0.06: 3858 lm) over the triangles
/// kept, and not at the level's lamps' share, as the game's lights (see
/// [`GameLightEmitter`]); the old light is left out unless
/// `HALO_RT_LIGHT_DIM` names it.
/// `HALO_RT_SPARK_PANELS=0` the old (the sphere light, no copy);
/// `HALO_RT_SPARK_PANELS=<gain>` the gain over self-illumination's radiance
/// in place of the matched one (`HALO_RT_GLOW_LOG=1` logs the matched
/// gain and the triangles kept); `HALO_RT_SPARK_PANELS_TINT=panels` casts
/// the panels' own colour (his cyan, the first cut of 11 December) in place
/// of the old light's hue; `HALO_RT_SPARK_PANELS_INNER=1` keeps the inward
/// facing lit triangles too (the first cut). Each read once.
pub(crate) const PANEL_LIGHTS: [PanelLightRow; 1] = [PanelLightRow {
    shader: "characters\\monitor\\shaders\\monitor",
    light: "characters\\monitor\\monitor dynamic",
    lumens: 3858.0,
    tag_color: [0.122, 0.024, 1.0],
}];

/// `HALO_RT_SPARK_PANELS`: None off (`0`), else the gain given in place of
/// the matched one (`Some(None)` the matched). Read once.
fn spark_panels_setting() -> Option<Option<f32>> {
    static SETTING: std::sync::OnceLock<Option<Option<f32>>> = std::sync::OnceLock::new();
    *SETTING.get_or_init(|| match std::env::var("HALO_RT_SPARK_PANELS") {
        Err(_) => Some(None),
        Ok(text) => match text.trim().parse::<f32>() {
            Ok(gain) if gain == 0.0 => None,
            Ok(gain) if gain.is_finite() && gain > 0.0 => Some(Some(gain)),
            _ if text.trim().is_empty() => Some(None),
            _ => {
                warn!("HALO_RT_SPARK_PANELS: {text:?} is not 0 or a gain; the matched gain");
                Some(None)
            }
        },
    })
}

/// Whether the light tag `name` is one a model's panels cast in its place
/// ([`PANEL_LIGHTS`], with `HALO_RT_SPARK_PANELS` not 0).
pub(crate) fn replaced_by_panels(name: &str) -> bool {
    spark_panels_setting().is_some() && PANEL_LIGHTS.iter().any(|row| name.eq_ignore_ascii_case(row.light))
}

/// Whether the panels cast their light tag's hue (the default), not their
/// own (`HALO_RT_SPARK_PANELS_TINT=panels`). Read once.
fn spark_panels_tag_tint() -> bool {
    static TAG: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *TAG.get_or_init(|| !std::env::var("HALO_RT_SPARK_PANELS_TINT").is_ok_and(|v| v.trim().eq_ignore_ascii_case("panels")))
}

/// `HALO_RT_SPARK_PANELS_INNER=1`: a panel light keeps its inward facing
/// lit triangles too (see [`PANEL_LIGHTS`]). Read once.
fn spark_panels_inner() -> bool {
    static INNER: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *INNER.get_or_init(|| std::env::var("HALO_RT_SPARK_PANELS_INNER").is_ok_and(|v| v.trim() == "1"))
}

/// The share of a panel light's model's reach (its bounds' half size from
/// its middle) within which its lit triangles are its core, not its panels
/// (see [`PANEL_LIGHTS`]): Guilty Spark's eye, a ball half his size in the
/// middle of his shell, holds four fifths of his lit texels' light.
const PANEL_CORE_SHARE: f32 = 0.75;

/// `HALO_RT_SPARK_PANELS_NO_CORE=1`: a panel light leaves out its core's
/// lit triangles too ([`PANEL_CORE_SHARE`]), the shell's panels alone
/// casting. Tried for the eye's glare on 11 December 2026 and not the
/// default: at d40's console his eye was no longer clipped (0% of it, 5%
/// with the old light), but his 30 panel triangles left, at twelve times
/// the gain, lit the console face 95% clipped and the room round it dark.
/// Read once.
fn spark_panels_no_core() -> bool {
    static NO_CORE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *NO_CORE.get_or_init(|| std::env::var("HALO_RT_SPARK_PANELS_NO_CORE").is_ok_and(|v| v.trim() == "1"))
}

/// Whether a triangle's centre is within [`PANEL_CORE_SHARE`] of `reach`
/// from `middle`.
fn within_core(corners: [Vec3; 3], middle: Vec3, reach: f32) -> bool {
    ((corners[0] + corners[1] + corners[2]) / 3.0).distance(middle) < PANEL_CORE_SHARE * reach
}

/// Whether a triangle faces in toward `middle` (its corners' normals
/// summed, against the way from `middle` to its centre).
fn faces_inward(corners: [Vec3; 3], normals: [Vec3; 3], middle: Vec3) -> bool {
    let centre = (corners[0] + corners[1] + corners[2]) / 3.0;
    (normals[0] + normals[1] + normals[2]).dot(centre - middle) < 0.0
}

/// Linear luminance.
fn luminance_of(color: Vec3) -> f32 {
    color.dot(Vec3::new(0.2126, 0.7152, 0.0722))
}

/// A panel light's radiance (the copy's emissive before the emissive
/// scale, times its texture): `lumens` of luminous power from a surface
/// whose texture under it sums to `energy` (square metres times linear
/// colour; a one-sided Lambertian emitter's power is pi times its radiance
/// times its area), in `color`'s hue or, with `tag` given, in that hue over
/// the whole (each channel its own); with `gain` given, that gain over
/// self-illumination's radiance in `color` instead, the tag's hue scaled
/// alike. With the matched gain. None where nothing shows.
fn panel_radiance(lumens: f32, energy: Vec3, color: Vec3, tag: Option<Vec3>, gain: Option<f32>) -> Option<(Vec3, f32)> {
    let own = luminance_of(color * energy);
    if !(own > 0.0) || !(lumens > 0.0) {
        return None;
    }
    let matched = lumens / (std::f32::consts::PI * SELF_ILLUMINATION_RADIANCE * own);
    let share = gain.map_or(1.0, |gain| gain / matched);
    let radiance = match tag {
        None => color * SELF_ILLUMINATION_RADIANCE * matched,
        Some(hue) => {
            let per = |h: f32, e: f32| if e > 0.0 { h / e } else { 0.0 };
            let shape = Vec3::new(per(hue.x, energy.x), per(hue.y, energy.y), per(hue.z, energy.z));
            let made = luminance_of(shape * energy);
            if !(made > 0.0) {
                return None;
            }
            shape * (lumens / (std::f32::consts::PI * made))
        }
    };
    Some((radiance * share, matched))
}

/// A light-only copy of a model's lit triangles (see [`PANEL_LIGHTS`]).
pub(crate) struct PanelLight {
    node: usize,
    mesh: Handle<Mesh>,
    material: Handle<StandardMaterial>,
    radiance: Vec3,
}

/// A panel light's shader: its row in [`PANEL_LIGHTS`], its baked
/// self-illumination (the camera's emissive texture) and that bake's texels,
/// and the colour its light takes (the shader's upper colour).
struct PanelCard {
    row: usize,
    bake: crate::textures::Bake,
    grids: [LuminanceGrid; 3],
    color: Vec3,
}

/// A model shader's panel light card, for one listed in [`PANEL_LIGHTS`]
/// with a model self-illumination.
fn panel_card(cache: &CacheFile, datum: u32, permutation: u16) -> Option<PanelCard> {
    let info = shader::shader_info(cache, TagRef { group: 0, datum: Some(datum) }).ok().flatten()?;
    let row = PANEL_LIGHTS.iter().position(|row| info.name.eq_ignore_ascii_case(row.shader))?;
    let Some(shader::SelfIllumination::Model { multipurpose_map, color_upper, .. }) = info.self_illumination else { return None };
    let bake = crate::textures::Bake::ModelSelfIllumination { base: info.base_map.and_then(|b| b.datum), multipurpose: multipurpose_map.datum? };
    let grids = crate::textures::baked_color_grids(cache, bake, permutation)?;
    Some(PanelCard { row, bake, grids, color: Vec3::from(color_upper) })
}

/// An emitter standing in for a game light (see [`PANEL_LIGHTS`]): its
/// emissive at the lighting's emissive scale alone, as the game's lights,
/// not at the level's lamps' share (`apply_lighting`).
#[derive(Component)]
pub struct GameLightEmitter;

/// What a loaded level contains, for the overlay.
#[derive(Resource, Default, Clone)]
pub struct LevelStats {
    pub map_name: String,
    pub bsps: usize,
    pub meshes: usize,
    pub triangles: usize,
    pub emissive_meshes: usize,
    pub objects: usize,
    pub object_triangles: usize,
    pub object_failures: usize,
    /// Light fixtures turned into emissive proxies.
    pub lights: usize,
    /// Transparent-shader geometry not drawn (glass, water, ...: the
    /// shader types the combiner programs do not cover yet).
    pub skipped_transparent: usize,
    /// Transparent geometry drawn with its combiner program.
    pub transparent_meshes: usize,
    pub texture_failures: usize,
}

/// The asset collections a level is built into.
pub struct LevelAssets<'a> {
    pub meshes: &'a mut Assets<Mesh>,
    pub materials: &'a mut Assets<StandardMaterial>,
    pub environment_materials: &'a mut Assets<HaloEnvironmentMaterial>,
    pub transparent_materials: &'a mut Assets<HaloTransparentMaterial>,
    /// A sky's water (where a level's sky is spawned).
    pub sky_water: Option<&'a mut Assets<crate::material::SkyWaterMaterial>>,
    /// The ray-traced water panes' ripples (where a level's BSPs are).
    pub water_ripples: Option<&'a mut bevy_solarik::water_ripples::WaterRippleMaterials>,
    /// The materials whose coat is Solarik's pearl film, for its rays.
    pub pearl_coats: Option<&'a mut bevy_solarik::lommel::PearlCoatMaterials>,
    /// The materials whose coat is plain (no thin film), for Solarik's rays.
    pub plain_coats: Option<&'a mut bevy_solarik::lommel::PlainCoatMaterials>,
    /// The glass panes whose texture is their grime layer, for Solarik's
    /// rays.
    pub glass_grime: Option<&'a mut bevy_solarik::glass_grime::GlassGrimeMaterials>,
    pub images: &'a mut Assets<Image>,
    pub inverse_bindposes: &'a mut Assets<SkinnedMeshInverseBindposes>,
    /// The game's default detail texture (see [`crate::material::NeutralDetail`]).
    pub neutral_detail: Handle<Image>,
    /// A flat normal map (see [`crate::material::flat_normal_image`]).
    pub flat_normal: Handle<Image>,
}

/// How a shader's surfaces are drawn.
#[derive(Clone)]
enum Surface {
    /// Ray traced and rasterized.
    Solid(SolidSurface),
    /// Rasterized only, blended over the scene (Solari traces opaque
    /// surfaces only).
    Transparent(Handle<HaloTransparentMaterial>),
    /// Glass and water: rasterized only, a blended `StandardMaterial`.
    Blended(Handle<StandardMaterial>),
}

#[derive(Clone)]
struct SolidSurface {
    /// What the ray tracer sees, and the camera too without `raster`.
    standard: Handle<StandardMaterial>,
    /// A Halo material for the camera where `StandardMaterial` falls short
    /// (see [`crate::material`]).
    raster: Option<Handle<HaloEnvironmentMaterial>>,
    /// Emitted light (see [`EmissiveSurface`]).
    radiance: Option<Vec3>,
    /// The camera's emission where it is not `radiance` (its `raster`
    /// material's alone; see [`seen_self_illumination`]).
    seen_radiance: Option<Vec3>,
    /// The rays' emission times this, where the camera has its own
    /// material (`raster` or `seen_standard`): light cast, not looks (see
    /// [`EMITTER_LIGHT_GAINS`]).
    light_gain: f32,
    /// The camera's copy of `standard`, its emission not raised, for an
    /// emitter with a light gain and no `raster`.
    seen_standard: Option<Handle<StandardMaterial>>,
    /// For the rays only: a transparent shader's radiosity emitter (c10's
    /// light cards, an invisible bitmap added), which lit the lightmaps but
    /// which the camera doesn't see (the game's overlay draws whatever it
    /// shows).
    unseen: bool,
    /// What the camera sees of such an emitter, now that the viewer draws
    /// the transparent surfaces (b30's control room hologram): its
    /// transparent material, drawn over the unseen emitter.
    seen_as: Option<Handle<HaloTransparentMaterial>>,
    /// The light card's bitmap that patterns this emitter's emission (see
    /// [`LevelBuilder::emitter_map`]), for the level to weigh its light by
    /// what the card shows over the meshes that carry it.
    emitter_map: Option<u32>,
}

/// A shader's material and the texture coordinate scale it applies.
#[derive(Clone)]
struct ShaderSurface {
    /// `None`: not drawn (a transparent shader the combiners cannot draw).
    surface: Option<Surface>,
    uv_scale: [f32; 2],
}

/// A model's meshes for one permutation choice, made once and instanced.
type ModelMeshes = Vec<(Handle<Mesh>, Surface, usize)>;

/// A model split by node for an animated object (see
/// [`LevelBuilder::animated_model`]).
pub struct AnimatedModel {
    pub name: String,
    /// The parts whose every triangle follows one node wholly, split by node
    /// and rigid, for the rays (Solari traces no skinned meshes); with
    /// `skinned`, the camera sees those instead.
    pieces: Vec<ModelPiece>,
    /// The parts that bend between nodes, for the rays: skinned here each
    /// time the nodes move, so that they keep to the surface the camera sees.
    pub traced_skins: Vec<TracedSkin>,
    skinned: Vec<SkinnedPart>,
    /// Identity, one per node: the nodes' transforms already include their
    /// default inverse.
    inverse_bindposes: Handle<SkinnedMeshInverseBindposes>,
    /// Per node, its default inverse matrix (Halo space).
    pub default_inverses: Vec<Affine3A>,
    /// Light-only copies of its lit triangles casting its light (see
    /// [`PANEL_LIGHTS`]).
    panel_lights: Vec<PanelLight>,
}

struct ModelPiece {
    node: usize,
    mesh: Handle<Mesh>,
    surface: Surface,
    /// Its shader, for change colours.
    shader: Option<ShaderUse>,
    /// A crystal's triangles, which cast a shadow through glass (see
    /// [`ShadowPane`]).
    pane: Option<Arc<PaneSource>>,
}

/// A whole model part as one mesh skinned to the model's nodes (each vertex
/// to its two, weighted), for the camera.
struct SkinnedPart {
    mesh: Handle<Mesh>,
    /// The same, carrying its rest position (the game's units and axes) as
    /// its colour, for a modifier shader's noise (a shield's plasma): built
    /// with the part, since a mesh's data leaves for the GPU once drawn.
    modifier_mesh: Handle<Mesh>,
    surface: Surface,
    shader: Option<ShaderUse>,
}

/// How far inside a model's surface its rigid ray-traced pieces sit (world
/// units; `HALO_RT_RIGID_INSET=<metres>`, none by default, 0.02 the old).
/// The inset kept rays leaving the camera's skinned surface off a rigid copy
/// that bent differently, when every part was copied rigidly; a part is now
/// copied rigidly only when all of it follows one node, so its pieces are the
/// camera's own surface, and the inset turned slabs thinner than twice it
/// inside out, their far face in front of the camera's surface: b40's giant
/// door black in sections, the third-person weapon's shadow in fragments.
/// An unparsable, negative or infinite value is none. Read once.
fn rigid_inset() -> f32 {
    static INSET: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    *INSET.get_or_init(|| {
        let metres = std::env::var("HALO_RT_RIGID_INSET")
            .ok()
            .and_then(|v| v.trim().parse::<f32>().ok())
            .filter(|m| m.is_finite() && *m >= 0.0)
            .unwrap_or(0.0);
        metres / METERS_PER_WORLD_UNIT
    })
}

/// StandardMaterial's reflectance for a surface Halo gives no reflection (1%
/// head-on, not the usual 4%, and half at grazing angles, not all: Solarik
/// lowers grazing reflectance below 2%): Halo shades these diffuse only, and
/// the usual sheen of the sky on them washed grass out grey looking toward the
/// sun (a30's fields).
const MATTE_REFLECTANCE: f32 = 0.25;
/// A glass pane's reflectance at normal incidence at the least: the 0.6
/// reflectance every pane had before Halo's own reflection strength scaled it.
const PLAIN_GLASS_F0: f32 = 0.16 * 0.6 * 0.6;

/// How deep an actively camouflaged body's glass is (metres): how far it
/// bends the picture behind it.
const CAMOUFLAGE_THICKNESS: f32 = 0.6;
/// The first-person arms' and weapon's: none, a thin pane's glass that
/// reflects without bending what lies behind. At a limb's depth, a hand's
/// breadth from the camera, each flat face of the weapon bent the picture
/// behind it its own way, and the weapon broke into shards (play feedback:
/// as if its colliders showed); at 0.05 metres still slabs of the doorway
/// behind, out of place in its outline.
const FIRST_PERSON_CAMOUFLAGE_THICKNESS: f32 = 0.0;

/// Whether the first person's camouflage is drawn as before
/// (`HALO_RT_CAMOUFLAGE_LAYERS=1`): every layer of its glass composited for
/// the camera, an alpha-tested surface glass over its whole polygons, and
/// the glass inset as the rays' rigid pieces of opaque models are (see
/// [`rigid_inset`]). Otherwise (play
/// feedback, 13 November: odd shapes on the weapon, as if its collision
/// shapes showed) it reads as one glass skin of the weapon and arms: the
/// camera sees its nearest layer alone (Solarik's
/// `RayMaterialMarks::nearest_layer`; `SOLARIK_SHADER_DEFS=CAMOUFLAGE_ALL_LAYERS`
/// the old in the shader alone), its alpha-tested surfaces (the assault
/// rifle's ammunition display, a rounded panel cut from a larger slab; the
/// gun, its grip and the hands) cut out as the camera sees them
/// ([`LevelBuilder::camouflage_glass_for`]), and the first-person models'
/// rigid pieces where the camera's surface is, not inset
/// ([`first_person_model`]) whatever [`rigid_inset`] is: a part thinner
/// than twice the inset turned inside out. Read once.
fn camouflage_all_layers() -> bool {
    static ALL: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ALL.get_or_init(|| std::env::var("HALO_RT_CAMOUFLAGE_LAYERS").is_ok_and(|v| v.trim() == "1"))
}

/// Whether a first-person model's panes (the Needler's needles, the only
/// first-person parts in the rays' scene: the camera's pane pass traces
/// them) are met by rays leaving points near the camera alone
/// (`RaytracingMask(NEAR)` alone, which Solarik's away rays leave out;
/// `SolarikNearRays`), as the first-person player's body is by the others
/// alone. They are posed for the camera's view, not where the player's
/// hands hold the weapon, so the world's shadow rays saw them where nothing
/// is: on a30 (26 November play feedback, "needler shadows are misplaced")
/// the needles' blue shadow on a tree trunk lay down and left of the
/// weapon's own, which is the third-person weapon's in the body's hands
/// (whose needles are a transparent shader the rays never see, so they
/// cast none). Now the world's shadows are the body's weapon's alone; the
/// first-person weapon and surfaces within `NEAR_RAYS_RADIUS` of the camera
/// still see the panes. `HALO_RT_FIRST_PERSON_PANES_NEAR=0` the old (met by
/// every ray). Read once.
fn first_person_panes_near() -> bool {
    static NEAR: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *NEAR.get_or_init(|| !std::env::var("HALO_RT_FIRST_PERSON_PANES_NEAR").is_ok_and(|v| v.trim() == "0"))
}

/// Whether a first-person model's opaque rigid pieces (the weapon's body;
/// the arms are skinned and stay the camera's alone) are in the rays' scene
/// for the rays leaving points near the camera alone (`RaytracingMask(NEAR)`,
/// as its panes are, see [`first_person_panes_near`]): the first-person
/// weapon shadows itself. Without them nothing of it was there for its own
/// pixels' shadow rays, which met only the world and the weapon's needles
/// (29 November, a30: the Needler's lower body under its hood lit by the sun
/// through the hood, "light and needles are passing through to this
/// secondary body of the needler. an area that should be occluded"). A
/// masked instance is no light (Solarik's binder), so a glowing part lights
/// nothing more. `HALO_RT_FIRST_PERSON_OCCLUDERS=0` the old. Read once.
fn first_person_occluders() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| !std::env::var("HALO_RT_FIRST_PERSON_OCCLUDERS").is_ok_and(|v| v.trim() == "0"))
}

/// The transparent shaders of third-person models whose surfaces are solid
/// crystals, by tag name, and the tint of the glass they cast their shadow
/// through: the Needler's needles (`needler luminous 3p`, an additive chicago
/// shader the rays never see, so the weapon in the first-person player's
/// hands, whose body alone shadows the world, cast its shadow without them;
/// 26 November, "can we add them to the model so they show up?"). Their tint
/// is the first-person needles' own glass shader's (`needler luminous`,
/// group sgla), whose blue shadow was liked. No other transparent part
/// casts: the plasma weapons' glows, the Needler's core, the sword, shields
/// and camouflage are glows or energy, not solids.
const SHADOW_CASTING_PANES: [(&str, [f32; 3]); 1] = [("weapons\\needler\\shaders\\needler luminous 3p", [0.658824, 0.701961, 1.0])];

/// Whether the first-person player's third-person weapon's crystal parts
/// ([`SHADOW_CASTING_PANES`]) cast their shadow through glass of their tint,
/// seen by rays from away from the camera alone as the body that holds it
/// (a [`ShadowPane`]), cut back as the shader's texture animation retracts
/// them (the needles, by the ammunition). `HALO_RT_NEEDLE_SHADOWS=0` the old
/// (none), `=r,g,b` another tint (sRGB). Read once.
fn needle_shadows() -> Option<Option<[f32; 3]>> {
    static SETTING: std::sync::OnceLock<Option<Option<[f32; 3]>>> = std::sync::OnceLock::new();
    *SETTING.get_or_init(|| match std::env::var("HALO_RT_NEEDLE_SHADOWS") {
        Ok(text) if text.trim() == "0" => None,
        Ok(text) => {
            let values: Vec<f32> = text.split(',').filter_map(|v| v.trim().parse().ok()).collect();
            Some(<[f32; 3]>::try_from(values).ok())
        }
        Err(_) => Some(None),
    })
}

/// A third-person model part's crystal ([`SHADOW_CASTING_PANES`]) as glass
/// for the rays, under the part's node, in the rays' scene only while its
/// object is the first-person player's body's (`RaytracingMask::AWAY`, which
/// crate::bridge gives the body and what it holds): the camera sees the
/// first-person weapon's own needles, and the camera's glass pass, tracing
/// from the camera, never meets an away-only instance while the near rays
/// are on (they are while there is a first-person player). Another object's
/// (an AI's Needler, one on the ground) is never in the scene: with no
/// first-person player (a cutscene) the camera's rays meet away-only
/// instances, and its glass would be drawn over the needles the camera
/// draws. [`update_shadow_panes`] keeps it.
#[derive(Component)]
pub struct ShadowPane {
    root: Entity,
    source: Arc<PaneSource>,
    /// this object's own copy, cut back
    mesh: Handle<Mesh>,
    /// the texture coordinate it is cut back to (`PaneSource::cut`), None
    /// before the first
    shown: Option<f32>,
    /// nothing left of it (all retracted)
    empty: bool,
}

/// A crystal part's triangles, kept (a mesh's data leaves for the GPU once
/// drawn) to be cut back as its object's functions change.
pub struct PaneSource {
    tint: [f32; 3],
    positions: Vec<Vec3>,
    normals: Vec<Vec3>,
    uvs: Vec<Vec2>,
    tangents: Vec<Vec4>,
    indices: Vec<u32>,
    retract: Option<PaneRetract>,
}

/// How a crystal part is cut back: its shader's first map's offset in u is
/// `scale` times object function `function` (A-D: 0-3), the map is clamped
/// in u and its first column black (the Needler's needles, a 128x8 strip,
/// each needle along a sixteenth of it), so what shows is where `u + offset`
/// is past that column, `cut` (half way through the filter's blend from it).
#[derive(Clone, Copy, Debug, PartialEq)]
struct PaneRetract {
    function: usize,
    scale: f32,
    cut: f32,
}

impl PaneSource {
    /// The part with what is left of it where its texture coordinate u is
    /// `threshold` or more (all of it for None); None where nothing is.
    fn mesh(&self, threshold: Option<f32>) -> Option<Mesh> {
        #[derive(Clone, Copy)]
        struct Corner {
            p: Vec3,
            n: Vec3,
            uv: Vec2,
            t: Vec4,
        }
        let corner = |i: u32| {
            let i = i as usize;
            Corner {
                p: self.positions.get(i).copied().unwrap_or_default(),
                n: self.normals.get(i).copied().unwrap_or(Vec3::Y),
                uv: self.uvs.get(i).copied().unwrap_or_default(),
                t: self.tangents.get(i).copied().unwrap_or(Vec4::new(1.0, 0.0, 0.0, 1.0)),
            }
        };
        let lerp = |a: Corner, b: Corner, f: f32| Corner {
            p: a.p.lerp(b.p, f),
            n: a.n.lerp(b.n, f).normalize_or(a.n),
            uv: a.uv.lerp(b.uv, f),
            t: a.t.truncate().lerp(b.t.truncate(), f).normalize_or(a.t.truncate()).extend(a.t.w),
        };
        let (mut positions, mut normals, mut uvs, mut tangents) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for triangle in self.indices.chunks_exact(3) {
            let corners = [corner(triangle[0]), corner(triangle[1]), corner(triangle[2])];
            // (the triangle clipped to u >= threshold, a polygon of up to four
            // corners in the triangle's winding)
            let mut kept: Vec<Corner> = Vec::with_capacity(4);
            match threshold {
                None => kept.extend(corners),
                Some(threshold) => {
                    for k in 0..3 {
                        let (a, b) = (corners[k], corners[(k + 1) % 3]);
                        let (da, db) = (a.uv.x - threshold, b.uv.x - threshold);
                        if da >= 0.0 {
                            kept.push(a);
                        }
                        if (da >= 0.0) != (db >= 0.0) {
                            kept.push(lerp(a, b, da / (da - db)));
                        }
                    }
                }
            }
            for k in 1..kept.len().saturating_sub(1) {
                for c in [kept[0], kept[k], kept[k + 1]] {
                    positions.push(c.p.to_array());
                    normals.push(c.n.to_array());
                    uvs.push(c.uv.to_array());
                    tangents.push(c.t.to_array());
                }
            }
        }
        if positions.is_empty() {
            return None;
        }
        let indices = (0..positions.len() as u32).collect();
        Some(
            Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD)
                .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
                .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
                .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uvs)
                .with_inserted_attribute(Mesh::ATTRIBUTE_TANGENT, tangents)
                .with_inserted_indices(Indices::U32(indices)),
        )
    }

    /// The u it is cut back to with its object's function values (None:
    /// not cut back), in 1024ths so that a value's noise makes no new mesh.
    fn cut(&self, values: &[f32; 4]) -> Option<f32> {
        let retract = self.retract?;
        let threshold = retract.cut - retract.scale * values.get(retract.function).copied().unwrap_or(0.0);
        Some((threshold * 1024.0).round() / 1024.0)
    }
}

/// Keeps each [`ShadowPane`] cut back as its object's functions say, and in
/// the rays' scene only while its object is the first-person player's
/// body's (its `RaytracingMask::AWAY`, set and taken away by crate::bridge)
/// with something of it left, and the camera follows the game's (a camera
/// flying free sees the body and the weapon's own needles, and the near
/// rays are round the game's camera, not it).
pub fn update_shadow_panes(
    mut commands: Commands,
    mut panes: Query<(Entity, &mut ShadowPane, Option<&bevy_solarik::scene::RaytracingMask>, Has<RaytracingMesh3d>)>,
    objects: Query<&ObjectFunctions>,
    follow: Option<Res<crate::bridge::FollowGame>>,
    mut meshes: ResMut<Assets<Mesh>>,
) {
    for (entity, mut pane, mask, in_scene) in &mut panes {
        if let Ok(functions) = objects.get(pane.root)
            && let Some(threshold) = pane.source.cut(&functions.values)
            && pane.shown != Some(threshold)
        {
            let mesh = pane.source.mesh(Some(threshold));
            pane.empty = mesh.is_none();
            if let Some(mesh) = mesh {
                let _ = meshes.insert(pane.mesh.id(), mesh);
            }
            pane.shown = Some(threshold);
        }
        let body = mask.is_some_and(|mask| *mask == bevy_solarik::scene::RaytracingMask::AWAY);
        let wanted = body && !pane.empty && follow.as_ref().is_none_or(|follow| follow.0);
        if wanted && !in_scene {
            commands.entity(entity).insert(RaytracingMesh3d(pane.mesh.clone()));
        } else if !wanted && in_scene {
            commands.entity(entity).remove::<RaytracingMesh3d>();
        }
    }
}

/// Whether a model (by its tag path) is a first-person one, the weapons'
/// and the arms' (`weapons\assault rifle\fp\fp`, `characters\cyborg\fp\fp`),
/// which the camera alone sees: its rigid pieces, which the rays see only as
/// camouflage glass (the camera draws its skinned parts), are not inset (see
/// [`camouflage_all_layers`]).
fn first_person_model(name: &str) -> bool {
    name.to_ascii_lowercase().contains("\\fp\\")
}

/// Roughness where a reflective model shader's specular mask is zero: a
/// plastic's sheen, not the matte of surfaces Halo gives no reflection. That
/// is for the brightest reflections (armour, Covenant hulls); dimmer ones fade
/// toward matte by the square of their brightness (the crewmen's cloth,
/// 0.5: 0.79; the lifepod's vinyl, 0.025: matte), as does their reflectance.
const MODEL_UNMASKED_ROUGHNESS: f32 = 0.45;

/// Models duller than their shaders' reflections make them (by the shader
/// tag's path): the share of their gloss and metal they keep, the rest
/// toward [`DULL_ROUGHNESS`] (lit by the level's own lights, Chief's
/// armour and the vehicles shone like chrome).
const MODEL_SHINE: [(&str, f32); 9] = [
    ("characters\\cyborg\\", 0.3),
    // (the Hunters' armour, a dull metal: play feedback, near a mirror)
    ("characters\\hunter\\", 0.3),
    ("characters\\marine", 0.5),
    ("characters\\grunt\\", 0.8),
    ("vehicles\\scorpion\\", 0.15),
    ("vehicles\\warthog\\", 0.25),
    ("vehicles\\pelican\\", 0.35),
    ("scenery\\rocks\\", 0.6),
    ("scenery\\cutscene_small_rock\\", 0.6),
];

/// Models whose reflection is paint's sheen, not bare metal (by the shader
/// tag's path): the share of their metalness they keep. Halo adds a model's
/// reflection over its full colour; as metal it greyed the Warthog's olive.
/// More than one keeps a dulled model metal: the Hunters' armour, which
/// [`MODEL_SHINE`] dulls, metalness and all, to 0.3 of Halo's (its metalness
/// 0.9 of what its mask says, as before; rough, 0.44).
const MODEL_METAL: [(&str, f32); 3] = [("vehicles\\warthog\\", 0.1), ("vehicles\\pelican\\", 0.2), ("characters\\hunter\\", 3.3)];

/// The roughness a model's gloss fades toward as [`MODEL_SHINE`] dulls it.
const DULL_ROUGHNESS: f32 = 0.6;

/// Chief's visor's shader, drawn as a smooth metal of this colour (Halo's
/// visor reflects gold) instead of by its maps.
const VISOR_SHADER: &str = "characters\\cyborg\\shaders\\visor";
/// (since 15 November 2026 the colour chosen by eye in play, sRGB 137, 64,
/// 0; 0.8, 0.55, 0.2 before, `HALO_RT_VISOR_COLOR=0.8,0.55,0.2`)
const VISOR_COLOR: Color = Color::srgb(0.537, 0.251, 0.0);
/// (0.05 since 14 November 2026, a mirror the room and Cortana can be made
/// out in; 0.12 before, a blur of the room, `HALO_RT_VISOR_ROUGHNESS=0.12`)
const VISOR_ROUGHNESS: f32 = 0.05;

/// Chief's visor's perceptual roughness: [`VISOR_ROUGHNESS`], or
/// `HALO_RT_VISOR_ROUGHNESS=<perceptual roughness>` for a run (play feedback
/// of 14 November 2026: "chief's visor is dull in this well lit scene"; for
/// trying values). Clamped to 0 to 1; an unparsable or infinite value is the
/// default. Read once.
fn visor_roughness() -> f32 {
    static ROUGHNESS: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    *ROUGHNESS.get_or_init(|| {
        std::env::var("HALO_RT_VISOR_ROUGHNESS")
            .ok()
            .and_then(|v| v.trim().parse::<f32>().ok())
            .filter(|r| r.is_finite())
            .map_or(VISOR_ROUGHNESS, |r| r.clamp(0.0, 1.0))
    })
}

/// Chief's visor's colour: [`VISOR_COLOR`], or `HALO_RT_VISOR_COLOR=<r>,<g>,<b>`
/// (sRGB, 0 to 1 each) for a run, for trying values beside
/// [`visor_roughness`]. Since 15 November 2026 the default is the colour
/// chosen by eye in play (sRGB 137, 64, 0); before, 0.8, 0.55, 0.2, which
/// `HALO_RT_VISOR_COLOR=0.8,0.55,0.2` gives back. An unparsable value is the
/// default, with a warning. Read once.
fn visor_color() -> Color {
    static COLOR: std::sync::OnceLock<Color> = std::sync::OnceLock::new();
    *COLOR.get_or_init(|| {
        let Ok(text) = std::env::var("HALO_RT_VISOR_COLOR") else {
            return VISOR_COLOR;
        };
        let channels: Vec<f32> = text.split(',').filter_map(|c| c.trim().parse::<f32>().ok()).filter(|c| c.is_finite()).collect();
        match channels[..] {
            [r, g, b] if text.split(',').count() == 3 => Color::srgb(r.clamp(0.0, 1.0), g.clamp(0.0, 1.0), b.clamp(0.0, 1.0)),
            _ => {
                warn!("HALO_RT_VISOR_COLOR={text}: expected r,g,b (sRGB, 0 to 1); ignored");
                VISOR_COLOR
            }
        }
    })
}

/// How far inside the camera's skinned surface the rays' skinned copy sits
/// (meters): the two are skinned alike, but on different processors.
const TRACED_SKIN_INSET: f32 = 0.005;

/// A model part that bends between nodes, as the rays see it: its vertices
/// at rest (Bevy space) with their two nodes and weights, skinned by
/// [`TracedSkin::mesh`] to the nodes' current transforms.
pub struct TracedSkin {
    positions: Vec<Vec3>,
    normals: Vec<Vec3>,
    tangents: Vec<Vec4>,
    uvs: Vec<[f32; 2]>,
    joints: Vec<[u16; 2]>,
    weights: Vec<[f32; 2]>,
    /// Counter-clockwise (Bevy's front faces).
    indices: Vec<u32>,
    surface: Surface,
    shader: Option<ShaderUse>,
    /// The camera's skinned mesh of the same part (its rest pose, joints and
    /// weights), which the GPU skinning reads (`crate::rt_skinning`).
    raster_mesh: Option<Handle<Mesh>>,
}

impl TracedSkin {
    pub fn vertex_count(&self) -> usize {
        self.positions.len()
    }

    /// The camera's skinned mesh this is the rays' copy of.
    pub fn raster_mesh(&self) -> Option<&Handle<Mesh>> {
        self.raster_mesh.as_ref()
    }

    /// The part skinned to the nodes' transforms (Bevy space, each node's
    /// default inverse included), as the camera's skinned mesh is: each
    /// vertex blended between its two nodes by their weights.
    pub fn mesh(&self, nodes: &[Mat4]) -> Mesh {
        let node = |nodes: &[Mat4], index: u16| nodes.get(index as usize).copied().unwrap_or(Mat4::IDENTITY);
        let count = self.positions.len();
        let (mut positions, mut normals, mut tangents) =
            (Vec::with_capacity(count), Vec::with_capacity(count), Vec::with_capacity(count));
        for i in 0..count {
            let ([a, b], [wa, wb]) = (self.joints[i], self.weights[i]);
            let (ma, mb) = (node(nodes, a), node(nodes, b));
            let (p, n, t) = (self.positions[i], self.normals[i], self.tangents[i]);
            let normal = (wa * ma.transform_vector3(n) + wb * mb.transform_vector3(n)).normalize_or_zero();
            let skinned = wa * ma.transform_point3(p) + wb * mb.transform_point3(p);
            let position = skinned - normal * TRACED_SKIN_INSET;
            let tangent =
                (wa * ma.transform_vector3(t.truncate()) + wb * mb.transform_vector3(t.truncate())).normalize_or_zero();
            positions.push(position.to_array());
            normals.push(normal.to_array());
            tangents.push(tangent.extend(t.w).to_array());
        }
        Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD)
            .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
            .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
            .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, self.uvs.clone())
            .with_inserted_attribute(Mesh::ATTRIBUTE_TANGENT, tangents)
            .with_inserted_indices(Indices::U32(self.indices.clone()))
    }
}

/// What a mesh entity is for.
enum MeshUse {
    /// The camera and the rays.
    Both,
    /// The rays only.
    Traced,
    /// The camera only, skinned to these joints if given.
    Raster(Option<SkinnedMesh>),
}

/// A Halo `real_matrix4x3` as an affine transform (Halo space).
pub fn halo_affine(m: &halo_map::model::Matrix4x3) -> Affine3A {
    Affine3A::from_cols(
        Vec3A::from(m.forward) * m.scale,
        Vec3A::from(m.left) * m.scale,
        Vec3A::from(m.up) * m.scale,
        Vec3A::from(m.position),
    )
}

/// Halo space (Z up, world units) to Bevy's (Y up, metres) as an affine map.
pub fn halo_to_bevy_affine() -> Affine3A {
    Affine3A::from_mat3(Mat3::from_cols(Vec3::X, Vec3::NEG_Z, Vec3::Y) * METERS_PER_WORLD_UNIT)
}

pub struct LevelBuilder {
    pub cache: Arc<CacheFile>,
    /// While a moving object's piece is spawned: its root, uncoloured
    /// surface and shader, put on its entities as [`Recolourable`].
    recolour: Option<(Entity, Surface, Option<ShaderUse>)>,
    pub textures: TextureCache,
    /// By shader and permutation.
    surfaces: HashMap<(Option<u32>, u16), ShaderSurface>,
    /// While a surface is made: its shader's permutation.
    permutation: u16,
    models: HashMap<(u32, [u8; 8]), Option<ModelMeshes>>,
    animated_models: HashMap<(u32, [u8; 8]), Option<Arc<AnimatedModel>>>,
    /// Its liquid glass, in the rays' scene.
    camouflage_glass: [Option<Handle<StandardMaterial>>; 2],
    /// The first person's glass for each shader, cut out as an alpha-tested
    /// shader's surface is (see [`LevelBuilder::camouflage_glass_for`]).
    camouflage_cut_outs: HashMap<ShaderUse, Handle<StandardMaterial>>,
    /// The environment shaders' reflection cube maps, by bitmap, for the
    /// sheen (see [`sheen`]); None for one that would not decode.
    sheen_cubes: HashMap<u32, Option<Handle<Image>>>,
    /// The BSPs' lightmap pages, by (BSP, page), for the sheen's mask (see
    /// [`sheen_lightmap`]); None for one that would not decode.
    lightmap_pages: HashMap<(usize, usize), Option<Handle<Image>>>,
    /// The camera's environment materials with a lightmap page, by (the
    /// material, BSP, page).
    lightmapped_rasters: HashMap<(AssetId<HaloEnvironmentMaterial>, usize, usize), Handle<HaloEnvironmentMaterial>>,
    /// Glows reflections alone see, by shader (see [`REFLECTED_GLOWS`]):
    /// their material and radiance, None for a shader that has none.
    reflected_glows: HashMap<ShaderUse, Option<(Handle<StandardMaterial>, Vec3, Option<IlluminationAnimation>)>>,
    /// Materials made since for Solarik to mark
    /// (`bevy_solarik::material_marks::RayMaterialMarks`), which
    /// crate::bridge hands it: panes the camera sees the nearest layer of
    /// alone, and the glows reflections alone see.
    pub nearest_layer_panes: Vec<AssetId<StandardMaterial>>,
    pub reflected_glow_materials: Vec<AssetId<StandardMaterial>>,
    /// The terrain's materials made since, for Solarik's soft sun
    /// (`RayMaterialMarks::soft_sun`, see [`LevelBuilder::soft_sun_shader`]),
    /// which the level's loading hands it.
    pub soft_sun_materials: Vec<AssetId<StandardMaterial>>,
    /// The BSP's own copy of each terrain shader's material, by the shared
    /// one's: a mark on the shared one would mark an object's surface of
    /// the same shader too.
    soft_sun_copies: HashMap<AssetId<StandardMaterial>, Handle<StandardMaterial>>,
    /// Each BSP shader's verdict, by shader (see [`LevelBuilder::soft_sun_shader`]).
    soft_sun_verdicts: HashMap<Option<u32>, bool>,
    /// While a terrain mesh is spawned: the entity the camera draws gets
    /// `NotShadowReceiver`, Solarik's sign of a terrain pixel.
    soft_sun_receiver: bool,
    /// Surfaces tinted by a change colour, by shader and colour.
    coloured_surfaces: HashMap<(ShaderUse, [u8; 3]), Surface>,
    /// The structure's copies of transparent materials, depth biased, by
    /// the material copied ([`LevelBuilder::structure_surface`]).
    structure_transparents: HashMap<AssetId<HaloTransparentMaterial>, Handle<HaloTransparentMaterial>>,
    pub(crate) loaded_bsps: Vec<usize>,
    /// Each loaded BSP's root entity, by BSP index.
    pub bsp_roots: Vec<(usize, Entity)>,
    /// The surfaces of each BSP's breakable surfaces, under an entity each
    /// (BSP index, breakable surface index): hidden once the game breaks it
    /// (crate::bridge).
    pub breakable_roots: Vec<(usize, i16, Entity)>,
    /// Each loaded BSP's water surfaces' heights (world units, their
    /// vertices' mean): the fog pass's water is only a fog plane on one.
    pub water_heights: Vec<f32>,
    /// Each loaded BSP's clusters and visibility, by BSP index (None where
    /// unread): the emitters' places (crate::clusters).
    pub clusters: Vec<Option<Arc<ClusterVisibility>>>,
    light_proxy: Option<Handle<Mesh>>,
    /// Whether light fixtures get emissive proxies.
    pub fixture_lights: bool,
    /// Rasterize the light proxies too (to see where they are).
    pub show_light_proxies: bool,
    /// Ignore Halo's reflection settings: every surface a rough dielectric.
    pub matte: bool,
    /// Leave out transparent surfaces (the game's overlay draws them)...
    pub skip_transparent: bool,
    /// ... but glass and water (thin panes Solarik ray traces), when the
    /// game leaves those out of its overlay.
    pub draw_blended: bool,
    /// The parent of everything this level spawns, so that despawning it
    /// unloads the level (when the bridged game changes level).
    pub root: Option<Entity>,
    /// Each glass or water pane's sky mask (see
    /// [`crate::material::GlassSkyMask`]).
    pub glass_sky_mask: Option<crate::material::GlassSkyMaskMaterial>,
    /// Whether the models spawned are the first-person weapon and hands
    /// (their panes' masks at their own depth).
    pub first_person: bool,
    /// The next model spawned's object's modifier shader (a shield's
    /// plasma), drawn over it.
    pub modifier_shader: Option<TagRef>,
    /// Whether the next model spawned's object's transparent parts occlude
    /// one another (`halo_map::objects::transparency_self_occludes`): each
    /// gets a depth-only copy drawn just before it.
    pub self_occluding: bool,
    /// Transparent materials left out of an object's effect (their shaders'
    /// IGNORE_EFFECT): no depth for a self-occluding object.
    ignores_effect: HashSet<AssetId<HaloTransparentMaterial>>,
    /// The crystals' shadow glass, by tint ([`ShadowPane`]).
    shadow_pane_materials: HashMap<[u32; 3], Handle<StandardMaterial>>,
    pub stats: LevelStats,
}

/// One of a BSP's water surfaces, for its skirt ([`WATER_SKIRTS`]).
struct SeaPart {
    /// its vertices' mean height (world units)
    height: f32,
    surface: Surface,
    uv_scale: [f32; 2],
    vertices: Vec<SourceVertex>,
    indices: Vec<u32>,
}

/// One vertex in Halo's convention, as BSPs and models both provide.
#[derive(Clone, Copy)]
struct SourceVertex {
    position: [f32; 3],
    normal: [f32; 3],
    binormal: [f32; 3],
    tangent: [f32; 3],
    texcoord: [f32; 2],
}

impl LevelBuilder {
    pub fn new(cache: Arc<CacheFile>, bc_supported: bool) -> Self {
        LevelBuilder {
            recolour: None,
            glass_sky_mask: None,
            first_person: false,
            modifier_shader: None,
            self_occluding: false,
            ignores_effect: HashSet::default(),
            shadow_pane_materials: HashMap::default(),
            textures: TextureCache::new(bc_supported),
            surfaces: HashMap::default(),
            permutation: 0,
            models: HashMap::default(),
            animated_models: HashMap::default(),
            coloured_surfaces: HashMap::default(),
            structure_transparents: HashMap::default(),
            camouflage_glass: [None, None],
            camouflage_cut_outs: HashMap::default(),
            sheen_cubes: HashMap::default(),
            lightmap_pages: HashMap::default(),
            lightmapped_rasters: HashMap::default(),
            reflected_glows: HashMap::default(),
            nearest_layer_panes: Vec::new(),
            reflected_glow_materials: Vec::new(),
            soft_sun_materials: Vec::new(),
            soft_sun_copies: HashMap::default(),
            soft_sun_verdicts: HashMap::default(),
            soft_sun_receiver: false,
            loaded_bsps: Vec::new(),
            bsp_roots: Vec::new(),
            breakable_roots: Vec::new(),
            water_heights: Vec::new(),
            clusters: Vec::new(),
            light_proxy: None,
            fixture_lights: true,
            show_light_proxies: false,
            matte: false,
            skip_transparent: false,
            draw_blended: true,
            root: None,
            stats: LevelStats { map_name: cache.header.name.clone(), ..default() },
            cache,
        }
    }

    /// Puts a top-level entity of this level under [`Self::root`].
    pub fn adopt(&self, commands: &mut Commands, entity: Entity) {
        if let Some(root) = self.root {
            commands.entity(entity).insert(ChildOf(root));
        }
    }

    /// Spawns the meshes of the given BSPs (all when `only` is `None`).
    pub fn spawn_bsps(
        &mut self,
        only: Option<usize>,
        raster: bool,
        commands: &mut Commands,
        assets: &mut LevelAssets,
    ) -> halo_map::Result<()> {
        // (HALO_RT_NO_CLUSTER_LIGHTS=1 for A/B: each emissive material one light)
        let no_cluster_lights = std::env::var_os("HALO_RT_NO_CLUSTER_LIGHTS").is_some();
        // (the emitters patterned by their cards, weighed by what the cards
        // show over the level's meshes)
        self.weigh_emitter_maps(assets)?;
        // (the pieces the level's refined emitters keep: see refined_emitter)
        let mut refine_budget = EMITTER_PIECES_BUDGET;
        // (the box NRC's position encoding spans: the loaded BSPs' bounds)
        #[cfg(feature = "nrc")]
        let mut nrc_bounds: Option<(Vec3, Vec3)> = None;
        for reference in bsp::references(&self.cache)? {
            if only.is_some_and(|i| i != reference.index) {
                continue;
            }
            let loaded = bsp::Bsp::load(&self.cache, &reference)?;
            #[cfg(feature = "nrc")]
            if let Ok([x, y, z]) = loaded.world_bounds() {
                // (the axes change: min and max per component after the conversion)
                let a = Vec3::from(halo_to_bevy([x[0], y[0], z[0]], METERS_PER_WORLD_UNIT));
                let b = Vec3::from(halo_to_bevy([x[1], y[1], z[1]], METERS_PER_WORLD_UNIT));
                let (min, max) = (a.min(b), a.max(b));
                nrc_bounds = Some(nrc_bounds.map_or((min, max), |(lo, hi)| (lo.min(min), hi.max(max))));
            }
            if self.clusters.len() <= reference.index {
                self.clusters.resize(reference.index + 1, None);
            }
            if self.clusters[reference.index].is_none() {
                self.clusters[reference.index] = ClusterVisibility::load(&self.cache, reference.index as i32).map(Arc::new);
            }
            let level = commands
                .spawn((Name::new(reference.name.clone()), Transform::default(), Visibility::default()))
                .id();
            self.adopt(commands, level);
            // (its water surfaces, for a skirt: see WATER_SKIRTS)
            let mut seas: Vec<SeaPart> = Vec::new();
            // (its lightmap pages' bitmap, for the sheen's mask)
            let lightmap_bitmaps = loaded.lightmap_bitmaps().ok().and_then(|r| r.datum);
            for (material_index, mut material) in loaded.materials()?.into_iter().enumerate() {
                if material.indices.is_empty() {
                    continue;
                }
                // (a piece the level placed above its ground, lowered onto
                // it: see STRUCTURE_PLACEMENT_FIXES)
                if placement_fixes_on() {
                    let shader_name = material.shader.datum.and_then(|d| self.cache.tag(d).ok()).map_or_else(String::new, |t| t.name.clone());
                    for fix in STRUCTURE_PLACEMENT_FIXES.iter().filter(|f| f.map.eq_ignore_ascii_case(&self.stats.map_name) && f.shader.eq_ignore_ascii_case(&shader_name)) {
                        let moved = fix.apply(&mut material.vertices);
                        if moved == 0 {
                            continue;
                        }
                        info!("placement fix: {} bsp {} {} at {:?} lowered {} ({moved} vertices)", fix.map, reference.index, fix.shader, fix.bottom, fix.lower);
                    }
                }
                let shader = self.surface(material.shader, 0, assets);
                let Some(surface) = shader.surface else {
                    self.stats.skipped_transparent += 1;
                    continue;
                };
                // (its transparent pictures biased toward the camera, over
                // the faces they lie in)
                let surface = self.structure_surface(surface, assets);
                if material.shader.group == halo_map::fourcc(b"swat") && !material.vertices.is_empty() {
                    let height = material.vertices.iter().map(|v| v.position[2]).sum::<f32>() / material.vertices.len() as f32;
                    self.water_heights.push(height);
                    if matches!(surface, Surface::Blended(_)) {
                        seas.push(SeaPart {
                            height,
                            surface: surface.clone(),
                            uv_scale: shader.uv_scale,
                            vertices: material
                                .vertices
                                .iter()
                                .map(|v| SourceVertex { position: v.position, normal: v.normal, binormal: v.binormal, tangent: v.tangent, texcoord: v.texcoord })
                                .collect(),
                            indices: material.indices.clone(),
                        });
                    }
                }
                let vertices = material.vertices.iter().map(|v| SourceVertex {
                    position: v.position,
                    normal: v.normal,
                    binormal: v.binormal,
                    tangent: v.tangent,
                    texcoord: v.texcoord,
                });
                let mesh = assets.meshes.add(build_mesh(vertices, &material.indices, shader.uv_scale));
                let name = format!("{} material {material_index}", reference.name);
                // (a breakable surface's, its own parent, to hide when broken)
                let parent = match material.breakable_surface_index {
                    index if index >= 0 => match self.breakable_roots.iter().find(|r| r.0 == reference.index && r.1 == index) {
                        Some(&(_, _, root)) => root,
                        None => {
                            let root = commands
                                .spawn((Name::new(format!("breakable surface {index}")), Transform::default(), Visibility::default(), ChildOf(level)))
                                .id();
                            self.breakable_roots.push((reference.index, index, root));
                            root
                        }
                    },
                    _ => level,
                };
                // (an emitter in chunks, one a cluster, each a light of its
                // own place for the rays: a lightmap page's material was one
                // light, its triangles drawn uniformly wherever they were,
                // so a cell's slot that found a strip's material still drew
                // the strips on other floors; the camera's copy stays whole)
                let chunks = match &surface {
                    Surface::Solid(solid) if solid.radiance.is_some() && !no_cluster_lights => self.emissive_chunks(reference.index, &material),
                    _ => Vec::new(),
                };
                // (a light card's emitter, which no ray meets, refined to
                // the texels that emit: see refined_emitter)
                let card = match &surface {
                    Surface::Solid(solid)
                        if solid.unseen
                            && solid.radiance.is_some()
                            && emitter_refine()
                            && emitter_refine_only(&material.shader.datum.and_then(|d| self.cache.tag(d).ok()).map_or_else(String::new, |t| t.name.clone())) =>
                    {
                        solid.emitter_map.and_then(|datum| self.textures.luminance(&self.cache, datum, 0))
                    }
                    _ => None,
                };
                let sources: Vec<SourceVertex> = if card.is_some() {
                    material
                        .vertices
                        .iter()
                        .map(|v| SourceVertex { position: v.position, normal: v.normal, binormal: v.binormal, tangent: v.tangent, texcoord: v.texcoord })
                        .collect()
                } else {
                    Vec::new()
                };
                let mut tally = RefineTally::default();
                let mut refine = |indices: &[u32], sources: &[SourceVertex], tally: &mut RefineTally| -> Option<Mesh> {
                    let card = card.as_deref()?;
                    let (vertices, indices) = refined_emitter(sources, indices, card, shader.uv_scale, &mut refine_budget, tally)?;
                    Some(build_mesh(vertices.into_iter(), &indices, shader.uv_scale))
                };
                // (the camera's mesh and material with the lightmap, for the
                // sheen's mask: see sheen_lightmap)
                let lightmapped = if raster { self.lightmapped_raster(lightmap_bitmaps, reference.index, &material, &surface, shader.uv_scale, assets) } else { None };
                if chunks.len() > 1 {
                    if raster {
                        match &lightmapped {
                            Some((camera_mesh, camera_surface)) => self.spawn_mesh_as(commands, parent, name.clone(), camera_mesh.clone(), camera_surface, MeshUse::Raster(None)),
                            None => self.spawn_mesh_as(commands, parent, name.clone(), mesh, &surface, MeshUse::Raster(None)),
                        };
                    }
                    for (cluster, indices) in chunks {
                        let chunk = match refine(&indices, &sources, &mut tally) {
                            Some(refined) => assets.meshes.add(refined),
                            None => {
                                let vertices = material.vertices.iter().map(|v| SourceVertex {
                                    position: v.position,
                                    normal: v.normal,
                                    binormal: v.binormal,
                                    tangent: v.tangent,
                                    texcoord: v.texcoord,
                                });
                                assets.meshes.add(build_mesh(vertices, &indices, shader.uv_scale))
                            }
                        };
                        if let Some(traced) = self.spawn_mesh_as(commands, parent, format!("{name} cluster {cluster}"), chunk, &surface, MeshUse::Traced) {
                            commands.entity(traced).insert(LightPlace { bsp: reference.index, cluster });
                        }
                    }
                } else if let Some(refined) = refine(&material.indices, &sources, &mut tally) {
                    // (the camera's card whole, the rays' emitter refined)
                    if raster {
                        match &lightmapped {
                            Some((camera_mesh, camera_surface)) => self.spawn_mesh_as(commands, parent, name.clone(), camera_mesh.clone(), camera_surface, MeshUse::Raster(None)),
                            None => self.spawn_mesh_as(commands, parent, name.clone(), mesh, &surface, MeshUse::Raster(None)),
                        };
                    }
                    let traced = self.spawn_mesh_as(commands, parent, name.clone(), assets.meshes.add(refined), &surface, MeshUse::Traced);
                    if let (Some(traced), [(cluster, _)]) = (traced, chunks.as_slice()) {
                        commands.entity(traced).insert(LightPlace { bsp: reference.index, cluster: *cluster });
                    }
                } else {
                    let mode = if raster { MeshUse::Both } else { MeshUse::Traced };
                    // (terrain, for Solarik's soft sun: the BSP's own copy of
                    // its material marked, the camera's entity no shadow
                    // receiver; see soft_sun_shader)
                    let plain = matches!(&surface, Surface::Solid(solid) if solid.radiance.is_none() && !solid.unseen);
                    let terrain = match &surface {
                        Surface::Solid(solid) if self.soft_sun_shader(material.shader, reference.index, plain) => self.soft_sun_surface(solid, assets),
                        _ => None,
                    };
                    self.soft_sun_receiver = terrain.is_some();
                    let terrain_standard = terrain.as_ref().map(|t| t.standard.clone());
                    let surface = terrain.map_or_else(|| surface.clone(), Surface::Solid);
                    let traced = match lightmapped {
                        // (the rays' mesh and the camera's apart, the camera's
                        // with the lightmap; its terrain copy kept)
                        Some((camera_mesh, Surface::Solid(mut camera_surface))) => {
                            if let Some(standard) = terrain_standard {
                                camera_surface.standard = standard;
                            }
                            let traced = self.spawn_mesh_as(commands, parent, name.clone(), mesh, &surface, MeshUse::Traced);
                            self.spawn_mesh_as(commands, parent, name.clone(), camera_mesh, &Surface::Solid(camera_surface), MeshUse::Raster(None));
                            traced
                        }
                        _ => self.spawn_mesh_as(commands, parent, name.clone(), mesh, &surface, mode),
                    };
                    self.soft_sun_receiver = false;
                    if let (Some(traced), [(cluster, _)]) = (traced, chunks.as_slice()) {
                        commands.entity(traced).insert(LightPlace { bsp: reference.index, cluster: *cluster });
                    }
                }
                self.stats.triangles += material.indices.len() / 3;
                // (and its back, for an emitter that lights both ways: see
                // EMITTERS_BOTH_WAYS, GRAV_LIFT_INSIDE_SHARE)
                if let Surface::Solid(solid) = &surface
                    && solid.radiance.is_some()
                    && let Some(datum) = material.shader.datum
                    && let Some(share) = self.cache.tag(datum).ok().and_then(|tag| emitter_back_share(&tag.name))
                {
                    let back = material.vertices.iter().map(|v| SourceVertex {
                        position: v.position,
                        normal: v.normal.map(|n| -n),
                        binormal: v.binormal,
                        tangent: v.tangent,
                        texcoord: v.texcoord,
                    });
                    let indices: Vec<_> = material.indices.chunks_exact(3).flat_map(|t| [t[0], t[2], t[1]]).collect();
                    let backs: Vec<SourceVertex> = sources.iter().map(|v| SourceVertex { normal: v.normal.map(|n| -n), ..*v }).collect();
                    let mesh = match refine(&indices, &backs, &mut tally) {
                        Some(refined) => assets.meshes.add(refined),
                        None => assets.meshes.add(build_mesh(back, &indices, shader.uv_scale)),
                    };
                    let back_surface = back_surface(&surface, share, assets.materials);
                    self.spawn_mesh(commands, parent, format!("{name} back"), mesh, &back_surface, false);
                }
                // (HALO_RT_GLOW_LOG: each refined emitter, in the log)
                if card.is_some() && std::env::var_os("HALO_RT_GLOW_LOG").is_some() {
                    let shader_name = material.shader.datum.and_then(|d| self.cache.tag(d).ok()).map_or_else(String::new, |t| t.name.clone());
                    let share = if tally.energy > 0.0 { tally.dropped_energy / tally.energy * 100.0 } else { 0.0 };
                    info!(
                        "emitter refined {shader_name} ({name}): {} triangles to {} kept (aimed at {} in {} lights), {} dropped ({share:.3}% of its light); unrefined: {} no light, {} over the cap, {} budget spent, {} nothing to refine",
                        tally.source, tally.kept, tally.target, tally.refined, tally.dropped, tally.no_light, tally.over_cap, tally.over_budget, tally.nothing
                    );
                    if let Some((peak, mean)) = tally.dark_card {
                        info!("emitter refined {shader_name} ({name}): no light under its card, its peak {peak:.4}, its mean over the mesh {mean:.6}");
                    }
                    for note in &tally.notes {
                        info!("emitter refined {shader_name} ({name}): {note}");
                    }
                }
            }
            // (and its sea run out to the horizon: see WATER_SKIRTS)
            self.spawn_water_skirt(commands, assets, reference.index, level, seas, raster);
            // (and the light strips added to it: see ADDED_LIGHT_STRIPS)
            let gain = std::env::var("HALO_RT_ADDED_STRIPS").ok().and_then(|v| v.trim().parse::<f32>().ok()).unwrap_or(1.0);
            let map_name = self.stats.map_name.clone();
            for strip in ADDED_LIGHT_STRIPS.iter().filter(|s| s.bsp == reference.index && map_name.eq_ignore_ascii_case(s.map)) {
                if gain <= 0.0 {
                    break;
                }
                let [x0, y0, z] = strip.from;
                let [x1, y1, _] = strip.to;
                let corner = |x: f32, y: f32| SourceVertex {
                    position: [x, y, z],
                    normal: [0.0, 0.0, 1.0],
                    binormal: [0.0, 1.0, 0.0],
                    tangent: [1.0, 0.0, 0.0],
                    texcoord: [0.0, 0.0],
                };
                let vertices = [corner(x0, y0), corner(x1, y0), corner(x1, y1), corner(x0, y1)];
                let mesh = assets.meshes.add(build_model_mesh(vertices.into_iter(), &[0, 1, 2, 0, 2, 3], [1.0, 1.0]));
                let standard = assets.materials.add(StandardMaterial { base_color: Color::BLACK, ..default() });
                let radiance = Some(Vec3::from(strip.radiance) * gain);
                let surface = Surface::Solid(SolidSurface {
                    standard,
                    raster: None,
                    radiance,
                    seen_radiance: None,
                    light_gain: 1.0,
                    seen_standard: None,
                    unseen: false,
                    seen_as: None,
                    emitter_map: None,
                });
                self.spawn_mesh(commands, level, format!("{} added light strip", reference.name), mesh, &surface, raster);
            }
            self.loaded_bsps.push(reference.index);
            self.bsp_roots.push((reference.index, level));
            self.stats.bsps += 1;
        }
        if refine_budget < EMITTER_PIECES_BUDGET && std::env::var_os("HALO_RT_GLOW_LOG").is_some() {
            info!("emitters refined: {} triangles of their budget of {EMITTER_PIECES_BUDGET}", EMITTER_PIECES_BUDGET - refine_budget);
        }
        // Plus a margin for the objects and the sky's water outside the
        // BSPs; a new level's bounds reset the cache.
        // No finite box (a level with no structure, or BSPs whose bounds are
        // infinite or empty: the main menu's, whose fold gave ±inf and NRC
        // was configured over it): no bounds, the old level's removed, and
        // NRC off on the world cache until a level with bounds.
        #[cfg(feature = "nrc")]
        match nrc_bounds.filter(|(min, max)| min.is_finite() && max.is_finite() && min.cmplt(*max).all()) {
            Some((min, max)) => {
                const MARGIN: f32 = 50.0;
                // (the scene generation kept: a reload of the same bounds is not
                // a scene change by itself; new bounds reset NRC anyway)
                let (min, max) = (min - Vec3::splat(MARGIN), max + Vec3::splat(MARGIN));
                commands.queue(move |world: &mut World| {
                    let generation = world.get_resource::<bevy_solarik::SolarikNrcSceneBounds>().map_or(0, |b| b.generation);
                    world.insert_resource(bevy_solarik::SolarikNrcSceneBounds { min, max, generation });
                });
            }
            None => {
                if let Some((min, max)) = nrc_bounds {
                    info!(target: "nrc", "the level's BSP bounds {min}..{max} are not a finite box: no NRC scene bounds");
                }
                commands.queue(|world: &mut World| {
                    world.remove_resource::<bevy_solarik::SolarikNrcSceneBounds>();
                });
            }
        }
        self.stats.texture_failures = self.textures.failures;
        Ok(())
    }

    /// A BSP's sea continued outward to the horizon, for a level in
    /// [`water_skirts`]: the outer outline of its water (the surfaces at the
    /// height of its largest) extruded to the table's radius, one more mesh
    /// with the water's own material, the BSP's child beside it, so that the
    /// sky's water past its edge no longer shows under the horizon.
    fn spawn_water_skirt(&mut self, commands: &mut Commands, assets: &mut LevelAssets, bsp: usize, level: Entity, seas: Vec<SeaPart>, raster: bool) {
        let Some(&(_, radius)) = water_skirts().iter().find(|(map, _)| map.eq_ignore_ascii_case(&self.stats.map_name)) else { return };
        let Some(largest) = seas.iter().max_by_key(|sea| sea.indices.len()) else { return };
        let (height, surface, uv_scale) = (largest.height, largest.surface.clone(), largest.uv_scale);
        // (the sea: the water surfaces at its height, flat)
        let mut vertices: Vec<SourceVertex> = Vec::new();
        let mut indices: Vec<u32> = Vec::new();
        for sea in seas.iter().filter(|sea| (sea.height - height).abs() < WATER_SKIRT_HEIGHT_TOLERANCE) {
            if sea.vertices.iter().any(|v| (v.position[2] - height).abs() >= WATER_SKIRT_HEIGHT_TOLERANCE) {
                continue;
            }
            let base = vertices.len() as u32;
            vertices.extend(sea.vertices.iter().copied());
            indices.extend(sea.indices.iter().map(|i| i + base));
        }
        let positions: Vec<[f32; 3]> = vertices.iter().map(|v| v.position).collect();
        let texcoords: Vec<[f32; 2]> = vertices.iter().map(|v| v.texcoord).collect();
        let map = self.stats.map_name.clone();
        let Some(outline) = outer_outline(&positions, &indices) else {
            warn!("water skirt: {map} BSP {bsp}: its water's outline is not closed; none");
            return;
        };
        let centre = outline.iter().fold(Vec2::ZERO, |sum, p| sum + Vec2::new(p[0], p[1])) / outline.len() as f32;
        let Some((skirt, skirt_indices)) = water_skirt(&outline, centre.into(), radius / METERS_PER_WORLD_UNIT, WATER_SKIRT_PIECE_ANGLE) else {
            warn!("water skirt: {map} BSP {bsp}: its water's outline ({} edges) is not seen whole from its centre, or reaches {radius} m; none", outline.len());
            return;
        };
        // (its texture coordinates continued from the water's, which the
        // game maps from the plane: b30's to a millionth)
        let Some((uv, miss)) = fit_texcoords(&positions, &texcoords) else { return };
        // (its tangent frame the water's, its normal straight up)
        let mean = |f: fn(&SourceVertex) -> [f32; 3]| vertices.iter().fold(Vec3::ZERO, |sum, v| sum + Vec3::from(f(v))).normalize_or_zero();
        let (tangent, binormal) = (mean(|v| v.tangent).to_array(), mean(|v| v.binormal).to_array());
        let skirt_vertices = skirt.iter().map(|&position| SourceVertex {
            position,
            normal: [0.0, 0.0, 1.0],
            binormal,
            tangent,
            texcoord: [0, 1].map(|k| uv[k][0] * position[0] + uv[k][1] * position[1] + uv[k][2]),
        });
        let mesh = assets.meshes.add(build_mesh(skirt_vertices, &skirt_indices, uv_scale));
        info!(
            "water skirt: {map} BSP {bsp}, {} outline edges in {} pieces, out to {radius} m (texture coordinates fitted within {miss:.1e})",
            outline.len(),
            skirt.len() / 2
        );
        self.spawn_mesh(commands, level, format!("BSP {bsp} water skirt"), mesh, &surface, raster);
    }

    /// Spawns the objects the game would create in the loaded BSPs; with
    /// `lights_only`, only the light fixtures' lights (when a running game
    /// places the objects, see [`crate::bridge`]).
    pub fn spawn_objects(
        &mut self,
        raster: bool,
        lights_only: bool,
        commands: &mut Commands,
        assets: &mut LevelAssets,
    ) -> halo_map::Result<()> {
        let mut placements = objects::placements(&self.cache)?;
        // `HALO_RT_PLACE=<biped, vehicle or weapon tag>@x,y,z,yaw[;...]`: more
        // there (Halo world units, yaw in degrees), to look at their materials
        // where the light suits
        let specs = std::env::var("HALO_RT_PLACE").unwrap_or_default();
        for spec in specs.split(';').filter(|s| !s.is_empty()) {
            let parsed = spec.split_once('@').and_then(|(name, at)| {
                let v: Vec<f32> = at.split(',').filter_map(|v| v.trim().parse().ok()).collect();
                let weapon = halo_map::fourcc(b"weap");
                let vehicle = halo_map::fourcc(b"vehi");
                let (group, tag) = [halo_map::groups::BIPED, vehicle, weapon]
                    .into_iter()
                    .find_map(|group| self.cache.find_tag(group, name).map(|tag| (group, tag)))?;
                let kind = match group {
                    g if g == vehicle => objects::ObjectKind::Vehicle,
                    g if g == weapon => objects::ObjectKind::Weapon,
                    _ => objects::ObjectKind::Biped,
                };
                let like = placements.iter().find(|p| p.kind == objects::ObjectKind::Biped).or(placements.first())?;
                (v.len() >= 3).then(|| objects::Placement {
                    kind,
                    definition: halo_map::TagRef { group, datum: Some(tag.datum) },
                    position: [v[0], v[1], v[2]],
                    rotation: [v.get(3).copied().unwrap_or(0.0).to_radians(), 0.0, 0.0],
                    on_bsp_flags: 0,
                    not_automatic: false,
                    region_permutations: [0; 8],
                    ..like.clone()
                })
            });
            match parsed {
                Some(placement) => placements.push(placement),
                None => warn!("HALO_RT_PLACE {spec}: no such biped or weapon (or nothing to copy) in this map"),
            }
        }
        let objects_root = commands.spawn((Name::new("objects"), Transform::default(), Visibility::default())).id();
        self.adopt(commands, objects_root);
        // `HALO_RT_LIST_OBJECTS=<text>`: log the placements whose tag names
        // hold it (finding objects to look at)
        if let Ok(text) = std::env::var("HALO_RT_LIST_OBJECTS") {
            for placement in &placements {
                let name = self.cache.tag(placement.definition.datum.unwrap())?.name.clone();
                if name.contains(text.as_str()) {
                    info!("object {name} at {:?} bsps {:#x} scripted {}", placement.position, placement.on_bsp_flags, placement.not_automatic);
                }
            }
        }
        for placement in &placements {
            // (multiplayer vehicles have no BSP flags: the game type spawns them)
            let in_loaded_bsp =
                placement.on_bsp_flags == 0 || self.loaded_bsps.iter().any(|&b| placement.in_bsp(b));
            if placement.not_automatic || !in_loaded_bsp {
                continue;
            }
            if lights_only && placement.light.is_none() {
                continue;
            }
            // (light fixtures often have no model, only their light)
            let model = if lights_only {
                None
            } else {
                objects::object_model(&self.cache, placement.definition)?.and_then(|m| m.datum)
            };
            let parts = match model {
                Some(model) => self.model_meshes(model, placement.region_permutations, assets),
                None => None,
            };
            if parts.is_none() && placement.light.is_none() {
                continue;
            }
            let name = self.cache.tag(placement.definition.datum.unwrap())?.name.clone();
            let object = commands
                .spawn((
                    Name::new(name.clone()),
                    HaloObject,
                    placement_transform(placement),
                    Visibility::default(),
                    ChildOf(objects_root),
                ))
                .id();
            if placement.on_bsp_flags != 0 {
                commands.entity(object).insert(OnBsps(placement.on_bsp_flags as u32));
            }
            for (mesh, surface, triangles) in parts.into_iter().flatten() {
                self.spawn_mesh(commands, object, name.clone(), mesh, &surface, raster);
                self.stats.object_triangles += triangles;
            }
            if let Some(light) = placement.light
                && light.intensity > 0.0
                && self.fixture_lights
            {
                self.spawn_fixture_light(commands, object, Vec3::from(light.color) * light.intensity, assets);
            } else if placement.kind == objects::ObjectKind::LightFixture && self.fixture_lights {
                self.spawn_fixture_spotlights(commands, object, placement);
            }
            self.stats.objects += 1;
        }
        self.stats.texture_failures = self.textures.failures;
        Ok(())
    }

    /// Spawns a sky model as raster-only, unlit, alpha-blended layers in the
    /// model's part order. Solari never sees it: the sky's light comes from
    /// the environment map and the sun.
    ///
    /// The layers are drawn in Bevy's transmissive phase (their materials
    /// say they read the transmission texture; the camera's
    /// `ScreenSpaceTransmission` has no steps, so nothing is copied),
    /// between the opaque and transparent passes, before Solarik's lighting:
    /// Solarik composites the camera's glass and water panes over what is
    /// behind them then. Drawn in the transparent pass, the layers came too
    /// late, and the panes had only the skybox behind them (a30's opening,
    /// from the dropship: the sky's horizon land black through the windows,
    /// where the skybox, seen from the sky's origin, has nothing).
    pub fn spawn_sky(
        &mut self,
        model_datum: u32,
        sky_index: usize,
        visibility: Visibility,
        commands: &mut Commands,
        assets: &mut LevelAssets,
    ) -> halo_map::Result<()> {
        use bevy::light::NotShadowCaster;
        let cache = self.cache.clone();
        let model = Model::load(&cache, model_datum)?;
        let dome = commands
            .spawn((Name::new(model.name.clone()), SkyDome, SkyIndex(sky_index), Transform::default(), visibility))
            .id();
        self.adopt(commands, dome);
        let mut layer = 0;
        for geometry in model.geometries_for(&[], model::HIGHEST_DETAIL) {
            for part in model.geometry(geometry)? {
                let Some(shader_ref) = model.shaders.get(part.shader_index.max(0) as usize).copied() else { continue };
                let Some(info) = shader::shader_info(&self.cache, shader_ref)? else { continue };
                let depth_bias = SKY_BIAS + layer as f32 * SKY_LAYER_BIAS;
                // (a water shader: its reflection cube map, see SkyWaterMaterial)
                if let Some(sky_water) = assets.sky_water.as_deref_mut()
                    && let Some(reflection) = info
                        .water
                        .as_ref()
                        .and_then(|w| w.reflection_map)
                        .and_then(|r| r.datum)
                        .and_then(|datum| crate::material::cube_map_image(&self.cache, datum))
                {
                    let water = info.water.as_ref().expect("a water shader");
                    // (each ripple's bump map, from the ripple maps by its index)
                    let mut ripple = |index: usize| {
                        let map = water.ripples[index].map_index.max(0) as usize;
                        water
                            .ripple_maps
                            .and_then(|r| r.datum)
                            .filter(|_| index < water.ripple_count)
                            .and_then(|datum| self.textures.get(&self.cache, datum, map, false, assets.images))
                            .unwrap_or_else(|| assets.flat_normal.clone())
                    };
                    let ripples = [ripple(0), ripple(1), ripple(2), ripple(3)];
                    let [ripple0, ripple1, ripple2, ripple3] = ripples;
                    let material = sky_water.add(crate::material::SkyWaterMaterial {
                        reflection: assets.images.add(reflection),
                        params: crate::material::SkyWaterParams::new(water),
                        ripple0,
                        ripple1,
                        ripple2,
                        ripple3,
                        depth_bias,
                    });
                    let vertices = part.vertices.iter().map(|v| SourceVertex {
                        position: v.position.map(|c| c * sky_scale() / METERS_PER_WORLD_UNIT),
                        normal: v.normal,
                        binormal: v.binormal,
                        tangent: v.tangent,
                        texcoord: v.texcoord,
                    });
                    let mesh = assets.meshes.add(build_mesh(vertices, &part.indices, [1.0, 1.0]));
                    commands.spawn((
                        Name::new(format!("{} layer {layer}", info.name)),
                        Mesh3d(mesh),
                        MeshMaterial3d(material),
                        NotShadowCaster,
                        Transform::default(),
                        ChildOf(dome),
                    ));
                    layer += 1;
                    continue;
                }
                if let Some(material) = self.transparent_material(&info, depth_bias, true, assets) {
                    let vertices = part.vertices.iter().map(|v| SourceVertex {
                        position: v.position.map(|c| c * sky_scale() / METERS_PER_WORLD_UNIT),
                        normal: v.normal,
                        binormal: v.binormal,
                        tangent: v.tangent,
                        texcoord: v.texcoord,
                    });
                    let mesh = assets.meshes.add(build_mesh(vertices, &part.indices, [1.0, 1.0]));
                    commands.spawn((
                        Name::new(format!("{} layer {layer}", info.name)),
                        Mesh3d(mesh),
                        MeshMaterial3d(material),
                        NotShadowCaster,
                        Transform::default(),
                        ChildOf(dome),
                    ));
                    layer += 1;
                    continue;
                }
                let (texture, uv_scale, uv_offset) = match sky_layer_map(&info) {
                    Some(map) => (
                        map.bitmap.datum.and_then(|d| self.textures.get(&self.cache, d, 0, true, assets.images)),
                        map.uv_scale,
                        map.uv_offset,
                    ),
                    None => (None, info.uv_scale, [0.0, 0.0]),
                };
                let additive = info
                    .transparent
                    .as_ref()
                    .is_some_and(|t| matches!(t.blend, shader::BlendFunction::Add | shader::BlendFunction::AlphaMultiplyAdd));
                let material = assets.materials.add(StandardMaterial {
                    base_color_texture: texture,
                    unlit: true,
                    alpha_mode: if additive { AlphaMode::Add } else { AlphaMode::Blend },
                    cull_mode: None,
                    fog_enabled: false,
                    depth_bias: SKY_BIAS + layer as f32 * SKY_LAYER_BIAS,
                    // (in the transmissive phase, as above; unlit, it
                    // refracts nothing)
                    specular_transmission: f32::MIN_POSITIVE,
                    ..default()
                });
                let vertices = part.vertices.iter().map(|v| SourceVertex {
                    position: v.position.map(|c| c * sky_scale() / METERS_PER_WORLD_UNIT),
                    normal: v.normal,
                    binormal: v.binormal,
                    tangent: v.tangent,
                    texcoord: [v.texcoord[0] + uv_offset[0] / uv_scale[0].max(1e-6), v.texcoord[1] + uv_offset[1] / uv_scale[1].max(1e-6)],
                });
                let mesh = assets.meshes.add(build_model_mesh(vertices, &part.indices, uv_scale));
                commands.spawn((
                    Name::new(format!("{} layer {layer}", info.name)),
                    Mesh3d(mesh),
                    MeshMaterial3d(material),
                    NotShadowCaster,
                    Transform::default(),
                    ChildOf(dome),
                ));
                layer += 1;
            }
        }
        Ok(())
    }

    /// A transparent radiosity emitter's light card, for its emission's
    /// pattern: the first stage map of an added card, where the map is not
    /// scaled or moved (one set of texture coordinates). Halo's radiosity
    /// took the shader's emitted light over the whole surface; here the
    /// card's own picture emits, and the surface round its shape goes dark:
    /// b40's yellow light cards (see [`EMITTER_MAPPED`]), a lit triangle on
    /// a plate, taken for its direction markers (play feedback, 9 November:
    /// the marker lit to white at its pulse's peak, the light should fill
    /// the triangle; the markers proper are its door blinkers, see
    /// [`GLOWS_FOLLOWING_OBJECT`]). The emission in the bright texels is the
    /// shader's own, so the light cast falls by the map's mean. A black card
    /// ([`EMITTER_MAP_BLACK`]) patterns nothing: patterned, every invisible
    /// light went out (every card patterned, 10 November). Every card by
    /// default. (Tuning: `HALO_RT_EMITTER_MAPS=0`, the whole surface as before;
    /// `=listed`, the shaders of [`EMITTER_MAPPED`] alone; `=1`, every card, as
    /// the default; `HALO_RT_EMITTER_MAPS_BLACK=1`, black cards patterned too.)
    fn emitter_map(&mut self, info: &ShaderInfo, assets: &mut LevelAssets) -> Option<(u32, Handle<Image>)> {
        use shader::BlendFunction;
        // (every card; HALO_RT_EMITTER_MAPS=0 none, =listed the listed
        // shaders alone)
        match std::env::var("HALO_RT_EMITTER_MAPS").ok().as_deref().map(str::trim) {
            Some("0") => return None,
            Some("listed") if !EMITTER_MAPPED.iter().any(|name| info.name.eq_ignore_ascii_case(name)) => return None,
            _ => {}
        }
        let transparent = info.transparent.as_ref()?;
        if transparent.first_map_type != 0 || !matches!(transparent.blend, BlendFunction::Add | BlendFunction::AlphaMultiplyAdd) {
            return None;
        }
        let map = transparent.maps.first()?.as_ref()?;
        let still = |channel: &shader::AnimationChannel| channel.function == 0 || channel.scale == 0.0;
        if map.uv_scale != [1.0, 1.0] || map.uv_offset != [0.0, 0.0] || map.rotation != 0.0 || !still(&map.animation.u) || !still(&map.animation.v) {
            return None;
        }
        let datum = map.bitmap.datum?;
        // (a black card, an invisible light: whole, unless asked; the
        // image the handle below is made of, permutation % count)
        if std::env::var("HALO_RT_EMITTER_MAPS_BLACK").map_or(true, |v| v.trim() != "1") {
            let peak = self.card_peak(datum)?;
            if peak < EMITTER_MAP_BLACK {
                if std::env::var_os("HALO_RT_GLOW_LOG").is_some() {
                    info!("emitter map {}: its card is black (peak {peak:.4}), the whole surface emits", info.name);
                }
                return None;
            }
        }
        Some((datum, self.textures.permuted(&self.cache, datum, self.permutation, true, assets.images)?))
    }

    /// A light card's brightest texel (linear luminance) in its map, the
    /// first stage's (see [`EMITTER_MAP_BLACK`]).
    fn card_peak(&mut self, datum: u32) -> Option<f32> {
        Some(self.textures.luminance(&self.cache, datum, self.permutation)?.peak)
    }

    /// Whether a light card is hidden, its first stage map black (see
    /// [`EMITTER_MAP_BLACK`], the test [`LevelBuilder::emitter_map`] makes,
    /// whatever `HALO_RT_EMITTER_MAPS*` say); not with no first map or none
    /// to be read (see [`CARD_LIGHT`]).
    fn hidden_card(&mut self, info: &ShaderInfo) -> bool {
        let datum = info.transparent.as_ref().and_then(|transparent| transparent.maps.first()?.as_ref()?.bitmap.datum);
        datum.and_then(|datum| self.card_peak(datum)).is_some_and(|peak| peak < EMITTER_MAP_BLACK)
    }

    /// Weighs the light of the emitters patterned by their cards (see
    /// [`LevelBuilder::emitter_map`]) by what the cards show over the BSPs'
    /// meshes that carry them: the card emits in its bright texels at the
    /// shader's own radiance, so the light cast falls by the card's mean
    /// over the mesh (a lit triangle on a dark plate, a third); raised
    /// again so that the light cast is `EMITTER_MAP_SHARE` of the whole
    /// surface's (play feedback, 9 November, of the cards taken for b40's
    /// direction markers: the light to fill the triangle, or failing that 15%
    /// less of it). Once per level, before the meshes are spawned: the surfaces
    /// are shared by shader. (Every card patterned, the default: b40's corridor
    /// strips were 8 to 30% lit over their meshes, gains 3 to 10.)
    fn weigh_emitter_maps(&mut self, assets: &mut LevelAssets) -> halo_map::Result<()> {
        let share: f32 = std::env::var("HALO_RT_EMITTER_MAP_SHARE").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(EMITTER_MAP_SHARE);
        let cache = self.cache.clone();
        let mut sums: HashMap<Option<u32>, (f64, usize)> = HashMap::default();
        for reference in bsp::references(&cache)? {
            let loaded = bsp::Bsp::load(&cache, &reference)?;
            for material in loaded.materials()? {
                if material.indices.is_empty() {
                    continue;
                }
                let Some(Surface::Solid(SolidSurface { emitter_map: Some(datum), .. })) = self.surface(material.shader, 0, assets).surface else {
                    continue;
                };
                // (each triangle's corners, edge midpoints and centre)
                let uvs = material.indices.chunks_exact(3).flat_map(|tri| {
                    let [a, b, c] = [0, 1, 2].map(|i| material.vertices[tri[i] as usize].texcoord);
                    let mid = |p: [f32; 2], q: [f32; 2]| [(p[0] + q[0]) / 2.0, (p[1] + q[1]) / 2.0];
                    [a, b, c, mid(a, b), mid(b, c), mid(c, a), [(a[0] + b[0] + c[0]) / 3.0, (a[1] + b[1] + c[1]) / 3.0]]
                });
                let count = material.indices.len() / 3 * 7;
                if let Some(mean) = self.textures.footprint_mean(&cache, datum, 0, uvs) {
                    let entry = sums.entry(material.shader.datum).or_default();
                    entry.0 += mean as f64 * count as f64;
                    entry.1 += count;
                }
            }
        }
        for (shader, (sum, count)) in sums {
            let mean = (sum / count.max(1) as f64) as f32;
            // (a card showing almost nothing over its mesh is left as it is:
            // raising its light a hundredfold would be a mistake of ours)
            if mean < 0.02 {
                if std::env::var_os("HALO_RT_GLOW_LOG").is_some() {
                    let name = shader.and_then(|d| self.cache.tag(d).ok()).map_or_else(String::new, |t| t.name.clone());
                    info!("emitter map {name}: mean {mean:.4} over its meshes, left as it is (nearly black there)");
                }
                continue;
            }
            let gain = (share / mean).min(1.0 / mean);
            if let Some(ShaderSurface { surface: Some(Surface::Solid(solid)), .. }) = self.surfaces.get_mut(&(shader, 0)) {
                if let Some(radiance) = solid.radiance.as_mut() {
                    *radiance *= gain;
                }
                if std::env::var_os("HALO_RT_GLOW_LOG").is_some() {
                    info!("emitter map {shader:?}: mean {mean:.3} over its meshes, light gain {gain:.2}");
                }
            }
        }
        Ok(())
    }

    /// A glowing see-through surface's light, if its shader is one (see
    /// [`GLOW_LIGHT`]).
    fn glow_radiance(&mut self, info: &ShaderInfo) -> Option<Vec3> {
        let (mean, light, tint) = self.glow_light(info)?;
        let radiance = light * tint;
        // (or its light at full colour, one that follows its object: see
        // GLOWS_FOLLOWING_OBJECT)
        let radiance = followed_glow(&info.name).unwrap_or(radiance);
        // (HALO_RT_GLOW_LOG: each, in the log, and whether a moving object's
        // takes its object's colour: see colour_following_stage)
        if std::env::var_os("HALO_RT_GLOW_LOG").is_some() {
            let follows = self.colour_following(info).map_or_else(String::new, |(stage, mix)| {
                format!(", on an object its light {light:.3} times its change colour {} mixed toward {mix:?} by its function", stage.source)
            });
            info!("glowing surface {}: mean {mean:.4}, radiance {radiance:.3}{follows}", info.name);
        }
        (radiance.max_element() > 1e-3).then_some(radiance)
    }

    /// The stage and mix colour a glowing surface's light follows on a
    /// moving object, if it takes its object's change colour (see
    /// [`colour_following_stage`]): not one whose light follows its object
    /// by [`GLOWS_FOLLOWING_OBJECT`], a radiosity emitter or one restyled
    /// by [`EMITTER_LOOKS`].
    fn colour_following(&self, info: &ShaderInfo) -> Option<(shader::StageColorAnimation, [f32; 3])> {
        let emits = info.emitted_power > 0.0 && info.emitted_light != [0.0; 3];
        if !glow_follows_color() || emits || followed_glow(&info.name).is_some() || emitter_look(&info.name).is_some() {
            return None;
        }
        let transparent = info.transparent.as_ref()?;
        let program = halo_map::combiner::program(&self.cache, TagRef { group: 0, datum: Some(info.datum) }).ok().flatten();
        colour_following_stage(&transparent.stage_colors, program.as_ref())
    }

    /// A glowing see-through surface's light on a moving object, following
    /// its object's change colour (see [`colour_following_stage`]): its
    /// light without the still tint, a Jackal's blue shield's as bright in
    /// blue as before (its change colour's blue is whole), times the colour
    /// as the object has it now.
    fn colour_following_glow(&mut self, info: &ShaderInfo) -> Option<IlluminationAnimation> {
        let (stage, mix) = self.colour_following(info)?;
        let (_, radiance, _) = self.glow_light(info)?;
        (radiance.max_element() > 1e-3).then_some(IlluminationAnimation::Glow { stage, radiance, mix: Some(mix) })
    }

    /// A glowing see-through surface's map's mean, its light before its
    /// tint and the tint (see [`LevelBuilder::glow_radiance`]).
    fn glow_light(&mut self, info: &ShaderInfo) -> Option<(Vec3, Vec3, Vec3)> {
        use shader::{BlendFunction, TransparentInfo};
        let scale = std::env::var("HALO_RT_GLOW_LIGHT").ok().and_then(|v| v.parse().ok()).unwrap_or(GLOW_LIGHT);
        let transparent = info.transparent.as_ref()?;
        let alpha = match transparent.blend {
            BlendFunction::Add => false,
            BlendFunction::AlphaMultiplyAdd => true,
            _ => return None,
        };
        if scale <= 0.0
            || info.meter.is_some()
            || transparent.flags & TransparentInfo::DECAL != 0
            || transparent.first_map_type != 0
            || GLOW_UNLIT.iter().any(|unlit| if unlit.contains('\\') { info.name.starts_with(unlit) } else { info.name.contains(unlit) })
        {
            return None;
        }
        let map = transparent.maps.first()?.as_ref()?.bitmap.datum?;
        let mean = Vec3::from(self.textures.mean_linear(&self.cache, map, self.permutation, alpha)?);
        // a generic shader's colour: its first stage colour that has one (an
        // energy door's map is white, its blue the stage's), white
        // otherwise
        let tint = transparent
            .stage_colors
            .iter()
            .map(|stage| Vec3::new(stage.color1[0], stage.color1[1], stage.color1[2]).max(Vec3::new(stage.color0[0], stage.color0[1], stage.color0[2])))
            .find(|color| color.max_element() > 0.0)
            .map_or(Vec3::ONE, |color| color / color.max_element());
        Some((mean, (mean * SELF_ILLUMINATION_RADIANCE * scale).min(Vec3::splat(GLOW_MOST)), tint))
    }

    /// A light fixture's light: a point light just in front of it, as
    /// bright as the emissive sphere that stood in for it under Solari (a
    /// sphere of radiance L and radius r is L π r² candela, 4π times that in
    /// lumens). With `show_light_proxies` the camera sees that sphere too.
    fn spawn_fixture_light(
        &mut self,
        commands: &mut Commands,
        object: Entity,
        light: Vec3,
        assets: &mut LevelAssets,
    ) {
        // (HALO_RT_NO_FIXTURE_LIGHTS, diagnostics: none)
        if std::env::var_os("HALO_RT_NO_FIXTURE_LIGHTS").is_some() {
            return;
        }
        let power = light * LIGHT_PROXY_RADIANCE * sphere_lumens_per_radiance(LIGHT_PROXY_RADIUS);
        let mut source = commands.spawn((
            Name::new("light fixture light"),
            PointLight { radius: LIGHT_PROXY_RADIUS, range: FIXTURE_LIGHT_RANGE, shadow_maps_enabled: false, ..default() },
            LightSource { power },
            // (lighting the rays' scene from off screen too: Bevy's frustum
            // culling would leave it out with its range off screen)
            bevy::camera::visibility::NoFrustumCulling,
            // object space is Bevy-converted Halo space: Halo forward (+x) is +x
            Transform::from_xyz(LIGHT_PROXY_OFFSET, 0.0, 0.0),
            ChildOf(object),
        ));
        if self.show_light_proxies {
            let mesh = self
                .light_proxy
                .get_or_insert_with(|| assets.meshes.add(Sphere::new(LIGHT_PROXY_RADIUS).mesh().build()))
                .clone();
            let material = assets.materials.add(StandardMaterial {
                base_color: Color::BLACK,
                emissive: LinearRgba::rgb(light.x, light.y, light.z) * LIGHT_PROXY_RADIANCE,
                unlit: true,
                ..default()
            });
            source.insert((Mesh3d(mesh), MeshMaterial3d(material)));
        }
        self.stats.lights += 1;
    }

    /// A light fixture's own spot lights, where its placement gives it no
    /// light (c10's floodlights, `ground_bright`: in the game their light is
    /// the lightmaps' and their tag's only a lens flare): each spot light its
    /// tag attaches, at the attachment's marker, along it, in the light's
    /// colour and cone. (Tuning: `HALO_RT_FLOODLIGHTS=brightness[,range in
    /// metres]`, 0 none.)
    fn spawn_fixture_spotlights(&mut self, commands: &mut Commands, object: Entity, placement: &objects::Placement) {
        use halo_map::{collision::matrix_inverse, markers, pose::matrix_multiply};
        let (scale, range) = std::env::var("HALO_RT_FLOODLIGHTS").ok().map_or((1.0, FLOODLIGHT_RANGE), |text| {
            let mut values = text.split(',').map(|v| v.trim().parse::<f32>().ok());
            (values.next().flatten().unwrap_or(1.0), values.next().flatten().unwrap_or(FLOODLIGHT_RANGE))
        });
        let Some(datum) = placement.definition.datum else { return };
        if scale <= 0.0 {
            return;
        }
        let Ok(root) = self.cache.tag_root(datum, halo_map::groups::OBJECT) else { return };
        // (struct object_attachment: its type, then its marker's name)
        let Ok(attachments) = root.block(halo_map::layout::_object_definition::ATTACHMENTS, 0x48) else { return };
        let model = objects::object_model(&self.cache, placement.definition).ok().flatten().and_then(|m| m.datum);
        let marker_set = model.and_then(|model| markers::ModelMarkers::load(&self.cache, model).ok());
        let nodes = model.and_then(|model| halo_map::model::Model::load(&self.cache, model).ok()).map(|m| m.nodes);
        for attachment in attachments.iter() {
            let Ok(light) = attachment.reference(0) else { continue };
            let Some(light_datum) = light.datum.filter(|_| light.group == halo_map::groups::LIGHT) else { continue };
            let Ok(definition) = self.cache.tag_root(light_datum, halo_map::groups::LIGHT) else { continue };
            let f = |offset: usize| definition.f32(offset).unwrap_or(0.0);
            // (struct light_definition: the radius, the falloff and cutoff
            // angles, the upper colour)
            let (radius, falloff, cutoff) = (f(0x4), f(0x10), f(0x14));
            // (one shining every way: a lamp's big spot light, if it is one)
            let lamp = self.cache.tag(datum).ok().and_then(|tag| LAMP_SPOTLIGHTS.iter().find(|(name, ..)| tag.name.eq_ignore_ascii_case(name)));
            let (falloff, cutoff, brightness, range, aim) = match lamp {
                Some(&(_, falloff, cutoff, brightness, reach, aim)) => {
                    (falloff.to_radians(), cutoff.to_radians(), brightness, reach.max(range), Some(aim))
                }
                None if cutoff > 0.0 && cutoff < std::f32::consts::FRAC_PI_2 => (falloff, cutoff, 1.0, range, None),
                None => continue,
            };
            if radius <= 0.0 {
                continue;
            }
            let mut color = Vec3::new(f(0x4c), f(0x50), f(0x54));
            let (mut falloff, mut cutoff, mut brightness, mut range) = (falloff, cutoff, brightness, range);
            let look = self.cache.tag(datum).ok().and_then(|tag| fixture_spot_look(&tag.name));
            if let Some(look) = look {
                (falloff, cutoff, brightness) = (look.falloff.to_radians(), look.cutoff.to_radians(), brightness * look.brightness);
                color = look.color.map_or(color, Vec3::from);
                range = look.range.unwrap_or(range);
            }
            // where its marker is on the model, in the object's space (its
            // node at rest)
            let name = attachment.bytes(0x10, 32).ok().map(|bytes| String::from_utf8_lossy(bytes.split(|&b| b == 0).next().unwrap_or(&[])).into_owned());
            let matrix = name.as_deref().and_then(|name| {
                let marker = marker_set.as_ref()?.markers.iter().find(|m| m.name.eq_ignore_ascii_case(name.as_bytes()))?;
                let instance = marker.instances.first()?;
                let node = nodes.as_ref()?.get(instance.node as usize)?;
                let local = markers::matrix_from_point_and_quaternion(instance.translation, instance.rotation);
                Some(matrix_multiply(&matrix_inverse(&node.default_inverse), &local))
            });
            let (position, forward) = matrix.map_or(([0.0; 3], [1.0, 0.0, 0.0]), |m| (m.position, m.forward));
            let forward = aim.unwrap_or(forward);
            let position = Vec3::from(halo_to_bevy(position, METERS_PER_WORLD_UNIT));
            let forward = Vec3::from(halo_to_bevy(forward, 1.0)).normalize_or(Vec3::X);
            // (HALO_RT_LIGHT_LOG: each, in the log)
            if std::env::var_os("HALO_RT_LIGHT_LOG").is_some() {
                info!(
                    "fixture spot light at {:?} (marker {name:?} {}): {position} along {forward}, colour {color}, radius {radius}, cone {:.0}..{:.0} deg",
                    placement.position, if matrix.is_some() { "found" } else { "not found" }, falloff.to_degrees(), cutoff.to_degrees()
                );
            }
            let power = color * FLOODLIGHT_RADIANCE * radius * scale * brightness * sphere_lumens_per_radiance(FLOODLIGHT_RADIUS);
            let outer = cutoff.min(std::f32::consts::FRAC_PI_2 - 0.01);
            commands.spawn((
                Name::new("light fixture spot light"),
                SpotLight {
                    radius: FLOODLIGHT_RADIUS,
                    range,
                    outer_angle: outer,
                    inner_angle: falloff.clamp(0.0, outer * 0.99),
                    shadow_maps_enabled: false,
                    ..default()
                },
                LightSource { power },
                bevy::camera::visibility::NoFrustumCulling,
                Transform::from_translation(position).looking_to(forward, if forward.y.abs() > 0.99 { Vec3::X } else { Vec3::Y }),
                ChildOf(object),
            ));
            self.stats.lights += 1;
        }
    }

    /// An emissive BSP material's triangles by the cluster each is in (by
    /// its centre; -1 for none): the cluster and the triangles' indices. One
    /// chunk, or none, when the BSP's clusters can't be read.
    fn emissive_chunks(&self, bsp: usize, material: &bsp::Material) -> Vec<(i16, Vec<u32>)> {
        let Some(visibility) = self.clusters.get(bsp).and_then(|v| v.as_ref()) else { return Vec::new() };
        let mut chunks: Vec<(i16, Vec<u32>)> = Vec::new();
        for triangle in material.indices.chunks_exact(3) {
            let mut centre = [0.0f32; 3];
            for &index in triangle {
                let position = material.vertices[index as usize].position;
                for axis in 0..3 {
                    centre[axis] += position[axis] / 3.0;
                }
            }
            let cluster = visibility.cluster(centre);
            match chunks.iter_mut().find(|(c, _)| *c == cluster) {
                Some((_, indices)) => indices.extend_from_slice(triangle),
                None => chunks.push((cluster, triangle.to_vec())),
            }
        }
        chunks
    }

    /// A BSP material's camera mesh and surface with its lightmap, where its
    /// camera material has the sheen and the material a lightmap (see
    /// [`sheen_lightmap`]): the mesh with the lightmap's coordinates, the
    /// surface's camera material a copy with the page. None to draw it as
    /// before.
    #[allow(clippy::too_many_arguments)]
    fn lightmapped_raster(
        &mut self,
        lightmap_bitmaps: Option<u32>,
        bsp_index: usize,
        material: &bsp::Material,
        surface: &Surface,
        uv_scale: [f32; 2],
        assets: &mut LevelAssets,
    ) -> Option<(Handle<Mesh>, Surface)> {
        if !sheen_lightmap() {
            return None;
        }
        let Surface::Solid(solid) = surface else { return None };
        let raster = solid.raster.as_ref()?;
        let sheen = assets.environment_materials.get(raster)?.extension.params.modes.w & crate::material::ENVIRONMENT_SHEEN != 0;
        let page = usize::try_from(material.lightmap_bitmap_index).ok()?;
        if !sheen || material.lightmap_texcoords.len() != material.vertices.len() {
            return None;
        }
        let image = match self.lightmap_pages.get(&(bsp_index, page)) {
            Some(image) => image.clone(),
            None => {
                let image = lightmap_bitmaps.and_then(|datum| lightmap_page_image(&self.cache, datum, page)).map(|image| assets.images.add(image));
                self.lightmap_pages.insert((bsp_index, page), image.clone());
                image
            }
        }?;
        let copy = match self.lightmapped_rasters.get(&(raster.id(), bsp_index, page)) {
            Some(copy) => copy.clone(),
            None => {
                let mut copy = assets.environment_materials.get(raster)?.clone();
                copy.extension.lightmap = image;
                copy.extension.params.modes.w |= crate::material::SHEEN_LIGHTMAP;
                let copy = assets.environment_materials.add(copy);
                self.lightmapped_rasters.insert((raster.id(), bsp_index, page), copy.clone());
                copy
            }
        };
        let vertices = material.vertices.iter().map(|v| SourceVertex {
            position: v.position,
            normal: v.normal,
            binormal: v.binormal,
            tangent: v.tangent,
            texcoord: v.texcoord,
        });
        let mesh = build_mesh(vertices, &material.indices, uv_scale).with_inserted_attribute(Mesh::ATTRIBUTE_UV_1, material.lightmap_texcoords.clone());
        Some((assets.meshes.add(mesh), Surface::Solid(SolidSurface { raster: Some(copy), ..solid.clone() })))
    }

    fn spawn_mesh(
        &mut self,
        commands: &mut Commands,
        parent: Entity,
        name: String,
        mesh: Handle<Mesh>,
        surface: &Surface,
        raster: bool,
    ) {
        let mode = if raster { MeshUse::Both } else { MeshUse::Traced };
        self.spawn_mesh_as(commands, parent, name, mesh, surface, mode);
    }

    /// Spawns a mesh for the camera, for the rays, or both (see [`MeshUse`]);
    /// the rays' entity, if any.
    fn spawn_mesh_as(
        &mut self,
        commands: &mut Commands,
        parent: Entity,
        name: String,
        mesh: Handle<Mesh>,
        surface: &Surface,
        mode: MeshUse,
    ) -> Option<Entity> {
        let (traced_use, raster_use) = match &mode {
            MeshUse::Both => (true, true),
            MeshUse::Traced => (true, false),
            MeshUse::Raster(_) => (false, true),
        };
        let skin = match mode {
            MeshUse::Raster(skin) => skin,
            _ => None,
        };
        // (a skinned mesh is placed by its joints: its rest-pose bounds
        // would cull it wrongly)
        let skinned = |entity: &mut EntityCommands, skin: Option<SkinnedMesh>| {
            if let Some(skin) = skin {
                entity.insert((skin, bevy::camera::visibility::NoFrustumCulling));
            }
        };
        let surface = match surface {
            Surface::Solid(solid) => solid,
            Surface::Transparent(_) | Surface::Blended(_) => {
                let skipped = match surface {
                    Surface::Blended(_) => !self.draw_blended,
                    _ => self.skip_transparent,
                };
                if raster_use && !skipped {
                    let mut drawn = commands.spawn((
                        Name::new(name),
                        Mesh3d(mesh.clone()),
                        bevy::light::NotShadowCaster,
                        Transform::default(),
                        ChildOf(parent),
                    ));
                    match surface {
                        Surface::Transparent(material) => drawn.insert(MeshMaterial3d(material.clone())),
                        // glass and water are thin panes in the ray-traced
                        // scene too: Solarik reflects, tints and shadows
                        // through them, and composites the camera's panes in
                        // place of the raster draw once it can
                        Surface::Blended(material) if traced_use => {
                            drawn.insert((MeshMaterial3d(material.clone()), RaytracingMesh3d(mesh.clone()), TracedMesh(mesh.clone())));
                            // (a first-person pane, the Needler's needles:
                            // see first_person_panes_near)
                            if self.first_person && first_person_panes_near() {
                                drawn.insert(bevy_solarik::scene::RaytracingMask(bevy_solarik::scene::RaytracingMask::NEAR));
                            }
                            &mut drawn
                        }
                        Surface::Blended(material) => drawn.insert(MeshMaterial3d(material.clone())),
                        Surface::Solid(_) => unreachable!(),
                    };
                    skinned(&mut drawn, skin.clone());
                    // (a self-occluding object's part's depth, before it)
                    if let (Surface::Transparent(material), true, Some(masks)) = (surface, self.self_occluding, &self.glass_sky_mask)
                        && !self.ignores_effect.contains(&material.id())
                    {
                        let mut depth = commands.spawn((
                            Name::new("self-occluding depth"),
                            Mesh3d(mesh.clone()),
                            MeshMaterial3d(masks.self_occlusion.clone()),
                            bevy::light::NotShadowCaster,
                            Transform::default(),
                            ChildOf(parent),
                        ));
                        skinned(&mut depth, skin.clone());
                    }
                    // (a pane's sky mask: the sky's layers not over it)
                    if let (Surface::Blended(_), Some(masks)) = (surface, &self.glass_sky_mask) {
                        let mask = if self.first_person { &masks.near } else { &masks.far };
                        let mut masked = commands.spawn((
                            Name::new("sky mask"),
                            Mesh3d(mesh.clone()),
                            MeshMaterial3d(mask.clone()),
                            bevy::light::NotShadowCaster,
                            Transform::default(),
                            ChildOf(parent),
                        ));
                        skinned(&mut masked, skin);
                    }
                    self.stats.meshes += 1;
                    self.stats.transparent_meshes += 1;
                }
                return None;
            }
        };
        let mut traced = None;
        if traced_use {
            let mut entity = commands.spawn((
                Name::new(name.clone()),
                RaytracingMesh3d(mesh.clone()),
                TracedMesh(mesh.clone()),
                Visibility::Inherited,
                MeshMaterial3d(surface.standard.clone()),
                Transform::default(),
                ChildOf(parent),
            ));
            if let Some(radiance) = surface.radiance {
                // (raised for light alone where the camera draws its own)
                let gain = if surface.raster.is_some() || surface.seen_standard.is_some() { surface.light_gain } else { 1.0 };
                entity.insert(EmissiveSurface { radiance: radiance * gain });
                self.stats.emissive_meshes += 1;
                // (an unseen emitter: met by no ray, instead of passed
                // through by every one; see light_only_emitters)
                if surface.unseen && light_only_emitters() {
                    entity.insert(bevy_solarik::scene::RaytracingMask::LIGHT_ONLY);
                }
            }
            if let Some((root, base, shader)) = &self.recolour {
                entity.insert(Recolourable { root: *root, base: base.clone(), shader: *shader, traced: true });
            }
            traced = Some(entity.id());
        }
        // (an unseen emitter's transparent surface, which the camera sees)
        if raster_use
            && !self.skip_transparent
            && let Some(material) = surface.seen_as.as_ref().filter(|_| surface.unseen)
        {
            let mut drawn = commands.spawn((
                Name::new(name.clone()),
                Mesh3d(mesh.clone()),
                MeshMaterial3d(material.clone()),
                bevy::light::NotShadowCaster,
                Transform::default(),
                ChildOf(parent),
            ));
            skinned(&mut drawn, skin.clone());
            // (a self-occluding object's part's depth, before it, as for any
            // transparent part: Cortana's glow, her eyes behind their lids)
            if self.self_occluding
                && let Some(masks) = &self.glass_sky_mask
                && !self.ignores_effect.contains(&material.id())
            {
                let mut depth = commands.spawn((
                    Name::new("self-occluding depth"),
                    Mesh3d(mesh.clone()),
                    MeshMaterial3d(masks.self_occlusion.clone()),
                    bevy::light::NotShadowCaster,
                    Transform::default(),
                    ChildOf(parent),
                ));
                skinned(&mut depth, skin.clone());
            }
            self.stats.transparent_meshes += 1;
        }
        if raster_use && !surface.unseen {
            match (&surface.raster, traced) {
                // the same entity, when the camera sees what the rays do and
                // nothing moves it differently
                (None, Some(traced)) if skin.is_none() && surface.seen_standard.is_none() => {
                    commands.entity(traced).insert(Mesh3d(mesh));
                    if self.soft_sun_receiver {
                        commands.entity(traced).insert(bevy::light::NotShadowReceiver);
                    }
                    if self.first_person && crate::bridge::near_rays_by_surface() {
                        commands.entity(traced).insert(bevy::light::TransmittedShadowReceiver);
                    }
                }
                (raster, _) => {
                    let mut drawn = commands.spawn((Name::new(name), Mesh3d(mesh), Transform::default(), ChildOf(parent)));
                    // (terrain: Solarik's sign of a terrain pixel, the
                    // G-buffer's shadow-receiver bit clear)
                    if self.soft_sun_receiver {
                        drawn.insert(bevy::light::NotShadowReceiver);
                    }
                    // (the first-person arms and weapon: Solarik's sign of a
                    // first-person pixel, the G-buffer's fog bit clear, whose
                    // rays keep the near rule; see near_rays_by_surface)
                    if self.first_person && crate::bridge::near_rays_by_surface() {
                        drawn.insert(bevy::light::TransmittedShadowReceiver);
                    }
                    match raster {
                        // the camera sees the Halo material; rays see the standard one
                        Some(material) => drawn.insert(MeshMaterial3d(material.clone())),
                        None => drawn.insert(MeshMaterial3d(surface.seen_standard.clone().unwrap_or_else(|| surface.standard.clone()))),
                    };
                    if let Some(radiance) = surface.seen_radiance.filter(|_| raster.is_some()).or(surface.radiance) {
                        drawn.insert(EmissiveSurface { radiance });
                    }
                    if let Some((root, base, shader)) = &self.recolour {
                        drawn.insert(Recolourable { root: *root, base: base.clone(), shader: *shader, traced: false });
                    }
                    skinned(&mut drawn, skin);
                }
            }
        }
        self.stats.meshes += 1;
        traced
    }

    /// A model's meshes split by node, for an object the game moves (see
    /// [`crate::bridge`]): each triangle goes with the node that moves its
    /// first vertex most (a rigid stand-in for Halo's two-node skinning), and
    /// a node's pieces are drawn at `node matrix * default inverse`, as the
    /// game draws its parts. Made once per (model, permutations).
    pub fn animated_model(
        &mut self,
        datum: u32,
        permutations: [u8; 8],
        assets: &mut LevelAssets,
    ) -> Option<Arc<AnimatedModel>> {
        if let Some(cached) = self.animated_models.get(&(datum, permutations)) {
            return cached.clone();
        }
        let _profile = bevy::render::diagnostic::profile_scope("main.animated_model");
        let built = match self.build_animated_model(datum, &permutations, assets) {
            Ok(model) => Some(Arc::new(model)),
            Err(e) => {
                let name = self.cache.tag(datum).map(|t| t.name.clone()).unwrap_or_default();
                warn!("model {name}: {e}");
                self.stats.object_failures += 1;
                None
            }
        };
        self.animated_models.insert((datum, permutations), built.clone());
        built
    }

    fn build_animated_model(
        &mut self,
        datum: u32,
        permutations: &[u8],
        assets: &mut LevelAssets,
    ) -> halo_map::Result<AnimatedModel> {
        let cache = self.cache.clone();
        let model = { let _profile = bevy::render::diagnostic::profile_scope("main.model_load"); Model::load(&cache, datum)? };
        let mut pieces = Vec::new();
        let mut traced_skins = Vec::new();
        let mut skinned = Vec::new();
        // (its panels' light, by shader: see PANEL_LIGHTS)
        let mut panel_cards: HashMap<u32, Option<Arc<PanelCard>>> = HashMap::default();
        let mut panel_meshes: Vec<(u32, usize, Handle<Mesh>)> = Vec::new();
        // (by shader: its kept triangles' energy, kept and looked-at
        // triangles, and those of bending parts left out)
        let mut panel_tally: HashMap<u32, (Vec3, usize, usize, usize)> = HashMap::default();
        // (and the lit ones left out facing inward)
        let mut panel_inward: HashMap<u32, usize> = HashMap::default();
        for geometry in model.geometries_for(permutations, model.finest_played_detail()) {
            for part in model.geometry(geometry)? {
                if part.indices.is_empty() {
                    continue;
                }
                let shader_ref = model
                    .shaders
                    .get(part.shader_index.max(0) as usize)
                    .copied()
                    .unwrap_or(TagRef { group: 0, datum: None });
                let permutation = model.shader_permutations.get(part.shader_index.max(0) as usize).copied().unwrap_or(0);
                let shader_use = shader_ref.datum.map(|datum| ShaderUse { datum, permutation });
                let shader = { let _profile = bevy::render::diagnostic::profile_scope("main.model_surface"); self.surface(shader_ref, permutation, assets) };
                if let Some(text) = std::env::var_os("HALO_RT_OBJECT_LOG")
                    && model.name.contains(text.to_string_lossy().as_ref())
                {
                    let kind = match &shader.surface {
                        None => "none",
                        Some(Surface::Solid(_)) => "solid",
                        Some(Surface::Transparent(_)) => "transparent",
                        Some(Surface::Blended(_)) => "blended",
                    };
                    info!("model {} part: shader {:?} {kind}, {} vertices", model.name, shader_ref.datum, part.vertices.len());
                }
                let Some(surface) = shader.surface else {
                    self.stats.skipped_transparent += 1;
                    continue;
                };
                // (and its back, for an emitter that lights both ways: see
                // EMITTERS_BOTH_WAYS; the rays' alone, none for the camera)
                let both_ways = matches!(&surface, Surface::Solid(solid) if solid.radiance.is_some())
                    && shader_ref.datum.and_then(|d| cache.tag(d).ok()).is_some_and(|tag| model_emits_back(&tag.name));
                let last_node = model.nodes.len().saturating_sub(1) as u16;
                let joints: Vec<[u16; 4]> = part
                    .vertices
                    .iter()
                    .map(|v| [(v.nodes[0] as u16).min(last_node), (v.nodes[1] as u16).min(last_node), 0, 0])
                    .collect();
                let weights: Vec<[f32; 4]> = part
                    .vertices
                    .iter()
                    .map(|v| {
                        let (a, b) = (v.node_weights[0].max(0.0), v.node_weights[1].max(0.0));
                        let total = a + b;
                        if total > 0.0 { [a / total, b / total, 0.0, 0.0] } else { [1.0, 0.0, 0.0, 0.0] }
                    })
                    .collect();
                // (a vertex's one node, where it follows only that)
                let sole_node = |index: u32| {
                    let (j, w) = (joints[index as usize], weights[index as usize]);
                    if w[1] == 0.0 || j[0] == j[1] {
                        Some(j[0])
                    } else if w[0] == 0.0 {
                        Some(j[1])
                    } else {
                        None
                    }
                };
                let rigid = part.indices.chunks_exact(3).all(|t| {
                    let node = sole_node(t[0]);
                    node.is_some() && sole_node(t[1]) == node && sole_node(t[2]) == node
                });
                if !rigid {
                    let source: Vec<SourceVertex> = part
                        .vertices
                        .iter()
                        .map(|v| SourceVertex {
                            position: v.position,
                            normal: v.normal,
                            binormal: v.binormal,
                            tangent: v.tangent,
                            texcoord: v.texcoord,
                        })
                        .collect();
                    let rest = build_model_mesh(source.into_iter(), &part.indices, shader.uv_scale);
                    let vec3s = |attribute| match rest.attribute(attribute) {
                        Some(VertexAttributeValues::Float32x3(values)) => values.iter().map(|&v| Vec3::from(v)).collect(),
                        _ => Vec::new(),
                    };
                    let tangents = match rest.attribute(Mesh::ATTRIBUTE_TANGENT) {
                        Some(VertexAttributeValues::Float32x4(values)) => values.iter().map(|&v| Vec4::from(v)).collect(),
                        _ => Vec::new(),
                    };
                    let uvs = match rest.attribute(Mesh::ATTRIBUTE_UV_0) {
                        Some(VertexAttributeValues::Float32x2(values)) => values.clone(),
                        _ => Vec::new(),
                    };
                    let indices = match rest.indices() {
                        Some(Indices::U32(indices)) => indices.clone(),
                        _ => Vec::new(),
                    };
                    traced_skins.push(TracedSkin {
                        positions: vec3s(Mesh::ATTRIBUTE_POSITION),
                        normals: vec3s(Mesh::ATTRIBUTE_NORMAL),
                        tangents,
                        uvs,
                        joints: joints.iter().map(|j| [j[0], j[1]]).collect(),
                        weights: weights.iter().map(|w| [w[0], w[1]]).collect(),
                        indices,
                        surface: surface.clone(),
                        shader: shader_use,
                        raster_mesh: None,
                    });
                }
                let mut by_node: HashMap<usize, Vec<u32>> = HashMap::default();
                for triangle in part.indices.chunks_exact(3).filter(|_| rigid) {
                    let v = &part.vertices[triangle[0] as usize];
                    let node = if v.node_weights[0] >= v.node_weights[1] { v.nodes[0] } else { v.nodes[1] } as usize;
                    by_node.entry(node.min(model.nodes.len().saturating_sub(1))).or_default().extend_from_slice(triangle);
                }
                let source = || {
                    part.vertices.iter().map(|v| SourceVertex {
                        position: v.position,
                        normal: v.normal,
                        binormal: v.binormal,
                        tangent: v.tangent,
                        texcoord: v.texcoord,
                    })
                };
                // (the rays' rigid pieces are where the camera's skinned
                // surface is, not inset: all of the part follows one node,
                // so they are that surface, and an inset turned thin slabs
                // inside out, b40's giant door black in sections and the
                // weapon's shadow in fragments; HALO_RT_RIGID_INSET the
                // old, see rigid_inset); a first-person model's opaque
                // pieces, which the rays see only as its camouflage glass,
                // never inset (see camouflage_all_layers)
                let depth = if first_person_model(&model.name) && matches!(surface, Surface::Solid(_)) && !camouflage_all_layers() {
                    0.0
                } else {
                    rigid_inset()
                };
                let inset = |v: SourceVertex| SourceVertex {
                    position: std::array::from_fn(|i| v.position[i] - v.normal[i] * depth),
                    ..v
                };
                // (a panel light's lit triangles, a light-only copy by
                // node: see PANEL_LIGHTS; a bending part's left out)
                let panel_card = match (shader_ref.datum, &surface) {
                    (Some(datum), Surface::Solid(_)) if spark_panels_setting().is_some() => {
                        let permutation = self.permutation;
                        panel_cards.entry(datum).or_insert_with(|| panel_card(&cache, datum, permutation).map(Arc::new)).clone()
                    }
                    _ => None,
                };
                if let (Some(card), Some(datum)) = (&panel_card, shader_ref.datum) {
                    let tally = panel_tally.entry(datum).or_insert((Vec3::ZERO, 0, 0, 0));
                    if !rigid {
                        tally.3 += part.indices.len() / 3;
                    }
                    let [w, h] = [card.grids[0].width as f32, card.grids[0].height as f32];
                    let peak = card.grids.iter().map(|g| g.peak).fold(0.0f32, f32::max);
                    // (the part's middle, its bounds' centre, for the
                    // inward facing triangles left out: see PANEL_LIGHTS)
                    let (lo, hi) = part.vertices.iter().fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(lo, hi), v| {
                        (lo.min(Vec3::from(v.position)), hi.max(Vec3::from(v.position)))
                    });
                    let middle = (lo + hi) / 2.0;
                    let reach = ((hi - lo) / 2.0).max_element();
                    for (&node, indices) in &by_node {
                        let mut kept = Vec::new();
                        for t in indices.chunks_exact(3) {
                            let (Some(a), Some(b), Some(c)) =
                                (part.vertices.get(t[0] as usize), part.vertices.get(t[1] as usize), part.vertices.get(t[2] as usize))
                            else {
                                continue;
                            };
                            let corners = [a, b, c];
                            tally.2 += 1;
                            let texels = corners.map(|v| Vec2::new(v.texcoord[0] * shader.uv_scale[0] * w, v.texcoord[1] * shader.uv_scale[1] * h));
                            let under = card.grids.each_ref().map(|grid| card_under(grid, texels));
                            let most = under.iter().map(|&(_, most)| most).fold(0.0f32, f32::max);
                            if !(peak > 0.0 && most >= EMITTER_DARK * peak) {
                                continue;
                            }
                            if !spark_panels_inner()
                                && (faces_inward(corners.map(|v| Vec3::from(v.position)), corners.map(|v| Vec3::from(v.normal)), middle)
                                    || (spark_panels_no_core() && within_core(corners.map(|v| Vec3::from(v.position)), middle, reach)))
                            {
                                *panel_inward.entry(datum).or_insert(0) += 1;
                                continue;
                            }
                            let [p, q, r] = corners.map(|v| Vec3::from(v.position) * METERS_PER_WORLD_UNIT);
                            let area = (q - p).cross(r - p).length() / 2.0;
                            tally.0 += area * Vec3::new(under[0].0, under[1].0, under[2].0);
                            tally.1 += 1;
                            kept.extend_from_slice(t);
                        }
                        if !kept.is_empty() {
                            let mesh = assets.meshes.add(build_model_mesh(source(), &kept, shader.uv_scale));
                            panel_meshes.push((datum, node, mesh));
                        }
                    }
                }
                for (node, indices) in by_node {
                    let built = build_model_mesh(source().map(inset), &indices, shader.uv_scale);
                    // (a crystal's, for its shadow: see ShadowPane)
                    let pane = match (&surface, shader_use) {
                        (Surface::Transparent(_), Some(shader)) => self.pane_source(shader, &built),
                        _ => None,
                    };
                    let mesh = assets.meshes.add(built);
                    pieces.push(ModelPiece { node, mesh, surface: surface.clone(), shader: shader_use, pane });
                    if both_ways {
                        let back = |v: SourceVertex| SourceVertex { normal: v.normal.map(|n| -n), ..inset(v) };
                        let indices: Vec<u32> = indices.chunks_exact(3).flat_map(|t| [t[0], t[2], t[1]]).collect();
                        let mesh = assets.meshes.add(build_model_mesh(source().map(back), &indices, shader.uv_scale));
                        pieces.push(ModelPiece { node, mesh, surface: surface.clone(), shader: shader_use, pane: None });
                    }
                }
                // the whole part, skinned: each vertex follows its nodes by
                // their weights, so joints bend without seams
                let mesh = build_model_mesh(source(), &part.indices, shader.uv_scale)
                    .with_inserted_attribute(Mesh::ATTRIBUTE_JOINT_INDEX, VertexAttributeValues::Uint16x4(joints))
                    .with_inserted_attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT, weights);
                let rest: Vec<[f32; 4]> = source()
                    .map(|v| [v.position[0], v.position[1], v.position[2], 1.0])
                    .collect();
                let modifier_mesh = assets.meshes.add(mesh.clone().with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, rest));
                let mesh = assets.meshes.add(mesh);
                if !rigid && let Some(traced) = traced_skins.last_mut() {
                    traced.raster_mesh = Some(mesh.clone());
                }
                // (a bending part's back after the front has its camera
                // mesh: none of its own, so it is skinned on the CPU, the
                // GPU's skinning writing the camera's front)
                if !rigid
                    && both_ways
                    && let Some(front) = traced_skins.last()
                {
                    let back = TracedSkin {
                        positions: front.positions.clone(),
                        normals: front.normals.iter().map(|n| -*n).collect(),
                        tangents: front.tangents.iter().map(|t| t.with_w(-t.w)).collect(),
                        uvs: front.uvs.clone(),
                        joints: front.joints.clone(),
                        weights: front.weights.clone(),
                        indices: front.indices.chunks_exact(3).flat_map(|t| [t[0], t[2], t[1]]).collect(),
                        surface: front.surface.clone(),
                        shader: front.shader,
                        raster_mesh: None,
                    };
                    traced_skins.push(back);
                }
                skinned.push(SkinnedPart {
                    mesh,
                    modifier_mesh,
                    surface: surface.clone(),
                    shader: shader_use,
                });
            }
        }
        let default_inverses: Vec<Affine3A> = model.nodes.iter().map(|n| halo_affine(&n.default_inverse)).collect();
        let inverse_bindposes =
            assets.inverse_bindposes.add(SkinnedMeshInverseBindposes::from(vec![Mat4::IDENTITY; default_inverses.len().max(1)]));
        // (its panels' light, each shader's power matched over all of its
        // kept triangles: see PANEL_LIGHTS)
        let mut panel_lights = Vec::new();
        for (datum, &(energy, kept, looked, bending)) in &panel_tally {
            let Some(Some(card)) = panel_cards.get(datum) else { continue };
            let row = &PANEL_LIGHTS[card.row];
            let tag = spark_panels_tag_tint().then(|| Vec3::from(row.tag_color));
            let made = panel_radiance(row.lumens, energy, card.color, tag, spark_panels_setting().flatten());
            if std::env::var_os("HALO_RT_GLOW_LOG").is_some() {
                info!(
                    "panel light {} ({}): {kept} of {looked} triangles kept, {} lit facing inward (or in the core) left out, {bending} of bending parts left out, energy {energy:.5?} m², matched gain {:?}, radiance {:?}{}",
                    row.shader,
                    model.name,
                    panel_inward.get(datum).copied().unwrap_or(0),
                    made.map(|(_, matched)| matched),
                    made.map(|(radiance, _)| radiance),
                    if tag.is_some() { ", the tag's hue" } else { "" },
                );
            }
            let Some((radiance, _)) = made else { continue };
            let emissive_texture = self.textures.baked(&cache, card.bake, self.permutation, assets.images);
            let material = assets.materials.add(StandardMaterial {
                base_color: Color::BLACK,
                perceptual_roughness: 1.0,
                emissive_texture,
                ..default()
            });
            for (_, node, mesh) in panel_meshes.iter().filter(|(of, ..)| of == datum) {
                panel_lights.push(PanelLight { node: *node, mesh: mesh.clone(), material: material.clone(), radiance });
            }
        }
        Ok(AnimatedModel { name: model.name, pieces, traced_skins, skinned, inverse_bindposes, default_inverses, panel_lights })
    }
}

impl AnimatedModel {
    /// The model's rigid pieces whose rays' material isn't opaque (alpha
    /// tested or blended): a new mesh with no instance in the rays' scene (its
    /// model hidden) is built opaque, and Solarik drops and builds it again the
    /// frame its instance shows (absent from the rays that frame) unless asked
    /// beforehand (`SceneGeometryReadiness::request_alpha`; crate::bridge's
    /// replacements, `remade_handover`).
    pub fn non_opaque_meshes(&self, materials: &Assets<StandardMaterial>) -> Vec<AssetId<Mesh>> {
        self.pieces
            .iter()
            .filter(|piece| {
                let material = match &piece.surface {
                    Surface::Solid(solid) => &solid.standard,
                    Surface::Blended(material) => material,
                    Surface::Transparent(_) => return false,
                };
                materials.get(material).is_some_and(|m| m.alpha_mode != AlphaMode::Opaque)
            })
            .map(|piece| piece.mesh.id())
            .collect()
    }
}

impl LevelBuilder {
    /// Spawns an animated model: a root, an entity per node it draws (whose
    /// transforms the caller sets each frame) and its pieces under them.
    pub fn spawn_animated_model(
        &mut self,
        commands: &mut Commands,
        model: &AnimatedModel,
        raster: bool,
        change_colors: &[[f32; 3]; 4],
        camouflaged: bool,
        object_index: u32,
        assets: &mut LevelAssets,
    ) -> (Entity, Vec<Option<Entity>>, Vec<Entity>) {
        let root = commands.spawn((Name::new(model.name.clone()), Transform::default(), Visibility::default())).id();
        // the shaders whose self-illumination animates: a copy of each one's
        // material for this object (its phase is its own)
        let mut animated: Vec<(Handle<StandardMaterial>, Option<Handle<HaloEnvironmentMaterial>>, IlluminationAnimation)> = Vec::new();
        let mut animated_shaders: Vec<ShaderUse> = Vec::new();
        let mut animated_by_shader: HashMap<ShaderUse, Surface> = HashMap::new();
        // (the reflected shields' copies, coloured as their object: see
        // REFLECTED_GLOWS; put with the rest at the end)
        let mut reflected_following: Vec<(Handle<StandardMaterial>, Option<Handle<HaloEnvironmentMaterial>>, IlluminationAnimation)> = Vec::new();
        let mut animate = |builder: &mut Self, surface: Surface, shader: Option<ShaderUse>, assets: &mut LevelAssets| -> Surface {
            // a glowing surface's picture, as a transparent surface's below
            // (its light, the rays', keeps still, but one that follows its
            // object: see GLOWS_FOLLOWING_OBJECT)
            if let (Surface::Solid(solid @ SolidSurface { unseen: true, seen_as: Some(material), .. }), Some(shader)) = (&surface, shader) {
                if let Some(copy) = animated_by_shader.get(&shader) {
                    return copy.clone();
                }
                let seen_as = assets
                    .transparent_materials
                    .get(material)
                    .filter(|copy| copy.animation.as_ref().is_some_and(|a| a.uses_object()) || copy.meter.is_some() || copy.plasma.is_some())
                    .cloned()
                    .map(|mut copy| {
                        copy.object = Some(root);
                        assets.transparent_materials.add(copy)
                    });
                // (its light: a copy of the rays' material, whose emissive
                // animate_self_illumination sets by the object's colours;
                // one listed in GLOWS_FOLLOWING_OBJECT, or one coloured by
                // its object's change colour, colour_following_stage)
                let info = shader::shader_info(&builder.cache, TagRef { group: 0, datum: Some(shader.datum) }).ok().flatten();
                let glow = info.as_ref().and_then(|info| match followed_glow(&info.name) {
                    Some(radiance) => Some(IlluminationAnimation::Glow {
                        radiance,
                        stage: first_coloured_stage(&info.transparent.as_ref()?.stage_colors)?,
                        mix: None,
                    }),
                    None => builder.colour_following_glow(info),
                });
                let standard = glow.and_then(|glow| {
                    let material = assets.materials.get(&solid.standard)?.clone();
                    let handle = assets.materials.add(material);
                    animated.push((handle.clone(), None, glow));
                    animated_shaders.push(shader);
                    Some(handle)
                });
                if seen_as.is_none() && standard.is_none() {
                    return surface;
                }
                let copy = Surface::Solid(SolidSurface {
                    standard: standard.unwrap_or_else(|| solid.standard.clone()),
                    seen_as: seen_as.or_else(|| Some(material.clone())),
                    ..solid.clone()
                });
                animated_by_shader.insert(shader, copy.clone());
                return copy;
            }
            // a transparent surface its object's functions or colours drive:
            // a copy of its material for this object (`ObjectFunctions` on
            // the root, `animate_transparent`)
            if let (Surface::Transparent(material), Some(shader)) = (&surface, shader) {
                if let Some(copy) = animated_by_shader.get(&shader) {
                    return copy.clone();
                }
                let Some(mut copy) = assets.transparent_materials.get(material).cloned() else { return surface };
                // (shared by every object where nothing of its object's
                // changes it)
                if !copy.animation.as_ref().is_some_and(|a| a.uses_object()) && copy.meter.is_none() && copy.plasma.is_none() {
                    return surface;
                }
                copy.object = Some(root);
                let copy = Surface::Transparent(assets.transparent_materials.add(copy));
                animated_by_shader.insert(shader, copy.clone());
                return copy;
            }
            let (Surface::Solid(solid), Some(shader)) = (&surface, shader) else { return surface };
            if let Some(copy) = animated_by_shader.get(&shader) {
                return copy.clone();
            }
            let info = shader::shader_info(&builder.cache, TagRef { group: 0, datum: Some(shader.datum) }).ok().flatten();
            let Some(animation) = info.and_then(|i| i.model_self_illumination_animation) else { return surface };
            // (one that holds its upper colour is the shader's own material:
            // function 0 is "one")
            if animation.color_source.is_none() && (animation.function == 0 || animation.lower == animation.upper) {
                return surface;
            }
            let Some(material) = assets.materials.get(&solid.standard).cloned() else { return surface };
            let handle = assets.materials.add(material);
            let raster = solid.raster.as_ref().and_then(|raster| assets.environment_materials.get(raster).cloned()).map(|raster| assets.environment_materials.add(raster));
            animated.push((handle.clone(), raster.clone(), IlluminationAnimation::Model(animation)));
            animated_shaders.push(shader);
            let copy = Surface::Solid(SolidSurface { standard: handle, raster: raster.or(solid.raster.clone()), ..solid.clone() });
            animated_by_shader.insert(shader, copy.clone());
            copy
        };
        self.adopt(commands, root);
        // every node, as the skinned parts' joints
        let nodes: Vec<Entity> = (0..model.default_inverses.len().max(1))
            .map(|_| commands.spawn((Transform::default(), Visibility::default(), ChildOf(root))).id())
            .collect();
        // camouflaged: a body of liquid glass in the rays' scene, which
        // Solarik composites for the camera, bending the picture behind it
        // and reflecting what is round it (and, as glass, it casts no
        // shadow); the game's own shimmer refracts the picture behind, which
        // its overlay doesn't have. The first-person arms and weapon too,
        // their bending parts skinned for the rays as they move
        // (crate::bridge): a faint shell, they looked painted on beside the
        // camouflaged enemies' glass.
        if camouflaged {
            let glass = |commands: &mut Commands, parent: Entity, mesh: Handle<Mesh>, material: Handle<StandardMaterial>| {
                commands
                    .spawn((
                        Name::new(format!("{} (camouflaged)", model.name)),
                        RaytracingMesh3d(mesh.clone()),
                        TracedMesh(mesh),
                        Visibility::Inherited,
                        MeshMaterial3d(material.clone()),
                        Transform::default(),
                        ChildOf(parent),
                    ))
                    .id()
            };
            // (its solid surfaces alone: a transparent one, a weapon's
            // muzzle flash or a glowing card the game draws only now and
            // then, as glass was a slab out from the first-person weapon,
            // the "shards" of play feedback)
            let solid = |surface: &Surface| matches!(surface, Surface::Solid(SolidSurface { unseen: false, .. }));
            // (each piece's glass cut out as its surface is, the first
            // person's: see camouflage_glass_for)
            for piece in model.pieces.iter().filter(|piece| solid(&piece.surface)) {
                let material = self.camouflage_glass_for(piece.shader, assets);
                glass(commands, nodes[piece.node], piece.mesh.clone(), material);
            }
            // (its bending parts skinned anew as its nodes move, as below)
            let rest = vec![Mat4::IDENTITY; model.default_inverses.len()];
            let skin_parent = nodes.first().copied().unwrap_or(root);
            // (each skin its entity, as crate::bridge pairs them; hidden
            // for a transparent one)
            let skins = model
                .traced_skins
                .iter()
                .map(|skin| {
                    let material = self.camouflage_glass_for(skin.shader, assets);
                    let entity = glass(commands, skin_parent, assets.meshes.add(skin.mesh(&rest)), material);
                    if !solid(&skin.surface) {
                        commands.entity(entity).insert(Visibility::Hidden);
                    }
                    entity
                })
                .collect();
            return (root, nodes.into_iter().map(Some).collect(), skins);
        }
        // the rays see the rigid pieces; the camera sees the skinned parts,
        // but glass and water: a pane both see, which Solarik ray traces
        // and composites for the camera as the map's own panes
        for piece in &model.pieces {
            let surface = self.coloured_surface(&piece.surface, piece.shader, change_colors, assets);
            let surface = animate(self, surface, piece.shader, assets);
            let pane = matches!(surface, Surface::Blended(_));
            let mode = if raster && (model.skinned.is_empty() || pane) { MeshUse::Both } else { MeshUse::Traced };
            // (the first-person arms and weapon are the camera's alone, but
            // their panes: posed for its view, in the rays' scene they'd be
            // reflected and shadow where nothing is, and the panes traced
            // from the camera, the sea's, showed their outline around them)
            // (but an opaque piece for the near rays alone: see
            // first_person_occluders)
            if self.first_person
                && !pane
                && first_person_occluders()
                && matches!(&surface, Surface::Solid(SolidSurface { unseen: false, .. }))
                && let Some(occluder) =
                    self.spawn_mesh_as(commands, nodes[piece.node], format!("{} (occluder)", model.name), piece.mesh.clone(), &surface, MeshUse::Traced)
            {
                commands.entity(occluder).insert(bevy_solarik::scene::RaytracingMask(bevy_solarik::scene::RaytracingMask::NEAR));
            }
            let mode = match mode {
                _ if !self.first_person || pane => mode,
                MeshUse::Both => MeshUse::Raster(None),
                _ => continue,
            };
            self.recolour = Some((root, piece.surface.clone(), piece.shader));
            let traced = self.spawn_mesh_as(commands, nodes[piece.node], model.name.clone(), piece.mesh.clone(), &surface, mode);
            self.recolour = None;
            // (Cortana's glow and the Jackals' shields, for reflections:
            // see REFLECTED_GLOWS)
            if let Some(traced) = traced {
                self.spawn_reflected_glow(
                    commands,
                    nodes[piece.node],
                    &model.name,
                    traced,
                    piece.mesh.clone(),
                    &surface,
                    piece.shader,
                    &mut reflected_following,
                    assets,
                );
            }
            // (a crystal's shadow: see ShadowPane)
            if let Some(source) = piece.pane.as_ref().filter(|_| !self.first_person) {
                self.spawn_shadow_pane(commands, root, nodes[piece.node], &model.name, source, assets);
            }
        }
        // its panels casting its light, met by no ray (see PANEL_LIGHTS);
        // its emissive set by apply_lighting, at the emissive scale alone
        if !self.first_person {
            for panel in &model.panel_lights {
                commands.spawn((
                    Name::new(format!("{} (panel light)", model.name)),
                    RaytracingMesh3d(panel.mesh.clone()),
                    TracedMesh(panel.mesh.clone()),
                    bevy_solarik::scene::RaytracingMask::LIGHT_ONLY,
                    Visibility::Inherited,
                    MeshMaterial3d(panel.material.clone()),
                    EmissiveSurface { radiance: panel.radiance },
                    GameLightEmitter,
                    Transform::default(),
                    ChildOf(nodes[panel.node.min(nodes.len() - 1)]),
                ));
            }
        }
        // the bending parts, under the model's root node, given a mesh
        // skinned anew (relative to that node) as its nodes move
        // (crate::bridge)
        let rest = vec![Mat4::IDENTITY; model.default_inverses.len()];
        let skin_parent = nodes.first().copied().unwrap_or(root);
        let mut skins = Vec::new();
        for skin in &model.traced_skins {
            let surface = self.coloured_surface(&skin.surface, skin.shader, change_colors, assets);
            let surface = animate(self, surface, skin.shader, assets);
            let mesh = assets.meshes.add(skin.mesh(&rest));
            let mode = if raster && matches!(surface, Surface::Blended(_)) { MeshUse::Both } else { MeshUse::Traced };
            // (none for the first-person arms and weapon, as above)
            if self.first_person && !matches!(mode, MeshUse::Both) {
                continue;
            }
            self.recolour = Some((root, skin.surface.clone(), skin.shader));
            // (a pane is the camera's too, unbent, under the root as before;
            // the first-person one stays unbent for the rays too)
            if matches!(mode, MeshUse::Both) {
                let pane = if self.first_person { MeshUse::Both } else { MeshUse::Raster(None) };
                let _ = self.spawn_mesh_as(commands, root, model.name.clone(), mesh.clone(), &surface, pane);
            }
            if !self.first_person
                && let Some(traced) =
                    self.spawn_mesh_as(commands, skin_parent, model.name.clone(), mesh.clone(), &surface, MeshUse::Traced)
            {
                skins.push(traced);
                // (Cortana's glow, for reflections, posed as this copy is:
                // see REFLECTED_GLOWS)
                self.spawn_reflected_glow(commands, skin_parent, &model.name, traced, mesh, &surface, skin.shader, &mut reflected_following, assets);
            }
            self.recolour = None;
        }
        if raster {
            for part in &model.skinned {
                // (its panes are drawn above)
                if matches!(part.surface, Surface::Blended(_)) {
                    continue;
                }
                let surface = self.coloured_surface(&part.surface, part.shader, change_colors, assets);
                let surface = animate(self, surface, part.shader, assets);
                let skin = SkinnedMesh { inverse_bindposes: model.inverse_bindposes.clone(), joints: nodes.clone() };
                self.recolour = Some((root, part.surface.clone(), part.shader));
                let _ =
                    self.spawn_mesh_as(commands, root, model.name.clone(), part.mesh.clone(), &surface, MeshUse::Raster(Some(skin)));
                self.recolour = None;
            }
        }
        // its modifier shader (a shield's plasma) over its skinned parts: a
        // copy of each part's mesh carrying its rest position (the game's
        // units and axes) as its colour, where the noise is sampled
        if raster
            && let Some(shader) = self.modifier_shader.take()
            && let Some(plasma) = self.plasma_material(shader, assets)
            && let Some(mut material) = assets.transparent_materials.get(&plasma).cloned()
        {
            material.object = Some(root);
            let material = assets.transparent_materials.add(material);
            for part in &model.skinned {
                let skin = SkinnedMesh { inverse_bindposes: model.inverse_bindposes.clone(), joints: nodes.clone() };
                commands.spawn((
                    Name::new(format!("{} (modifier)", model.name)),
                    Mesh3d(part.modifier_mesh.clone()),
                    MeshMaterial3d(material.clone()),
                    bevy::light::NotShadowCaster,
                    skin,
                    bevy::camera::visibility::NoFrustumCulling,
                    Transform::default(),
                    ChildOf(root),
                ));
            }
        }
        self.modifier_shader = None;
        // (the reflected shields' copies after the rest, under a shader no
        // piece has: recolour finds a piece's own material by its shader)
        for (material, raster, animation) in reflected_following {
            animated.push((material, raster, animation));
            animated_shaders.push(ShaderUse { datum: u32::MAX, permutation: u16::MAX });
        }
        if !animated.is_empty() {
            commands.entity(root).insert(AnimatedSelfIllumination {
                materials: animated,
                shaders: animated_shaders,
                phase: self_illumination_phase(object_index),
                change_colors: *change_colors,
            });
        }
        (root, nodes.into_iter().map(Some).collect(), skins)
    }

    /// A model's meshes at the highest level of detail, made once per
    /// (model, permutations).
    fn model_meshes(
        &mut self,
        datum: u32,
        permutations: [u8; 8],
        assets: &mut LevelAssets,
    ) -> Option<ModelMeshes> {
        if let Some(cached) = self.models.get(&(datum, permutations)) {
            return cached.clone();
        }
        let built = match self.build_model(datum, &permutations, assets) {
            Ok(parts) => Some(parts),
            Err(e) => {
                let name = self.cache.tag(datum).map(|t| t.name.clone()).unwrap_or_default();
                warn!("model {name}: {e}");
                self.stats.object_failures += 1;
                None
            }
        };
        self.models.insert((datum, permutations), built.clone());
        built
    }

    fn build_model(
        &mut self,
        datum: u32,
        permutations: &[u8],
        assets: &mut LevelAssets,
    ) -> halo_map::Result<ModelMeshes> {
        let cache = self.cache.clone();
        let model = Model::load(&cache, datum)?;
        let mut out = Vec::new();
        for geometry in model.geometries_for(permutations, model.finest_played_detail()) {
            for part in model.geometry(geometry)? {
                if part.indices.is_empty() {
                    continue;
                }
                let shader_ref = model
                    .shaders
                    .get(part.shader_index.max(0) as usize)
                    .copied()
                    .unwrap_or(TagRef { group: 0, datum: None });
                let permutation = model.shader_permutations.get(part.shader_index.max(0) as usize).copied().unwrap_or(0);
                let shader = self.surface(shader_ref, permutation, assets);
                let Some(surface) = shader.surface else {
                    self.stats.skipped_transparent += 1;
                    continue;
                };
                let vertices = part.vertices.iter().map(|v| SourceVertex {
                    position: v.position,
                    normal: v.normal,
                    binormal: v.binormal,
                    tangent: v.tangent,
                    texcoord: v.texcoord,
                });
                let mesh = assets.meshes.add(build_model_mesh(vertices, &part.indices, shader.uv_scale));
                // (and its back, for an emitter that lights both ways: see
                // EMITTERS_BOTH_WAYS)
                let both_ways = matches!(&surface, Surface::Solid(solid) if solid.radiance.is_some())
                    && shader_ref.datum.and_then(|d| cache.tag(d).ok()).is_some_and(|tag| model_emits_back(&tag.name));
                if both_ways {
                    let back = part.vertices.iter().map(|v| SourceVertex {
                        position: v.position,
                        normal: v.normal.map(|n| -n),
                        binormal: v.binormal,
                        tangent: v.tangent,
                        texcoord: v.texcoord,
                    });
                    let indices: Vec<_> = part.indices.chunks_exact(3).flat_map(|t| [t[0], t[2], t[1]]).collect();
                    out.push((assets.meshes.add(build_model_mesh(back, &indices, shader.uv_scale)), surface.clone(), indices.len() / 3));
                }
                out.push((mesh, surface, part.indices.len() / 3));
            }
        }
        Ok(out)
    }

    /// An actively camouflaged object's liquid glass: clear but for a cool
    /// tinge, smooth, as thick as a limb (Solarik bends the picture behind
    /// it through that depth); the first person's thin.
    /// The first person's is a pane Solarik shows the nearest layer of
    /// alone (see [`camouflage_all_layers`]).
    fn camouflage_glass(&mut self, assets: &mut LevelAssets) -> Handle<StandardMaterial> {
        let thickness = if self.first_person { FIRST_PERSON_CAMOUFLAGE_THICKNESS } else { CAMOUFLAGE_THICKNESS };
        let nearest_layer = self.first_person && !camouflage_all_layers();
        let marks = &mut self.nearest_layer_panes;
        self.camouflage_glass[self.first_person as usize]
            .get_or_insert_with(|| {
                let material = assets.materials.add(StandardMaterial {
                    base_color: Color::srgb(0.93, 0.97, 1.0),
                    perceptual_roughness: 0.05,
                    reflectance: 0.5,
                    specular_transmission: 1.0,
                    thickness,
                    alpha_mode: AlphaMode::Blend,
                    cull_mode: None,
                    double_sided: true,
                    ..default()
                });
                if nearest_layer {
                    marks.push(material.id());
                }
                material
            })
            .clone()
    }

    /// An object's glow seen by reflections alone, beside the light-only
    /// emitter `source` that carries the same surface on the same mesh (see
    /// [`REFLECTED_GLOWS`]); none for another surface.
    #[allow(clippy::too_many_arguments)]
    fn spawn_reflected_glow(
        &mut self,
        commands: &mut Commands,
        parent: Entity,
        name: &str,
        source: Entity,
        mesh: Handle<Mesh>,
        surface: &Surface,
        shader: Option<ShaderUse>,
        following: &mut Vec<(Handle<StandardMaterial>, Option<Handle<HaloEnvironmentMaterial>>, IlluminationAnimation)>,
        assets: &mut LevelAssets,
    ) {
        let (Surface::Solid(SolidSurface { unseen: true, radiance: Some(_), seen_as: Some(seen_as), .. }), Some(shader)) = (surface, shader) else {
            return;
        };
        if self.first_person {
            return;
        }
        let Some((material, radiance, follows)) = self.reflected_glow(shader, assets) else { return };
        // (a shield's: its own copy, coloured as its object has it, by
        // animate_self_illumination; marked for Solarik as the shared one)
        let material = match follows {
            Some(animation) => {
                let Some(copy) = assets.materials.get(&material).cloned() else { return };
                let copy = assets.materials.add(copy);
                self.reflected_glow_materials.push(copy.id());
                following.push((copy.clone(), None, animation));
                copy
            }
            None => material,
        };
        commands.spawn((
            Name::new(format!("{name} (reflected glow)")),
            RaytracingMesh3d(mesh.clone()),
            TracedMesh(mesh),
            bevy_solarik::scene::RaytracingMask::REFLECTED,
            Visibility::Inherited,
            MeshMaterial3d(material),
            // (its emissive set as the level's emitters' are, by the
            // lighting's emissive scale: apply_lighting)
            EmissiveSurface { radiance },
            ReflectedGlow { source, seen_as: seen_as.clone() },
            Transform::default(),
            ChildOf(parent),
        ));
    }

    /// A glow's material for reflections and its radiance (see
    /// [`REFLECTED_GLOWS`]), made once per shader: None for a shader not
    /// listed, or with the copies off (`HALO_RT_REFLECTED_GLOW=0`, and
    /// `HALO_RT_REFLECTED_SHIELDS=0` for the shields'); with the colour
    /// animation of one that follows its object (a shield's: each object's
    /// copy its own).
    fn reflected_glow(&mut self, shader: ShaderUse, assets: &mut LevelAssets) -> Option<(Handle<StandardMaterial>, Vec3, Option<IlluminationAnimation>)> {
        if let Some(made) = self.reflected_glows.get(&shader) {
            return made.clone();
        }
        let made = self.make_reflected_glow(shader, assets);
        self.reflected_glows.insert(shader, made.clone());
        made
    }

    fn make_reflected_glow(&mut self, shader: ShaderUse, assets: &mut LevelAssets) -> Option<(Handle<StandardMaterial>, Vec3, Option<IlluminationAnimation>)> {
        let info = shader::shader_info(&self.cache, TagRef { group: 0, datum: Some(shader.datum) }).ok().flatten()?;
        let name = info.name.to_ascii_lowercase();
        let row = REFLECTED_GLOWS.iter().find(|row| name.starts_with(row.prefix))?;
        let scale = if row.shield { reflected_shield_scale() } else { reflected_glow_scale() };
        if scale <= 0.0 {
            return None;
        }
        let transparent = info.transparent.as_ref()?;
        let picture = match row.picture {
            // (her picture: the largest map at the model's own texture
            // coordinates; the smaller ones, the noise and streams scrolled
            // over it, left out)
            ReflectedPicture::Largest => transparent
                .maps
                .iter()
                .flatten()
                .filter(|map| map.uv_scale == [1.0, 1.0] && map.uv_offset == [0.0, 0.0])
                .filter_map(|map| {
                    let datum = map.bitmap.datum?;
                    Some((datum, bitmap_size(&self.cache, datum)?))
                })
                .max_by(|(_, a), (_, b)| (a.x * a.y).total_cmp(&(b.x * b.y)))
                .and_then(|(datum, _)| self.textures.permuted(&self.cache, datum, shader.permutation, true, assets.images)),
            // (a mask's alpha turned over, the shield's)
            ReflectedPicture::InverseAlpha(index) => {
                let map = transparent.maps.get(index)?.as_ref()?.bitmap.datum?;
                Some(self.textures.baked(&self.cache, crate::textures::Bake::InverseAlphaGrey { map }, shader.permutation, assets.images)?)
            }
        };
        // (or, with none, its first map's mean colour all over, as its
        // light's)
        let mean = match picture {
            Some(_) => Vec3::ONE,
            None => {
                let map = transparent.maps.first()?.as_ref()?.bitmap.datum?;
                let alpha = matches!(transparent.blend, shader::BlendFunction::AlphaMultiplyAdd);
                Vec3::from(self.textures.mean_linear(&self.cache, map, shader.permutation, alpha)?)
            }
        };
        // (tinted as glow_radiance tints its light)
        let tint = first_coloured_stage(&transparent.stage_colors).map_or(Vec3::ONE, |stage| {
            let color = Vec3::new(stage.color1[0], stage.color1[1], stage.color1[2]).max(Vec3::new(stage.color0[0], stage.color0[1], stage.color0[2]));
            color / color.max_element()
        });
        // (black, its emission all it shows; two-sided, as Halo draws her)
        let material = assets.materials.add(StandardMaterial {
            base_color: Color::BLACK,
            perceptual_roughness: 1.0,
            reflectance: 0.0,
            emissive_texture: picture,
            double_sided: true,
            cull_mode: None,
            ..default()
        });
        self.reflected_glow_materials.push(material.id());
        // (a shield's colour as its light's, its object's: see
        // colour_following_stage; with HALO_RT_GLOW_FOLLOWS_COLOR=0 still,
        // tinted as its light)
        let follows = row
            .shield
            .then(|| self.colour_following(&info))
            .flatten()
            .map(|(stage, mix)| IlluminationAnimation::Glow { stage, radiance: mean * REFLECTED_GLOW_RADIANCE * scale, mix: Some(mix) });
        Some((material, mean * tint * REFLECTED_GLOW_RADIANCE * scale, follows))
    }

    /// A camouflaged piece's glass, by its shader: [`LevelBuilder::camouflage_glass`],
    /// but the first person's cut out as an alpha-tested shader's surface is
    /// (the game's alpha test on its base map's alpha, which the camera's
    /// material keeps: see `make_surface`). A copy whose texture is that
    /// test's outcome, white where it passes so that the tint stays the
    /// glass's own: a texel cut out has no coverage, a hole the rays pass
    /// (Solarik's thin glass), and the rest is the glass as before. Whole,
    /// the assault rifle's ammunition display (a rounded panel cut from its
    /// slab) stood beside the weapon as a flat slab of glass. (The third
    /// person's as before; `HALO_RT_CAMOUFLAGE_LAYERS=1` the first person's
    /// too: see [`camouflage_all_layers`].)
    fn camouflage_glass_for(&mut self, shader: Option<ShaderUse>, assets: &mut LevelAssets) -> Handle<StandardMaterial> {
        let glass = self.camouflage_glass(assets);
        let Some(shader) = shader.filter(|_| self.first_person && !camouflage_all_layers()) else { return glass };
        if let Some(made) = self.camouflage_cut_outs.get(&shader) {
            return made.clone();
        }
        let info = shader::shader_info(&self.cache, TagRef { group: 0, datum: Some(shader.datum) }).ok().flatten();
        let base = info
            .filter(|info| info.environment.is_none() && (info.alpha_tested || info.alpha_blended_decal))
            .and_then(|info| info.base_map)
            .and_then(|map| map.datum);
        let mask = base.and_then(|base| self.textures.baked(&self.cache, crate::textures::Bake::AlphaTest { base }, shader.permutation, assets.images));
        let made = match (mask, assets.materials.get(&glass).cloned()) {
            (Some(mask), Some(mut material)) => {
                material.base_color_texture = Some(mask);
                let material = assets.materials.add(material);
                self.nearest_layer_panes.push(material.id());
                material
            }
            _ => glass,
        };
        self.camouflage_cut_outs.insert(shader, made.clone());
        made
    }

    /// A piece's surface with the object's change colour, where its shader
    /// takes one (made once per shader and colour).
    /// An object's meshes in new change colours, their materials swapped in
    /// place: remaking the model left it missing a frame and lost its
    /// motion's history, and the plasma rifle's colours follow its heat.
    pub fn recolour<'a>(
        &mut self,
        commands: &mut Commands,
        entities: impl Iterator<Item = (Entity, &'a Recolourable)>,
        change_colors: &[[f32; 3]; 4],
        animation: Option<&AnimatedSelfIllumination>,
        assets: &mut LevelAssets,
    ) {
        for (entity, recolourable) in entities {
            let Surface::Solid(solid) = self.coloured_surface(&recolourable.base, recolourable.shader, change_colors, assets) else {
                continue;
            };
            // (a piece whose self-illumination animates keeps the object's
            // own copy of its material, given the coloured base map)
            if let Some(animation) = animation
                && let Some(index) = recolourable.shader.and_then(|shader| animation.shaders.iter().position(|s| *s == shader))
            {
                let (standard, raster, _) = &animation.materials[index];
                let texture = assets.materials.get(&solid.standard).and_then(|m| m.base_color_texture.clone());
                if let Some(texture) = texture {
                    if assets.materials.get(standard).is_some_and(|m| m.base_color_texture.as_ref() != Some(&texture))
                        && let Some(mut material) = assets.materials.get_mut(standard)
                    {
                        material.base_color_texture = Some(texture.clone());
                    }
                    if let Some(raster) = raster
                        && assets.environment_materials.get(raster).is_some_and(|m| m.extension.base_map != texture)
                        && let Some(mut material) = assets.environment_materials.get_mut(raster)
                    {
                        material.base.base_color_texture = Some(texture.clone());
                        material.extension.base_map = texture;
                    }
                }
                continue;
            }
            match (&solid.raster, recolourable.traced) {
                (Some(raster), false) => commands.entity(entity).insert(MeshMaterial3d(raster.clone())),
                _ => commands.entity(entity).insert(MeshMaterial3d(solid.standard.clone())),
            };
        }
    }

    fn coloured_surface(
        &mut self,
        base: &Surface,
        shader: Option<ShaderUse>,
        change_colors: &[[f32; 3]; 4],
        assets: &mut LevelAssets,
    ) -> Surface {
        let Surface::Solid(solid) = base else { return base.clone() };
        let Some(shader) = shader else { return base.clone() };
        let info = shader::shader_info(&self.cache, TagRef { group: 0, datum: Some(shader.datum) }).ok().flatten();
        let Some((source, multipurpose)) =
            info.as_ref().and_then(|i| Some((i.change_color?, i.multipurpose_map.and_then(|m| m.datum)?)))
        else {
            return base.clone();
        };
        let color = change_colors[source].map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8);
        // (Chief's visor is its own colour, not its base map's; a tuning
        // colour, `painted`, is already the base's)
        if color == [255; 3] || info.as_ref().is_some_and(|i| painted(&i.name).is_some()) || info.as_ref().is_some_and(|i| i.name.eq_ignore_ascii_case(VISOR_SHADER)) {
            return base.clone();
        }
        // (a blue or red Elite's armour colour richer: see elite_color_boost)
        let sent = color;
        let color = match elite_color_boost() {
            Some(boost) if info.as_ref().is_some_and(|i| elite_armour(&i.name)) => boost.apply(color),
            _ => color,
        };
        if let Some(surface) = self.coloured_surfaces.get(&(shader, color)) {
            return surface.clone();
        }
        // (a gold Elite's armour a gold mirror: see gold_elite_mirror)
        if let Some(info) = info.as_ref().filter(|i| elite_armour(&i.name) && gold_change_colour(color))
            && let Some(mirror) = gold_elite_mirror()
            && let Some(surface) = self.gold_mirror_surface(solid, shader, info, multipurpose, mirror, assets)
        {
            debug!("gold mirror {color:?} on {}", info.name);
            self.coloured_surfaces.insert((shader, color), surface.clone());
            return surface;
        }
        let bake = match info.as_ref().and_then(|i| Some((i, self.hunter_metal_for(i)?))) {
            // (a Hunter's lifted metal colour, tinted as the base map would
            // be: see hunter_metal)
            Some((info, (hunter, base))) => crate::textures::Bake::HunterMetal {
                base,
                multipurpose: Some(multipurpose),
                color: true,
                params: crate::textures::HunterMetalParams {
                    worms: hunter_worms(&info.name),
                    flesh: [0; 2],
                    curve: None,
                    armour: [hunter.roughness, hunter.lift, hunter.polish].map(f32::to_bits),
                    tint: hunter.tint,
                    change: Some(color),
                },
            },
            None => crate::textures::Bake::ChangeColor {
                base: info.as_ref().and_then(|i| i.base_map).and_then(|b| b.datum),
                multipurpose,
                color,
            },
        };
        let surface = match (self.textures.baked(&self.cache, bake, shader.permutation, assets.images), assets.materials.get(&solid.standard)) {
            (Some(texture), Some(material)) => {
                let material = StandardMaterial { base_color_texture: Some(texture.clone()), ..material.clone() };
                // (and the camera's, a model's detail, over the coloured base)
                let raster = solid.raster.as_ref().and_then(|raster| assets.environment_materials.get(raster).cloned()).map(|mut raster| {
                    raster.base.base_color_texture = Some(texture.clone());
                    raster.extension.base_map = texture;
                    assets.environment_materials.add(raster)
                });
                let standard = assets.materials.add(material);
                if info.as_ref().is_some_and(|i| pearl_coat(&i.name)) && let Some(pearl) = assets.pearl_coats.as_deref_mut() {
                    pearl.0.insert(standard.id());
                }
                if info.as_ref().is_some_and(|i| plain_coat(&i.name)) && let Some(plain) = assets.plain_coats.as_deref_mut() {
                    plain.0.insert(standard.id());
                }
                Surface::Solid(SolidSurface { standard, raster: raster.or(solid.raster.clone()), ..solid.clone() })
            }
            _ => base.clone(),
        };
        debug!("change colour {color:?} (sent {sent:?}) on {}", info.as_ref().map_or("", |i| i.name.as_str()));
        self.coloured_surfaces.insert((shader, color), surface.clone());
        surface
    }

    /// A gold Elite's armour (see [`gold_elite_mirror`]): its plates (the
    /// multipurpose map's change-colour mask) a bare gold metal of the
    /// mirror's roughness, [`GOLD_MIRROR_COLOUR`] (or the switch's colour)
    /// over the base map's grey; no coat, nor its sharp mark; the rest (the
    /// undersuit, the mandibles, the lights) as it was. None where its maps
    /// can't be had (the shader's coloured surface as before).
    fn gold_mirror_surface(
        &mut self,
        solid: &SolidSurface,
        shader: ShaderUse,
        info: &ShaderInfo,
        multipurpose: u32,
        mirror: GoldMirror,
        assets: &mut LevelAssets,
    ) -> Option<Surface> {
        let base = info.base_map.and_then(|b| b.datum)?;
        let bake = crate::textures::Bake::MirrorColor { base, multipurpose, color: mirror.colour.unwrap_or(GOLD_MIRROR_COLOUR) };
        let texture = self.textures.baked(&self.cache, bake, shader.permutation, assets.images)?;
        // (shininess bakes at self.permutation: the shader's here)
        let permutation = std::mem::replace(&mut self.permutation, shader.permutation);
        let shine = self.shininess_mirrored(info, Some(mirror.roughness), assets);
        self.permutation = permutation;
        let metallic_roughness = shine.texture?;
        let mut material = assets.materials.get(&solid.standard)?.clone();
        material.base_color_texture = Some(texture.clone());
        material.metallic_roughness_texture = Some(metallic_roughness);
        material.metallic = 1.0;
        material.perceptual_roughness = 1.0;
        material.clearcoat = 0.0;
        material.clearcoat_perceptual_roughness = 0.0;
        material.clearcoat_texture = None;
        let raster = solid.raster.as_ref().and_then(|raster| assets.environment_materials.get(raster).cloned()).map(|mut raster| {
            raster.base = material.clone();
            raster.extension.base_map = texture;
            raster.extension.params.modes.w &= !crate::material::SHARP_COAT;
            assets.environment_materials.add(raster)
        });
        let standard = assets.materials.add(material);
        Some(Surface::Solid(SolidSurface { standard, raster: raster.or(solid.raster.clone()), ..solid.clone() }))
    }

    /// Whether a BSP's shader is terrain, whose sun Solarik softens
    /// (`RayMaterialMarks::soft_sun`, with `SOLARIK_SUN_BLUR` or
    /// `SOLARIK_SUN_TERMINATOR`): an opaque, not alpha-tested
    /// `shader_environment` of dirt, sand, stone, snow or ice (its physics'
    /// material type), on a `plain` surface (solid, emitting nothing, seen);
    /// never water, glass or a glow, nor the metal of the Forerunner
    /// structures. `HALO_RT_SOFT_SUN_SHADERS=part,part` the shaders whose
    /// names hold any of these instead (`none`: none), on a plain surface
    /// still; `HALO_RT_SOFT_SUN_LOG=1` logs each BSP's shaders and verdicts.
    fn soft_sun_shader(&mut self, shader: TagRef, bsp: usize, plain: bool) -> bool {
        // (the game's material enum, game_globals.h: dirt, sand, stone, snow, ice)
        const TERRAIN_MATERIAL_TYPES: [i16; 5] = [0, 1, 2, 3, 31];
        if let Some(&verdict) = self.soft_sun_verdicts.get(&shader.datum) {
            return verdict && plain;
        }
        let info = shader::shader_info(&self.cache, shader).ok().flatten();
        let name = info.as_ref().map_or_else(String::new, |i| i.name.clone());
        let verdict = match std::env::var("HALO_RT_SOFT_SUN_SHADERS") {
            Ok(parts) if parts.trim() == "none" => false,
            Ok(parts) => parts.split(',').map(str::trim).any(|part| !part.is_empty() && name.contains(part)),
            Err(_) => info.as_ref().is_some_and(|i| {
                i.shader_type == ShaderType::Environment
                    && i.environment.is_some()
                    && !i.alpha_tested
                    && TERRAIN_MATERIAL_TYPES.contains(&i.material_type)
            }),
        };
        if std::env::var_os("HALO_RT_SOFT_SUN_LOG").is_some() {
            let material_type = info.as_ref().map_or(-1, |i| i.material_type);
            let marked = if verdict && plain { "marked" } else if verdict { "not marked (not a plain surface)" } else { "not marked" };
            info!("soft sun: BSP {bsp} shader {name}: material type {material_type}, {marked}");
        }
        self.soft_sun_verdicts.insert(shader.datum, verdict);
        verdict && plain
    }

    /// A terrain surface (see [`Self::soft_sun_shader`]) with the BSP's own
    /// copy of its material, marked for Solarik (`soft_sun_materials`): the
    /// shared one may be an object's too, which is no terrain. None if its
    /// material isn't there to copy.
    fn soft_sun_surface(&mut self, solid: &SolidSurface, assets: &mut LevelAssets) -> Option<SolidSurface> {
        let standard = match self.soft_sun_copies.get(&solid.standard.id()) {
            Some(copy) => copy.clone(),
            None => {
                let material = assets.materials.get(&solid.standard)?.clone();
                let copy = assets.materials.add(material);
                self.soft_sun_copies.insert(solid.standard.id(), copy.clone());
                self.soft_sun_materials.push(copy.id());
                copy
            }
        };
        Some(SolidSurface { standard, ..solid.clone() })
    }

    /// A structure's surface: its transparent material for the camera (a
    /// transparent surface's, or the picture of a glowing card the rays
    /// alone see, `seen_as`) a copy marked the structure's, which its
    /// pipeline biases toward the camera (`crate::material`'s
    /// STRUCTURE_DEPTH_BIAS), one copy a material; the shared surface is
    /// left as it is for the objects that use the same shader. As it is
    /// with `HALO_RT_NO_STRUCTURE_DEPTH_BIAS=1`.
    fn structure_surface(&mut self, surface: Surface, assets: &mut LevelAssets) -> Surface {
        if !crate::material::structure_depth_bias() {
            return surface;
        }
        let mut biased = |material: &Handle<HaloTransparentMaterial>| -> Handle<HaloTransparentMaterial> {
            if let Some(copy) = self.structure_transparents.get(&material.id()) {
                return copy.clone();
            }
            let Some(mut copy) = assets.transparent_materials.get(material).cloned() else { return material.clone() };
            // (a sky's layer is no surface of the structure's)
            if copy.sky {
                return material.clone();
            }
            copy.structure = true;
            let copy = assets.transparent_materials.add(copy);
            self.structure_transparents.insert(material.id(), copy.clone());
            copy
        };
        match surface {
            Surface::Transparent(material) => Surface::Transparent(biased(&material)),
            Surface::Solid(mut solid) => {
                solid.seen_as = solid.seen_as.as_ref().map(&mut biased);
                Surface::Solid(solid)
            }
            other => other,
        }
    }

    /// The material for a shader, made once per shader and permutation.
    fn surface(
        &mut self,
        shader: TagRef,
        permutation: u16,
        assets: &mut LevelAssets,
    ) -> ShaderSurface {
        if let Some(surface) = self.surfaces.get(&(shader.datum, permutation)) {
            return surface.clone();
        }
        self.permutation = permutation;
        let info = match shader::shader_info(&self.cache, shader) {
            Ok(info) => info,
            Err(e) => {
                warn!("shader {:?}: {e}", shader.datum);
                None
            }
        };
        let surface = ShaderSurface {
            surface: self.make_surface(info.as_ref(), assets),
            uv_scale: info.as_ref().map_or([1.0, 1.0], |i| i.uv_scale),
        };
        if permutation != 0 {
            debug!("shader {} at permutation {permutation}", info.as_ref().map_or("-", |i| i.name.as_str()));
        }
        self.permutation = 0;
        self.surfaces.insert((shader.datum, permutation), surface.clone());
        surface
    }

    fn make_surface(&mut self, info: Option<&ShaderInfo>, assets: &mut LevelAssets) -> Option<Surface> {
        // (HALO_RT_SKIP_SHADERS, debugging: shaders whose names hold any of
        // these comma-separated words, not drawn)
        if let (Some(info), Ok(skip)) = (info, std::env::var("HALO_RT_SKIP_SHADERS"))
            && skip.split(',').any(|word| !word.is_empty() && info.name.contains(word))
        {
            return None;
        }
        let Some(info) = info else {
            let standard = assets.materials.add(StandardMaterial {
                base_color: Color::srgb(0.5, 0.5, 0.5),
                perceptual_roughness: 0.9,
                ..default()
            });
            return Some(Surface::Solid(SolidSurface { standard, raster: None, radiance: None, seen_radiance: None, light_gain: 1.0, seen_standard: None, unseen: false, seen_as: None, emitter_map: None }));
        };
        let base_color_texture = info
            .base_map
            .and_then(|r| r.datum)
            .and_then(|datum| self.textures.permuted(&self.cache, datum, self.permutation, true, assets.images));
        let radiance = Vec3::from(info.emitted_light) * info.emitted_power;
        let emits = info.emitted_power > 0.0 && radiance != Vec3::ZERO;
        // (or a glowing see-through surface's light: see GLOW_LIGHT)
        let glow = if emits { None } else { self.glow_radiance(info) };
        let (radiance, emits) = glow.map_or((radiance, emits), |glow| (glow, true));
        // (some restyled: see EMITTER_LOOKS)
        let radiance = emitter_look(&info.name).map_or(radiance, |(gain, tint)| {
            let tinted = tint.map_or(radiance, |tint| Vec3::from(tint) * radiance.dot(Vec3::new(0.2126, 0.7152, 0.0722)));
            tinted * gain
        });
        // (the grav lift's column, its light shared with its inside: see
        // GRAV_LIFT_INSIDE_SHARE)
        let radiance = radiance * emitter_front_share(&info.name);

        if info.shader_type.is_transparent() && !emits {
            if let Some(material) = self.glass_or_water_material(info, assets) {
                return Some(Surface::Blended(material));
            }
            return self.transparent_material(info, 0.0, false, assets).map(Surface::Transparent);
        }
        // (a transparent radiosity emitter's light in its card's own pattern:
        // see emitter_map)
        let card = emits && glow.is_none() && info.shader_type.is_transparent();
        let emitter_map = if card { self.emitter_map(info, assets) } else { None };
        // (a light card's light at its level's share, visible or hidden: see
        // CARD_LIGHT; before weigh_emitter_maps' gain, which multiplies it)
        let radiance = if card {
            let (cards, hidden_cards) = card_light(&self.stats.map_name);
            // (the card's map looked at only for a level with a share)
            let hidden = (cards != 1.0 || hidden_cards != 1.0) && self.hidden_card(info);
            let share = if hidden { hidden_cards } else { cards };
            if share != 1.0 && std::env::var_os("HALO_RT_GLOW_LOG").is_some() {
                info!("light card {}: {}, its light at {share}", info.name, if hidden { "hidden" } else { "visible" });
            }
            radiance * share
        } else {
            radiance
        };
        let self_illumination = info.self_illumination.and_then(|si| match si {
            shader::SelfIllumination::Model { multipurpose_map, color_upper, .. } => {
                let bake = crate::textures::Bake::ModelSelfIllumination {
                    base: info.base_map.and_then(|b| b.datum),
                    multipurpose: multipurpose_map.datum?,
                };
                Some((self.textures.baked(&self.cache, bake, self.permutation, assets.images)?, Vec3::from(color_upper)))
            }
            shader::SelfIllumination::Environment { map, primary, secondary, plasma } => {
                let bake = crate::textures::Bake::EnvironmentSelfIllumination {
                    base: info.base_map.and_then(|b| b.datum),
                    map: map.datum?,
                    colors: [primary, secondary, plasma].map(|c| c.map(f32::to_bits)),
                };
                Some((self.textures.baked(&self.cache, bake, self.permutation, assets.images)?, Vec3::ONE))
            }
        });
        let shine = self.shininess(info, assets);
        let material = StandardMaterial {
            base_color: if base_color_texture.is_some() || !emits {
                Color::linear_rgb(shine.paint, shine.paint, shine.paint)
            } else {
                Color::srgb(0.2, 0.2, 0.2)
            },
            base_color_texture: shine.base_color_texture.clone().or_else(|| base_color_texture.clone()),
            perceptual_roughness: shine.roughness,
            metallic: shine.metallic,
            metallic_roughness_texture: shine.texture,
            reflectance: shine.reflectance,
            // A surface that lit the lightmaps (radiosity emission) keeps that
            // as its brightness, the real light output; self-illumination
            // otherwise.
            emissive_texture: match &self_illumination {
                Some((texture, _)) => Some(texture.clone()),
                None if emits && info.shader_type == ShaderType::Environment => base_color_texture.clone(),
                None if emitter_map.is_some() => emitter_map.as_ref().map(|(_, image)| image.clone()),
                None => None,
            },
            ..default()
        };
        let radiance = match &self_illumination {
            _ if emits => Some(radiance),
            Some((_, color)) => Some(*color * SELF_ILLUMINATION_RADIANCE),
            None => None,
        };
        // the ray-traced surface gets the bump map too, where it tiles as the
        // base map does (StandardMaterial has one set of texture coordinates)
        let mut material = material;
        // Chief's visor: a gold mirror of what is round it (its base map is
        // black, which as a metal reflects nothing, with a reflection
        // painted on in grey)
        // the Elites' armour: a clear coat over it, where its reflection mask
        // says (the baked mask's red channel; skin and joints have none)
        // (tuning: `HALO_RT_ELITE_COLOR=r,g,b` paints the Elites' armour
        // its change colour, as the game does a live Elite, here where the
        // level's placements have none; `HALO_RT_CHIEF_COLOR` Chief's)
        if let Some(color) = painted(&info.name) && let Some(multipurpose) = info.multipurpose_map.and_then(|m| m.datum)
            && info.change_color.is_some()
        {
            let bake = crate::textures::Bake::ChangeColor { base: info.base_map.and_then(|b| b.datum), multipurpose, color };
            if let Some(texture) = self.textures.baked(&self.cache, bake, self.permutation, assets.images) {
                material.base_color_texture = Some(texture);
            }
        }
        if let Some((strength, roughness)) = clear_coat(&info.name) {
            material.clearcoat = strength;
            material.clearcoat_perceptual_roughness = roughness;
            material.clearcoat_texture = material.metallic_roughness_texture.clone();
            // (the eyes' all over)
            if human_eyes(&info.name) {
                material.clearcoat_texture = None;
            }
            // Chief's only on his armour plates: the multipurpose map's blue,
            // the change colour's mask (its red, the reflection mask, takes
            // in his black suit too), baked into the red the coat reads; the
            // Hunters' only on their worms, the same blue
            if (CHIEF_ARMOUR.iter().any(|name| info.name.eq_ignore_ascii_case(name)) || hunter_worms(&info.name))
                && let Some(multipurpose) = info.multipurpose_map.and_then(|m| m.datum)
            {
                let bake = crate::textures::Bake::MetallicRoughness { mask: multipurpose, channel: 2, unmasked: 0, roughness: 0, metallic: 0, cloth: None, curve: None, mirror: None };
                material.clearcoat_texture = self.textures.baked(&self.cache, bake, self.permutation, assets.images);
            }
        }
        let base_color_texture = if info.name.eq_ignore_ascii_case(VISOR_SHADER) {
            material.base_color = visor_color();
            material.base_color_texture = None;
            material.metallic = 1.0;
            material.perceptual_roughness = visor_roughness();
            material.metallic_roughness_texture = None;
            None
        } else {
            // (painted, when a tuning colour is)
            material.base_color_texture.clone()
        };
        // a model shader's cut-out (the game's alpha test, reference 0x7f, on
        // the base map's alpha: leaves, grilles) and its two sides; an
        // alpha-blended decal cut out the same way, its shape kept (a50's
        // doors' symbols, drawn opaque, were blue squares)
        if info.environment.is_none() && (info.alpha_tested || info.alpha_blended_decal) && base_color_texture.is_some() {
            material.alpha_mode = AlphaMode::Mask(0.5);
        }
        if info.two_sided {
            material.double_sided = true;
            material.cull_mode = None;
            // leaves let light through: Solarik's thin foliage, for a
            // two-sided cut-out of a plant (not a grille); deferred, which
            // Bevy's automatic choice isn't for transmission
            if material.alpha_mode == AlphaMode::Mask(0.5) && is_foliage(&info.name) {
                material.diffuse_transmission = FOLIAGE_TRANSMISSION;
                material.opaque_render_method = bevy::material::OpaqueRendererMethod::Deferred;
            }
        }
        if let Some(environment) = &info.environment {
            let base_size = info.base_map.and_then(|b| b.datum).and_then(|d| bitmap_size(&self.cache, d));
            if let Some((normal_map, scale)) = self.bump_map(info, environment, base_size, assets.images)
                && scale.abs_diff_eq(Vec2::ONE, 1e-3)
            {
                material.normal_map_texture = Some(normal_map);
            }
        }
        let raster = match (&info.environment, &base_color_texture) {
            (Some(environment), Some(base_map)) => {
                Some(self.environment_material(environment, base_map.clone(), &material, info, assets))
            }
            // (a model's detail map: the camera's; the rays keep the base)
            // (and the plain coats', with no detail, for its G-buffer flag:
            // the human eyes', the Hunters' worms'; and the sharp coats':
            // the Elites' armour)
            (None, Some(base_map)) if info.model_detail.is_some() || plain_coat(&info.name) || sharp_coat(&info.name) => {
                self.model_detail_material(base_map.clone(), &material, info, assets)
            }
            _ => None,
        };
        // an alpha-tested shader_environment's cut-out (the game's alpha
        // test on its bump map's alpha: grates, grilles) for the rays too,
        // their base colour's alpha at the bump map's tiling: they were
        // solid sheets, and no light came through them (play feedback)
        if let (Some(environment), true, Some(base)) = (&info.environment, info.alpha_tested, info.base_map.and_then(|b| b.datum))
            && let Some(map) = environment.bump_map
            && let Some(bump) = map.bitmap.datum
        {
            let rescale = match (environment.rescale_bump_map, bitmap_size(&self.cache, base), bitmap_size(&self.cache, bump)) {
                (true, Some(base), Some(bump)) => base / bump,
                _ => Vec2::ONE,
            };
            let scale = (rescale * map.scale).to_array().map(f32::to_bits);
            if let Some(texture) = self.textures.baked(&self.cache, crate::textures::Bake::CutOut { base, bump, scale }, self.permutation, assets.images) {
                material.base_color_texture = Some(texture);
                material.alpha_mode = AlphaMode::Mask(0.5);
            }
        }
        let unseen = info.shader_type.is_transparent();
        // (and the rays don't see it either: masked out everywhere, every
        // ray passes through it, so nothing reflects it and it shadows
        // nothing, while Solarik's light sampling still takes its emission,
        // which a mask doesn't scale)
        if unseen {
            material.base_color = material.base_color.with_alpha(0.0);
            material.alpha_mode = AlphaMode::Mask(0.5);
        }
        let seen_as = if unseen { self.transparent_material(info, 0.0, false, assets) } else { None };
        let light_gain = emitter_light_gain(&info.name);
        let seen_standard =
            (light_gain != 1.0 && raster.is_none() && radiance.is_some()).then(|| assets.materials.add(material.clone()));
        let standard = assets.materials.add(material);
        if pearl_coat(&info.name) && let Some(pearl) = assets.pearl_coats.as_deref_mut() {
            pearl.0.insert(standard.id());
        }
        if plain_coat(&info.name) && let Some(plain) = assets.plain_coats.as_deref_mut() {
            plain.0.insert(standard.id());
        }
        // (an animated self-illumination's emitter seen at least as bright as
        // the game's self-illumination: see seen_self_illumination)
        let seen_radiance = radiance
            .filter(|_| emits && raster.is_some() && seen_self_illumination() && animates(info) && faint_emitter(info))
            .map(|radiance| radiance.max(Vec3::splat(SELF_ILLUMINATION_RADIANCE)));
        Some(Surface::Solid(SolidSurface { standard, raster, radiance, seen_radiance, light_gain, seen_standard, unseen, seen_as, emitter_map: emitter_map.map(|(datum, _)| datum) }))
    }

    /// A `shader_model`'s camera material with its detail map (see
    /// `shader::ModelDetail` and `halo_environment.wesl`'s model mode), over
    /// `standard`; None if its detail map can't be had. A shader without one
    /// gets the neutral detail at no gain, which leaves its base map as it is
    /// (the plain coats', for their G-buffer flag).
    fn model_detail_material(
        &mut self,
        base_map: Handle<Image>,
        standard: &StandardMaterial,
        info: &ShaderInfo,
        assets: &mut LevelAssets,
    ) -> Option<Handle<HaloEnvironmentMaterial>> {
        let (detail, detail_map, gain) = match info.model_detail {
            Some(detail) => {
                let map = self.textures.permuted(&self.cache, detail.map.datum?, self.permutation, true, assets.images)?;
                (detail, map, model_detail_gain(&info.name))
            }
            None => {
                let none = halo_map::shader::ModelDetail { map: TagRef { group: 0, datum: None }, function: 0, mask: 0, scale: [1.0, 1.0] };
                (none, assets.neutral_detail.clone(), 0.0)
            }
        };
        // (the mask, read as it is stored)
        let multipurpose = info
            .multipurpose_map
            .and_then(|m| m.datum)
            .and_then(|datum| self.textures.permuted(&self.cache, datum, self.permutation, false, assets.images))
            .unwrap_or_else(|| assets.neutral_detail.clone());
        // (the mesh's texture coordinates are the base map's, already scaled by
        // the shader's map scale; the detail's scale is against the model's own)
        let scale = Vec2::from(detail.scale) / Vec2::from(info.uv_scale).max(Vec2::splat(1e-4));
        Some(assets.environment_materials.add(HaloEnvironmentMaterial {
            base: standard.clone(),
            extension: HaloEnvironment {
                params: HaloEnvironmentParams {
                    detail_scales: scale.extend(1.0).extend(1.0),
                    // (x: the detail's gain, see MODEL_DETAIL_GAINS)
                    micro_scale: Vec4::new(gain, 1.0, 1.0, 1.0),
                    modes: UVec4::new(
                        detail.mask as u32,
                        detail.function as u32,
                        0,
                        crate::material::MODEL_DETAIL
                            | if pearl_coat(&info.name) { crate::material::PEARL_COAT } else { 0 }
                            | if plain_coat(&info.name) { crate::material::PLAIN_COAT } else { 0 }
                            | if sharp_coat(&info.name) { crate::material::SHARP_COAT } else { 0 },
                    ),
                    ..default()
                },
                base_map,
                primary_detail_map: detail_map,
                secondary_detail_map: multipurpose,
                micro_detail_map: assets.neutral_detail.clone(),
                bump_map: assets.flat_normal.clone(),
                self_illumination_map: assets.flat_normal.clone(),
                periodic_tables: crate::material::PERIODIC_TABLES.get().cloned().unwrap_or_default(),
                sheen_cube: crate::material::neutral_cube(),
                lightmap: assets.flat_normal.clone(),
            },
        }))
    }

    /// A model part's triangles kept for its shadow through glass, where its
    /// transparent shader is a crystal's ([`SHADOW_CASTING_PANES`]) and
    /// [`needle_shadows`] is on; how its shader's first map's animation cuts
    /// it back, if it does (`PaneRetract`).
    fn pane_source(&self, shader: ShaderUse, mesh: &Mesh) -> Option<Arc<PaneSource>> {
        let tuned = needle_shadows()?;
        let tag = self.cache.tag(shader.datum).ok()?;
        let tint = SHADOW_CASTING_PANES.iter().find(|(name, _)| tag.name.eq_ignore_ascii_case(name)).map(|&(_, tint)| tint)?;
        let tint = tuned.unwrap_or(tint);
        let float3 = |attribute| match mesh.attribute(attribute) {
            Some(VertexAttributeValues::Float32x3(values)) => values.iter().map(|&v| Vec3::from(v)).collect(),
            _ => Vec::new(),
        };
        let uvs = match mesh.attribute(Mesh::ATTRIBUTE_UV_0) {
            Some(VertexAttributeValues::Float32x2(values)) => values.iter().map(|&v| Vec2::from(v)).collect(),
            _ => Vec::new(),
        };
        let tangents = match mesh.attribute(Mesh::ATTRIBUTE_TANGENT) {
            Some(VertexAttributeValues::Float32x4(values)) => values.iter().map(|&v| Vec4::from(v)).collect(),
            _ => Vec::new(),
        };
        let indices = match mesh.indices() {
            Some(Indices::U32(indices)) => indices.clone(),
            Some(Indices::U16(indices)) => indices.iter().map(|&i| i as u32).collect(),
            None => Vec::new(),
        };
        // (its first map's u offset by an object function, the map clamped
        // in u: what is past its first column shows)
        let info = shader::shader_info(&self.cache, TagRef { group: 0, datum: Some(shader.datum) }).ok().flatten();
        let map = info.as_ref().and_then(|info| info.transparent.as_ref()).and_then(|t| t.maps.first().cloned().flatten());
        let retract = map.and_then(|map| {
            let u = map.animation.u;
            let width = map.bitmap.datum.and_then(|datum| bitmap_size(&self.cache, datum)).map_or(128.0, |size| size.x.max(1.0));
            ((1..=4).contains(&u.source) && u.function == shader::PERIODIC_ONE).then(|| PaneRetract {
                function: u.source as usize - 1,
                scale: u.scale,
                cut: 1.0 / width,
            })
        });
        Some(Arc::new(PaneSource { tint, positions: float3(Mesh::ATTRIBUTE_POSITION), normals: float3(Mesh::ATTRIBUTE_NORMAL), uvs, tangents, indices, retract }))
    }

    /// A crystal part's shadow glass under its node (see [`ShadowPane`]),
    /// out of the rays' scene until [`update_shadow_panes`] puts it in.
    fn spawn_shadow_pane(&mut self, commands: &mut Commands, root: Entity, parent: Entity, model: &str, source: &Arc<PaneSource>, assets: &mut LevelAssets) {
        let Some(whole) = source.mesh(None) else { return };
        let [r, g, b] = source.tint;
        let material = self
            .shadow_pane_materials
            .entry(source.tint.map(f32::to_bits))
            .or_insert_with(|| {
                // (a smooth thin pane as the map's glass, plain glass's
                // reflectance: see glass_or_water_material)
                assets.materials.add(StandardMaterial {
                    base_color: Color::srgba(r, g, b, 1.0),
                    perceptual_roughness: 0.05,
                    reflectance: (PLAIN_GLASS_F0 / 0.16).sqrt(),
                    specular_transmission: 1.0,
                    alpha_mode: AlphaMode::Blend,
                    cull_mode: None,
                    double_sided: true,
                    ..default()
                })
            })
            .clone();
        let mesh = assets.meshes.add(whole);
        debug!("{model}: a crystal's shadow pane, cut back by {:?}", source.retract);
        commands.spawn((
            Name::new(format!("{model} (shadow pane)")),
            TracedMesh(mesh.clone()),
            MeshMaterial3d(material),
            Visibility::Inherited,
            Transform::default(),
            ChildOf(parent),
            ShadowPane { root, source: source.clone(), mesh, shown: None, empty: false },
        ));
    }

    /// Glass and water as smooth, thin panes: Halo draws them in several
    /// passes (tint, reflection, ripples); this keeps their colour as the
    /// tint of what is seen through them, and a reflection. Solarik's thin
    /// glass is a blended material with full specular transmission; its
    /// alpha is coverage (zero a hole), so a pane is fully covered and
    /// tinted, and reflects by Fresnel. A glass's diffuse map (grime and
    /// smudges, which Halo blends over it, lit) is Solarik's grime layer
    /// over the pane, its texture with the tint its colour. Its
    /// head-on reflection's strength (colour times alpha, added over the
    /// pane in Halo) raises its reflectance: half of it as the reflectance
    /// at normal incidence, from plain glass's up to 0.25. (b30's glass
    /// floor, a30's too: 0.75 of a pale blue, read 0.18.)
    fn glass_or_water_material(&mut self, info: &ShaderInfo, assets: &mut LevelAssets) -> Option<Handle<StandardMaterial>> {
        let texture = |map: Option<TagRef>, this: &mut Self, assets: &mut LevelAssets| {
            map.and_then(|m| m.datum).and_then(|d| this.textures.permuted(&this.cache, d, this.permutation, true, assets.images))
        };
        let material = if let Some(glass) = info.glass {
            let [r, g, b] = glass.tint;
            let layered = glass.tint_map.is_none() && glass.diffuse_map.and_then(|m| m.datum).is_some();
            let base_color_texture = texture(if layered { glass.diffuse_map } else { glass.tint_map }, self, assets);
            let [pr, pg, pb, pa] = glass.reflection_perpendicular;
            let head_on = (0.5 * pa * (0.2126 * pr + 0.7152 * pg + 0.0722 * pb)).clamp(PLAIN_GLASS_F0, 0.25);
            let material = StandardMaterial {
                base_color: Color::srgba(r, g, b, 1.0),
                base_color_texture,
                perceptual_roughness: 0.05,
                // (Solarik's thin glass: F0 = 0.16 reflectance squared)
                reflectance: (head_on / 0.16).sqrt(),
                specular_transmission: 1.0,
                alpha_mode: AlphaMode::Blend,
                cull_mode: None,
                double_sided: true,
                ..default()
            };
            (material, layered)
        } else {
            let water = info.water?;
            let [r, g, b, _] = water.perpendicular_tint;
            let material = assets.materials.add(StandardMaterial {
                base_color: Color::srgba(r, g, b, 1.0),
                perceptual_roughness: 0.08,
                reflectance: 0.5,
                specular_transmission: 1.0,
                alpha_mode: AlphaMode::Blend,
                cull_mode: None,
                double_sided: true,
                ..default()
            });
            // (its ripples, which Solarik bends the pane's normal by;
            // HALO_RT_NO_WATER_RIPPLES=1 leaves it flat)
            let (ripples, drifts, present) = crate::material::water_ripple_terms(&water);
            let present = present && !std::env::var("HALO_RT_NO_WATER_RIPPLES").is_ok_and(|v| v == "1");
            if present && let Some(registry) = assets.water_ripples.as_deref_mut() {
                let mut map = |index: usize| {
                    water
                        .ripple_maps
                        .and_then(|r| r.datum)
                        .filter(|_| index < water.ripple_count)
                        .and_then(|datum| self.textures.get(&self.cache, datum, water.ripples[index].map_index.max(0) as usize, false, assets.images))
                        .unwrap_or_else(|| assets.flat_normal.clone())
                };
                let maps = [map(0), map(1), map(2), map(3)];
                registry.0.insert(
                    material.id(),
                    bevy_solarik::water_ripples::WaterRipples {
                        maps,
                        scale: water.ripple_scale,
                        drift: crate::material::water_ripple_drift(&water),
                        ripples,
                        drifts,
                        levels: water.ripple_mipmap_levels.clamp(1, 4) as f32,
                        fade: water.ripple_mipmap_fade_factor,
                        lod_bias: water.ripple_mipmap_lod_bias,
                        size: crate::material::WATER_BUMPMAP_SIZE,
                    },
                );
            }
            return Some(material);
        };
        let (material, layered) = material;
        let material = assets.materials.add(material);
        if layered && let Some(registry) = assets.glass_grime.as_deref_mut() {
            registry.0.insert(material.id());
        }
        // (a bumped reflection, Halo's: its bump map as the pane's one still
        // ripple, which Solarik bends the pane's reflection by; b40's
        // circuits on the hallway glass. The game tiles it over the vertices'
        // coordinates (a model's times its base map scale, which its
        // vertices already carry) at its scale; the mesh's are already times
        // the shader's uv scale. HALO_RT_NO_GLASS_BUMP=1 leaves them flat)
        if let Some(glass) = info.glass.filter(shader::Glass::bumped_reflection)
            && !std::env::var("HALO_RT_NO_GLASS_BUMP").is_ok_and(|v| v == "1")
            && let Some(registry) = assets.water_ripples.as_deref_mut()
            && let Some(datum) = glass.reflection_bump_map.and_then(|m| m.datum)
            && let Some(map) = self.textures.permuted(&self.cache, datum, self.permutation, false, assets.images)
        {
            let scale = if glass.reflection_bump_map_scale == 0.0 { 1.0 } else { glass.reflection_bump_map_scale };
            let flat = || assets.flat_normal.clone();
            registry.0.insert(
                material.id(),
                bevy_solarik::water_ripples::WaterRipples {
                    maps: [map, flat(), flat(), flat()],
                    scale: scale / info.uv_scale[0].max(1e-4),
                    drift: Vec2::ZERO,
                    ripples: [Vec4::new(1.0, 0.0, 0.0, 1.0), Vec4::new(1.0, 0.0, 0.0, 0.0), Vec4::new(1.0, 0.0, 0.0, 0.0), Vec4::new(1.0, 0.0, 0.0, 0.0)],
                    drifts: [Vec2::ZERO; 4],
                    // (one level: water_ripple_normal never fades it)
                    levels: 1.0,
                    fade: 0.0,
                    lod_bias: 0.0,
                    size: bitmap_size(&self.cache, datum).map_or(crate::material::WATER_BUMPMAP_SIZE, |size| size.x),
                },
            );
        }
        Some(material)
    }

    /// A transparent chicago or generic shader's combiner material: its maps
    /// in stage order, their texture transforms, and Bevy's nearest blend
    /// mode to the shader's framebuffer blend function.
    /// (`sky`: a sky's layer, seen from inside, from both sides)
    fn transparent_material(
        &mut self,
        info: &ShaderInfo,
        depth_bias: f32,
        sky: bool,
        assets: &mut LevelAssets,
    ) -> Option<Handle<HaloTransparentMaterial>> {
        use shader::BlendFunction;
        if let Some(meter) = info.meter {
            return self.meter_material(info, meter, assets);
        }
        let transparent = info.transparent.as_ref()?;
        let shader_ref = TagRef { group: info.group, datum: Some(info.datum) };
        let program = match halo_map::combiner::program(&self.cache, shader_ref) {
            Ok(program) => program?,
            Err(e) => {
                warn!("shader {}: {e}", info.name);
                return None;
            }
        };
        let mut params = HaloCombinerParams::from_program(&program);
        let mut maps: [Handle<Image>; 4] = std::array::from_fn(|_| assets.neutral_detail.clone());
        let mut present = 0;
        // a cube map first stage (reflection, object or viewer centred): its
        // cube map, sampled by the direction its type takes (a10's command
        // displays: the screens, which its cube map holds)
        let mut cube = None;
        for (stage, slot) in transparent.maps.iter().enumerate().take(4) {
            if stage == 0 && transparent.first_map_type != 0 {
                if let Some(image) = slot.as_ref().and_then(|map| map.bitmap.datum).and_then(|datum| crate::material::cube_map_image(&self.cache, datum)) {
                    cube = Some(assets.images.add(image));
                    present |= 1;
                }
                continue;
            }
            let Some(map) = slot else { continue };
            let Some(image) = map.bitmap.datum.and_then(|d| self.textures.permuted(&self.cache, d, self.permutation, true, assets.images))
            else {
                continue;
            };
            maps[stage] = image;
            present |= 1 << stage;
        }
        let blend = match transparent.blend {
            BlendFunction::AlphaBlend => 0,
            BlendFunction::Multiply => 1,
            BlendFunction::DoubleMultiply => 2,
            BlendFunction::Add => 3,
            BlendFunction::Subtract => 4,
            BlendFunction::ComponentMin => 5,
            BlendFunction::ComponentMax => 6,
            BlendFunction::AlphaMultiplyAdd => 7,
        };
        // (a backed hologram's add, backed and raised where its pattern is:
        // BACKED_HOLOGRAMS)
        let hologram = if sky { None } else { backed_hologram(&info.name) };
        let blend = match hologram {
            Some(hologram) if hologram_blend(blend, hologram.share, hologram.gain) == 11 => {
                params.hologram = Vec4::new(hologram.share, hologram.gain, hologram.pattern[0], hologram.pattern[1]);
                11
            }
            _ => blend,
        };
        params.modes = UVec4::new(blend, present, transparent.flags as u32, transparent.fade_mode.clamp(0, 2) as u32);
        // (HALO_RT_TRANSPARENT_DEBUG=1: each in magenta, to see where they are)
        if std::env::var("HALO_RT_TRANSPARENT_DEBUG").is_ok_and(|v| v == "1") {
            params.fade.y = 1.0;
        }
        let [map0, map1, map2, map3] = maps;
        let mut material = HaloTransparentMaterial {
            params,
            map0,
            map1,
            map2,
            map3,
            alpha_mode: AlphaMode::Blend,
            depth_bias,
            blend: blend as u16,
            one_sided: !sky && transparent.flags & shader::TransparentInfo::TWO_SIDED == 0,
            decal: !sky && transparent.flags & shader::TransparentInfo::DECAL != 0,
            structure: false,
            sky,
            animation: Some(std::sync::Arc::new(transparent.clone())),
            object: None,
            numeric: None,
            meter: None,
            plasma: None,
            noise0: crate::material::neutral_volume(),
            noise1: crate::material::neutral_volume(),
            cube0: crate::material::neutral_cube(),
            fog: if sky { crate::fog::no_fog_layers() } else { crate::fog::fog_layers() },
            slot: crate::combiners::NO_SLOT,
            combiners: crate::combiners::combiners(),
        };
        if let Some(cube) = cube {
            material.cube0 = cube;
            material.params.fade.z = f32::from(transparent.first_map_type);
        }
        // a numeric counter's digit: its first map's every frame
        if transparent.flags & shader::TransparentInfo::NUMERIC != 0
            && let Some(Some(map)) = transparent.maps.first()
            && let Some(datum) = map.bitmap.datum
        {
            let count = halo_map::bitmap::bitmaps(&self.cache, datum).map_or(0, |b| b.len());
            let frames: Vec<_> =
                (0..count).filter_map(|index| self.textures.get(&self.cache, datum, index, true, assets.images)).collect();
            if frames.len() == count && count > 0 {
                material.numeric = Some(std::sync::Arc::new(crate::material::NumericCounter {
                    frames,
                    digit: self.permutation,
                    limit: transparent.numeric_counter_limit,
                }));
            }
        }
        // its maps' transforms (and stages' colours) as at the start; kept
        // for the animation only where they change
        let periodic = periodic_function;
        if let Some(params) = material.animate(None, None, 0.0, &periodic) {
            material.params = params;
        }
        if !transparent.animated() && !transparent.uses_object() {
            material.animation = None;
        }
        let handle = assets.transparent_materials.add(material);
        if transparent.flags & shader::TransparentInfo::IGNORE_EFFECT != 0 {
            self.ignores_effect.insert(handle.id());
        }
        Some(handle)
    }

    /// A plasma shader's material (a shield's energy, its object's modifier
    /// shader): its combiner program over its two noise maps; drawn from both
    /// sides, added by its alpha.
    pub fn plasma_material(&mut self, shader: TagRef, assets: &mut LevelAssets) -> Option<Handle<HaloTransparentMaterial>> {
        let info = shader::shader_info(&self.cache, shader).ok().flatten()?;
        let plasma = info.plasma?;
        let program = halo_map::combiner::plasma();
        let mut params = HaloCombinerParams::from_program(&program);
        let noise0 = plasma.noise[0].map.datum.and_then(|d| self.textures.volume(&self.cache, d, assets.images))?;
        let noise1 = plasma.noise[1].map.datum.and_then(|d| self.textures.volume(&self.cache, d, assets.images))?;
        params.modes = UVec4::new(10, 0, 1 << 9, 0);
        if std::env::var("HALO_RT_TRANSPARENT_DEBUG").is_ok_and(|v| v == "1") {
            params.fade.y = 1.0;
        }
        let mut material = HaloTransparentMaterial {
            params,
            map0: assets.neutral_detail.clone(),
            map1: assets.neutral_detail.clone(),
            map2: assets.neutral_detail.clone(),
            map3: assets.neutral_detail.clone(),
            noise0,
            noise1,
            cube0: crate::material::neutral_cube(),
            fog: crate::fog::fog_layers(),
            alpha_mode: AlphaMode::Blend,
            depth_bias: 0.0,
            blend: 10,
            one_sided: false,
            decal: false,
            structure: false,
            sky: false,
            animation: None,
            object: None,
            numeric: None,
            meter: None,
            plasma: Some(std::sync::Arc::new(plasma)),
            slot: crate::combiners::NO_SLOT,
            combiners: crate::combiners::combiners(),
        };
        if let Some(params) = material.animate(None, None, 0.0, &periodic_function) {
            material.params = params;
        }
        Some(assets.transparent_materials.add(material))
    }

    /// A meter's material: its combiner program, its constants (as for a
    /// full meter until its object's functions say), its blend by its tint
    /// mode.
    fn meter_material(
        &mut self,
        info: &ShaderInfo,
        meter: shader::MeterInfo,
        assets: &mut LevelAssets,
    ) -> Option<Handle<HaloTransparentMaterial>> {
        let program = halo_map::combiner::meter(meter.flags & shader::MeterInfo::FLASH_COLOR_IS_NEGATIVE != 0);
        let mut params = HaloCombinerParams::from_program(&program);
        let map = meter.map.datum.and_then(|d| self.textures.permuted(&self.cache, d, self.permutation, true, assets.images))?;
        let blend: u16 = if meter.flags & shader::MeterInfo::TINT_MODE_2 != 0 { 9 } else { 8 };
        // (alpha kill: a map texel of zero alpha isn't drawn)
        params.modes = UVec4::new(blend as u32, 1, 1 << 8, 0);
        if std::env::var("HALO_RT_TRANSPARENT_DEBUG").is_ok_and(|v| v == "1") {
            params.fade.y = 1.0;
        }
        let mut material = HaloTransparentMaterial {
            params,
            map0: map,
            map1: assets.neutral_detail.clone(),
            map2: assets.neutral_detail.clone(),
            map3: assets.neutral_detail.clone(),
            alpha_mode: AlphaMode::Blend,
            depth_bias: 0.0,
            blend,
            one_sided: meter.flags & shader::MeterInfo::TWO_SIDED == 0,
            decal: false,
            structure: false,
            sky: false,
            animation: None,
            object: None,
            numeric: None,
            meter: Some(std::sync::Arc::new(meter)),
            plasma: None,
            noise0: crate::material::neutral_volume(),
            noise1: crate::material::neutral_volume(),
            cube0: crate::material::neutral_cube(),
            fog: crate::fog::fog_layers(),
            slot: crate::combiners::NO_SLOT,
            combiners: crate::combiners::combiners(),
        };
        let periodic = periodic_function;
        if let Some(params) = material.animate(None, None, 0.0, &periodic) {
            material.params = params;
        }
        let _ = info;
        Some(assets.transparent_materials.add(material))
    }

    /// Roughness and metalness from Halo's reflection settings. Halo has no
    /// roughness: a surface reflects its cube map, scaled by a brightness and
    /// a specular mask. Brighter reflections become smoother and more metallic
    /// surfaces; the mask (when the shader has one) becomes a texture.
    fn shininess(&mut self, info: &ShaderInfo, assets: &mut LevelAssets) -> Shininess {
        self.shininess_mirrored(info, None, assets)
    }

    /// [`Self::shininess`], with `mirror` (a perceptual roughness) the
    /// multipurpose map's change-colour mask (its blue) made a bare metal of
    /// that roughness in the texture: a gold Elite's plates
    /// ([`gold_elite_mirror`]). Only through a mask's texture: None of it
    /// where the shader's reflection has no mask.
    fn shininess_mirrored(&mut self, info: &ShaderInfo, mirror: Option<f32>, assets: &mut LevelAssets) -> Shininess {
        use crate::textures::{Bake, MATTE_ROUGHNESS};
        use shader::SpecularMask;
        let matte = Shininess { roughness: MATTE_ROUGHNESS, metallic: 0.0, reflectance: MATTE_REFLECTANCE, texture: None, base_color_texture: None, paint: 1.0 };
        let Some(reflection) = info.reflection.filter(|_| !self.matte) else { return matte };
        let r = reflection.perpendicular_brightness.max(reflection.parallel_brightness).clamp(0.0, 1.0);
        if r < 0.02 || reflection.cube_map.is_none() {
            return matte;
        }
        // Models (armour, weapons, vehicles) gloss the most: Halo gives them
        // a bright cube map whatever lies round them; here they reflect the
        // level itself, near mirror-like, tinted by their colour where their
        // mask says (metallic, which the mask scales; reflectance is the
        // whole material's, and raised it hazed the matte parts like dust).
        let model = info.shader_type == ShaderType::Model;
        let roughness = if model { 0.4 - 0.34 * r.sqrt() } else { 0.8 - 0.65 * r.sqrt() };
        let metallic = if model { 0.9 * r } else { 0.5 * r };
        // (some duller still)
        let mut shine = MODEL_SHINE.iter().find(|(path, _)| model && info.name.starts_with(path)).map_or(1.0, |&(_, shine)| shine);
        // (some painted, not bare metal: their gloss is a dielectric's sheen)
        let mut metal = MODEL_METAL.iter().find(|(path, _)| model && info.name.starts_with(path)).map_or(1.0, |&(_, metal)| metal);
        // (and their sheen and paint: see MODEL_SHEEN)
        let (mut sheen, mut paint) = MODEL_SHEEN.iter().find(|(path, _)| model && info.name.starts_with(path)).map_or((1.0, 1.0), |&(_, v)| (v[0], v[1]));
        // (tuning: `HALO_RT_MODEL_TUNE=<shader path prefix>=shine,metal[,sheen,paint];...`)
        if let Ok(text) = std::env::var("HALO_RT_MODEL_TUNE") {
            for entry in text.split(';') {
                let Some((prefix, values)) = entry.split_once('=') else { continue };
                if !model || prefix.is_empty() || !info.name.starts_with(prefix) {
                    continue;
                }
                let mut values = values.split(',').map(|v| v.trim().parse::<f32>().ok());
                if let Some(Some(value)) = values.next() {
                    shine = value;
                }
                if let Some(Some(value)) = values.next() {
                    metal = value;
                }
                if let Some(Some(value)) = values.next() {
                    sheen = value;
                }
                if let Some(Some(value)) = values.next() {
                    paint = value;
                }
            }
        }
        // (tuning: `HALO_RT_ELITE_SHINE` for the coated Elite armour beneath its coat)
        if elite_armour(&info.name) {
            if let Some(value) = std::env::var("HALO_RT_ELITE_SHINE").ok().and_then(|v| v.parse().ok()) {
                shine = value;
            }
        }
        let dull = |roughness: f32| roughness + (DULL_ROUGHNESS.max(roughness) - roughness) * (1.0 - shine);
        let (roughness, metallic) = (dull(roughness), metallic * shine * metal);
        // a dim reflection's sheen, between matte and a plastic's (see
        // MODEL_UNMASKED_ROUGHNESS)
        let gloss = if model { r * r } else { 1.0 };
        let reflectance = MATTE_REFLECTANCE + (0.5 - MATTE_REFLECTANCE) * gloss * sheen;
        // a human weapon's metal finish, where Halo gives it a bright
        // reflection (not the AR's rubber grip)
        if let Some(finish) = gunmetal(&info.name).filter(|_| model && r >= 0.5)
            && let (Some(base), Some(mask)) = (info.base_map.and_then(|b| b.datum), info.multipurpose_map.and_then(|m| m.datum))
            && reflection.mask == SpecularMask::MultipurposeRed
        {
            let mut bake = |color| self.textures.baked(&self.cache, Bake::Gunmetal { base, mask, color, finish: finish.bits() }, self.permutation, assets.images);
            if let (Some(base_color_texture), Some(texture)) = (bake(true), bake(false)) {
                return Shininess { roughness: 1.0, metallic: 1.0, reflectance: 0.5, texture: Some(texture), base_color_texture: Some(base_color_texture), paint: 1.0 };
            }
        }
        let mask = match reflection.mask {
            // an alpha-tested base map's alpha is its cut-out, not a mask
            SpecularMask::BaseAlpha if !info.alpha_tested => info.base_map.and_then(|b| b.datum).map(|d| (d, 3)),
            SpecularMask::MultipurposeRed => info.multipurpose_map.and_then(|m| m.datum).map(|d| (d, 0)),
            _ => None,
        };
        // Halo's mask dims a reflection, never blurs it: a model's unmasked
        // parts stay semi-glossy (fading them to matte while partly metallic
        // left Covenant crates looking dusty).
        let unmasked = if model { dull(MATTE_ROUGHNESS + (MODEL_UNMASKED_ROUGHNESS - MATTE_ROUGHNESS) * gloss) } else { MATTE_ROUGHNESS };
        // the mask reshaped to bring out its pattern (see MASK_CURVES)
        // (tuning: `HALO_RT_MASK_CURVE=<shader path prefix>=power,gain;...`)
        let curve = || {
            let tuned = std::env::var("HALO_RT_MASK_CURVE").ok().and_then(|text| {
                text.split(';').find_map(|entry| {
                    let (prefix, values) = entry.split_once('=')?;
                    let (power, gain) = values.split_once(',')?;
                    (!prefix.is_empty() && info.name.starts_with(prefix))
                        .then(|| Some([power.trim().parse::<f32>().ok()?, gain.trim().parse::<f32>().ok()?]))?
                })
            });
            tuned
                .or_else(|| MASK_CURVES.iter().find(|(path, _)| model && info.name.starts_with(path)).map(|&(_, curve)| curve))
                .map(|curve| curve.map(f32::to_bits))
        };
        // a Hunter's armour a bare metal all over, its flesh as it was
        // (hunter_metal)
        if mirror.is_none() && let Some((hunter, base)) = self.hunter_metal_for(info) {
            // (the flesh's roughness as the mask's bake gives it, where the
            // reflection's mask is the multipurpose map's red; without, its
            // flat roughness)
            let multipurpose = info.multipurpose_map.and_then(|m| m.datum);
            let red = reflection.mask == SpecularMask::MultipurposeRed && multipurpose.is_some();
            let flesh = if red { [unmasked, roughness] } else { [roughness, roughness] };
            let params = crate::textures::HunterMetalParams {
                worms: hunter_worms(&info.name),
                flesh: flesh.map(f32::to_bits),
                curve: if red { curve() } else { None },
                armour: [hunter.roughness, hunter.lift, hunter.polish].map(f32::to_bits),
                tint: hunter.tint,
                change: None,
            };
            let mut bake = |color| self.textures.baked(&self.cache, Bake::HunterMetal { base, multipurpose, color, params }, self.permutation, assets.images);
            if let (Some(base_color_texture), Some(texture)) = (bake(true), bake(false)) {
                return Shininess { roughness: 1.0, metallic: 1.0, reflectance: 0.5, texture: Some(texture), base_color_texture: Some(base_color_texture), paint: 1.0 };
            }
        }
        let texture = mask.and_then(|(mask, channel)| {
            let curve = curve();
            let bake = Bake::MetallicRoughness {
                curve,
                mask,
                channel,
                unmasked: unmasked.to_bits(),
                roughness: roughness.to_bits(),
                metallic: metallic.to_bits(),
                // Chief's suit, outside his plates (the multipurpose map's
                // blue, the change colour's mask): cloth, not his armour's
                // gloss (his belt, joints and gloves)
                cloth: (channel == 0 && CHIEF_ARMOUR.iter().any(|name| info.name.eq_ignore_ascii_case(name))).then_some((2, CHIEF_SUIT_ROUGHNESS.to_bits())),
                // a gold Elite's plates (the change colour's mask) a bare
                // mirror metal (gold_elite_mirror)
                mirror: mirror.map(|roughness| (2, roughness.to_bits())),
            };
            self.textures.baked(&self.cache, bake, self.permutation, assets.images)
        });
        match texture {
            // the texture holds the values; the factors multiply them
            Some(texture) => Shininess { roughness: 1.0, metallic: 1.0, reflectance, texture: Some(texture), base_color_texture: None, paint },
            None => Shininess { roughness, metallic, reflectance, texture: None, base_color_texture: None, paint },
        }
    }

    /// A Hunter's shader that [`hunter_metal`] makes a bare metal (with its
    /// settings and the base map's datum): a model's reflective shader under
    /// `characters\hunter\shaders\` with a base map, the switch on, the level
    /// not drawn matte. As [`Self::shininess_mirrored`] decides it, so
    /// [`Self::coloured_surface`] keeps the lifted colour too.
    fn hunter_metal_for(&self, info: &ShaderInfo) -> Option<(HunterMetal, u32)> {
        if self.matte || info.shader_type != ShaderType::Model || !hunter_shader(&info.name) {
            return None;
        }
        let reflection = info.reflection?;
        let r = reflection.perpendicular_brightness.max(reflection.parallel_brightness).clamp(0.0, 1.0);
        if r < 0.02 || reflection.cube_map.is_none() {
            return None;
        }
        Some((hunter_metal()?, info.base_map.and_then(|b| b.datum)?))
    }

    /// A `shader_environment`'s camera material: its detail layers over
    /// `standard` (see `halo_environment.wesl`).
    fn environment_material(
        &mut self,
        environment: &shader::EnvironmentDiffuse,
        base_map: Handle<Image>,
        standard: &StandardMaterial,
        info: &ShaderInfo,
        assets: &mut LevelAssets,
    ) -> Handle<HaloEnvironmentMaterial> {
        use shader::{DetailFunction, EnvironmentType};
        let base_size = info.base_map.and_then(|b| b.datum).and_then(|d| bitmap_size(&self.cache, d));
        let mut layer = |map: Option<shader::DetailMap>| -> (Handle<Image>, Vec2) {
            let Some(map) = map else { return (assets.neutral_detail.clone(), Vec2::ONE) };
            let Some(datum) = map.bitmap.datum else { return (assets.neutral_detail.clone(), Vec2::ONE) };
            let image = self.textures.permuted(&self.cache, datum, self.permutation, true, assets.images);
            // rescaled detail maps repeat relative to the base map's size
            let rescale = match (environment.rescale_detail_maps, base_size, bitmap_size(&self.cache, datum)) {
                (true, Some(base), Some(detail)) => base / detail,
                _ => Vec2::ONE,
            };
            (image.unwrap_or_else(|| assets.neutral_detail.clone()), rescale * map.scale)
        };
        let (primary, primary_scale) = layer(environment.primary_detail);
        let (secondary, secondary_scale) = layer(environment.secondary_detail);
        let (micro, micro_scale) = layer(environment.micro_detail);
        let bump = self.bump_map(info, environment, base_size, assets.images);
        let has_bump = bump.is_some();
        let mut flags = 0;
        if bump.is_some() {
            flags |= crate::material::ENVIRONMENT_HAS_BUMP_MAP;
        }
        if info.alpha_tested && bump.is_some() {
            flags |= crate::material::ENVIRONMENT_ALPHA_TESTED;
        }
        let (bump_map, bump_scale) = bump.unwrap_or((assets.flat_normal.clone(), Vec2::ONE));
        let function = |f: DetailFunction| match f {
            DetailFunction::DoubleBiasedMultiply => 0,
            DetailFunction::Multiply => 1,
            DetailFunction::DoubleBiasedAdd => 2,
        };
        // the self-illumination and textures as they animate
        let mut params = HaloEnvironmentParams::default();
        let mut self_illumination_map = assets.flat_normal.clone();
        if let (Some(animation), Some(shader::SelfIllumination::Environment { map, .. })) =
            (info.self_illumination_animation, info.self_illumination)
            && let Some(image) = map.datum.and_then(|datum| self.textures.permuted(&self.cache, datum, self.permutation, false, assets.images))
        {
            self_illumination_map = image;
            flags |= crate::material::ENVIRONMENT_ANIMATED_ILLUMINATION;
            for channel in 0..3 {
                params.illumination_on[channel] = Vec3::from(animation.on_colors[channel]).extend(0.0);
                params.illumination_off[channel] = Vec3::from(animation.off_colors[channel]).extend(0.0);
            }
            let [primary, secondary, plasma] = animation.functions.map(|f| f.max(0) as u32);
            params.illumination_functions = UVec4::new(primary, secondary, plasma, 0);
            params.illumination_periods = Vec3::from(animation.periods).extend(1.0);
            params.illumination_phases = Vec3::from(animation.phases).extend(0.0);
            let band = halo_map::combiner::environment_plasma_band(crate::material::PLASMA_BAND_SAMPLES);
            for (index, samples) in band.chunks(4).enumerate() {
                params.plasma_band[index] = Vec4::from_slice(samples);
            }
        }
        if !glow_ratio_old() {
            flags |= crate::material::ENVIRONMENT_GLOW_GAMMA;
        }
        if let Some(animation) = info.texture_animation {
            flags |= crate::material::ENVIRONMENT_TEXTURE_ANIMATION;
            params.texture_functions = UVec4::new(animation.functions[0].max(0) as u32, animation.functions[1].max(0) as u32, 0, 0);
            params.texture_animation = Vec4::new(animation.periods[0], animation.periods[1], animation.scales[0], animation.scales[1]);
        }
        // the game's reflection pass, as a sheen over the camera's picture
        // (see sheen)
        let mut sheen_cube = crate::material::neutral_cube();
        if let Some(reflection) = info.environment_reflection.filter(|_| !self.matte)
            && reflection.perpendicular_brightness.max(reflection.parallel_brightness) > 0.0
            && let Some(gain) = sheen(&info.name)
            && let Some(datum) = reflection.cube_map.and_then(|c| c.datum)
            && let Some(cube) = self
                .sheen_cubes
                .entry(datum)
                .or_insert_with(|| crate::material::cube_map_image(&self.cache, datum).map(|image| assets.images.add(image)))
                .clone()
        {
            sheen_cube = cube;
            flags |= crate::material::ENVIRONMENT_SHEEN;
            // (the game's bumped types draw flat without a bump map, or with
            // one that is the specular mask)
            let mask = reflection.bump_map_is_specular_mask && has_bump;
            if matches!(reflection.kind, 0 | 2) && has_bump && !reflection.bump_map_is_specular_mask {
                flags |= crate::material::SHEEN_BUMPED | crate::material::SHEEN_FORWARD;
            } else if !has_bump {
                flags |= crate::material::SHEEN_FORWARD;
            }
            if mask {
                flags |= crate::material::SHEEN_BUMP_MASK;
            }
            let unit = |c: [f32; 3]| Vec3::from(c).clamp(Vec3::ZERO, Vec3::ONE);
            params.sheen_perpendicular = unit(reflection.perpendicular_color).extend(reflection.perpendicular_brightness.clamp(0.0, 1.0));
            params.sheen_parallel = unit(reflection.parallel_color).extend(reflection.parallel_brightness.clamp(0.0, 1.0));
            params.sheen = Vec4::new(sheen_units(), gain, if sheen_linear() { 1.0 } else { 0.0 }, reflection.lightmap_brightness_scale);
        }
        // the game's specular mask as a satin, tinted gloss (see gloss)
        if let Some(reflection) = info.environment_reflection.filter(|_| !self.matte)
            && let Some((strength, roughness)) = gloss(&info.name)
        {
            let weight = gloss_weight(&reflection);
            if weight > 0.0 {
                let shape = gloss_shape();
                flags |= crate::material::ENVIRONMENT_GLOSS;
                if reflection.bump_map_is_specular_mask && has_bump {
                    flags |= crate::material::SHEEN_BUMP_MASK;
                }
                params.gloss = Vec4::new(strength * weight, roughness, shape[1], shape[2]);
                params.gloss_tint = gloss_tint(reflection.perpendicular_color).extend(shape[3]);
                if let Some(threshold) = gloss_view() {
                    // (the view in place of the sheen: its params carry the
                    // emissive's units and the threshold)
                    flags |= crate::material::GLOSS_VIEW;
                    flags &= !crate::material::ENVIRONMENT_SHEEN;
                    params.sheen.x = sheen_units();
                    params.sheen.y = threshold;
                }
            }
        }
        let mut base = standard.clone();
        if flags & crate::material::ENVIRONMENT_ALPHA_TESTED != 0 {
            base.alpha_mode = AlphaMode::Mask(0.5);
        }
        assets.environment_materials.add(HaloEnvironmentMaterial {
            base,
            extension: HaloEnvironment {
                params: HaloEnvironmentParams {
                    detail_scales: primary_scale.extend(secondary_scale.x).extend(secondary_scale.y),
                    micro_scale: micro_scale.extend(bump_scale.x).extend(bump_scale.y),
                    modes: UVec4::new(
                        // (1 blended, 2 blended base specular)
                        match environment.kind {
                            EnvironmentType::Normal => 0,
                            EnvironmentType::Blended => 1,
                            EnvironmentType::BlendedBaseSpecular => 2,
                        },
                        function(environment.detail_function),
                        function(environment.micro_detail_function),
                        flags,
                    ),
                    ..params
                },
                base_map,
                primary_detail_map: primary,
                secondary_detail_map: secondary,
                micro_detail_map: micro,
                bump_map,
                self_illumination_map,
                periodic_tables: crate::material::PERIODIC_TABLES.get().cloned().unwrap_or_default(),
                sheen_cube,
                lightmap: assets.flat_normal.clone(),
            },
        })
    }

    /// An environment shader's bump map as a linear normal map, and how many
    /// times it repeats across the base map; or the one drawn in its place
    /// ([`BUMP_OVERRIDES`]), except where the shader's bump map is more than
    /// a normal map (its alpha the cut-out, its colour the specular mask).
    fn bump_map(
        &mut self,
        info: &ShaderInfo,
        environment: &shader::EnvironmentDiffuse,
        base_size: Option<Vec2>,
        images: &mut Assets<Image>,
    ) -> Option<(Handle<Image>, Vec2)> {
        if let Some(over) = bump_override(&info.name, bump_override_setting()) {
            if info.alpha_tested || info.environment_reflection.is_some_and(|r| r.bump_map_is_specular_mask) {
                warn!("bump override: {}: its bump map is its cut-out or its specular mask too; the game's own kept", info.name);
            } else {
                let (source, extension) = match &over.source {
                    BumpSource::Embedded(_) => ("the built-in map".to_string(), "png".to_string()),
                    BumpSource::File(path) => {
                        (path.display().to_string(), path.extension().map_or(String::new(), |e| e.to_string_lossy().to_ascii_lowercase()))
                    }
                };
                let bytes = || match over.source {
                    BumpSource::Embedded(bytes) => Ok(bytes.into()),
                    BumpSource::File(path) => std::fs::read(path).map(Into::into),
                };
                let shape = (over.scale, over.strength, over.flip_green);
                if let Some(image) = self.textures.normal_override(&info.name, &source, &extension, bytes, shape, images) {
                    return Some((image, Vec2::from(over.scale)));
                }
            }
        }
        let map = environment.bump_map?;
        let datum = map.bitmap.datum?;
        let image = self.textures.permuted(&self.cache, datum, self.permutation, false, images)?;
        let rescale = match (environment.rescale_bump_map, base_size, bitmap_size(&self.cache, datum)) {
            (true, Some(base), Some(bump)) => base / bump,
            _ => Vec2::ONE,
        };
        Some((image, rescale * map.scale))
    }
}

/// A normal map drawn in place of an environment shader's own bump map.
struct BumpOverride {
    /// The shader's name (lowercase).
    shader: &'static str,
    /// The image file, a tangent-space normal map as a PNG.
    png: &'static [u8],
    /// How many times it repeats over the base map.
    scale: [f32; 2],
    /// A factor on its slopes (`crate::textures`' `shaped_normal_map`).
    strength: f32,
    /// Whether its green is turned over: the game's bump maps' green is the
    /// slope down the texture (along the binormal, the base map's v; Direct3D's
    /// convention), OpenGL's up it.
    flip_green: bool,
}

/// The normal maps drawn in place of the game's bump maps, by shader.
///
/// b30's cliffs: the user's own, made from their base map (21 December 2026:
/// "I've created this cliff normal map, is it possible to use it for the
/// silent cartography cliff bump maps?"), in register with it at 1 x 1 (its
/// red and green correlate with the base's brightness gradients at no
/// offset, and at no flip or turn), where the game's is a30's rock, 12 x 3.
/// Its green is up the texture (its two channels are one relief's slopes
/// only so: d red / dv against d green / du correlate at -0.5, and at +0.75
/// to +0.98 on the game's), so it is flipped. The strength 3: at 1 its mean
/// tilt is 3 degrees to the game's map's 14, too flat to read; 3 gives 9,
/// and leaves the generator's own bend from the top to the bottom and its 8
/// bits' steps small. In play 3 was "a bit blotchy" on both levels (the user,
/// 22 December 2026: the relief's broad slopes turn whole patches from a
/// grazing sun), so both take 1.5; 3 is the old.
///
/// b40's canyon walls: the user's too (22 December 2026: "can we add this
/// bump map to assault on the control room cliffs"), in register with their
/// base map at 1 x 1 in the same way, its green up the texture as well (its
/// two channels correlate at -0.68, the game's at +0.90); the game's is a
/// fine grain at 3 x 3. At 1.5 its mean tilt is 5 degrees (10 at 3),
/// the game's 9. c40's canyons draw the same shader and take it too.
///
/// `HALO_RT_BUMP_OVERRIDE=0` the game's own bump maps (the old);
/// `"<shader name>=<image path>[,<scale x>,<scale y>[,<strength>[,<flip
/// green 0|1>]]]"` (several separated by `;`) a file in place of the table's
/// or for another shader, the values left out the table's for its shaders
/// and `1,1,1,0` for others; no path, the table's map with other values.
const BUMP_OVERRIDES: [BumpOverride; 2] = [
    BumpOverride {
        shader: "levels\\b30\\shaders\\cliffs",
        png: include_bytes!("../assets/overrides/b30_cliffs_normal.png"),
        scale: [1.0, 1.0],
        strength: 1.5,
        flip_green: true,
    },
    BumpOverride {
        shader: "levels\\b40\\shaders\\b40_cliff_wall",
        png: include_bytes!("../assets/overrides/b40_cliff_wall_normal.png"),
        scale: [1.0, 1.0],
        strength: 1.5,
        flip_green: true,
    },
];

/// Where an overriding normal map comes from.
#[derive(Clone, Debug, PartialEq)]
enum BumpSource {
    Embedded(&'static [u8]),
    File(std::path::PathBuf),
}

/// The normal map a shader takes in place of its bump map.
#[derive(Clone, Debug, PartialEq)]
struct ChosenBump {
    source: BumpSource,
    scale: [f32; 2],
    strength: f32,
    flip_green: bool,
}

/// An entry of `HALO_RT_BUMP_OVERRIDE`: what it gives, by shader
/// (lowercase).
#[derive(Clone, Debug, Default, PartialEq)]
struct BumpOverrideEntry {
    shader: String,
    path: Option<std::path::PathBuf>,
    scale: Option<[f32; 2]>,
    strength: Option<f32>,
    flip_green: Option<bool>,
}

/// `HALO_RT_BUMP_OVERRIDE` read: None for `0` (no overrides at all), else
/// its entries over [`BUMP_OVERRIDES`].
fn parse_bump_overrides(text: Option<&str>) -> Option<Vec<BumpOverrideEntry>> {
    let text = text.unwrap_or_default().trim();
    if text == "0" {
        return None;
    }
    let entries = text.split(';').map(str::trim).filter(|entry| !entry.is_empty() && *entry != "1");
    Some(
        entries
            .filter_map(|entry| {
                let parsed = parse_bump_override(entry);
                if parsed.is_none() {
                    warn!("HALO_RT_BUMP_OVERRIDE: {entry}: not <shader>=<path>[,<scale x>,<scale y>[,<strength>[,<flip green 0|1>]]]; left out");
                }
                parsed
            })
            .collect(),
    )
}

/// One entry of `HALO_RT_BUMP_OVERRIDE` (a path can't have a comma or a
/// semicolon in it); None if it isn't one.
fn parse_bump_override(entry: &str) -> Option<BumpOverrideEntry> {
    let (shader, values) = entry.split_once('=')?;
    let shader = shader.trim().to_ascii_lowercase();
    let mut values = values.split(',').map(str::trim);
    let path = values.next().filter(|path| !path.is_empty()).map(Into::into);
    let values: Vec<&str> = values.collect();
    let number = |index: usize| values.get(index).map(|v| v.parse::<f32>().ok().filter(|v| v.is_finite())).unwrap_or(Some(0.0));
    let (x, y, strength) = (number(0)?, number(1)?, number(2)?);
    let flip = match values.get(3) {
        None => None,
        Some(&"0") => Some(false),
        Some(&"1") => Some(true),
        Some(_) => return None,
    };
    let given = values.len();
    let sound = !shader.is_empty() && given != 1 && given <= 4 && (given < 2 || (x > 0.0 && y > 0.0)) && strength >= 0.0;
    sound.then(|| BumpOverrideEntry {
        shader,
        path,
        scale: (given >= 2).then_some([x, y]),
        strength: (given >= 3).then_some(strength),
        flip_green: flip,
    })
}

/// `HALO_RT_BUMP_OVERRIDE`'s entries (see [`BUMP_OVERRIDES`]). Read once.
fn bump_override_setting() -> Option<&'static [BumpOverrideEntry]> {
    static SETTING: std::sync::LazyLock<Option<Vec<BumpOverrideEntry>>> =
        std::sync::LazyLock::new(|| parse_bump_overrides(std::env::var("HALO_RT_BUMP_OVERRIDE").ok().as_deref()));
    SETTING.as_deref()
}

/// The normal map `shader` takes in place of its bump map: the setting's
/// last entry for it, over [`BUMP_OVERRIDES`]'s; None for its own.
fn bump_override(shader: &str, setting: Option<&[BumpOverrideEntry]>) -> Option<ChosenBump> {
    let entry = setting?.iter().rev().find(|e| e.shader.eq_ignore_ascii_case(shader));
    let row = BUMP_OVERRIDES.iter().find(|row| row.shader.eq_ignore_ascii_case(shader));
    let source = match (entry.and_then(|e| e.path.clone()), row) {
        (Some(path), _) => BumpSource::File(path),
        (None, Some(row)) => BumpSource::Embedded(row.png),
        (None, None) => return None,
    };
    Some(ChosenBump {
        source,
        scale: entry.and_then(|e| e.scale).or(row.map(|r| r.scale)).unwrap_or([1.0, 1.0]),
        strength: entry.and_then(|e| e.strength).or(row.map(|r| r.strength)).unwrap_or(1.0),
        flip_green: entry.and_then(|e| e.flip_green).or(row.map(|r| r.flip_green)).unwrap_or(false),
    })
}

/// StandardMaterial roughness and metalness for a Halo shader.
/// The Elites' armour shaders, which get a clear coat.
const ELITE_ARMOUR: [&str; 6] = [
    "characters\\elite\\shaders\\elite arms",
    "characters\\elite\\shaders\\elite head",
    "characters\\elite\\shaders\\elite heada",
    "characters\\elite\\shaders\\elite legs",
    "characters\\elite\\shaders\\elite legsa",
    "characters\\elite\\shaders\\elite torso",
];
const ELITE_SPECIAL_ARMOUR: &str = "characters\\elite\\elite_special\\shaders\\elite special body";
/// The coat's strength and perceptual roughness (the G-buffer keeps the
/// roughness in thirtieths up to 0.5). A plain coat added little over the
/// Elites' near-mirror metal; as Solarik's thin film (main.rs's `THIN_FILM`)
/// it plays teal and violet over it, as their painted cube maps' swirls do in
/// Halo. (A duller base shows it more: `HALO_RT_ELITE_SHINE=0.4`.)
const ELITE_COAT: (f32, f32) = (1.0, 0.1);

fn elite_armour(shader: &str) -> bool {
    ELITE_ARMOUR.iter().chain([&ELITE_SPECIAL_ARMOUR]).any(|name| shader.eq_ignore_ascii_case(name))
}

/// Chief's armour shaders (his own and his first-person arms').
const CHIEF_ARMOUR: [&str; 2] = ["characters\\cyborg\\shaders\\armor", "characters\\cyborg\\fp\\shaders\\armor hands"];
/// Chief's black suit's roughness (his belt, joints and gloves: the parts of
/// his armour shader outside the change colour's mask), a fabric's.
const CHIEF_SUIT_ROUGHNESS: f32 = 0.85;
/// Chief's armour's coat (strength, perceptual roughness), on his armour
/// plates alone, as strong as the Elites'.
const CHIEF_COAT: (f32, f32) = (1.0, 0.1);

/// The Covenant vehicles' and turrets' shaders (their paths' starts), which
/// get the Elites' coat on their reflection mask's painted panels; not their
/// glowing parts or burned wrecks. `HALO_RT_COVENANT_COAT=strength,roughness`
/// overrides it (0 none).
const COVENANT_VEHICLES: [&str; 5] = [
    "vehicles\\banshee\\",
    "vehicles\\ghost\\",
    "vehicles\\wraith\\",
    "vehicles\\c_dropship\\",
    "vehicles\\c gun turret\\",
];

fn covenant_vehicle(shader: &str) -> bool {
    let shader = shader.to_ascii_lowercase();
    COVENANT_VEHICLES.iter().any(|path| shader.starts_with(path))
        && !["self illuminated", "burned", "destroyed"].iter().any(|part| shader.contains(part))
}

/// Keyes' eye shader (`captain_eyes`: his eyes are meshes of their own),
/// which gets a plain clear coat, a wet eye's gloss
/// (`HALO_RT_EYE_COAT=strength,roughness`, 0 none). The marines' and
/// Johnson's (`eyes_<name>`) have none: their eyes are flat planes, and the
/// coat's reflection lay across them strangely (play feedback).
fn human_eyes(shader: &str) -> bool {
    let shader = shader.to_ascii_lowercase();
    shader.starts_with("characters\\captain") && shader.rsplit('\\').next().is_some_and(|name| name.contains("eyes"))
}
/// The eyes' coat: full strength, near a mirror (the G-buffer's thirtieths:
/// 2/30).
const EYE_COAT: (f32, f32) = (1.0, 0.067);

/// The Hunters' torso shader, whose orange (the multipurpose map's blue: the
/// worm colony showing between its plates, and the spines on its back) gets
/// a plain clear coat, wet (play feedback; `HALO_RT_HUNTER_COAT=strength,
/// roughness`, 0 none).
fn hunter_worms(shader: &str) -> bool {
    shader.eq_ignore_ascii_case("characters\\hunter\\shaders\\hunter torso")
}
/// The worms' coat: full strength, near a mirror (4/30).
const HUNTER_COAT: (f32, f32) = (1.0, 0.133);

/// Whether a shader is one of the Hunters' (their torso, arms and legs,
/// head, shield and fuel rod gun): `characters\hunter\shaders\`.
fn hunter_shader(shader: &str) -> bool {
    const PREFIX: &str = "characters\\hunter\\shaders\\";
    shader.len() >= PREFIX.len() && shader.is_char_boundary(PREFIX.len()) && shader[..PREFIX.len()].eq_ignore_ascii_case(PREFIX)
}

/// The Hunters' armour: a shiny bare metal all over, no coat. The user in
/// December 2026: "the hunters look like play dough ... lets make their
/// armor shiny and metallic, no coating though." Their shaders' reflection
/// mask (the multipurpose map's red) is nearly empty (means 10 to 53 of
/// 255), marking only worn edges, so nearly all of the armour took the
/// unmasked values, a dielectric at roughness about 0.6. No mask channel
/// separates the armour from the worms' flesh, so the base map's colour
/// does (`textures::hunter_armour_amount`: the flesh a saturated orange or
/// brown; on the torso the multipurpose map's blue, the worms' coat mask,
/// flesh too): the armour is metal at [`HUNTER_METAL_ROUGHNESS`], its worn
/// edges (the red mask) at [`HUNTER_METAL_POLISH`] of that, and its colour,
/// the base map's (very dark: means sRGB 23 to 60, as a metal a black
/// mirror), lifted so its mean grey is [`HUNTER_METAL_LIFT`], hue and
/// pattern kept (`Bake::HunterMetal`), for the rays and the camera alike;
/// reflectance 0.5. The flesh keeps its roughness, a dielectric, and the
/// worms their coat; [`MODEL_SHINE`]'s and [`MODEL_METAL`]'s Hunter entries
/// are the old path's (the flesh's roughness is still theirs).
/// `HALO_RT_HUNTER_METAL=0` the old (the dulled, mostly unmasked dielectric);
/// `=<roughness>[,<lift 0 to 255>[,<polish>[,r,g,b]]]` tunes for a run (an
/// sRGB colour, 0 to 1 each, in place of the base map's hue). Read once.
fn hunter_metal() -> Option<HunterMetal> {
    static METAL: std::sync::LazyLock<Option<HunterMetal>> =
        std::sync::LazyLock::new(|| {
            let text = std::env::var("HALO_RT_HUNTER_METAL").ok();
            let metal = parse_hunter_metal(text.as_deref());
            if let Some(text) = text.filter(|t| metal.is_none() && t.trim().parse::<f32>() != Ok(0.0)) {
                warn!("HALO_RT_HUNTER_METAL={text}: expected 0, or roughness[,lift[,polish[,r,g,b]]]; the old look");
            }
            metal
        });
    *METAL
}

/// See [`hunter_metal`].
#[derive(Clone, Copy, Debug, PartialEq)]
struct HunterMetal {
    /// The armour's perceptual roughness.
    roughness: f32,
    /// The armour colour's mean grey, sRGB 0 to 255.
    lift: f32,
    /// The share of the roughness the worn edges (the red mask) keep.
    polish: f32,
    /// The armour's colour (8-bit sRGB) in place of the base map's hue.
    tint: Option<[u8; 3]>,
}

/// The armour's perceptual roughness (a first guess, to be settled by eye).
const HUNTER_METAL_ROUGHNESS: f32 = 0.28;
/// The armour colour's mean grey (sRGB) (a first guess).
const HUNTER_METAL_LIFT: f32 = 140.0;
/// The worn edges' share of the armour's roughness (a first guess).
const HUNTER_METAL_POLISH: f32 = 0.6;

/// [`hunter_metal`]'s variable: unset the defaults, `0` none (also anything
/// that doesn't parse), `<roughness>`, `<roughness>,<lift>`,
/// `<roughness>,<lift>,<polish>` or `<roughness>,<lift>,<polish>,r,g,b`. The
/// roughness is clamped to 0.03 to 1, the lift to 0 to 255, the polish to 0
/// to 1 and a colour's channels to 0 to 1.
fn parse_hunter_metal(text: Option<&str>) -> Option<HunterMetal> {
    let default = HunterMetal { roughness: HUNTER_METAL_ROUGHNESS, lift: HUNTER_METAL_LIFT, polish: HUNTER_METAL_POLISH, tint: None };
    let Some(text) = text else { return Some(default) };
    let values: Vec<f32> = text.split(',').map(|v| v.trim().parse::<f32>().ok().filter(|v| v.is_finite())).collect::<Option<_>>()?;
    let roughness = values.first().copied().filter(|&r| r > 0.0)?.clamp(0.03, 1.0);
    let lift = values.get(1).map_or(HUNTER_METAL_LIFT, |l| l.clamp(0.0, 255.0));
    let polish = values.get(2).map_or(HUNTER_METAL_POLISH, |p| p.clamp(0.0, 1.0));
    let tint = match values[..] {
        [_] | [_, _] | [_, _, _] => None,
        [_, _, _, r, g, b] => Some([r, g, b].map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8)),
        _ => return None,
    };
    Some(HunterMetal { roughness, lift, polish, tint })
}

/// Whether a shader's coat is plain (no thin film): the human eyes', the
/// Hunters' worms'.
fn plain_coat(shader: &str) -> bool {
    human_eyes(shader) || hunter_worms(shader)
}

/// Whether a shader's coat is Solarik's pearl film (its second thin film,
/// main.rs's `PEARL_FILM`): Chief's armour.
fn pearl_coat(shader: &str) -> bool {
    CHIEF_ARMOUR.iter().any(|name| shader.eq_ignore_ascii_case(name))
}

/// Whether a shader's coat is a thin film whose lobe takes Solarik's sharp
/// rule for very smooth lobes (the G-buffer's two coat bits both,
/// `crate::material::SHARP_COAT`): the Elites' armour, with its coat (not
/// the Covenant vehicles', which share its numbers, nor Chief's, whose
/// armour went chrome with it). The user on 18 November 2026: "apply the
/// sharp reflections to elite coatings without affecting chief's".
/// `HALO_RT_ELITE_SHARP_COAT=0` the old (the coat's lobe as any other's).
/// Read once.
fn sharp_coat(shader: &str) -> bool {
    static OFF: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| std::env::var("HALO_RT_ELITE_SHARP_COAT").is_ok_and(|v| v.trim() == "0"));
    !*OFF && elite_armour(shader) && clear_coat(shader).is_some()
}

/// The sheen's gain where nothing else is asked: the game's strength (a
/// reflection pass of 1, a white cube map texel at full brightness, as
/// bright as a white self-illumination of 1). With the lightmap's mask
/// ([`sheen_lightmap`]) it leaves dark rooms dark (b30's dim hall +2%,
/// a10's bridge wall +12%, a sunlit b30 wall +1%, bluer); 0.5 was chosen
/// before the mask, when it was an unlit haze.
const SHEEN_GAIN: f32 = 1.0;

/// The game's environment reflection pass as a sheen over the camera's
/// picture (`halo_environment.wesl`): the shader's cube map, looked up along
/// the view reflected about its (bumped) surface, tinted between its specular
/// colours and scaled between its reflection brightnesses by how squarely the
/// camera faces it, masked by its specular mask, added to its emissive in
/// the camera's G-buffer (the rays' scene keeps its materials as they were;
/// the reflections the rays trace are the real ones). A cube map looked up
/// by the view reads as light thrown back at the viewer wherever they stand:
/// the user on 13 December 2026, "The pillar of autumn should be a bit
/// shiny. It actually has a sort of retroreflector look", and "Forerunner
/// structures and walls have a sort of blue sheen to them when they're
/// reflecting white highlights in the original" (the Forerunner shaders'
/// perpendicular colours are blue-cyan, and where the tint is low only a
/// highlight's eighth power survives, so white highlights keep a blue halo).
/// The game adds it to its frame in gamma space; here it is what that adds
/// over what the game's frame held (the surface's colour times its
/// lightmap), in linear light, masked by the lightmap as the game masks it
/// ([`sheen_lightmap`]; without it, over the colour lit at 1, and see
/// [`sheen_linear`]).
/// `HALO_RT_SHEEN=0` the old (none, and no cube map bound), a number the gain
/// ([`SHEEN_GAIN`] unset); `HALO_RT_SHEEN_TUNE=<shader path prefix>=<gain>;...`
/// a gain by shader (0 none). None for no sheen. Read once.
///
/// Its scope: by default only the Pillar of Autumn's exterior hull
/// ([`SHEEN_SCOPE`]), the user's word of 13 December 2026 ("keep the cubemap
/// sheen on at least for the exterior hull of the autumn"), everything else
/// left to the traced reflections ([`gloss`]). `HALO_RT_SHEEN=all` every
/// environment shader with a reflection (the sheen as first built),
/// `all,<gain>` with a gain; a number the gain of the shaders in scope; a
/// `HALO_RT_SHEEN_TUNE` entry overrides the scope for its prefix (a gain
/// above 0 brings a shader in).
fn sheen(shader: &str) -> Option<f32> {
    static SETTING: std::sync::LazyLock<(bool, f32)> = std::sync::LazyLock::new(|| parse_sheen(std::env::var("HALO_RT_SHEEN").ok().as_deref()));
    static TUNE: std::sync::LazyLock<Vec<(String, f32)>> = std::sync::LazyLock::new(|| parse_prefix_table(std::env::var("HALO_RT_SHEEN_TUNE").ok().as_deref()));
    sheen_gain(shader, *SETTING, &TUNE)
}

/// [`sheen`]'s gain for a shader under a setting (everywhere, gain) and the
/// tuning table.
fn sheen_gain(shader: &str, (everywhere, gain): (bool, f32), tune: &[(String, f32)]) -> Option<f32> {
    let shader = shader.to_ascii_lowercase();
    let scoped = everywhere || SHEEN_SCOPE.iter().any(|prefix| shader.starts_with(prefix));
    let gain = match tuned(&shader, tune) {
        Some(gain) => gain,
        None if scoped => gain,
        None => 0.0,
    };
    (gain > 0.0).then_some(gain)
}

/// `HALO_RT_SHEEN`: unset the scope at [`SHEEN_GAIN`], `all` (or `all,<gain>`)
/// everywhere, a number the scope's gain (0 none).
fn parse_sheen(value: Option<&str>) -> (bool, f32) {
    let Some(value) = value.map(|v| v.trim().to_ascii_lowercase()) else { return (false, SHEEN_GAIN) };
    let number = |text: &str| text.trim().parse::<f32>().ok().filter(|g| g.is_finite() && *g >= 0.0);
    if let Some(rest) = value.strip_prefix("all") {
        let gain = rest.strip_prefix(',').and_then(number).unwrap_or(SHEEN_GAIN);
        return (true, gain);
    }
    (false, number(&value).unwrap_or(SHEEN_GAIN))
}

/// A `<shader path prefix>=<value>;...` table (prefixes lowercased).
fn parse_prefix_table(text: Option<&str>) -> Vec<(String, f32)> {
    text.map(|text| {
        text.split(';')
            .filter_map(|entry| {
                let (prefix, value) = entry.split_once('=')?;
                Some((prefix.trim().to_ascii_lowercase(), value.trim().parse().ok()?))
            })
            .filter(|(prefix, value): &(String, f32)| !prefix.is_empty() && value.is_finite() && *value >= 0.0)
            .collect()
    })
    .unwrap_or_default()
}

/// The value of the longest prefix in a table that a (lowercased) shader
/// path starts with.
fn tuned(shader: &str, table: &[(String, f32)]) -> Option<f32> {
    table.iter().filter(|(prefix, _)| shader.starts_with(prefix.as_str())).max_by_key(|(prefix, _)| prefix.len()).map(|&(_, value)| value)
}

/// The sheen's default scope ([`sheen`]), shader path prefixes (lowercase):
/// the Pillar of Autumn's exterior hull. a10's hull round the ship
/// (`scenery\vehicles\poa\shaders\poa-a` to `-d`, `-tile`, `-marathon`,
/// `-registry`; BSP 7, the opening cutscene's flight), d40's crashed hull
/// (the same shaders' `burnt` copies, BSP 8), and the hull plating
/// `levels\a10\shaders\poaa` (a10's BSP 1 outside the bridge, up to 47
/// units ahead and 40 up; BSPs 2, 3, 4 and 6, 1262 triangles at BSP 4's
/// -66,47,2 beside hazard lights alone) and its `poaa-burnt` copy (d40's
/// BSPs 0, 1 and 7). All are BSP `shader_environment`s.
/// (`levels\d40\shaders\d40_poaa`, the same plating on the walls of d40's
/// Warthog run, is not in it: those are walls inside the ship.)
const SHEEN_SCOPE: [&str; 2] = ["scenery\\vehicles\\poa\\", "levels\\a10\\shaders\\poaa"];

/// The gloss's strength where nothing else is asked (see [`gloss`]).
const GLOSS_STRENGTH: f32 = 1.5;
/// The perceptual roughness a full gloss reaches: a satin, just above
/// Solarik's specular reuse threshold (`SOLARIK_SPECULAR_REUSE_ROUGHNESS`,
/// 0.30 in roughness, 0.548 perceptual), so a glossed wall's reflection is
/// still taken from the diffuse GI's reuse, not traced on its own path: at
/// 0.35 b30's hall wall with a light cost 1.25 ms more in specular indirect
/// lighting (0.70 to 1.95 ms; 1.3 ms in all) and a10's corridor 0.7 ms in
/// all, at 0.45 b30's 0.6 ms, at 0.56 nothing, the light's highlight broader and a fifth
/// fainter (13 December 2026). Far above the sharp rule
/// (`SOLARIK_SPECULAR_SHARP_ROUGHNESS`, 0.16 perceptual). A surface already
/// smoother keeps its own. `HALO_RT_GLOSS_SHAPE=0.35` the sharper.
const GLOSS_ROUGHNESS: f32 = 0.56;
/// The metallic a full gloss reaches (a surface already more metallic keeps
/// its own): enough for the tint to colour the reflection. Only on a greyish
/// base (scaled by how grey it is, and capped where the diffuse's colour
/// could not be kept under it): a coloured metal's reflection, which Solarik
/// takes from the diffuse layer per channel, greyed and dimmed a10's yellow
/// console keys; a coloured base turns a smoother dielectric alone, and the
/// tint ([`GLOSS_TINT`]) leaves it too.
const GLOSS_METALLIC: f32 = 0.4;
/// How far a full gloss filters the base colour by the tint (the tint at a
/// luminance of 1, so a grey base keeps its luminance and a white tint
/// changes nothing; the diffuse's brightness kept against the added
/// metallic). Replacing the hue instead greyed a10's yellow console keys
/// under the stations' white tints.
const GLOSS_TINT: f32 = 0.4;
/// The power the saturated mask is raised to (under 1 a faint mask reaches
/// further toward the full gloss).
const GLOSS_POWER: f32 = 1.0;

/// The gloss: the game's specular mask (the base and detail maps' alphas by
/// the shader's type, times the micro detail's alpha, and the bump map's
/// colour where it is the mask: the same mask as the sheen's, in
/// `halo_environment.wesl`), scaled by the shader's weight
/// ([`gloss_weight`]) and this strength, saturated, moves the camera's
/// material from what it was (`Self::shininess`) toward a satin
/// ([`GLOSS_ROUGHNESS`]), partly metallic ([`GLOSS_METALLIC`]) surface whose
/// base colour is filtered by the shader's specular view-perpendicular
/// colour ([`GLOSS_TINT`]), so the real lights' highlights and the traced
/// reflections come back tinted, as the game's specular light pass tints a
/// dynamic light's highlight by that colour (rasterizer_xbox_environment.c),
/// where the cube map's sheen faked it. Solarik's G-buffer has no coloured
/// specular: a metal's reflection takes its base colour, so the tint is had
/// through the base colour, the diffuse's brightness kept; where the mask
/// is 0 nothing changes (where it is high the diffuse takes the tint as much
/// as the reflection does). Only the camera's
/// G-buffer: the rays' hits read the shader's `StandardMaterial` (its base
/// map and the base alpha's baked roughness and metallic, one set of
/// texture coordinates), so a glossed wall seen in a reflection or met by a
/// bounce is as it was. (In the shipped maps the detail maps carry no alpha:
/// the mask is the base map's alpha, as the baked one.) The user on 13
/// December 2026: "lets explore refining materials", with the sheen kept on
/// the Autumn's hull alone ([`SHEEN_SCOPE`]). `HALO_RT_GLOSS=0` the old (the
/// material as it was), a number the strength ([`GLOSS_STRENGTH`] unset);
/// `HALO_RT_GLOSS_TUNE=<shader path prefix>=<strength>[,<roughness>];...` a
/// strength (0 none) and a perceptual roughness by shader, over the table
/// ([`GLOSS_SHAPES`], [`gloss_for`]); the build before the Autumn's sharper
/// interior is `levels\a10\shaders\=1.5,0.56;levels\d40\shaders\=1.5,0.56`.
/// `HALO_RT_GLOSS_SHAPE=<roughness>,<metallic>,<tint>,<power>` the full
/// gloss's values for a run (the roughness for the shaders the table leaves
/// at the default); `HALO_RT_GLOSS_VIEW=1` the gloss shown ([`gloss_view`]).
/// Returns (strength, roughness); None for no gloss. Read once.
fn gloss(shader: &str) -> Option<(f32, f32)> {
    static STRENGTH: std::sync::LazyLock<f32> = std::sync::LazyLock::new(|| {
        std::env::var("HALO_RT_GLOSS").ok().and_then(|v| v.trim().parse::<f32>().ok()).filter(|g| g.is_finite() && *g >= 0.0).unwrap_or(GLOSS_STRENGTH)
    });
    static TUNE: std::sync::LazyLock<Vec<GlossTune>> = std::sync::LazyLock::new(|| parse_gloss_tune(std::env::var("HALO_RT_GLOSS_TUNE").ok().as_deref()));
    gloss_for(shader, *STRENGTH, gloss_shape()[0], &TUNE)
}

/// A `HALO_RT_GLOSS_TUNE` entry: a shader path prefix (lowercase), its
/// strength and, if given, its roughness.
type GlossTune = (String, f32, Option<f32>);

/// `HALO_RT_GLOSS_TUNE=<prefix>=<strength>[,<roughness>];...` (a roughness
/// clamped to 0.05 to 1).
fn parse_gloss_tune(text: Option<&str>) -> Vec<GlossTune> {
    let Some(text) = text else { return Vec::new() };
    text.split(';')
        .filter_map(|entry| {
            let (prefix, values) = entry.split_once('=')?;
            let prefix = prefix.trim().to_ascii_lowercase();
            let mut values = values.split(',').map(|v| v.trim().parse::<f32>().ok().filter(|v| v.is_finite() && *v >= 0.0));
            let strength = values.next()??;
            let roughness = values.next().flatten().map(|r| r.clamp(0.05, 1.0));
            (!prefix.is_empty()).then_some((prefix, strength, roughness))
        })
        .collect()
}

/// The gloss's (strength, roughness) for a shader: a `HALO_RT_GLOSS_TUNE`
/// entry (its longest matching prefix) first, its roughness the table's when
/// it gives none; else [`GLOSS_SHAPES`] (its longest matching prefix: the
/// strength times its factor, its roughness); else the strength and the
/// default roughness. None for no gloss (a strength of 0).
fn gloss_for(shader: &str, strength: f32, roughness: f32, tune: &[GlossTune]) -> Option<(f32, f32)> {
    let shader = shader.to_ascii_lowercase();
    let shape = GLOSS_SHAPES.iter().filter(|(prefix, ..)| shader.starts_with(prefix)).max_by_key(|(prefix, ..)| prefix.len());
    let (mut strength, mut roughness) = match shape {
        Some((_, factor, shaped)) => (strength * factor.unwrap_or(1.0), shaped.unwrap_or(roughness)),
        None => (strength, roughness),
    };
    if let Some((_, tuned, tuned_roughness)) = tune.iter().filter(|(prefix, ..)| shader.starts_with(prefix.as_str())).max_by_key(|(prefix, ..)| prefix.len()) {
        strength = *tuned;
        roughness = tuned_roughness.unwrap_or(roughness);
    }
    (strength > 0.0).then_some((strength, roughness))
}

/// The Autumn's interior's sharper gloss: its perceptual roughness (the user
/// on 13 December 2026, after playing the gloss at 0.56: "lets try sharper
/// for the autumn interior materials"). Its steel's weight (0.59) at the
/// default strength left the mask short of the full gloss everywhere (0.0%
/// of a10's bridge wall's glossed pixels reached it, `HALO_RT_GLOSS_VIEW=0.95`),
/// so the roughness hardly mattered; with the strength by
/// [`AUTUMN_GLOSS_STRENGTH`] (2.5) 33% of the wall's, 13% of the bridge's and
/// 16% of the corridor's reach it. 0.40 against 0.45 and 0.35: the bridge
/// floor's lamps' reflections and a light's highlight on its wall plain to
/// see, the step to 0.35 small for its cost.
const AUTUMN_GLOSS_ROUGHNESS: f32 = 0.40;
/// The Autumn's interior's strength, a factor on the default's (1.5 to 2.5).
const AUTUMN_GLOSS_STRENGTH: f32 = 2.5 / GLOSS_STRENGTH;

/// The gloss by shader path prefix (lowercase; the longest that matches):
/// a factor on the strength (None 1) and a roughness (None the default,
/// [`GLOSS_ROUGHNESS`]). The Pillar of Autumn's interior: a10's shaders and
/// d40's own (its ship's corridors, the Warthog run's walls; d40 uses a10's
/// too) at [`AUTUMN_GLOSS_ROUGHNESS`]; not the hull plating (`poaa`,
/// `poaa-burnt`: [`SHEEN_SCOPE`]), a10's Covenant boarding craft (`c board`)
/// or d40's ground and water.
const GLOSS_SHAPES: [(&str, Option<f32>, Option<f32>); 6] = [
    ("levels\\a10\\shaders\\", Some(AUTUMN_GLOSS_STRENGTH), Some(AUTUMN_GLOSS_ROUGHNESS)),
    ("levels\\a10\\shaders\\poaa", None, None),
    ("levels\\a10\\shaders\\c board", None, None),
    ("levels\\d40\\shaders\\", Some(AUTUMN_GLOSS_STRENGTH), Some(AUTUMN_GLOSS_ROUGHNESS)),
    ("levels\\d40\\shaders\\d40_terrain", None, None),
    ("levels\\d40\\shaders\\d40_water", None, None),
];

/// A shader's gloss weight: its specular brightness (the game's specular
/// light pass's scale) times the square root of its brighter reflection
/// brightness (the strength of its reflection pass), each clamped to 0 to
/// 1: 1 for the Autumn's hull, 0.59 for its steel walls (0.35), 0.67 for
/// b30's `metal flat generic` (0.45); 0 for a shader with neither.
fn gloss_weight(reflection: &shader::EnvironmentReflection) -> f32 {
    let brightness = reflection.perpendicular_brightness.max(reflection.parallel_brightness).clamp(0.0, 1.0);
    reflection.specular_brightness.clamp(0.0, 1.0) * brightness.sqrt()
}

/// The gloss's full roughness, metallic and tint (`HALO_RT_GLOSS_SHAPE`,
/// [`GLOSS_ROUGHNESS`], [`GLOSS_METALLIC`], [`GLOSS_TINT`] unset). Read once.
fn gloss_shape() -> [f32; 4] {
    static SHAPE: std::sync::LazyLock<[f32; 4]> = std::sync::LazyLock::new(|| {
        let mut shape = [GLOSS_ROUGHNESS, GLOSS_METALLIC, GLOSS_TINT, GLOSS_POWER];
        if let Ok(text) = std::env::var("HALO_RT_GLOSS_SHAPE") {
            for (index, value) in text.split(',').take(4).enumerate() {
                if let Ok(value) = value.trim().parse::<f32>() && value.is_finite() {
                    shape[index] = if index == 3 { value.clamp(0.1, 4.0) } else { value.clamp(0.0, 1.0) };
                }
            }
        }
        shape
    });
    *SHAPE
}

/// The gloss's view (`HALO_RT_GLOSS_VIEW=1`): each glossed surface black,
/// its gloss (the saturated mask, 0 to 1) shown as its emissive, as bright
/// as a white self-illumination at 1; for finding where it reaches. A value
/// under 1 a threshold: white where the gloss reaches it, a tenth of the
/// gloss elsewhere (the share of a surface that reaches its full gloss). The
/// sheen is left out of the view. Read once.
fn gloss_view() -> Option<f32> {
    static VIEW: std::sync::LazyLock<Option<f32>> = std::sync::LazyLock::new(|| {
        let value = std::env::var("HALO_RT_GLOSS_VIEW").ok()?.trim().parse::<f32>().ok()?;
        (value > 0.0 && value <= 1.0).then_some(value)
    });
    *VIEW
}

/// The gloss's tint: a specular colour (the game's, in its gamma space) in
/// linear light at a luminance of 1; white for a black one.
fn gloss_tint(color: [f32; 3]) -> Vec3 {
    let linear = Vec3::from(color).clamp(Vec3::ZERO, Vec3::ONE).powf(2.2);
    let luminance = linear.dot(Vec3::new(0.2126, 0.7152, 0.0722));
    if luminance < 1e-4 { Vec3::ONE } else { linear / luminance }
}

/// The sheen as the term alone in linear light (`HALO_RT_SHEEN_LINEAR=1`),
/// not what the game's gamma-space addition adds over the surface's colour
/// lit at 1: a dim term is its 2.2th power alone, so the panels' faint
/// reflections all but vanished (a10's bridge wall: +0.5% at a gain of 1,
/// +5% at 16). Read once.
fn sheen_linear() -> bool {
    static LINEAR: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| std::env::var("HALO_RT_SHEEN_LINEAR").is_ok_and(|v| v.trim() == "1"));
    *LINEAR
}

/// The sheen's units, the emissive of a white self-illumination of 1
/// ([`SELF_ILLUMINATION_RADIANCE`] times the emissive scale and the level's
/// lamps), as `main.rs`'s `apply_lighting` last set them (f32 bits).
static SHEEN_UNITS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

fn sheen_units() -> f32 {
    match SHEEN_UNITS.load(std::sync::atomic::Ordering::Relaxed) {
        0 => SELF_ILLUMINATION_RADIANCE * 400.0,
        bits => f32::from_bits(bits),
    }
}

/// Sets the sheen's units (see [`sheen_units`]) on every environment material
/// with a sheen, and for those made later.
pub fn update_sheen_units(emissive_scale: f32, materials: &mut Assets<HaloEnvironmentMaterial>) {
    let units = SELF_ILLUMINATION_RADIANCE * emissive_scale;
    SHEEN_UNITS.store(units.to_bits(), std::sync::atomic::Ordering::Relaxed);
    let stale: Vec<_> = materials
        .iter()
        .filter(|(_, m)| m.extension.params.modes.w & crate::material::ENVIRONMENT_SHEEN != 0 && m.extension.params.sheen.x != units)
        .map(|(id, _)| id)
        .collect();
    for id in stale {
        if let Some(mut material) = materials.get_mut(id) {
            material.extension.params.sheen.x = units;
        }
    }
}

/// The animated self-illumination of environment shaders (a10's bridge
/// stations, its monitors, the flickering lights) as the game's lightmap
/// pass gives it: its sum saturated, as the game's combiners saturate it
/// (the bake of the emissive already was), and the ratio of the animated to
/// the baked taken to linear light, the bake being the base map times the
/// self-illumination in gamma space; before, a station screen's plasma band
/// (the scanline sweeping it each second) lifted it 2.8 times over the rest,
/// where the game lifts it 5.8 times. The user on 13 December 2026: "the
/// monitors on the pillar of autumn bridge have a scanline effect in the
/// original game that is not present in the port". `HALO_RT_GLOW_RATIO_GAMMA=0`
/// the old (the ratio unsaturated, in gamma space). Read once.
fn glow_ratio_old() -> bool {
    static OLD: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| std::env::var("HALO_RT_GLOW_RATIO_GAMMA").is_ok_and(|v| v.trim() == "0"));
    *OLD
}

/// Whether a `shader_environment`'s self-illumination animates: a primary or
/// secondary colour whose "on" and "off" differ, or a plasma with an "on"
/// colour, by a periodic function that is not the constant one (0).
fn animates(info: &ShaderInfo) -> bool {
    let Some(animation) = info.self_illumination_animation else { return false };
    (0..3).any(|channel| {
        let changes = if channel == 2 {
            animation.on_colors[2].iter().any(|&c| c > 0.0)
        } else {
            animation.on_colors[channel] != animation.off_colors[channel]
        };
        changes && animation.functions[channel] > 0
    })
}

/// An environment shader whose self-illumination animates and which also
/// lit the lightmaps (a radiosity emitter) seen by the camera at least as
/// bright as the game's self-illumination ([`SELF_ILLUMINATION_RADIANCE`],
/// white), the rays' light kept at its radiosity emission. Such a surface's
/// emission was its radiosity's alone, the light it gave the lightmaps: for
/// a10's bridge stations (`levels\a10\shaders\tech rack mount`, 0.35, 0.48,
/// 0.28 at a power of 1) a sixth of the game's self-illumination, buried
/// under the light the stations receive, so their screens' scanline (the
/// plasma's band sweeping each screen once a second) and flickering lamps
/// did not show (the monitors, at a power of 2.5, showed theirs). The user on
/// 13 December 2026: "the monitors on the pillar of autumn bridge have a
/// scanline effect in the original game that is not present in the port ...
/// the ones at the crew stations". Only for the faint emitters
/// ([`faint_emitter`]): the monitors, at 1.3 to 2.1, keep their own.
/// `HALO_RT_SEEN_SELF_ILLUMINATION=0` the old (the radiosity's emission for
/// the camera too). Read once.
fn seen_self_illumination() -> bool {
    static OFF: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| std::env::var("HALO_RT_SEEN_SELF_ILLUMINATION").is_ok_and(|v| v.trim() == "0"));
    !*OFF
}

/// The radiosity emission's brightest channel under which an animated
/// self-illumination is lifted for the camera ([`seen_self_illumination`]):
/// one, where the stations' 0.48 left their screens near invisible.
const FAINT_EMITTER: f32 = 1.0;

/// Whether a shader's radiosity emission (`color_of_emitted_light` times its
/// power) is faint: its brightest channel under [`FAINT_EMITTER`].
fn faint_emitter(info: &ShaderInfo) -> bool {
    (Vec3::from(info.emitted_light) * info.emitted_power).max_element() < FAINT_EMITTER
}

/// The sheen ([`sheen`]) masked by the BSP's lightmap as the game masks its
/// reflection (its `reflection_lightmap_mask` pass: the frame's alpha times
/// `mix(lightmap_brightness_scale, 1, L)`, L the lightmap's
/// `saturate(dot(rgb, (0.50, 0.69, 0.31)))`, where that scale is under 1),
/// and laid over what the game's frame held there, the surface's colour
/// times the lightmap in gamma space (the diffuse pass multiplies the
/// lightmap pass's colour by the texture's, once), not over the colour lit
/// at 1. The raster meshes of the surfaces that have a sheen and a lightmap
/// get the lightmap's coordinates (`Mesh::ATTRIBUTE_UV_1`, a mesh of their
/// own: the rays' keep theirs) and their material a copy with the lightmap's
/// page. Without it the sheen was an unlit haze: b30's dim hall twice as
/// bright, a pillar's shadow on the floor gone (the user's report of 13
/// December 2026, the "retroreflector look" asked for under light). As in
/// the game, the baked lightmap knows nothing of the dynamic lights (the
/// flashlight, a10's alarm lights, the game's light objects): the sheen does
/// not follow them. `HALO_RT_SHEEN_LIGHTMAP=0` the old (no mask, over the
/// colour lit at 1, the meshes shared). Read once.
fn sheen_lightmap() -> bool {
    static OFF: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| std::env::var("HALO_RT_SHEEN_LIGHTMAP").is_ok_and(|v| v.trim() == "0"));
    !*OFF
}/// The gold Elites' armour: a gold mirror, no coat. The user on 8 December
/// 2026: "gold elites are special enemies, I'd like to remove their coating
/// and leave just a mirror finish gold texture for their armor, without
/// affecting other elite appearances." Halo gives every Elite the same
/// armour shaders, the rank by the object's change colour (the actor
/// variant's: minor 80,77,136 blue, major 64,21,22 red, the commanders'
/// 75,61,14 gold, on the `elite special` biped which the stealth Elites
/// (white, the biped's own) and d20/d40's spec-ops (black) share), so the
/// test is the colour's, per object ([`gold_change_colour`]), on an Elite
/// armour shader ([`elite_armour`]), in `LevelBuilder::coloured_surface`.
/// The plates (the multipurpose map's change-colour mask) turn a bare metal
/// of [`GOLD_MIRROR_ROUGHNESS`], a polished metal just over Solarik's sharp
/// rule (`SOLARIK_SPECULAR_SHARP_ROUGHNESS`), so their glossy path is any
/// polished surface's rather than the visor's hard mirror, their colour
/// [`GOLD_MIRROR_COLOUR`] over the base map's grey (`Bake::MirrorColor`:
/// its grime and edges kept); their skin, undersuit and lights as they were. `HALO_RT_GOLD_ELITE_MIRROR=0` the old (the
/// coated armour in the gold change colour);
/// `=<perceptual roughness>[,r,g,b]` a roughness (and an sRGB colour, 0 to 1
/// each, in place of the change colour's) for a run. Read once.
fn gold_elite_mirror() -> Option<GoldMirror> {
    static MIRROR: std::sync::LazyLock<Option<GoldMirror>> =
        std::sync::LazyLock::new(|| parse_gold_elite_mirror(std::env::var("HALO_RT_GOLD_ELITE_MIRROR").ok().as_deref()));
    *MIRROR
}

/// See [`gold_elite_mirror`].
#[derive(Clone, Copy, Debug, PartialEq)]
struct GoldMirror {
    /// The plates' perceptual roughness.
    roughness: f32,
    /// The plates' mean colour (8-bit sRGB) in place of
    /// [`GOLD_MIRROR_COLOUR`].
    colour: Option<[u8; 3]>,
}

/// The gold plates' perceptual roughness: polished metal, the user's choice
/// of 8 December 2026 ("Let's go with .18.") from a series of 0.06, 0.12,
/// 0.18, 0.25 and 0.35 on a50's gravity-pad hall and c40's e30_a at night:
/// at 0.06 and 0.12 the plates were a hard mirror, showing black panels
/// where they reflected c40's night sky; at 0.18 they read as solid
/// polished metal. Its linear roughness (this squared, 0.0324) is over
/// `SOLARIK_SPECULAR_SHARP_ROUGHNESS`'s 0.025, so the plates are no longer
/// under Solarik's sharp rule (0.06, 0.0036 linear, the old, was).
const GOLD_MIRROR_ROUGHNESS: f32 = 0.18;

/// The gold plates' mean colour (8-bit sRGB), by eye on a50's gravity pad
/// (8 December 2026): the commanders' change colour (75,61,14, hue 46
/// degrees) is a dark tint for a base map, and as a metal's colour it
/// reflected next to nothing; brought to full brightness (255,207,48) it
/// read as a yellow-green brass against the ship's cyan, and a third of the
/// way to white (255,224,120) still green; this warmer and paler gold (hue
/// 36) reads as polished gold.
const GOLD_MIRROR_COLOUR: [u8; 3] = [255, 199, 115];

/// [`gold_elite_mirror`]'s variable: unset the default, `0` none (also
/// anything that isn't a roughness), `<roughness>` or `<roughness>,r,g,b`.
/// A roughness is clamped to 0.01 to 1, a colour's channels to 0 to 1.
fn parse_gold_elite_mirror(text: Option<&str>) -> Option<GoldMirror> {
    let Some(text) = text else { return Some(GoldMirror { roughness: GOLD_MIRROR_ROUGHNESS, colour: None }) };
    let values: Vec<f32> = text.split(',').map(|v| v.trim().parse::<f32>().ok().filter(|v| v.is_finite())).collect::<Option<_>>()?;
    match values[..] {
        [roughness, ..] if roughness <= 0.0 => None,
        [roughness] => Some(GoldMirror { roughness: roughness.clamp(0.01, 1.0), colour: None }),
        [roughness, r, g, b] => Some(GoldMirror {
            roughness: roughness.clamp(0.01, 1.0),
            colour: Some([r, g, b].map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8)),
        }),
        _ => None,
    }
}

/// Whether an object's change colour (8-bit sRGB) is a gold Elite's: a
/// yellow to orange hue (30 to 70 degrees), well saturated, not near black
/// (the commanders' 75,61,14 is 46 degrees; the minors' blue, the majors'
/// red, the stealth Elites' white and the spec-ops' black are none).
fn gold_change_colour(color: [u8; 3]) -> bool {
    let [r, g, b] = color.map(|c| c as f32);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    if max < 32.0 || (max - min) / max < 0.5 || max != r && max != g {
        return false;
    }
    let hue = if max == r { 60.0 * (g - b) / (max - min) } else { 60.0 * (2.0 + (b - r) / (max - min)) };
    (30.0..=70.0).contains(&hue)
}

/// The blue (minor) and red (major) Elites' armour colour made richer. The
/// user on 8 December 2026: "can we make the base color of blue elites more
/// 'blue' and red elites more 'red'. they're a bit dull in some scenarios."
/// Their change colours are dark and greyish tints (the minors' 80,77,136,
/// saturation 0.43 and value 0.53; the majors' 64,21,22, value 0.25; the
/// bridge's sixteenths make them 80,80,143 and 64,16,16), multiplied into
/// the armour's base map, whose plates average a mid grey (about 110 of
/// 255), so the plates' colour is near black (34,34,61 and 27,7,7), and the
/// plates are partly metal, whose colour shows only in what they reflect
/// (the coat is not the cause: `HALO_RT_ELITE_COAT=0` changed next to
/// nothing on a50's night lift pad, 8 December 2026). The
/// change colour (on an Elite armour shader, [`elite_armour`], in
/// `LevelBuilder::coloured_surface`) where it is blue or red
/// ([`EliteColorBoost::apply`]) takes [`ELITE_COLOR_BOOST`]'s saturation
/// and value, its hue kept (by default 80,80,143 becomes 43,43,255 and
/// 64,16,16 becomes 115,9,9: the user's choice of 9 December 2026 from a
/// series of the old, 0.4,1.4 and 0.7,1.8); the gold commanders' (their own rule,
/// [`gold_elite_mirror`]), the stealth Elites' white, the spec-ops' black
/// and every other character's colours as they were.
/// `HALO_RT_ELITE_COLOR_BOOST=0` the old; `=<saturation>[,<value>]` tunes
/// (see [`EliteColorBoost`]). Read once.
fn elite_color_boost() -> Option<EliteColorBoost> {
    static BOOST: std::sync::LazyLock<Option<EliteColorBoost>> =
        std::sync::LazyLock::new(|| parse_elite_color_boost(std::env::var("HALO_RT_ELITE_COLOR_BOOST").ok().as_deref()));
    *BOOST
}

/// See [`elite_color_boost`].
#[derive(Clone, Copy, Debug, PartialEq)]
struct EliteColorBoost {
    /// The share of the saturation a colour lacks that it gains (HSV, 0 to
    /// 1): `s + (1 - s) * saturation`.
    saturation: f32,
    /// The factor on its HSV value (brightness), at most to full.
    value: f32,
}

/// [`elite_color_boost`]'s default: the user's choice of 9 December 2026
/// from a series of the old (none), 0.4,1.4 (the first default) and
/// 0.7,1.8; blue 80,80,143 becomes 43,43,255 and red 64,16,16 becomes
/// 115,9,9 (at 0.4,1.4 they were 67,67,200 and 90,13,13).
const ELITE_COLOR_BOOST: EliteColorBoost = EliteColorBoost { saturation: 0.7, value: 1.8 };

/// [`elite_color_boost`]'s variable: unset the default, `0` (or anything
/// unparsable) none, `<saturation>` (the default value) or
/// `<saturation>,<value>` (`0,<value>` a value alone). Saturation clamped to 0 to 1, value to 1 to 4;
/// none where both change nothing.
fn parse_elite_color_boost(text: Option<&str>) -> Option<EliteColorBoost> {
    let Some(text) = text else { return Some(ELITE_COLOR_BOOST) };
    let values: Vec<f32> = text.split(',').map(|v| v.trim().parse::<f32>().ok().filter(|v| v.is_finite())).collect::<Option<_>>()?;
    let boost = match values[..] {
        [saturation] if saturation <= 0.0 => return None,
        [saturation] => EliteColorBoost { saturation, value: ELITE_COLOR_BOOST.value },
        [saturation, value] => EliteColorBoost { saturation, value },
        _ => return None,
    };
    let boost = EliteColorBoost { saturation: boost.saturation.clamp(0.0, 1.0), value: boost.value.clamp(1.0, 4.0) };
    (boost.saturation > 0.0 || boost.value > 1.0).then_some(boost)
}

/// Which rank colour an Elite's change colour (8-bit sRGB) is, by hue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EliteRankColour {
    /// The minors' blue: hue 200 to 280 degrees.
    Blue,
    /// The majors' red: hue 340 to 20 degrees.
    Red,
    /// The commanders' gold ([`gold_change_colour`]).
    Gold,
    /// Anything else: the stealth Elites' white, the spec-ops' black, greys
    /// (saturation under 0.2), near black (under 32 of 255), other hues.
    Other,
}

fn elite_rank_colour(color: [u8; 3]) -> EliteRankColour {
    if gold_change_colour(color) {
        return EliteRankColour::Gold;
    }
    let [r, g, b] = color.map(|c| c as f32);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    if max < 32.0 || (max - min) / max < 0.2 {
        return EliteRankColour::Other;
    }
    let hue = if max == r {
        (60.0 * (g - b) / (max - min)).rem_euclid(360.0)
    } else if max == g {
        60.0 * (2.0 + (b - r) / (max - min))
    } else {
        60.0 * (4.0 + (r - g) / (max - min))
    };
    if (200.0..=280.0).contains(&hue) {
        EliteRankColour::Blue
    } else if hue >= 340.0 || hue <= 20.0 {
        EliteRankColour::Red
    } else {
        EliteRankColour::Other
    }
}

impl EliteColorBoost {
    /// `color` (8-bit sRGB) richer if it is an Elite's blue or red
    /// ([`elite_rank_colour`]): its HSV saturation and value raised, its
    /// hue kept; any other colour as it is.
    fn apply(self, color: [u8; 3]) -> [u8; 3] {
        if !matches!(elite_rank_colour(color), EliteRankColour::Blue | EliteRankColour::Red) {
            return color;
        }
        let c = color.map(|c| c as f32 / 255.0);
        let max = c[0].max(c[1]).max(c[2]);
        let min = c[0].min(c[1]).min(c[2]);
        let s = (max - min) / max;
        let s2 = s + (1.0 - s) * self.saturation;
        let v2 = (max * self.value).min(1.0);
        // (each channel's place between the minimum and the maximum kept:
        // the hue)
        c.map(|x| {
            let t = (x - min) / (max - min);
            let lo = v2 * (1.0 - s2);
            ((lo + (v2 - lo) * t) * 255.0).round().clamp(0.0, 255.0) as u8
        })
    }
}

/// A tuning colour for the Elites' or Chief's armour, in place of an
/// object's change colour (`HALO_RT_ELITE_COLOR`, `HALO_RT_CHIEF_COLOR=r,g,b`).
fn painted(shader: &str) -> Option<[u8; 3]> {
    let variable = if elite_armour(shader) {
        "HALO_RT_ELITE_COLOR"
    } else if CHIEF_ARMOUR.iter().any(|name| shader.eq_ignore_ascii_case(name)) {
        "HALO_RT_CHIEF_COLOR"
    } else {
        return None;
    };
    let c: Vec<f32> = std::env::var(variable).ok()?.split(',').filter_map(|v| v.trim().parse().ok()).collect();
    (c.len() == 3).then(|| [c[0], c[1], c[2]].map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8))
}

/// A shader's clear coat, if it has one: the Elites' and Chief's armour, the
/// Covenant vehicles' panels, the human eyes and the Hunters' worms.
/// `HALO_RT_ELITE_COAT` and `HALO_RT_CHIEF_COAT=strength,roughness` override
/// them (0 none).
fn clear_coat(shader: &str) -> Option<(f32, f32)> {
    let (default, variable) = if elite_armour(shader) {
        (ELITE_COAT, "HALO_RT_ELITE_COAT")
    } else if CHIEF_ARMOUR.iter().any(|name| shader.eq_ignore_ascii_case(name)) {
        (CHIEF_COAT, "HALO_RT_CHIEF_COAT")
    } else if covenant_vehicle(shader) {
        (ELITE_COAT, "HALO_RT_COVENANT_COAT")
    } else if human_eyes(shader) {
        (EYE_COAT, "HALO_RT_EYE_COAT")
    } else if hunter_worms(shader) {
        (HUNTER_COAT, "HALO_RT_HUNTER_COAT")
    } else {
        return None;
    };
    let coat = std::env::var(variable).ok().and_then(|text| {
        let mut values = text.split(',').map(|v| v.trim().parse::<f32>().ok());
        Some((values.next()??, values.next().flatten().unwrap_or(default.1)))
    });
    Some(coat.unwrap_or(default)).filter(|&(strength, _)| strength > 0.0)
}

struct Shininess {
    roughness: f32,
    metallic: f32,
    /// StandardMaterial's reflectance (0.5: the usual 4% head-on).
    reflectance: f32,
    texture: Option<Handle<Image>>,
    /// In place of the base map (a human weapon's finish's colour).
    base_color_texture: Option<Handle<Image>>,
    /// The base colour's factor (see MODEL_SHEEN).
    paint: f32,
}

/// Models whose paint is duller than their maps (by the shader tag's path):
/// the share of their sheen (reflectance where unmasked) and of their base
/// colour they keep. The Warthog's flat light-grey panels caught the sun.
const MODEL_SHEEN: [(&str, [f32; 2]); 1] = [("vehicles\\warthog\\", [0.3, 0.8])];

/// Models whose detail maps are strengthened (by the shader tag's path):
/// their departure from neutral times this. Chief's corroded metal gives
/// his plates much of their depth. (First match wins.) His first-person
/// hands keep theirs: their detail has no mask, covering them wholly, and
/// doubled its dark pits went black whatever lit them.
const MODEL_DETAIL_GAINS: [(&str, f32); 2] = [("characters\\cyborg\\fp\\", 1.0), ("characters\\cyborg\\", 2.0)];

/// A model shader's detail gain (see [`MODEL_DETAIL_GAINS`]).
/// (tuning: `HALO_RT_DETAIL_GAIN=<shader path prefix>=gain;...`)
fn model_detail_gain(shader: &str) -> f32 {
    let tuned = std::env::var("HALO_RT_DETAIL_GAIN").ok().and_then(|text| {
        text.split(';').find_map(|entry| {
            let (prefix, gain) = entry.split_once('=')?;
            (!prefix.is_empty() && shader.starts_with(prefix)).then(|| gain.trim().parse().ok())?
        })
    });
    tuned.or_else(|| MODEL_DETAIL_GAINS.iter().find(|(path, _)| shader.starts_with(path)).map(|&(_, gain)| gain)).unwrap_or(1.0)
}

/// Models whose masks' pattern is brought out (by the shader tag's path): a
/// power and a gain on the mask (`min(mask^power * gain, 1)`). The Covenant
/// weapons' masks cover their hulls, bright with a faint mottling, which
/// as it was left them an even gloss; deepened, it shows them worked alloy.
/// The Covenant vehicles' are alike. The Warthog's marks its glossy paint
/// (not wear: as wear its hood was bare steel); a milder curve brings out
/// the grime in it.
const MASK_CURVES: [(&str, [f32; 2]); 10] = [
    ("weapons\\plasma", COVENANT_MASK_CURVE),
    ("weapons\\needler", COVENANT_MASK_CURVE),
    ("vehicles\\ghost\\", COVENANT_MASK_CURVE),
    ("vehicles\\banshee\\", COVENANT_MASK_CURVE),
    ("vehicles\\wraith\\", COVENANT_MASK_CURVE),
    ("vehicles\\c_dropship\\", COVENANT_MASK_CURVE),
    ("vehicles\\c gun turret\\", COVENANT_MASK_CURVE),
    ("vehicles\\warthog\\", [2.0, 2.0]),
    // (Chief's: doubled, his shine's variation with his detail's)
    ("characters\\cyborg\\", [1.0, 2.0]),
    // (the Covenant crates': dim, a quarter on the whole, it left them a
    // flat rubber; raised, undulled, a worked metal with sharp highlights,
    // play feedback)
    ("scenery\\c_storage\\", [0.8, 1.6]),
];
const COVENANT_MASK_CURVE: [f32; 2] = [3.0, 2.5];

/// The human weapons drawn with a metal finish (by the shader tag's path).
/// Halo reflects its cube map only where their masks say and leaves the rest
/// matte; with a model's unmasked sheen (a smooth dielectric) the dark AR
/// and sniper rifle looked like plastic, the sniper's black flat in the sun.
/// The AR is dark metal all over. The sniper rifle's dark greys (its scope)
/// are black paint, which as metal or lifted turned grey in the sun; its
/// light greys are bare metal. The others are painted like the sniper rifle,
/// their masks' wear (dim: the pistol's and shotgun's polished parts, the
/// rocket launcher's, the grenade's scuffs) brought out as bare steel.
const GUNMETAL_WEAPONS: [(&str, GunmetalFinish); 6] = [
    ("weapons\\assault rifle\\", finish(0.5, 0.3, 0.03, 0.0, 0.001, 0.3, 2.0)),
    ("weapons\\sniper rifle\\", finish(0.4, 0.3, 0.0, 0.06, 0.12, 0.0, 1.0)),
    ("weapons\\pistol\\", PAINTED_WEAPON),
    ("weapons\\shotgun\\", PAINTED_WEAPON),
    ("weapons\\rocket launcher\\", PAINTED_WEAPON),
    ("weapons\\frag grenade\\", PAINTED_WEAPON),
];
const PAINTED_WEAPON: GunmetalFinish = finish(0.45, 0.3, 0.0, 0.06, 0.12, 0.3, 2.0);

use crate::textures::GunmetalFinish;

/// A weapon's finish: roughness, worn roughness, the paint's floor, the
/// luminance from and to which it is bare metal, worn steel's reflectance and
/// the mask's gain (metal reflectance twice the base map's, at most 0.6).
const fn finish(roughness: f32, worn_roughness: f32, paint_floor: f32, metal_from: f32, metal_to: f32, worn_metal: f32, worn_gain: f32) -> GunmetalFinish {
    GunmetalFinish { roughness, worn_roughness, paint_floor, metal_from, metal_to, metal_scale: 2.0, metal_cap: 0.6, worn_metal, worn_gain }
}

/// A human weapon's finish (see [`GUNMETAL_WEAPONS`]).
/// (tuning: `HALO_RT_GUNMETAL=[<shader path prefix>=]roughness,worn roughness,paint floor,metal from,metal to,metal scale,metal cap,worn metal,worn gain;...`,
/// or `off`)
fn gunmetal(shader: &str) -> Option<GunmetalFinish> {
    let finish = GUNMETAL_WEAPONS.iter().find(|(path, _)| shader.starts_with(path)).map(|&(_, finish)| finish);
    let tuning = std::env::var("HALO_RT_GUNMETAL").unwrap_or_default();
    if tuning == "off" {
        return None;
    }
    // (a prefix's entry gives any model the finish; a bare one, the table's)
    let tuned = tuning.split(';').find_map(|entry| {
        let values = match entry.split_once('=') {
            Some((prefix, values)) if !prefix.is_empty() && shader.starts_with(prefix) => values,
            Some(_) => return None,
            None if finish.is_some() => entry,
            None => return None,
        };
        let v: Vec<f32> = values.split(',').filter_map(|v| v.trim().parse().ok()).collect();
        let bits: [f32; 9] = v.try_into().ok()?;
        Some(GunmetalFinish::from_bits(bits.map(f32::to_bits)))
    });
    tuned.or(finish)
}

/// A bitmap group's first bitmap's size.
fn bitmap_size(cache: &CacheFile, datum: u32) -> Option<Vec2> {
    let bitmaps = halo_map::bitmap::bitmaps(cache, datum).ok()?;
    bitmaps.first().map(|b| Vec2::new(b.width as f32, b.height as f32))
}

/// The map that carries a sky layer's look: transparent shaders composite
/// several, so until their combiners are reproduced (ROADMAP phase 3) take the
/// least-tiled 2D map, the last one on ties (later stages draw over earlier).
fn sky_layer_map(info: &ShaderInfo) -> Option<shader::TransparentMap> {
    let transparent = info.transparent.as_ref()?;
    // a first map of a cube type is a reflection, not the layer's colour
    let skip = usize::from(transparent.first_map_type != 0);
    transparent
        .maps
        .iter()
        .skip(skip)
        .flatten()
        .rev()
        .min_by(|a, b| (a.uv_scale[0] * a.uv_scale[1]).total_cmp(&(b.uv_scale[0] * b.uv_scale[1])))
        .copied()
}

/// The share of the light a leaf lets through to its other side.
const FOLIAGE_TRANSMISSION: f32 = 0.4;

/// Whether a shader (by its tag name) is a plant's: trees, plants and
/// vines, which Halo keeps under `scenery\trees` and `scenery\plants`.
fn is_foliage(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    ["\\trees\\", "\\plants\\", "leaves", "leaf", "vine", "bush", "fern", "palm"].iter().any(|word| name.contains(word))
}

/// A point or spot light the emissive scale applies to: its power (lumens
/// per channel) at a scale of one.
#[derive(Component)]
pub struct LightSource {
    pub power: Vec3,
}

impl LightSource {
    /// The light's colour and intensity (lumens) at the emissive scale.
    pub fn color_and_intensity(&self, scale: f32) -> (Color, f32) {
        let peak = self.power.max_element();
        if peak <= 0.0 {
            return (Color::BLACK, 0.0);
        }
        let color = self.power / peak;
        (Color::linear_rgb(color.x, color.y, color.z), peak * scale)
    }
}

/// A light the size of a sphere of radius `radius` (metres): its lumens
/// per unit of the sphere's surface radiance (π r² candela, 4π lumens per
/// candela, as bevy_pbr counts for point and spot lights alike).
pub fn sphere_lumens_per_radiance(radius: f32) -> f32 {
    std::f32::consts::PI * radius * radius * 4.0 * std::f32::consts::PI
}

/// A glow reflections alone see (see [`REFLECTED_GLOWS`]): the light-only
/// emitter it stands beside, whose mesh it takes (a bending part's copy is
/// posed anew by crate::bridge, and may be a new mesh), and the transparent
/// material the camera sees there, whose fade it follows.
#[derive(Component)]
pub struct ReflectedGlow {
    source: Entity,
    seen_as: Handle<HaloTransparentMaterial>,
}

/// Keeps each reflected glow with its surface (see [`REFLECTED_GLOWS`]): on
/// the mesh of the light-only copy beside it, as crate::bridge poses that
/// (changed in place, or a new one), and gone while its surface's fade (the
/// combiner's, by its object's functions and camouflage) is under
/// [`REFLECTED_GLOW_FADED`]. Its object hidden or gone, it goes with it, as
/// that copy does.
pub fn follow_reflected_glows(
    mut commands: Commands,
    mut glows: Query<(Entity, &ReflectedGlow, &TracedMesh, &mut Visibility, Has<RaytracingMesh3d>)>,
    sources: Query<&TracedMesh, Without<ReflectedGlow>>,
    transparent_materials: Res<Assets<HaloTransparentMaterial>>,
    table: Res<crate::combiners::CombinerTable>,
) {
    for (entity, glow, mesh, mut visibility, in_scene) in &mut glows {
        if let Ok(source) = sources.get(glow.source)
            && source.0 != mesh.0
        {
            let mut copy = commands.entity(entity);
            copy.try_insert(TracedMesh(source.0.clone()));
            if in_scene {
                copy.try_insert(RaytracingMesh3d(source.0.clone()));
            }
        }
        let fade = transparent_materials.get(&glow.seen_as).and_then(|material| table.params(material.slot)).map_or(1.0, |params| params.fade.x);
        let wanted = if fade < REFLECTED_GLOW_FADED { Visibility::Hidden } else { Visibility::Inherited };
        if *visibility != wanted {
            *visibility = wanted;
        }
    }
}

/// Keeps the sky centred on the camera.
/// A ray-traced mesh, kept so that it can leave the ray-traced scene while
/// hidden and come back: Solari traces every `RaytracingMesh3d`, visible or
/// not.
#[derive(Component)]
pub struct TracedMesh(pub Handle<Mesh>);

/// A placed object's BSPs (a bit per BSP index): shown only while one of
/// them is the active BSP (bridged).
#[derive(Component)]
pub struct OnBsps(pub u32);

/// Tells NRC the scene inside its bounds was replaced (the active BSP
/// changed): `SolarikNrcSceneBounds::generation` bumped, which
/// `SOLARIK_NRC_ON_SCENE_CHANGE` acts on. Nothing without the feature or
/// before the bounds are set.
pub(crate) fn nrc_scene_changed(commands: &mut Commands) {
    #[cfg(feature = "nrc")]
    commands.queue(|world: &mut World| {
        if let Some(mut bounds) = world.get_resource_mut::<bevy_solarik::SolarikNrcSceneBounds>() {
            bounds.generation = bounds.generation.wrapping_add(1);
        }
    });
    #[cfg(not(feature = "nrc"))]
    let _ = commands;
}

/// Puts hidden ray-traced meshes out of the ray-traced scene, and shown ones
/// back; not a masked one (`RaytracingMask`), hidden for the camera alone:
/// the first-person player's body, which shadows the world. (It went out
/// once the body's skinned meshes were changed in place: a new mesh every
/// frame had put it back each time, and the player lost their shadow.) A
/// light-only emitter (`RaytracingMask::LIGHT_ONLY`) is masked for another
/// reason and goes out with its level's BSP like any other, and a glow
/// reflections alone see (`RaytracingMask::REFLECTED`, see
/// [`REFLECTED_GLOWS`]) goes out with its object.
pub fn sync_traced_visibility(
    mut commands: Commands,
    traced: Query<
        (Entity, &TracedMesh, &InheritedVisibility, Has<RaytracingMesh3d>, Option<&bevy_solarik::scene::RaytracingMask>),
        (Or<(Changed<InheritedVisibility>, Changed<bevy_solarik::scene::RaytracingMask>)>, Without<ShadowPane>),
    >,
    // (a crystal's shadow glass its own: update_shadow_panes)
    all: Query<(Entity, &TracedMesh, &InheritedVisibility, Has<RaytracingMesh3d>, Option<&bevy_solarik::scene::RaytracingMask>), Without<ShadowPane>>,
    mut unmasked: RemovedComponents<bevy_solarik::scene::RaytracingMask>,
) {
    let unmasked: Vec<Entity> = unmasked.read().collect();
    for (entity, mesh, visibility, in_scene, mask) in traced.iter().chain(unmasked.iter().filter_map(|&e| all.get(e).ok())) {
        // (a first-person pane's NEAR mask is for where it's met, not
        // hidden for the camera: hidden, it goes out, see
        // first_person_panes_near)
        let masked = mask.is_some_and(|mask| {
            *mask != bevy_solarik::scene::RaytracingMask::LIGHT_ONLY
                && *mask != bevy_solarik::scene::RaytracingMask::REFLECTED
                && mask.0 != bevy_solarik::scene::RaytracingMask::NEAR
        });
        let wanted = visibility.get() || masked;
        if wanted && !in_scene {
            commands.entity(entity).insert(RaytracingMesh3d(mesh.0.clone()));
        } else if !wanted && in_scene {
            commands.entity(entity).remove::<RaytracingMesh3d>();
        }
    }
}

/// The game draws the sky model at 1/1024 scale round the camera's position
/// times 0.999 (render_sky.c): seen from the point in the model at the
/// camera's world position, in world units. Its parts are laid out about the
/// level (a30's sea and far land, finite sheets below the horizon), and seen
/// from the model's origin instead, their edges came into view.
pub fn follow_camera(
    camera: Query<&Transform, (With<Camera3d>, Without<SkyDome>)>,
    mut domes: Query<&mut Transform, With<SkyDome>>,
) {
    let Ok(camera) = camera.single() else { return };
    // (the camera in world units, at sky_scale() metres a sky unit)
    let offset = camera.translation / METERS_PER_WORLD_UNIT * sky_scale();
    for mut dome in &mut domes {
        dome.translation = camera.translation - offset;
    }
}

/// A placement's position and orientation in Bevy's convention. Halo's
/// object axes (forward, left, up) form the rotation's columns; the change to
/// Bevy coordinates C makes it C·R·Cᵀ.
fn placement_transform(placement: &Placement) -> Transform {
    let [forward, left, up] = placement.axes();
    let halo_rotation = Mat3::from_cols(Vec3::from(forward), Vec3::from(left), Vec3::from(up));
    let to_bevy = Mat3::from_cols(Vec3::X, Vec3::NEG_Z, Vec3::Y);
    let rotation = Quat::from_mat3(&(to_bevy * halo_rotation * to_bevy.transpose()));
    Transform::from_translation(Vec3::from(placement.bevy_position())).with_rotation(rotation.normalize())
}

/// A material's refined emitters' counts, for the log (see
/// [`refined_emitter`]).
#[derive(Default)]
struct RefineTally {
    source: usize,
    kept: usize,
    dropped: usize,
    /// The pieces aimed at by the lights refined, and how many they are.
    target: usize,
    refined: usize,
    /// Each piece's area (world units squared) times its card's mean.
    energy: f64,
    dropped_energy: f64,
    /// Lights that kept their own triangles, by why: their card shows
    /// nothing over them (it emits nothing: the card's peak and the mean
    /// measured, the last such), they kept over [`EMITTER_MOST_PIECES`]
    /// unsplit, the level's budget was spent, or no piece was split or
    /// dropped.
    no_light: usize,
    dark_card: Option<(f32, f64)>,
    over_cap: usize,
    over_budget: usize,
    nothing: usize,
    /// Under `HALO_RT_GLOW_LOG`: each light's dropped pieces (the first
    /// few) and where the light is, for the log.
    notes: Vec<String>,
}

/// A piece of a refined emitter: its corners, area, card mean and most,
/// and how many times it was split.
type EmitterPiece = ([SourceVertex; 3], f64, f32, f32, u32);

/// A light card's emitter (a transparent shader's radiosity emitter, its
/// emission patterned by its card: see [`LevelBuilder::emitter_map`]) as
/// pieces of near equal light, for the rays alone (it is unseen: no ray
/// meets it, the camera draws its card). Solarik's light sampling picks a
/// light's triangle uniformly by index and a uniform point on it, so on a
/// card lit in a thin strip or a glow's centre most candidates landed on
/// dim texels, and the patterned cards boiled more than the whole surfaces
/// had. Pieces of equal area with the dark ones dropped did nothing: the
/// cards are soft glows, nearly nothing under them dark enough to drop
/// (c20's strips kept 20061 of 20064 pieces), and equal pieces left the
/// pick as blind as before. So the light is shared out instead: a light's
/// energy (area times the card's mean) over a target count
/// ([`EMITTER_PIECES_PER_TRIANGLE`] a source triangle, between
/// [`EMITTER_FEWEST_TARGET`] and [`EMITTER_MOST_TARGET`]), and a piece
/// holding more is split in four at its edges' midpoints, down to
/// [`EMITTER_DEEPEST`] times or about a texel: the uniform pick then goes
/// by power, the bright texels in many small pieces, the dim glow in a few
/// large ones. (Measured, 10 November: c20's index hall's still wander
/// 0.010 to 0.003 with every card patterned, its strip hall's 0.018 to
/// 0.014 with the invisible lights patterned out as first played; b40's
/// shaft the same; about 0.1 ms.) The card is measured under each piece as
/// the rays sample it (filtered, repeating); the darkest pieces go while
/// what they held stays within [`EMITTER_DROP_SHARE`] of the light and none
/// has a texel brighter than [`EMITTER_DARK`] of the card's peak; what
/// they held isn't made up.
/// The share doubled while a light keeps over [`EMITTER_MOST_PIECES`];
/// `None` (its own triangles) when it is still over unsplit, past the
/// level's `budget`, or where nothing was split or dropped. The pieces'
/// vertices, three each, and their indices, wound as the source's.
fn refined_emitter(
    sources: &[SourceVertex],
    indices: &[u32],
    card: &LuminanceGrid,
    uv_scale: [f32; 2],
    budget: &mut usize,
    tally: &mut RefineTally,
) -> Option<(Vec<SourceVertex>, Vec<u32>)> {
    tally.source += indices.len() / 3;
    let (w, h) = (card.width as f32, card.height as f32);
    let texels = |v: &SourceVertex| Vec2::new(v.texcoord[0] * uv_scale[0] * w, v.texcoord[1] * uv_scale[1] * h);
    let measure = |corners: [SourceVertex; 3], depth: u32| -> EmitterPiece {
        let [p, q, r] = corners.map(|v| Vec3::from(v.position));
        let area = (q - p).cross(r - p).length() as f64 / 2.0;
        let (mean, most) = card_under(card, corners.map(|v| texels(&v)));
        (corners, area, mean, most, depth)
    };
    let energy_of = |piece: &EmitterPiece| piece.1 * piece.2 as f64;
    let roots: Vec<EmitterPiece> = indices
        .chunks_exact(3)
        .filter_map(|t| Some([*sources.get(t[0] as usize)?, *sources.get(t[1] as usize)?, *sources.get(t[2] as usize)?]))
        .map(|corners| measure(corners, 0))
        .collect();
    let energy: f64 = roots.iter().map(energy_of).sum();
    if !(energy > 0.0) {
        tally.no_light += 1;
        let area: f64 = roots.iter().map(|r| r.1).sum();
        tally.dark_card = Some((card.peak, if area > 0.0 { energy / area } else { 0.0 }));
        return None;
    }
    let target = (EMITTER_PIECES_PER_TRIANGLE * roots.len()).clamp(EMITTER_FEWEST_TARGET, EMITTER_MOST_TARGET);
    let mut share = energy / target as f64;
    let (deepest, drop_share) = (emitter_deepest(), emitter_drop_share());
    loop {
        // (split by need: a piece over the share in four, its corners'
        // three and the middle one, each wound as the source)
        let mut pieces: Vec<EmitterPiece> = Vec::new();
        let mut work: Vec<EmitterPiece> = roots.clone();
        let mut split = false;
        while let Some(piece) = work.pop() {
            let [a, b, c] = piece.0;
            let longest = [(a, b), (b, c), (c, a)].iter().map(|(p, q)| texels(p).distance(texels(q))).fold(0.0f32, f32::max);
            if energy_of(&piece) <= share || piece.4 >= deepest || !(longest > 1.0) {
                pieces.push(piece);
                continue;
            }
            split = true;
            let half = |p: &SourceVertex, q: &SourceVertex| lerp_vertex(p, q, q, [0.5, 0.5, 0.0]);
            let (ab, bc, ca) = (half(&a, &b), half(&b, &c), half(&c, &a));
            for corners in [[a, ab, ca], [ab, b, bc], [ca, bc, c], [ab, bc, ca]] {
                work.push(measure(corners, piece.4 + 1));
            }
        }
        // (the darkest first, dropped while within the share)
        let mut order: Vec<usize> = (0..pieces.len()).collect();
        order.sort_by(|&x, &y| pieces[x].2.total_cmp(&pieces[y].2));
        let mut drop = vec![false; pieces.len()];
        let mut dropped_energy = 0.0f64;
        for &i in &order {
            let held = energy_of(&pieces[i]);
            if pieces[i].3 <= EMITTER_DARK * card.peak && dropped_energy + held <= drop_share * energy {
                drop[i] = true;
                dropped_energy += held;
            }
        }
        let kept = drop.iter().filter(|d| !**d).count();
        if kept > EMITTER_MOST_PIECES {
            // (coarser, unless nothing is split already)
            if split {
                share *= 2.0;
                continue;
            }
            tally.over_cap += 1;
            return None;
        }
        // (HALO_RT_GLOW_LOG: what was dropped, and where)
        if kept < pieces.len() && std::env::var_os("HALO_RT_GLOW_LOG").is_some() {
            let bounds = |corners: &[SourceVertex; 3]| {
                let t = corners.map(|v| texels(&v));
                t[0].max(t[1]).max(t[2]) - t[0].min(t[1]).min(t[2])
            };
            let centre = |corners: &[SourceVertex; 3]| corners.iter().map(|v| Vec3::from(v.position)).sum::<Vec3>() / 3.0;
            let dropped: Vec<&EmitterPiece> = pieces.iter().zip(&drop).filter(|(_, d)| **d).map(|(p, _)| p).collect();
            for piece in dropped.iter().take(6) {
                let (extent, at) = (bounds(&piece.0), centre(&piece.0));
                tally.notes.push(format!(
                    "dropped a piece of depth {}, area {:.4}, {:.1} x {:.1} texels, mean {:.5}, most {:.5}, at {:.2}, {:.2}, {:.2}",
                    piece.4, piece.1, extent.x, extent.y, piece.2, piece.3, at.x, at.y, at.z
                ));
            }
            if dropped.len() > 6 {
                tally.notes.push(format!("and {} more dropped", dropped.len() - 6));
            }
            let largest = roots.iter().map(|r| bounds(&r.0)).max_by(|a, b| a.max_element().total_cmp(&b.max_element())).unwrap_or_default();
            let at = roots.iter().map(|r| centre(&r.0)).sum::<Vec3>() / roots.len().max(1) as f32;
            tally.notes.push(format!(
                "a light of {} triangles, {} pieces, {} dropped: its largest triangle {:.1} x {:.1} texels, its centre at {:.2}, {:.2}, {:.2} (card {} x {}, peak {:.4})",
                roots.len(), pieces.len(), dropped.len(), largest.x, largest.y, at.x, at.y, at.z, card.width, card.height, card.peak
            ));
        }
        if kept == 0 {
            tally.no_light += 1;
            return None;
        }
        if !split && kept == pieces.len() {
            tally.nothing += 1;
            return None;
        }
        if kept > *budget {
            tally.over_budget += 1;
            return None;
        }
        *budget -= kept;
        tally.kept += kept;
        tally.dropped += pieces.len() - kept;
        tally.target += target;
        tally.refined += 1;
        tally.energy += energy;
        tally.dropped_energy += dropped_energy;
        let vertices: Vec<SourceVertex> = pieces.iter().zip(&drop).filter(|(_, d)| !**d).flat_map(|(p, _)| p.0).collect();
        let indices = (0..vertices.len() as u32).collect();
        return Some((vertices, indices));
    }
}

/// A vertex between three by barycentric weights, its directions
/// renormalized.
fn lerp_vertex(a: &SourceVertex, b: &SourceVertex, c: &SourceVertex, weights: [f32; 3]) -> SourceVertex {
    let mix = |f: fn(&SourceVertex) -> [f32; 3]| Vec3::from(f(a)) * weights[0] + Vec3::from(f(b)) * weights[1] + Vec3::from(f(c)) * weights[2];
    let direction = |f: fn(&SourceVertex) -> [f32; 3]| {
        let v = mix(f);
        if v.length_squared() > 1e-12 { v.normalize().to_array() } else { f(a) }
    };
    let uv = Vec2::from(a.texcoord) * weights[0] + Vec2::from(b.texcoord) * weights[1] + Vec2::from(c.texcoord) * weights[2];
    SourceVertex {
        position: mix(|v| v.position).to_array(),
        normal: direction(|v| v.normal),
        binormal: direction(|v| v.binormal),
        tangent: direction(|v| v.tangent),
        texcoord: uv.to_array(),
    }
}

/// A card's mean and most luminance under a triangle (its corners in
/// texels): filtered lookups at its corners, edge midpoints and centre, and
/// on a half-texel grid over its bounds inside it, so a lit line one texel
/// wide falls on some (a broad triangle's grid coarser, at most 192 a side).
fn card_under(card: &LuminanceGrid, corners: [Vec2; 3]) -> (f32, f32) {
    let [p, q, r] = corners;
    if !(p.is_finite() && q.is_finite() && r.is_finite()) {
        return (0.0, 0.0);
    }
    let (w, h) = (card.width as f32, card.height as f32);
    let (mut sum, mut count, mut most) = (0.0f32, 0usize, 0.0f32);
    let mut sample = |x: Vec2| {
        let l = card.bilinear(x.x / w, x.y / h);
        sum += l;
        count += 1;
        most = most.max(l);
    };
    for x in [p, q, r, (p + q) / 2.0, (q + r) / 2.0, (r + p) / 2.0, (p + q + r) / 3.0] {
        sample(x);
    }
    let (lo, hi) = (p.min(q).min(r), p.max(q).max(r));
    let step = ((hi - lo).max_element() / 192.0).max(0.5);
    // (inside by the edge functions, either winding, a little loose)
    let doubled = (q - p).perp_dot(r - p);
    if doubled.abs() > 1e-6 {
        let slack = -1e-4 * doubled.abs();
        let mut y = lo.y + step / 2.0;
        while y < hi.y {
            let mut x = lo.x + step / 2.0;
            while x < hi.x {
                let at = Vec2::new(x, y);
                let e = [(q - p).perp_dot(at - p), (r - q).perp_dot(at - q), (p - r).perp_dot(at - r)];
                if e.iter().all(|&e| e * doubled.signum() >= slack) {
                    sample(at);
                }
                x += step;
            }
            y += step;
        }
    }
    (sum / count.max(1) as f32, most)
}

/// The levels whose sea runs out to the horizon (metres): the BSP's water
/// ends a few kilometres out (b30's an octagon 1200 world units, 3.7 km,
/// from its centre), and past it the sky's own water showed, bright and
/// unfogged, a white band between the fogged sea and the sky under the
/// horizon (the game's too). A skirt continues the level's water outward to
/// this radius, its last gap under the horizon the camera's height over this
/// (from 3 m over the water, 4·10⁻⁵ of a radian: a tenth of a pixel at 1440
/// lines). The rays reach 100 km (SolarikRaySettings), so every point of it
/// is in reach from anywhere on the island; the pane's sky mask is at a fixed
/// depth (GLASS_SKY_MASK_DISTANCE) whatever its distance. Other levels'
/// water is bounded by land.
const WATER_SKIRTS: [(&str, f32); 1] = [("b30", 80_000.0)];

/// A piece of a level's structure (its BSP's render triangles) placed above
/// its ground, lowered onto it: the vertices of `shader`'s triangles on
/// `map` within [`PLACEMENT_FIX_RADIUS`] across of `bottom` (the piece's
/// bottom centre as the map has it, world units) and no lower than it, by
/// `lower` world units.
#[derive(Debug, Clone, Copy)]
struct StructurePlacementFix {
    map: &'static str,
    shader: &'static str,
    bottom: [f32; 3],
    lower: f32,
}

/// The structure's pieces lowered onto their ground (the user on 29
/// November, of a30: "is it possible to lower or remove this floating tree
/// sprite?"; in the game too, shown by the traced shadow): one of a30's
/// filler pines, a single upright card of `trees_filler` 14.5 units tall on
/// the highland south-west of the first clearing, its bottom edge 0.70 to
/// 1.69 units above the slope beneath it (1.00 under its trunk), the slope
/// falling away toward the clearing so the trunk's shadow fell well short of
/// it. The card has no collision (the BSP's collision has no surface along
/// it), so the game's collision is unchanged and the viewer, which draws and
/// traces the structure from the map, is the one place to move it. Lowered
/// by 1.8, its whole bottom edge in the ground (the trunk's foot 0.8 under).
/// `HALO_RT_PLACEMENT_FIXES=0` the old.
const STRUCTURE_PLACEMENT_FIXES: [StructurePlacementFix; 1] =
    [StructurePlacementFix { map: "a30", shader: "levels\\a30\\shaders\\trees_filler", bottom: [-113.20, -43.88, 87.95], lower: 1.8 }];

/// How far across from a fix's bottom centre its vertices are (world units):
/// the a30 card's bottom edge is 4.8 long, its neighbours' nearest corners
/// 8 away.
const PLACEMENT_FIX_RADIUS: f32 = 3.0;

/// How far above its bottom centre a fix's vertices are at the most (world
/// units): the card is 14.5 tall.
const PLACEMENT_FIX_HEIGHT: f32 = 20.0;

impl StructurePlacementFix {
    /// Lowers the piece's vertices; how many were moved.
    fn apply(&self, vertices: &mut [halo_map::bsp::Vertex]) -> usize {
        let mut moved = 0;
        for v in vertices.iter_mut().filter(|v| self.holds(v.position)) {
            v.position[2] -= self.lower;
            moved += 1;
        }
        moved
    }

    fn holds(&self, p: [f32; 3]) -> bool {
        let across = ((p[0] - self.bottom[0]).powi(2) + (p[1] - self.bottom[1]).powi(2)).sqrt();
        across <= PLACEMENT_FIX_RADIUS && p[2] >= self.bottom[2] - 0.01 && p[2] <= self.bottom[2] + PLACEMENT_FIX_HEIGHT
    }
}

/// Whether [`STRUCTURE_PLACEMENT_FIXES`] apply: `HALO_RT_PLACEMENT_FIXES=0`
/// the old.
fn placement_fixes_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("HALO_RT_PLACEMENT_FIXES").map_or(true, |v| v.trim() != "0"))
}

/// The skirt's pieces: each outline edge cut so that none spans more than
/// this angle from the water's centre (radians), so that its far edge, a
/// chord, stays near the circle (at 2°, within 1.5·10⁻⁴ of the radius).
const WATER_SKIRT_PIECE_ANGLE: f32 = 2.0 * std::f32::consts::PI / 180.0;

/// How near each other a level's water surfaces' heights are to be one sea
/// (world units).
const WATER_SKIRT_HEIGHT_TOLERANCE: f32 = 0.1;

/// The water skirts' table (map, radius in metres): [`WATER_SKIRTS`], or
/// `HALO_RT_WATER_SKIRT`: `0` none, the old; `<map>:<metres>[,...]` a table
/// of its own (a radius tried, or another map's sea).
fn water_skirts() -> &'static [(String, f32)] {
    static SKIRTS: std::sync::OnceLock<Vec<(String, f32)>> = std::sync::OnceLock::new();
    SKIRTS.get_or_init(|| parse_water_skirts(std::env::var("HALO_RT_WATER_SKIRT").ok().as_deref()))
}

fn parse_water_skirts(text: Option<&str>) -> Vec<(String, f32)> {
    match text.map(str::trim) {
        None | Some("") => WATER_SKIRTS.iter().map(|(map, radius)| (map.to_string(), *radius)).collect(),
        Some("0") => Vec::new(),
        Some(text) => text
            .split(',')
            .filter_map(|entry| {
                let (map, radius) = entry.split_once(':')?;
                let radius = radius.trim().parse::<f32>().ok().filter(|r| *r > 0.0 && r.is_finite())?;
                Some((map.trim().to_string(), radius))
            })
            .collect(),
    }
}

/// A flat mesh's outer outline: its boundary edges (each of one triangle,
/// the vertices welded by position, a BSP's being split by material),
/// chained into loops in the direction its triangles run them, and of those
/// the one round the largest area (not an island's shore, nor a hole). None
/// if the edges do not close into a loop.
fn outer_outline(positions: &[[f32; 3]], indices: &[u32]) -> Option<Vec<[f32; 3]>> {
    // (welded to a thousandth of a world unit)
    let key = |p: [f32; 3]| p.map(|c| (c * 1000.0).round() as i64);
    let mut welded: HashMap<[i64; 3], u32> = HashMap::default();
    let mut points: Vec<[f32; 3]> = Vec::new();
    let ids: Vec<u32> = positions
        .iter()
        .map(|p| {
            *welded.entry(key(*p)).or_insert_with(|| {
                points.push(*p);
                points.len() as u32 - 1
            })
        })
        .collect();
    let mut uses: HashMap<(u32, u32), u32> = HashMap::default();
    let mut directed = Vec::new();
    for t in indices.chunks_exact(3) {
        let Some(v) = t.iter().map(|i| ids.get(*i as usize).copied()).collect::<Option<Vec<u32>>>() else { continue };
        if v[0] == v[1] || v[1] == v[2] || v[0] == v[2] {
            continue;
        }
        for k in 0..3 {
            let (a, b) = (v[k], v[(k + 1) % 3]);
            *uses.entry((a.min(b), a.max(b))).or_default() += 1;
            directed.push((a, b));
        }
    }
    let boundary: Vec<(u32, u32)> = directed.into_iter().filter(|(a, b)| uses[&((*a).min(*b), (*a).max(*b))] == 1).collect();
    let mut next: HashMap<u32, Vec<u32>> = HashMap::default();
    for &(a, b) in &boundary {
        next.entry(a).or_default().push(b);
    }
    let mut used: HashSet<(u32, u32)> = HashSet::default();
    let mut best: Option<(f32, Vec<u32>)> = None;
    for &(start, first) in &boundary {
        if used.contains(&(start, first)) {
            continue;
        }
        let mut chain = vec![start];
        let (mut from, mut to) = (start, first);
        let closed = loop {
            used.insert((from, to));
            if to == start {
                break true;
            }
            chain.push(to);
            from = to;
            match next.get(&from).and_then(|out| out.iter().copied().find(|n| !used.contains(&(from, *n)))) {
                Some(n) => to = n,
                None => break false,
            }
        };
        if !closed {
            return None;
        }
        let area = (0..chain.len())
            .map(|k| {
                let (p, q) = (points[chain[k] as usize], points[chain[(k + 1) % chain.len()] as usize]);
                p[0] * q[1] - q[0] * p[1]
            })
            .sum::<f32>()
            .abs();
        if best.as_ref().is_none_or(|(most, _)| area > *most) {
            best = Some((area, chain));
        }
    }
    best.map(|(_, chain)| chain.into_iter().map(|i| points[i as usize]).collect())
}

/// The skirt round a sea's outline (from [`outer_outline`], in its
/// direction): each edge cut into pieces of at most `piece_angle` from
/// `centre`, and each piece extruded straight out from the centre to
/// `radius`, at the outline's heights; its triangles wound as the sea's
/// beside them (each outline edge run back, the far side beyond it). None
/// where the outline is not seen whole from the centre (an edge turning
/// back, whose pieces would fold over one another), or reaches the radius.
fn water_skirt(outline: &[[f32; 3]], centre: [f32; 2], radius: f32, piece_angle: f32) -> Option<(Vec<[f32; 3]>, Vec<u32>)> {
    if outline.len() < 3 {
        return None;
    }
    let from_centre = |p: [f32; 3]| Vec2::new(p[0] - centre[0], p[1] - centre[1]);
    let mut turn = 0.0f32;
    for k in 0..outline.len() {
        let (a, b) = (from_centre(outline[k]), from_centre(outline[(k + 1) % outline.len()]));
        let cross = a.perp_dot(b);
        if a.length() >= radius || cross == 0.0 || cross * turn < 0.0 {
            return None;
        }
        turn = cross.signum();
    }
    // (inner points, then far, two vertices each)
    let mut positions = Vec::new();
    for k in 0..outline.len() {
        let (a, b) = (outline[k], outline[(k + 1) % outline.len()]);
        let angle = from_centre(a).angle_to(from_centre(b)).abs();
        let pieces = (angle / piece_angle).ceil().max(1.0) as usize;
        for piece in 0..pieces {
            let t = piece as f32 / pieces as f32;
            let p = [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t];
            let out = from_centre(p).normalize() * radius;
            positions.push(p);
            positions.push([centre[0] + out.x, centre[1] + out.y, p[2]]);
        }
    }
    let count = positions.len() as u32 / 2;
    let mut indices = Vec::with_capacity(count as usize * 6);
    for k in 0..count {
        let (a, a_far) = (2 * k, 2 * k + 1);
        let (b, b_far) = (2 * ((k + 1) % count), 2 * ((k + 1) % count) + 1);
        indices.extend([b, a, a_far, b, a_far, b_far]);
    }
    Some((positions, indices))
}

/// The affine map from a flat mesh's (x, y) to its texture coordinates, by
/// least squares: u's (x, y, 1) then v's, and the largest miss over its
/// vertices.
fn fit_texcoords(positions: &[[f32; 3]], texcoords: &[[f32; 2]]) -> Option<([[f32; 3]; 2], f32)> {
    let mut normal = [[0.0f64; 3]; 3];
    let mut right = [[0.0f64; 3]; 2];
    for (p, t) in positions.iter().zip(texcoords) {
        let row = [f64::from(p[0]), f64::from(p[1]), 1.0];
        for i in 0..3 {
            for j in 0..3 {
                normal[i][j] += row[i] * row[j];
            }
            for (k, side) in right.iter_mut().enumerate() {
                side[i] += row[i] * f64::from(t[k]);
            }
        }
    }
    let det = |m: [[f64; 3]; 3]| {
        m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
            + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
    };
    let whole = det(normal);
    if whole.abs() < 1e-12 {
        return None;
    }
    // (Cramer's rule)
    let solve = |side: [f64; 3]| {
        std::array::from_fn::<f64, 3, _>(|column| {
            let mut m = normal;
            for (row, value) in m.iter_mut().zip(side) {
                row[column] = value;
            }
            det(m) / whole
        })
    };
    let (u, v) = (solve(right[0]), solve(right[1]));
    let at = |map: [f64; 3], p: [f32; 3]| map[0] * f64::from(p[0]) + map[1] * f64::from(p[1]) + map[2];
    let miss = positions
        .iter()
        .zip(texcoords)
        .map(|(p, t)| (at(u, *p) - f64::from(t[0])).abs().max((at(v, *p) - f64::from(t[1])).abs()))
        .fold(0.0, f64::max);
    Some(([u.map(|c| c as f32), v.map(|c| c as f32)], miss as f32))
}

/// Halo triangles as a Solari-compatible mesh: positions, normals, UV0 and
/// tangents, u32 indices, no UV1.
/// A BSP's lightmap page as a texture: its stored values (Rgba8Unorm, read
/// as the game's combiners read them), linear filtered, clamped at its
/// edges, no mips (the game's lightmaps have none).
fn lightmap_page_image(cache: &CacheFile, datum: u32, page: usize) -> Option<Image> {
    let bitmap = halo_map::bitmap::bitmaps(cache, datum).ok()?.into_iter().nth(page)?;
    let decoded = bitmap.decode_rgba8(cache).ok()?;
    let mut image = Image::new(
        bevy::render::render_resource::Extent3d { width: decoded.width, height: decoded.height, depth_or_array_layers: 1 },
        bevy::render::render_resource::TextureDimension::D2,
        decoded.data,
        bevy::render::render_resource::TextureFormat::Rgba8Unorm,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.sampler = bevy::image::ImageSampler::Descriptor(bevy::image::ImageSamplerDescriptor {
        address_mode_u: bevy::image::ImageAddressMode::ClampToEdge,
        address_mode_v: bevy::image::ImageAddressMode::ClampToEdge,
        mag_filter: bevy::image::ImageFilterMode::Linear,
        min_filter: bevy::image::ImageFilterMode::Linear,
        ..default()
    });
    Some(image)
}

fn build_mesh(vertices: impl Iterator<Item = SourceVertex>, indices: &[u32], uv_scale: [f32; 2]) -> Mesh {
    build_mesh_oriented(vertices, indices, uv_scale, false)
}

/// [`build_mesh`] for a model's part, its triangles turned to face their
/// vertices' normals (see below).
fn build_model_mesh(vertices: impl Iterator<Item = SourceVertex>, indices: &[u32], uv_scale: [f32; 2]) -> Mesh {
    let _profile = bevy::render::diagnostic::profile_scope("main.model_mesh");
    build_mesh_oriented(vertices, indices, uv_scale, true)
}

fn build_mesh_oriented(vertices: impl Iterator<Item = SourceVertex>, indices: &[u32], uv_scale: [f32; 2], orient: bool) -> Mesh {
    let (mut positions, mut normals, mut uvs, mut tangents) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut sources = Vec::new();
    for v in vertices {
        sources.push((Vec3::from(v.position), Vec3::from(v.normal)));
        positions.push(halo_to_bevy(v.position, METERS_PER_WORLD_UNIT));
        normals.push(halo_to_bevy(v.normal, 1.0));
        uvs.push([v.texcoord[0] * uv_scale[0], v.texcoord[1] * uv_scale[1]]);
        let (n, t, b) = (Vec3::from(v.normal), Vec3::from(v.tangent), Vec3::from(v.binormal));
        let handedness = if n.cross(t).dot(b) < 0.0 { -1.0 } else { 1.0 };
        let [x, y, z] = halo_to_bevy(v.tangent, 1.0);
        tangents.push([x, y, z, handedness]);
    }
    // Halo's triangles are clockwise seen from the front (Direct3D);
    // Bevy's front faces are counter-clockwise. A few are wound against
    // their vertices' normals (a model's handful): the game culls them where
    // they face the camera and lights them by their normals where they face
    // away, where the rays' lighting finds them black. Turned to face their
    // normals (models only) where all three disagree, they fill their holes
    // and stay unseen from behind. Where only some do, they're seams whose
    // normals bend round an edge (the root of Johnson's cap bill, which the
    // game draws facing down): drawn from both sides, as turned they left a
    // notch seen from below.
    let mut wound = Vec::with_capacity(indices.len());
    for t in indices.chunks_exact(3) {
        let corner = |i: u32| sources.get(i as usize).copied().unwrap_or_default();
        let ((a, na), (b, nb), (c, nc)) = (corner(t[0]), corner(t[1]), corner(t[2]));
        // (clockwise from the front: the cross product points back)
        let back = (b - a).cross(c - a);
        let game = [t[0], t[2], t[1]];
        let turned = [t[0], t[1], t[2]];
        if !orient || back.dot(na + nb + nc) <= 0.0 {
            wound.extend(game);
        } else if [na, nb, nc].iter().all(|n| back.dot(*n) > 0.0) {
            wound.extend(turned);
        } else {
            wound.extend(game);
            wound.extend(turned);
        }
    }
    let indices = wound;

    Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD)
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uvs)
        .with_inserted_attribute(Mesh::ATTRIBUTE_TANGENT, tangents)
        .with_inserted_indices(Indices::U32(indices))
}

#[cfg(test)]
mod tests {
    use super::*;
    use halo_map::objects::ObjectKind;

    /// The sheen's scope: the hull's shaders by default, everything with
    /// `all`, a tuned prefix in or out of it.
    #[test]
    fn sheen_scope() {
        let hull = "scenery\\vehicles\\poa\\shaders\\poa-a";
        let bridge = "levels\\a10\\shaders\\poaa-burnt";
        let wall = "levels\\b30\\shaders\\metal flat generic";
        let none: Vec<(String, f32)> = Vec::new();
        let default = parse_sheen(None);
        assert_eq!(sheen_gain(hull, default, &none), Some(SHEEN_GAIN));
        assert_eq!(sheen_gain(bridge, default, &none), Some(SHEEN_GAIN));
        assert_eq!(sheen_gain(wall, default, &none), None);
        assert_eq!(sheen_gain(wall, parse_sheen(Some("all")), &none), Some(SHEEN_GAIN));
        assert_eq!(sheen_gain(wall, parse_sheen(Some("ALL,2")), &none), Some(2.0));
        assert_eq!(sheen_gain(hull, parse_sheen(Some("0")), &none), None);
        assert_eq!(sheen_gain(hull, parse_sheen(Some("0.5")), &none), Some(0.5));
        assert_eq!(sheen_gain(wall, parse_sheen(Some("0.5")), &none), None);
        let tune = parse_prefix_table(Some("levels\\b30\\=0.7; Scenery\\Vehicles\\poa\\=0"));
        assert_eq!(sheen_gain(wall, default, &tune), Some(0.7));
        assert_eq!(sheen_gain(hull, default, &tune), None);
        assert_eq!(sheen_gain(bridge, default, &tune), Some(SHEEN_GAIN));
    }

    /// `HALO_RT_BUMP_OVERRIDE`: unset or `1` the table, `0` nothing, entries
    /// with their values left out from the end; a bad one left out alone.
    #[test]
    fn bump_override_parses() {
        assert_eq!(parse_bump_overrides(None), Some(vec![]));
        assert_eq!(parse_bump_overrides(Some("1")), Some(vec![]));
        assert_eq!(parse_bump_overrides(Some(" 0 ")), None);
        let entry = |shader: &str, path: &str| BumpOverrideEntry { shader: shader.into(), path: Some(path.into()), ..Default::default() };
        assert_eq!(
            parse_bump_overrides(Some("Levels\\B30\\shaders\\cliffs = C:\\my maps\\a.png ; x=b.png,2,3;bad;y=c.png,2;z=d.png,1,1.5,0.5,0;")),
            Some(vec![
                entry("levels\\b30\\shaders\\cliffs", "C:\\my maps\\a.png"),
                BumpOverrideEntry { scale: Some([2.0, 3.0]), ..entry("x", "b.png") },
                BumpOverrideEntry { scale: Some([1.0, 1.5]), strength: Some(0.5), flip_green: Some(false), ..entry("z", "d.png") },
            ])
        );
        assert_eq!(parse_bump_override("x=,1,1,2"), Some(BumpOverrideEntry { path: None, strength: Some(2.0), scale: Some([1.0, 1.0]), ..entry("x", "") }));
        for bad in ["", "=a.png", "x", "x=a.png,0,1", "x=a.png,-1,1", "x=a.png,1,1,-1", "x=a.png,1,1,nan", "x=a.png,1,1,1,2", "x=a.png,1,1,1,1,1", "x=a.png,1,,1"] {
            assert_eq!(parse_bump_override(bad), None, "{bad}");
        }
    }

    /// The table: b30's cliffs and b40's canyon walls alone, by any case; an entry over it keeps
    /// what it leaves out; another shader takes the plain defaults.
    #[test]
    fn bump_override_table() {
        let cliffs = "levels\\b30\\shaders\\cliffs";
        let default = bump_override("Levels\\b30\\Shaders\\Cliffs", Some(&[])).unwrap();
        assert_eq!((default.scale, default.strength, default.flip_green), ([1.0, 1.0], 1.5, true));
        assert!(matches!(default.source, BumpSource::Embedded(png) if png.starts_with(b"\x89PNG")));
        assert_eq!(bump_override(cliffs, None), None);
        for other in ["levels\\a30\\shaders\\cliff rock", "levels\\b30\\shaders\\cliffs2", "levels\\b40\\shaders\\b40_cliff_snow"] {
            assert_eq!(bump_override(other, Some(&[])), None, "{other}");
        }
        let canyon = bump_override("levels\\b40\\shaders\\b40_cliff_wall", Some(&[])).unwrap();
        assert_ne!(canyon.source, default.source);
        let setting = parse_bump_overrides(Some("levels\\b30\\shaders\\cliffs=a.png;x=b.png")).unwrap();
        let file = |path: &str| BumpSource::File(path.into());
        assert_eq!(bump_override(cliffs, Some(&setting)), Some(ChosenBump { source: file("a.png"), ..default.clone() }));
        assert_eq!(bump_override("x", Some(&setting)), Some(ChosenBump { source: file("b.png"), scale: [1.0, 1.0], strength: 1.0, flip_green: false }));
        let setting = parse_bump_overrides(Some("levels\\b30\\shaders\\cliffs=,1,1,1,0;x=")).unwrap();
        assert_eq!(bump_override(cliffs, Some(&setting)), Some(ChosenBump { strength: 1.0, flip_green: false, ..default }));
        assert_eq!(bump_override("x", Some(&setting)), None);
    }

    /// The built-in maps decode, b40's at its base map's size; b30's makes
    /// an image of its size with all its mips, once.
    #[test]
    fn bump_override_built_in_map_decodes() {
        let (row, mut images, mut textures) = (&BUMP_OVERRIDES[0], Assets::<Image>::default(), TextureCache::default());
        let shape = (row.scale, row.strength, row.flip_green);
        let first = textures.normal_override(row.shader, "built in", "png", || Ok(row.png.into()), shape, &mut images).unwrap();
        let again = textures.normal_override(row.shader, "built in", "png", || panic!("made twice"), shape, &mut images);
        assert_eq!(again.as_ref(), Some(&first));
        let image = images.get(&first).unwrap();
        assert_eq!((image.width(), image.height(), image.texture_descriptor.mip_level_count), (1024, 256, 11));
        let normal = |t: &[u8]| Vec3::new(t[0] as f32, t[1] as f32, t[2] as f32) / 127.5 - 1.0;
        let data = image.data.as_ref().unwrap();
        // (unit, opaque; the green lines at the edges gone, the mean upright)
        assert!(data.chunks_exact(4).all(|t| (normal(t).length() - 1.0).abs() < 0.02 && t[3] == 255));
        let tilt = |row: usize| data[row * 4096..(row + 1) * 4096].chunks_exact(4).map(|t| normal(t).z.min(1.0).acos()).sum::<f32>() / 1024.0;
        assert!([0, 1, 254, 255].into_iter().all(|row| tilt(row).to_degrees() < 20.0), "{} {}", tilt(0).to_degrees(), tilt(255).to_degrees());
        let last = normal(&data[data.len() - 4..]);
        assert!(last.z > 0.99, "{last}");
        let row = &BUMP_OVERRIDES[1];
        let canyon = textures.normal_override(row.shader, "built in", "png", || Ok(row.png.into()), shape, &mut images).unwrap();
        let image = images.get(&canyon).unwrap();
        assert_eq!((image.width(), image.height(), image.texture_descriptor.mip_level_count), (512, 1024, 11));
        // (a file that isn't an image: none, and no panic)
        assert!(textures.normal_override("x", "nothing", "png", || Ok(b"no".as_slice().into()), shape, &mut images).is_none());
    }

    /// The gloss's tuning: `<prefix>=<strength>[,<roughness>]`, over the
    /// Autumn's table; the "previous" string gives 0.56 back.
    #[test]
    fn gloss_tuning() {
        let tune = parse_gloss_tune(Some("Levels\\A10\\shaders\\=2,0.3; levels\\d40\\=1 ;bad; =1,0.2;x=,0.4;y=0.5,9"));
        assert_eq!(tune.len(), 3);
        assert_eq!(tune[0], ("levels\\a10\\shaders\\".to_string(), 2.0, Some(0.3)));
        assert_eq!(tune[1], ("levels\\d40\\".to_string(), 1.0, None));
        assert_eq!(tune[2], ("y".to_string(), 0.5, Some(1.0)));
        let none: Vec<GlossTune> = Vec::new();
        let steel = "levels\\a10\\shaders\\steel";
        let d40 = "levels\\d40\\shaders\\lt steel";
        let forerunner = "levels\\b30\\shaders\\metal flat generic";
        // the table: the Autumn's interior sharper, its hull plating, the
        // boarding craft and d40's ground at the default
        let near = |got: Option<(f32, f32)>, want: (f32, f32)| got.is_some_and(|g| (g.0 - want.0).abs() < 1e-5 && (g.1 - want.1).abs() < 1e-6);
        assert!(near(gloss_for(steel, 1.5, 0.56, &none), (2.5, AUTUMN_GLOSS_ROUGHNESS)));
        assert!(near(gloss_for(d40, 1.5, 0.56, &none), (2.5, AUTUMN_GLOSS_ROUGHNESS)));
        assert_eq!(gloss_for("levels\\a10\\shaders\\poaa", 1.5, 0.56, &none), Some((1.5, 0.56)));
        assert_eq!(gloss_for("levels\\a10\\shaders\\c board wall", 1.5, 0.56, &none), Some((1.5, 0.56)));
        assert_eq!(gloss_for("levels\\d40\\shaders\\d40_terrain", 1.5, 0.56, &none), Some((1.5, 0.56)));
        assert_eq!(gloss_for(forerunner, 1.5, 0.56, &none), Some((1.5, 0.56)));
        assert_eq!(gloss_for(steel, 0.0, 0.56, &none), None);
        // the previous build
        let previous = parse_gloss_tune(Some("levels\\a10\\shaders\\=1.5,0.56;levels\\d40\\shaders\\=1.5,0.56"));
        for shader in [steel, d40, "levels\\a10\\shaders\\poaa-burnt", forerunner] {
            assert_eq!(gloss_for(shader, 1.5, 0.56, &previous), Some((1.5, 0.56)));
        }
        // a strength alone keeps the table's roughness; 0 none
        let strength = parse_gloss_tune(Some("levels\\a10\\=3;levels\\d40\\=0"));
        assert_eq!(gloss_for(steel, 1.5, 0.56, &strength), Some((3.0, AUTUMN_GLOSS_ROUGHNESS)));
        assert_eq!(gloss_for(d40, 1.5, 0.56, &strength), None);
    }

    /// The grav lift's inside switch: unset the default, `0` none, a
    /// number that share (at most the cap), anything else the default with
    /// a warning.
    #[test]
    fn back_share_parsing() {
        let parse = |v| parse_back_share(v, 0.4, 0.9);
        assert_eq!(parse(None), (Some(0.4), true));
        assert_eq!(parse(Some("0")), (None, true));
        assert_eq!(parse(Some(" 0.0 ")), (None, true));
        assert_eq!(parse(Some("0.25")), (Some(0.25), true));
        assert_eq!(parse(Some("1")), (Some(0.9), true));
        assert_eq!(parse(Some("lots")), (Some(0.4), false));
        assert_eq!(parse(Some("-1")), (Some(0.4), false));
        assert_eq!(parse(Some("inf")), (Some(0.4), false));
        assert_eq!(parse(Some("")), (Some(0.4), false));
    }

    /// The back's radiance against the front's, by shader: the light cards
    /// and b40's cones whole, the grav lift's column its inside share set
    /// against what its front keeps, others none; none with backs off. And
    /// the front's share: the grav lift's what its inside leaves.
    #[test]
    fn back_share_per_shader() {
        let close = |a: Option<f32>, b: f32| a.is_some_and(|a| (a - b).abs() < 1e-6);
        let lift = Some(0.5);
        assert_eq!(back_share_for("levels\\c20\\shaders\\c20 light bright white", true, lift), Some(1.0));
        assert_eq!(back_share_for("levels\\b40\\shaders\\B40_VOLUMELIGHT", true, lift), Some(1.0));
        assert!(close(back_share_for(GRAV_LIFT_SHADER, true, lift), 1.0));
        assert!(close(back_share_for("Levels\\A50\\Shaders\\Grav Lift Energy", true, Some(0.25)), 1.0 / 3.0));
        assert_eq!(back_share_for(GRAV_LIFT_SHADER, true, None), None);
        assert_eq!(back_share_for("levels\\a50\\shaders\\covenant light bright white", true, lift), None);
        assert_eq!(back_share_for(GRAV_LIFT_SHADER, false, lift), None);
        assert_eq!(back_share_for("levels\\c20\\shaders\\c20 light bright white", false, lift), None);
        assert_eq!(front_share_for(GRAV_LIFT_SHADER, Some(0.25)), 0.75);
        assert_eq!(front_share_for(GRAV_LIFT_SHADER, None), 1.0);
        assert_eq!(front_share_for("levels\\c20\\shaders\\c20 light bright white", Some(0.25)), 1.0);
        // (the front's and the back's light together the column's whole)
        let front = front_share_for(GRAV_LIFT_SHADER, Some(GRAV_LIFT_INSIDE_SHARE));
        let back = back_share_for(GRAV_LIFT_SHADER, true, Some(GRAV_LIFT_INSIDE_SHARE)).unwrap() * front;
        assert!((front + back - 1.0).abs() < 1e-6 && (back - GRAV_LIFT_INSIDE_SHARE).abs() < 1e-6);
    }

    /// The a30 card's fix moves its own four corners and none of its
    /// neighbours' (corners as the map has them).
    #[test]
    fn placement_fix_moves_the_card_alone() {
        let fix = STRUCTURE_PLACEMENT_FIXES[0];
        let at = |p: [f32; 3]| halo_map::bsp::Vertex { position: p, ..Default::default() };
        let mut vertices = vec![
            at([-111.857, -45.865, 102.482]),
            at([-114.541, -41.890, 87.952]),
            at([-111.857, -45.865, 87.952]),
            at([-114.541, -41.890, 102.482]),
            // the neighbouring cards' bottom centres and the ground beneath the card
            at([-104.71, -45.78, 81.13]),
            at([-110.40, -52.67, 83.26]),
            at([-113.20, -43.88, 86.96]),
        ];
        assert_eq!(fix.apply(&mut vertices), 4);
        assert!((vertices[1].position[2] - (87.952 - 1.8)).abs() < 1e-4);
        assert_eq!(vertices[4].position[2], 81.13);
        assert_eq!(vertices[6].position[2], 86.96);
    }

    /// A strip of two needles along u (0 to 0.5 and 0.5 to 1), one quad each,
    /// retracted by function C as the Needler's (scale -1, cut 1/128).
    fn two_needles() -> PaneSource {
        let mut positions = Vec::new();
        let mut uvs = Vec::new();
        let mut indices = Vec::new();
        for (k, (u0, u1)) in [(0.0f32, 0.5f32), (0.5, 1.0)].into_iter().enumerate() {
            let base = positions.len() as u32;
            let x = k as f32;
            positions.extend([Vec3::new(x, 0.0, 0.0), Vec3::new(x + 1.0, 0.0, 0.0), Vec3::new(x + 1.0, 0.1, 0.0), Vec3::new(x, 0.1, 0.0)]);
            uvs.extend([Vec2::new(u0, 0.0), Vec2::new(u1, 0.0), Vec2::new(u1, 1.0), Vec2::new(u0, 1.0)]);
            indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
        }
        PaneSource {
            tint: [1.0; 3],
            normals: vec![Vec3::Z; positions.len()],
            tangents: vec![Vec4::new(1.0, 0.0, 0.0, 1.0); positions.len()],
            positions,
            uvs,
            indices,
            retract: Some(PaneRetract { function: 2, scale: -1.0, cut: 1.0 / 128.0 }),
        }
    }

    fn mesh_uvs(mesh: &Mesh) -> Vec<[f32; 2]> {
        match mesh.attribute(Mesh::ATTRIBUTE_UV_0) {
            Some(VertexAttributeValues::Float32x2(values)) => values.clone(),
            _ => Vec::new(),
        }
    }

    /// A crystal's shadow glass is cut back where its texture's offset puts
    /// its u before the map's black first column: whole at full ammunition
    /// (but the sliver within that column), the first needle gone and the
    /// second cut along its length halfway through, nothing at none.
    #[test]
    fn shadow_pane_retracts_by_its_function() {
        let source = two_needles();
        assert_eq!(source.mesh(None).map(|m| mesh_uvs(&m).len()), Some(12));
        let full = source.cut(&[0.0, 0.7, 0.0, 0.0]).unwrap();
        assert!((full - 1.0 / 128.0).abs() < 1e-3);
        let half = source.cut(&[0.0, 0.0, 0.75, 0.0]).unwrap();
        let mesh = source.mesh(Some(half)).unwrap();
        let uvs = mesh_uvs(&mesh);
        assert!(uvs.iter().all(|uv| uv[0] >= half - 1e-5));
        // (the second needle alone, cut along x from 1.5ish to 2: its first
        // triangle cut to a quad, two, its second to a triangle)
        assert_eq!(uvs.len(), 9);
        let positions = match mesh.attribute(Mesh::ATTRIBUTE_POSITION) {
            Some(VertexAttributeValues::Float32x3(values)) => values.clone(),
            _ => Vec::new(),
        };
        assert!(positions.iter().all(|p| p[0] >= 1.5 && p[0] <= 2.0 + 1e-5));
        assert!(source.mesh(source.cut(&[0.0, 0.0, 1.0, 0.0])).is_none());
        // (one with no animation is never cut back)
        let still = PaneSource { retract: None, ..two_needles() };
        assert_eq!(still.cut(&[1.0; 4]), None);
    }

    /// A square sea round a square island, as two loops of boundary edges,
    /// its vertices split at a seam as a BSP's are by material: the outline
    /// is the outer square, in the direction its triangles run it.
    fn square_sea() -> (Vec<[f32; 3]>, Vec<u32>) {
        let ring = |r: f32| [[-r, -r, 0.0], [r, -r, 0.0], [r, r, 0.0], [-r, r, 0.0]];
        let (outer, inner) = (ring(10.0), ring(2.0));
        let mut positions = Vec::new();
        let mut indices = Vec::new();
        // (each side's quad its own four vertices: welded by position)
        for k in 0..4 {
            let base = positions.len() as u32;
            positions.extend([outer[k], outer[(k + 1) % 4], inner[(k + 1) % 4], inner[k]]);
            indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
        }
        (positions, indices)
    }

    /// A triangle's turn seen from above (twice its signed area).
    fn turn(positions: &[[f32; 3]], t: &[u32]) -> f32 {
        let [a, b, c] = [t[0], t[1], t[2]].map(|i| Vec2::new(positions[i as usize][0], positions[i as usize][1]));
        (b - a).perp_dot(c - a)
    }

    #[test]
    fn water_outline_is_the_outer_loop() {
        let (positions, indices) = square_sea();
        let outline = outer_outline(&positions, &indices).unwrap();
        assert_eq!(outline.len(), 4);
        assert!(outline.iter().all(|p| p[0].abs() == 10.0 && p[1].abs() == 10.0));
        // (run as the triangles run it: the first triangle's first edge)
        let start = outline.iter().position(|p| *p == [-10.0, -10.0, 0.0]).unwrap();
        assert_eq!(outline[(start + 1) % 4], [10.0, -10.0, 0.0]);
        // (one side gone: the sea a C, its outline the one loop round it all)
        assert_eq!(outer_outline(&positions, &indices[..indices.len() - 6]).map(|o| o.len()), Some(8));
    }

    #[test]
    fn water_skirt_reaches_the_radius_wound_as_the_sea() {
        let (positions, indices) = square_sea();
        let outline = outer_outline(&positions, &indices).unwrap();
        let (skirt, skirt_indices) = water_skirt(&outline, [0.0, 0.0], 1000.0, 10f32.to_radians()).unwrap();
        // (each side 90 degrees from the centre: nine pieces, two triangles each)
        assert_eq!(skirt.len(), 4 * 9 * 2);
        assert_eq!(skirt_indices.len(), 4 * 9 * 6);
        for pair in skirt.chunks_exact(2) {
            let (inner, far) = (Vec2::new(pair[0][0], pair[0][1]), Vec2::new(pair[1][0], pair[1][1]));
            assert!((far.length() - 1000.0).abs() < 1e-2);
            assert!(inner.normalize().abs_diff_eq(far.normalize(), 1e-5));
            assert!(inner.x.abs().max(inner.y.abs()) == 10.0);
        }
        // (every triangle turned the sea's way, none folded)
        let sea = turn(&positions, &indices[..3]).signum();
        assert!(skirt_indices.chunks_exact(3).all(|t| turn(&skirt, t) * sea > 0.0));
        // (an outline that turns back from the centre, or reaches the radius: none)
        let notched = [[-10.0, -10.0, 0.0], [10.0, -10.0, 0.0], [10.0, 10.0, 0.0], [0.0, -5.0, 0.0], [-10.0, 10.0, 0.0]];
        assert!(water_skirt(&notched, [0.0, 0.0], 1000.0, 0.1).is_none());
        assert!(water_skirt(&outline, [0.0, 0.0], 12.0, 0.1).is_none());
    }

    #[test]
    fn water_texcoords_fit_and_skirt_switch() {
        let positions = [[0.0, 0.0, 0.0], [100.0, 0.0, 0.0], [0.0, 100.0, 0.0], [50.0, 70.0, 0.0]];
        let texcoords = positions.map(|p| [0.004 * p[0] + 0.5, -0.004 * p[1] + 0.5]);
        let (uv, miss) = fit_texcoords(&positions, &texcoords).unwrap();
        assert!(miss < 1e-5);
        assert!((uv[0][0] - 0.004).abs() < 1e-7 && (uv[1][1] + 0.004).abs() < 1e-7 && (uv[0][2] - 0.5).abs() < 1e-6);
        assert_eq!(parse_water_skirts(None), vec![("b30".to_string(), 80_000.0)]);
        assert!(parse_water_skirts(Some("0")).is_empty());
        assert_eq!(parse_water_skirts(Some("b30:60000, a10:5000")), vec![("b30".to_string(), 60_000.0), ("a10".to_string(), 5_000.0)]);
    }

    fn placement(rotation: [f32; 3]) -> Placement {
        Placement {
            kind: ObjectKind::Scenery,
            definition: TagRef { group: 0, datum: None },
            position: [0.0; 3],
            rotation,
            on_bsp_flags: 1,
            not_automatic: false,
            region_permutations: [0; 8],
            light: None,
        }
    }

    /// An object's local forward (Halo +x) must end up along its yawed
    /// Halo forward, converted to Bevy.
    #[test]
    fn yaw_turns_forward_counter_clockwise() {
        let t = placement_transform(&placement([std::f32::consts::FRAC_PI_2, 0.0, 0.0]));
        // Halo +x in Bevy is +x; after a quarter turn it should face Halo +y,
        // which is Bevy -z.
        let forward = t.rotation * Vec3::X;
        assert!(forward.abs_diff_eq(Vec3::NEG_Z, 1e-5), "{forward}");
        // up stays up
        assert!((t.rotation * Vec3::Y).abs_diff_eq(Vec3::Y, 1e-5));
    }

    #[test]
    fn card_light_parses_and_matches() {
        let tuned = parse_card_light(" C20 : 0.5 : 0.25 ,c10:0.8,bad,:1,a50:x,b30:1:2:3,d40:-1,,b40:0.7:inf");
        assert_eq!(tuned, vec![("c20".to_string(), 0.5, 0.25), ("c10".to_string(), 0.8, 0.8), ("d40".to_string(), 0.0, 0.0)]);
        // (the variable's first, then the table's, then the whole light)
        assert_eq!(card_light_in(&tuned, "c20"), (0.5, 0.25));
        assert_eq!(card_light_in(&tuned, "C10"), (0.8, 0.8));
        assert_eq!(card_light_in(&[], "c20"), (CARD_LIGHT[0].1, CARD_LIGHT[0].2));
        assert_eq!(card_light_in(&[], "b40"), (1.0, 1.0));
        // (c20:1, the old)
        assert_eq!(card_light_in(&parse_card_light("c20:1"), "c20"), (1.0, 1.0));
    }

    #[test]
    fn panel_radiance_matches_the_lights_luminance() {
        let pi = std::f32::consts::PI;
        let energy = Vec3::new(0.01, 0.02, 0.04);
        let cyan = Vec3::new(0.0, 1.0, 1.0);
        // (its own hue: the power's luminance the lumens asked)
        let (radiance, matched) = panel_radiance(3858.0, energy, cyan, None, None).unwrap();
        assert!((luminance_of(pi * radiance * energy) - 3858.0).abs() < 0.5);
        assert!((radiance - cyan * SELF_ILLUMINATION_RADIANCE * matched).length() < 1e-2);
        assert_eq!(radiance.x, 0.0);
        // (the tag's hue: the same luminance, the power in that hue)
        let hue = Vec3::new(0.122, 0.024, 1.0);
        let (tinted, same) = panel_radiance(3858.0, energy, cyan, Some(hue), None).unwrap();
        assert_eq!(same, matched);
        let power = pi * tinted * energy;
        assert!((luminance_of(power) - 3858.0).abs() < 0.5);
        assert!((power / power.z - hue / hue.z).length() < 1e-4);
        // (a gain given: that over self-illumination's radiance)
        let (given, _) = panel_radiance(3858.0, energy, cyan, None, Some(100.0)).unwrap();
        assert!((given - cyan * SELF_ILLUMINATION_RADIANCE * 100.0).length() < 1e-2);
        // (nothing lit, nothing cast)
        assert!(panel_radiance(3858.0, Vec3::ZERO, cyan, None, None).is_none());
    }

    #[test]
    fn panel_triangles_facing_in_are_told() {
        let middle = Vec3::ZERO;
        let corners = [Vec3::new(1.0, 0.0, 0.0), Vec3::new(1.0, 1.0, 0.0), Vec3::new(1.0, 0.0, 1.0)];
        // (an outer face, its normals away from the middle)
        assert!(!faces_inward(corners, [Vec3::X; 3], middle));
        // (a ring's inner face, toward it)
        assert!(faces_inward(corners, [Vec3::NEG_X; 3], middle));
        // (by its place: the shell's at the reach, the eye's at half of it)
        assert!(!within_core(corners, middle, 1.0));
        assert!(within_core(corners.map(|c| c * 0.5), middle, 1.0));
    }

    #[test]
    fn emitter_light_parses_and_matches() {
        let tuned = parse_emitter_light(" Pelican_Bay = 4 ;monitors=2;bad;=3;x=y;holo=-1;;a=inf");
        assert_eq!(tuned, vec![("pelican_bay".to_string(), 4.0), ("monitors".to_string(), 2.0), ("holo".to_string(), 0.0)]);
        // (by a part of the name, ignoring case; the first that matches)
        assert_eq!(tuned_emitter_light(&tuned, "vehicles\\pelican\\shaders\\pelican_bay"), Some(4.0));
        assert_eq!(tuned_emitter_light(&tuned, "LEVELS\\A10\\SHADERS\\MONITORS"), Some(2.0));
        assert_eq!(tuned_emitter_light(&tuned, "vehicles\\pelican\\shaders\\hull"), None);
        // (a backslash in a name part)
        assert_eq!(tuned_emitter_light(&parse_emitter_light("pelican\\shaders\\pelican_bay=1"), "vehicles\\pelican\\shaders\\pelican_bay"), Some(1.0));
        // (the table's row, the variable unset)
        if std::env::var_os("HALO_RT_EMITTER_LIGHT").is_none() && std::env::var_os("HALO_RT_SHIP_LIGHT").is_none() {
            assert_eq!(emitter_light_gain("levels\\a10\\shaders\\monitors"), 16.0);
            assert_eq!(emitter_light_gain("vehicles\\pelican\\shaders\\pelican_bay"), 1.0);
            assert_eq!(emitter_light_gain("vehicles\\pelican\\shaders\\hull"), 1.0);
        }
    }

    #[test]
    fn sharp_coat_is_the_elites_armour_alone() {
        // (the Elites' armour; never Chief's, the plain coats' nor the
        // Covenant vehicles', which share the Elites' coat numbers)
        for name in ELITE_ARMOUR.iter().chain([&ELITE_SPECIAL_ARMOUR]) {
            assert!(!pearl_coat(name) && !plain_coat(name), "{name}");
        }
        for name in CHIEF_ARMOUR {
            assert!(!sharp_coat(name), "{name}");
        }
        assert!(!sharp_coat("characters\\hunter\\shaders\\hunter torso"));
        assert!(!sharp_coat("characters\\captain\\shaders\\captain_eyes"));
        assert!(!sharp_coat("vehicles\\banshee\\shaders\\banshee"));
        // (unless switched off or the coat is)
        if std::env::var_os("HALO_RT_ELITE_SHARP_COAT").is_none() && std::env::var_os("HALO_RT_ELITE_COAT").is_none() {
            assert!(sharp_coat("characters\\elite\\shaders\\elite torso"));
            assert!(sharp_coat("CHARACTERS\\elite\\elite_special\\shaders\\elite special body"));
        }
    }

    #[test]
    fn gold_elite_mirror_parses_its_variable() {
        let default = GoldMirror { roughness: GOLD_MIRROR_ROUGHNESS, colour: None };
        assert_eq!(parse_gold_elite_mirror(None), Some(default));
        assert_eq!(parse_gold_elite_mirror(Some("0")), None);
        assert_eq!(parse_gold_elite_mirror(Some(" 0.0 ")), None);
        assert_eq!(parse_gold_elite_mirror(Some("off")), None);
        assert_eq!(parse_gold_elite_mirror(Some("0.1,1")), None);
        assert_eq!(parse_gold_elite_mirror(Some("0.12")), Some(GoldMirror { roughness: 0.12, colour: None }));
        assert_eq!(parse_gold_elite_mirror(Some("0.001")), Some(GoldMirror { roughness: 0.01, colour: None }));
        assert_eq!(parse_gold_elite_mirror(Some("3")), Some(GoldMirror { roughness: 1.0, colour: None }));
        assert_eq!(
            parse_gold_elite_mirror(Some("0.05, 1, 0.5, 2")),
            Some(GoldMirror { roughness: 0.05, colour: Some([255, 128, 255]) })
        );
    }

    #[test]
    fn hunter_metal_parses_its_variable() {
        let default = HunterMetal { roughness: HUNTER_METAL_ROUGHNESS, lift: HUNTER_METAL_LIFT, polish: HUNTER_METAL_POLISH, tint: None };
        assert_eq!(parse_hunter_metal(None), Some(default));
        assert_eq!(parse_hunter_metal(Some("0")), None);
        assert_eq!(parse_hunter_metal(Some(" 0.0 ")), None);
        assert_eq!(parse_hunter_metal(Some("off")), None);
        assert_eq!(parse_hunter_metal(Some("0.2,100,0.5,1")), None);
        assert_eq!(parse_hunter_metal(Some("0.2")), Some(HunterMetal { roughness: 0.2, ..default }));
        assert_eq!(parse_hunter_metal(Some("0.001")), Some(HunterMetal { roughness: 0.03, ..default }));
        assert_eq!(parse_hunter_metal(Some("0.2, 300")), Some(HunterMetal { roughness: 0.2, lift: 255.0, ..default }));
        assert_eq!(parse_hunter_metal(Some("0.2,120,0.8")), Some(HunterMetal { roughness: 0.2, lift: 120.0, polish: 0.8, tint: None }));
        assert_eq!(
            parse_hunter_metal(Some("0.35, 160, 0.5, 0.5, 0.6, 2")),
            Some(HunterMetal { roughness: 0.35, lift: 160.0, polish: 0.5, tint: Some([128, 153, 255]) })
        );
    }

    #[test]
    fn hunter_shaders_are_the_hunters_alone() {
        for name in ["hunter torso", "hunter arm and legs", "hunter head", "hunter arm huge", "fuel_gun"] {
            assert!(hunter_shader(&format!("characters\\hunter\\shaders\\{name}")));
        }
        assert!(hunter_shader("CHARACTERS\\Hunter\\Shaders\\hunter torso"));
        assert!(!hunter_shader("characters\\elite\\shaders\\elite torso"));
        assert!(!hunter_shader("weapons\\fuel rod\\shaders\\fuel_gun"));
        assert!(!hunter_shader("characters\\hunter"));
    }

    #[test]
    fn gold_change_colour_is_the_commanders_alone() {
        // (the actor variants' change colours, as the bridge's 8 bits: the
        // commanders' gold; the minors' blue, the majors' red, the stealth
        // Elites' white (the biped's own), the spec-ops' black)
        assert!(gold_change_colour([75, 61, 14]));
        for other in [[80, 77, 136], [64, 21, 22], [255, 255, 255], [0, 0, 0], [128, 128, 128], [20, 16, 4], [40, 120, 30]] {
            assert!(!gold_change_colour(other), "{other:?}");
        }
        // (and the mirror's own colour is a gold too)
        assert!(gold_change_colour(GOLD_MIRROR_COLOUR));
    }

    #[test]
    fn elite_rank_colours_by_hue() {
        use EliteRankColour::*;
        // (the actor variants' colours, as tagged and in the bridge's sixteenths)
        for blue in [[80, 77, 136], [80, 80, 143], [40, 60, 200], [90, 60, 160]] {
            assert_eq!(elite_rank_colour(blue), Blue, "{blue:?}");
        }
        for red in [[64, 21, 22], [64, 16, 16], [200, 30, 60], [120, 40, 20]] {
            assert_eq!(elite_rank_colour(red), Red, "{red:?}");
        }
        assert_eq!(elite_rank_colour([75, 61, 14]), Gold);
        assert_eq!(elite_rank_colour([80, 64, 16]), Gold);
        // (stealth white, spec-ops black, greys, near black, other hues)
        for other in [[255, 255, 255], [0, 0, 0], [128, 128, 128], [80, 80, 90], [20, 4, 4], [10, 10, 30], [40, 120, 30], [40, 160, 160]] {
            assert_eq!(elite_rank_colour(other), Other, "{other:?}");
        }
    }

    #[test]
    fn elite_color_boost_richer_blue_and_red_alone() {
        let boost = ELITE_COLOR_BOOST;
        let hsv = |c: [u8; 3]| {
            let c = c.map(|c| c as f32);
            let (max, min) = (c[0].max(c[1]).max(c[2]), c[0].min(c[1]).min(c[2]));
            ((max - min) / max, max / 255.0)
        };
        for colour in [[80, 80, 143], [64, 16, 16], [80, 77, 136], [64, 21, 22]] {
            let rich = boost.apply(colour);
            let ((s0, v0), (s1, v1)) = (hsv(colour), hsv(rich));
            assert!(s1 > s0 + 0.05 && v1 > v0 * 1.15,"{colour:?} -> {rich:?}");
            assert_eq!(elite_rank_colour(rich), elite_rank_colour(colour), "{colour:?} -> {rich:?}");
            // (the hue kept: the channels' order)
            let order = |c: [u8; 3]| { let mut i = [0, 1, 2]; i.sort_by_key(|&k| c[k]); i };
            assert_eq!(order(rich)[2], order(colour)[2], "{colour:?} -> {rich:?}");
        }
        assert_eq!(boost.apply([80, 80, 143]), [43, 43, 255]);
        assert_eq!(boost.apply([64, 16, 16]), [115, 9, 9]);
        assert_eq!(EliteColorBoost { saturation: 0.4, value: 1.4 }.apply([80, 80, 143]), [67, 67, 200]);
        assert_eq!(EliteColorBoost { saturation: 0.4, value: 1.4 }.apply([64, 16, 16]), [90, 13, 13]);
        // (gold, white, black, grey and other characters' hues untouched;
        // gold keeps its own rule)
        for other in [[75, 61, 14], [80, 64, 16], [255, 255, 255], [0, 0, 0], [128, 128, 128], [40, 120, 30]] {
            assert_eq!(boost.apply(other), other, "{other:?}");
        }
        assert!(gold_change_colour(boost.apply([75, 61, 14])));
    }

    #[test]
    fn elite_color_boost_parses_its_variable() {
        assert_eq!(parse_elite_color_boost(None), Some(ELITE_COLOR_BOOST));
        assert_eq!(parse_elite_color_boost(Some("0")), None);
        assert_eq!(parse_elite_color_boost(Some("0,1")), None);
        assert_eq!(parse_elite_color_boost(Some("off")), None);
        assert_eq!(parse_elite_color_boost(Some("0.6")), Some(EliteColorBoost { saturation: 0.6, value: ELITE_COLOR_BOOST.value }));
        assert_eq!(parse_elite_color_boost(Some(" 0.7 , 1.5 ")), Some(EliteColorBoost { saturation: 0.7, value: 1.5 }));
        assert_eq!(parse_elite_color_boost(Some("2,9")), Some(EliteColorBoost { saturation: 1.0, value: 4.0 }));
        assert_eq!(parse_elite_color_boost(Some("0,1.3")), Some(EliteColorBoost { saturation: 0.0, value: 1.3 }));
        assert_eq!(parse_elite_color_boost(Some("0.5,1,2")), None);
    }

    #[test]
    fn hologram_backing_by_shader() {
        // (the table's, unless a switch is set)
        if ["HALO_RT_HOLOGRAM_BACKING", "HALO_RT_HOLOGRAM_GAIN", "HALO_RT_HOLOGRAM_PATTERN"].iter().all(|name| std::env::var_os(name).is_none()) {
            let (_, share, gain, pattern) = BACKED_HOLOGRAMS[0];
            let cortana = Some(Hologram { share, gain, pattern });
            assert_eq!(backed_hologram("characters\\cortana\\shaders\\cortana"), cortana);
            assert_eq!(backed_hologram("Characters\\Cortana\\shaders\\cortana hair"), cortana);
        }
        assert_eq!(backed_hologram("characters\\elite\\shaders\\elite torso"), None);
        // (11 only for an add with a share or a gain; the old pipeline else)
        assert_eq!(hologram_blend(3, 0.35, 1.5), 11);
        assert_eq!(hologram_blend(3, 0.35, 1.0), 11);
        assert_eq!(hologram_blend(3, 0.0, 1.5), 11);
        assert_eq!(hologram_blend(3, 0.0, 1.0), 3);
        assert_eq!(hologram_blend(7, 0.35, 1.5), 7);
        assert_eq!(hologram_blend(0, 0.35, 1.5), 0);
        // (the pattern's text: two finite numbers, each clamped to 0 to 1)
        assert_eq!(parse_hologram_pattern(" 0.1 , 0.5 "), Some([0.1, 0.5]));
        assert_eq!(parse_hologram_pattern("0,0"), Some([0.0, 0.0]));
        assert_eq!(parse_hologram_pattern("2,-1"), Some([1.0, 0.0]));
        for text in ["x", "", "0.1", "0.1,0.2,0.3", "nan,1", "0.1,inf", ","] {
            assert_eq!(parse_hologram_pattern(text), None, "{text:?}");
        }
    }

    #[test]
    fn hologram_gain_by_shader() {
        // (the variable's text: a finite number at least 0, else the table's)
        assert_eq!(parse_hologram_gain(" 2.5 "), Some(2.5));
        assert_eq!(parse_hologram_gain("1"), Some(1.0));
        assert_eq!(parse_hologram_gain("0"), Some(0.0));
        assert_eq!(parse_hologram_gain("-1"), None);
        assert_eq!(parse_hologram_gain("inf"), None);
        assert_eq!(parse_hologram_gain("NaN"), None);
        assert_eq!(parse_hologram_gain("x"), None);
        assert_eq!(parse_hologram_gain(""), None);
        if std::env::var_os("HALO_RT_HOLOGRAM_GAIN").is_some() {
            return;
        }
        assert_eq!(backed_hologram("Characters\\Cortana\\shaders\\cortana hair").map(|hologram| hologram.gain), Some(BACKED_HOLOGRAMS[0].2));
    }

    fn stage(flags: u16, source: i16, color0: [f32; 4], color1: [f32; 4]) -> shader::StageColorAnimation {
        shader::StageColorAnimation { flags, source, function: 0, period: 1.0, color0, color1 }
    }

    /// The Jackals' shield's stages and their combiner words (b30's
    /// `characters\jackal\shaders\jackal shield`, the field generators'
    /// alike): stage 0 blue, by function A; stage 3 change colour C, its
    /// alpha function A, mixed toward its constant colour 1, red.
    fn jackal_shield() -> (Vec<shader::StageColorAnimation>, halo_map::combiner::CombinerProgram) {
        let none = stage(0, 0, [0.0; 4], [0.0; 4]);
        let stages = vec![
            stage(4, 0, [0.0, 0.0, 0.35, 0.25], [0.0, 0.0, 1.0, 1.0]),
            none,
            none,
            stage(6, 3, [1.0, 1.0, 1.0, 0.0], [1.0; 4]),
            stage(2, 0, [0.0; 4], [0.0; 4]),
            none,
            none,
        ];
        let mut program = halo_map::combiner::CombinerProgram { stage_count: 7, ..Default::default() };
        program.rgb_inputs[..7].copy_from_slice(&[0x311a_1118, 0x1ba0_3b0c, 0x0c20_bc20, 0x3101_1102, 0, 0x3b20_0000, 0x1c0b_050d]);
        program.rgb_outputs[..7].copy_from_slice(&[0xc00, 0xc00, 0xc00, 0x500, 0, 0xd0, 0xc00]);
        program.constant1[3] = [1.0, 0.0, 0.0, 0.0];
        (stages, program)
    }

    #[test]
    fn reflected_scales_parse_and_rows_match() {
        assert_eq!(parse_reflected_scale(None, 4.0), 4.0);
        assert_eq!(parse_reflected_scale(Some(" 8 "), 4.0), 8.0);
        assert_eq!(parse_reflected_scale(Some("0"), 4.0), 0.0);
        assert_eq!(parse_reflected_scale(Some("-2"), 4.0), 0.0);
        assert_eq!(parse_reflected_scale(Some("x"), 4.0), 4.0);
        assert_eq!(parse_reflected_scale(Some("inf"), 4.0), 4.0);
        // (Cortana's still, by her folder; the Jackal's shield a shield's,
        // its mask's alpha turned over)
        let row = |name: &str| REFLECTED_GLOWS.iter().find(|row| name.starts_with(row.prefix)).copied();
        assert!(row("characters\\cortana\\shaders\\cortana").is_some_and(|row| !row.shield && matches!(row.picture, ReflectedPicture::Largest)));
        assert!(row("characters\\jackal\\shaders\\jackal shield").is_some_and(|row| row.shield && matches!(row.picture, ReflectedPicture::InverseAlpha(3))));
        assert!(row("characters\\jackal\\shaders\\jackal").is_none());
        assert!(row("scenery\\c_field_generator\\shaders\\generator shield").is_none());
    }

    #[test]
    fn colour_following_stage_is_the_mixed_change_colour() {
        let (stages, program) = jackal_shield();
        // (stage 3, not stage 0, the first coloured)
        assert_eq!(colour_following_stage(&stages, Some(&program)), Some((stages[3], [1.0, 0.0, 0.0])));
        assert_eq!(first_coloured_stage(&stages), Some(stages[0]));
        // (no program, nothing)
        assert_eq!(colour_following_stage(&stages, None), None);
        // (a combiner that doesn't mix: a50's holo control, its change
        // colour times its map; and the mix muxed, or shifted)
        let mut other = program.clone();
        other.rgb_inputs[3] = 0x010c_0000;
        assert_eq!(colour_following_stage(&stages, Some(&other)), None);
        for outputs in [0x4500, 0x10500, 0x5c0, 0x0] {
            other = program.clone();
            other.rgb_outputs[3] = outputs;
            assert_eq!(colour_following_stage(&stages, Some(&other)), None, "{outputs:#x}");
        }
        // (no stage coloured by the object; or past the program's stages)
        let mut plain = stages.clone();
        plain[3].source = 0;
        assert_eq!(colour_following_stage(&plain, Some(&program)), None);
        other = program.clone();
        other.stage_count = 3;
        assert_eq!(colour_following_stage(&stages, Some(&other)), None);
    }

    #[test]
    fn glow_color_mixes_toward_red_by_function_a() {
        let (stages, program) = jackal_shield();
        let (stage, mix) = colour_following_stage(&stages, Some(&program)).unwrap();
        let (blue, orange) = ([0.129, 0.212, 1.0], [1.0, 0.678, 0.102]);
        let colors = |c: [f32; 3]| [[1.0; 3], [1.0; 3], c, [1.0; 3]];
        let color = |values: [f32; 4], c| glow_color(&stage, Some(mix), Some(&values), &colors(c), 0.0, |_, _| 1.0);
        // (not hit: change colour C)
        assert!(color([0.0; 4], blue).abs_diff_eq(Vec3::from(blue), 1e-6));
        assert!(color([0.0; 4], orange).abs_diff_eq(Vec3::from(orange), 1e-6));
        // (just hit: red; half way back, between)
        assert!(color([1.0, 0.0, 0.0, 0.0], orange).abs_diff_eq(Vec3::X, 1e-6));
        assert!(color([0.5, 0.0, 0.0, 0.0], blue).abs_diff_eq(Vec3::new(0.5645, 0.106, 0.5), 1e-4));
        // (without a mix, the stage's colour alone, as b40's door blinkers)
        assert!(glow_color(&stage, None, Some(&[1.0; 4]), &colors(blue), 0.0, |_, _| 1.0).abs_diff_eq(Vec3::from(blue), 1e-6));
    }
}
