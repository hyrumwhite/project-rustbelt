#[cfg(test)]
#[path = "input_tests.rs"]
mod input_tests;
#[path = "publication_delta.rs"]
mod publication_delta;
#[path = "publication_rows.rs"]
mod publication_rows;

use super::collimated::CollimatedMaterials;
use super::instance_rows::SceneRows;
use super::{
    SolarikRaySettings,
    blas::BlasManager,
    extract::StandardMaterialAssets,
    light_sampling::{build_alias_table, local_flux, luminance},
};
use crate::gaussian::GaussianRayMaterials;
use crate::surface_detail::{DetailedRayMaterials, GpuSurfaceDetail};
use bevy_asset::{AssetId, Handle};
use bevy_color::{ColorToComponents, LinearRgba};
use bevy_ecs::{
    change_detection::DetectChanges,
    component::Component,
    entity::Entity,
    query::Has,
    resource::Resource,
    system::{Local, Query, Res, ResMut},
};
use bevy_image::Image;
use bevy_material::AlphaMode;
use bevy_math::{Affine3A, Mat4, UVec4, Vec3, Vec4, ops::cos};
use bevy_mesh::Mesh;
use bevy_pbr::{DfgLut, ExtractedDirectionalLight, ExtractedPointLight, StandardMaterial};
use bevy_platform::{
    collections::{HashMap, HashSet},
    hash::FixedHasher,
};
use bevy_render::scene_slots::SceneInstance;
use bevy_render::{
    extract_component::ExtractComponent,
    extract_resource::ExtractResource,
    mesh::allocator::MeshAllocator,
    render_asset::{ExtractedAssets, RenderAssets},
    render_resource::{binding_types::*, *},
    renderer::{RenderDevice, RenderQueue},
    texture::{FallbackImage, GpuImage},
};
use core::{
    f32::consts::{PI, TAU},
    hash::Hash,
    num::NonZeroU32,
    ops::Deref,
};

const MAX_MESH_SLAB_COUNT: NonZeroU32 = NonZeroU32::new(500).unwrap();
const MAX_TEXTURE_COUNT: NonZeroU32 = NonZeroU32::new(5_000).unwrap();
// Shared scan atlases, not one texture per mesh. Keep sampler descriptors
// bounded independently of the much larger per-material 2D texture table.
const MAX_SCAN_ATLASES: NonZeroU32 = NonZeroU32::new(64).unwrap();

const TEXTURE_MAP_NONE: u32 = u32::MAX;
const LIGHT_NOT_PRESENT_THIS_FRAME: u32 = u32::MAX;

/// The sky: a cubemap image (the one a `Skybox` or an `EnvironmentMapLight`
/// would show, in the scene's radiance units) scaled by `intensity`. Rays
/// that leave the scene see it: the `ReSTIR` GI first bounce, the world
/// cache's GI rays, the specular GI paths and the pathtracer. No image, or an
/// intensity of zero, means no sky (upstream behaviour: escaped rays are
/// black).
#[derive(Resource, ExtractResource, Clone)]
#[extract_app(bevy_render::RenderApp)]
pub struct SolarikSkyLight {
    /// A cubemap (`TextureViewDimension::Cube`) in the scene's radiance units.
    pub image: Option<Handle<Image>>,
    /// Multiplier on the cubemap's radiance.
    pub intensity: f32,
}

/// The sky image's contents change only when its texture does (a cubemap
/// built on the CPU, never rendered into): the lighting's sampling
/// distribution over the sky (`sky_sampling.wesl`) is then rebuilt only when
/// the texture, its sampler or the intensity changes or the image is
/// uploaded again, where it is otherwise rebuilt every frame (0.12 ms).
/// Leave it out for a sky the GPU renders into (Solarik's own
/// [`crate::atmosphere::AtmosphereEnvironment`], a render target).
/// (`SOLARIK_SKY_REBUILD=1` rebuilds every frame anyway.)
#[derive(Resource, Clone, Copy, Default, Debug)]
pub struct SolarikStaticSky;

/// [`SolarikStaticSky`] in the render world while it is in the main world
/// (a removal reaches it too, which resource extraction does not carry).
pub(super) fn extract_static_sky(
    mut commands: bevy_ecs::system::Commands,
    main: bevy_render::Extract<Option<Res<SolarikStaticSky>>>,
    render: Option<Res<SolarikStaticSky>>,
) {
    match (main.is_some(), render.is_some()) {
        (true, false) => commands.insert_resource(SolarikStaticSky),
        (false, true) => commands.remove_resource::<SolarikStaticSky>(),
        _ => {}
    }
}

/// `SOLARIK_FREEZE_TIME=1`: the water ripples' drift held at its start, so
/// that two runs whose frames take different times draw the same water (a
/// diagnostic for comparing pictures).
fn time_frozen() -> bool {
    static FROZEN: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *FROZEN.get_or_init(|| std::env::var("SOLARIK_FREEZE_TIME").is_ok_and(|v| v == "1"))
}

/// `SOLARIK_SKY_REBUILD=1`: the sky's distribution rebuilt every frame even
/// with [`SolarikStaticSky`] (read once).
fn sky_rebuild_forced() -> bool {
    static FORCED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *FORCED.get_or_init(|| std::env::var("SOLARIK_SKY_REBUILD").is_ok_and(|v| v == "1"))
}

/// A point or spot light whose sphere smooth surfaces don't show: it lights
/// the scene as any other, but a mirror's or a pane's ray that passes it sees
/// nothing there. For a light whose source the application draws itself (a
/// game's effects: an explosion's flash, a particle's glow, whose sprites are
/// the picture of it): its sphere, as a pane sees it, was a flat disc.
#[derive(Component, ExtractComponent, Clone, Copy, Default, Debug)]
#[extract_app(bevy_render::RenderApp)]
pub struct SolarikUnreflectedLight;

/// A point or spot light that lights nothing inside its own source sphere:
/// for a light carried inside the body that is its picture (a character
/// whose light is at its centre), whose body the sphere's inside term would
/// otherwise light from all round; outside the sphere it is as any other.
#[derive(Component, ExtractComponent, Clone, Copy, Default, Debug)]
#[extract_app(bevy_render::RenderApp)]
pub struct SolarikHollowLight;

/// A point or spot light that shines only within a cone about its
/// transform's forward axis (a spot light's): full inside `inner`, falling
/// to nothing at `outer` by the spot light's smooth step, `outer` anything
/// up to π (π: every way, no cone). `bevy_pbr` holds a spot light's cone
/// under a quarter turn; a light that must shine a little below its own
/// horizon but not straight down (a floor lamp that should not burn the
/// fitting it sits on) needs more. Put it on a `PointLight`: the light keeps
/// its intensity (candela) inside the cone; on a spot light it replaces the
/// spot's angles.
#[derive(Component, ExtractComponent, Clone, Copy, Debug, PartialEq)]
#[extract_app(bevy_render::RenderApp)]
pub struct SolarikLightCone {
    /// Where the falloff starts (radians from the forward axis).
    pub inner: f32,
    /// Where the light ends (radians from the forward axis, at most π).
    pub outer: f32,
}

/// The smallest outer angle a [`SolarikLightCone`] is held to (radians).
const LIGHT_CONE_MIN_OUTER: f32 = 1e-3;

impl SolarikLightCone {
    /// Its angles, sanitised: outer in (0, π], inner in [0, outer]; none if
    /// either is not finite (the light as it would be without the cone).
    fn angles(self) -> Option<(f32, f32)> {
        if !self.inner.is_finite() || !self.outer.is_finite() {
            return None;
        }
        let outer = self.outer.clamp(LIGHT_CONE_MIN_OUTER, PI);
        Some((self.inner.clamp(0.0, outer), outer))
    }
}

/// A local light's cone (inner, outer radians): its [`SolarikLightCone`]'s
/// if it has a usable one, else the spot light's, else none.
fn local_light_cone(
    light: &ExtractedPointLight,
    cone: Option<&SolarikLightCone>,
) -> Option<(f32, f32)> {
    cone.and_then(|cone| cone.angles()).or(light.spot_light_angles)
}

/// The lights in sight of the camera's place, by what the application knows
/// of its level (a game's clusters and their visibility sets): their
/// main-world entities (an emissive mesh's, or a point or spot light's).
/// Light selection gives them `share` of the samples that aren't the sun's,
/// collectively, by their power among themselves, and the rest to every
/// light by power as before. Selection is otherwise global and blind to
/// where a light shines: in a room lit by a few small strips, nine pixels in
/// ten picked a light behind a wall (b40's elevator shaft, 92%), and the
/// shadow ray dropped it. Each sample is still divided by its actual
/// probability, so only variance changes. Empty: no change.
/// (`SOLARIK_SEEN_LIGHT_SHARE` overrides `share`; 0 turns it off.)
#[derive(Resource, ExtractResource, Clone, Debug)]
#[extract_app(bevy_render::RenderApp)]
pub struct SolarikSeenLights {
    pub entities: HashSet<Entity>,
    pub share: f32,
}

impl Default for SolarikSeenLights {
    fn default() -> Self {
        Self { entities: HashSet::default(), share: 0.5 }
    }
}

/// Where rays see only instances with [`super::RaytracingMask::NEAR`]: those
/// leaving a point within `radius` of `centre` (world space, metres; none
/// with a radius of zero). A first-person view's centre is the camera: its
/// arms and weapon, and the camera's own rays, never meet the player's body.
///
/// With `by_surface`, only rays from the camera and from the first-person
/// surfaces keep that rule: the passes that trace from G-buffer pixels and
/// from the world cache's cells see the body from every other surface,
/// however near it is (`near_rays_cull` in `raytracing_scene_bindings.wesl`).
/// A first-person pixel is one whose G-buffer has Bevy's deferred fog flag
/// clear (bit 25 of the normal word), which the application arranges (the
/// viewer: `TransmittedShadowReceiver` on the first-person arms' and weapon's
/// raster entities, read by the vendored `deferred_flags_from_mesh_material_flags`).
/// A wall nearer the camera than `radius` lost the body's shadow in a sharp
/// disc that grew as the player came closer (report of 6 December 2026, a10:
/// "a perfect circle appears, hiding the path traced shadows").
#[derive(Resource, ExtractResource, Clone, Copy, Default, Debug, PartialEq)]
#[extract_app(bevy_render::RenderApp)]
pub struct SolarikNearRays {
    pub centre: Vec3,
    pub radius: f32,
    pub by_surface: bool,
}

/// Fog over what the specular paths see beyond the surfaces they leave, for
/// an application that fogs its picture by depth (none by default). Halo's
/// environment fog (`ray_fog.wesl`), in metres with Y up: colours in the
/// display's encoding.
#[derive(Resource, ExtractResource, Clone, Copy, Default, Debug, PartialEq, ShaderType)]
#[extract_app(bevy_render::RenderApp)]
pub struct SolarikRayFog {
    /// rgb, maximum density
    pub atmospheric_color: Vec4,
    /// minimum and maximum distance, the camera's density (unused)
    pub atmospheric: Vec4,
    /// normal (out of the fog) and d: n.p = d on the plane
    pub plane: Vec4,
    /// rgb, maximum density
    pub planar_color: Vec4,
    /// maximum distance and depth, the camera's planar density (unused); w
    /// above 0.5 where the application fogs the picture before the denoiser
    /// (the DLSS-RR guides then fade toward flat by the fog's coverage,
    /// `realtime/resolve_dlss_rr_textures.wesl`, with `SOLARIK_RR_FOG_GUIDE=1`)
    pub planar: Vec4,
    /// Lit fog (`realtime/lit_fog.wesl`): the light the fog scatters toward
    /// the camera from the scene's lights. x its strength (0 none), y above
    /// 0.5 to let the directional lights light it too, z above 0.5 to show
    /// the scattered light alone (for looking at it), w above 0.5 when the
    /// application lays the light over its own fog itself (then a surface's
    /// light is not divided by the fog's transmittance, the sky's never is,
    /// and `lit_fog_composite` adds nothing: the application reads it with
    /// [`crate::realtime::SolarikLightingResources::lit_fog_light`]).
    pub lit: Vec4,
}

impl Default for SolarikSkyLight {
    fn default() -> Self {
        Self {
            image: None,
            intensity: 1.0,
        }
    }
}

/// Whether alpha-masked and blended materials get alpha-tested acceleration
/// structures (default) or are treated as opaque quads the way upstream
/// does. Off is the escape hatch for a scene where the any-hit cost is too
/// high.
#[derive(Resource, ExtractResource, Clone, Copy, Debug)]
#[extract_app(bevy_render::RenderApp)]
pub struct SolarikAlphaTesting(pub bool);

impl Default for SolarikAlphaTesting {
    fn default() -> Self {
        Self(true)
    }
}

/// The intensity the shaders see: the sky's own when its image is bound,
/// zero when the fallback cubemap stands in for a missing or unloaded image
/// (the fallback is white, and a white sky is not what "no sky" means).
fn sky_shader_intensity(intensity: f32, image_bound: bool) -> f32 {
    if image_bound { intensity.max(0.0) } else { 0.0 }
}

/// Everything the sky's sampling distribution is built from: `build_sky_rows`
/// reads only `sample_sky`, the cube and its sampler times the intensity the
/// shader sees (no time, exposure, frame or rotation).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SkyDistributionKey {
    view: TextureViewId,
    sampler: SamplerId,
    image_bound: bool,
    intensity: u32,
    /// The sky image's uploads: one written into its texture in place
    /// (same descriptor) keeps the texture's view.
    uploads: u64,
}

impl SkyDistributionKey {
    fn new(view: TextureViewId, sampler: SamplerId, image_bound: bool, intensity: f32) -> Self {
        Self { view, sampler, image_bound, intensity: intensity.to_bits(), uploads: 0 }
    }
}

/// Whether a view's sky distribution must be built this frame, given the key
/// it was last built for (`built`, updated): always without a key (no
/// [`SolarikStaticSky`]) or on a full history reset, else when the key
/// differs. Call it only where the build is then dispatched.
pub(crate) fn sky_distribution_stale(
    built: &mut Option<SkyDistributionKey>,
    key: Option<SkyDistributionKey>,
    full_reset: bool,
) -> bool {
    let stale = key.is_none() || full_reset || *built != key;
    *built = key;
    stale
}

#[derive(Resource)]
pub struct RaytracingSceneBindings {
    pub bind_group: Option<BindGroup>,
    pub bind_group_layout: BindGroupLayoutDescriptor,
    /// Render entities whose blended material and geometry are in this frame's TLAS.
    pub(crate) glass_entities: HashSet<Entity>,
    /// Whether this frame's TLAS contains explicitly transmissive foliage.
    pub(crate) has_foliage: bool,
    pub(crate) has_canopy: bool,
    /// Whether this frame's TLAS contains refracting panes.
    pub(crate) has_refraction: bool,
    /// Region about the render origin untouched by this frame's geometry.
    /// Infinity means unchanged; zero means unknown or global lighting change.
    pub(crate) history_stable_radius: f32,
    pub(crate) history_generation: u64,
    pub(crate) history_regional: bool,
    history_regions: StorageBuffer<Vec<Vec4>>,
    previous_frame_light_entities: Vec<SceneInstance>,
    /// Beside each of those, the radius its sphere was sampled with (a
    /// point or spot light's, `GpuLocalLight::radius`; 0 for the others).
    previous_frame_light_radii: Vec<f32>,
    settle_light_history: bool,
    #[cfg(feature = "graphics_debug")]
    /// Capture-only prepared scene generations and readback handles.
    pub debug: super::graphics_debug::SceneSnapshot,
    /// How many light sources the scene has this frame (the lighting's
    /// table of emissive triangles is built a workgroup a light).
    pub light_source_count: u32,
    /// The sky distribution's inputs as `bind_group` holds them (set with it).
    sky_source: Option<SkyDistributionKey>,
    /// The sky image's uploads seen (counted every frame, before any return).
    sky_uploads: u64,
    /// [`SolarikStaticSky`] present and `SOLARIK_SKY_REBUILD` not set.
    sky_static: bool,
}

#[derive(Default)]
pub(crate) struct SceneCache {
    inputs: Option<SceneInputs>,
    storage: SceneStorage,
    tlas: super::tlas::SceneTlas,
    slots: bevy_render::scene_slots::SceneSlots,
    instance_inputs: Vec<Option<RayInstanceInput>>,
    input_roots: super::input_roots::InputRoots,
    history_stable_radius: f32,
    regions: super::history::Regions,
    dependencies: super::dependencies::Dependencies,
    blas_generation: u64,
    prepared: publication_delta::PreparedSources,
    #[cfg(feature = "graphics_debug")]
    memory_profile: super::memory_profile::MemoryProfile,
}

#[derive(Default)]
struct SceneStorage {
    materials: StorageBufferList<GpuMaterial>,
    detail_parameters: StorageBufferList<GpuSurfaceDetail>,
    transforms: StorageBufferList<Mat4>,
    previous_frame_transforms: StorageBufferList<Mat4>,
    geometry_ids: StorageBufferList<GpuInstanceGeometryIds>,
    material_ids: StorageBufferList<u32>,
    active_indices: StorageBufferList<u32>,
    light_sources: StorageBufferList<GpuLightSource>,
    directional_lights: StorageBufferList<GpuDirectionalLight>,
    local_lights: StorageBufferList<GpuLocalLight>,
    previous_frame_light_id_translations: StorageBufferList<GpuLightIdTranslation>,
    sky: StorageBuffer<GpuSkyLight>,
    rings: StorageBuffer<crate::rings::RingData>,
}
#[derive(Clone)]
pub(super) struct RayInstanceInput {
    pub(super) entity: SceneInstance,
    pub(super) mesh: AssetId<Mesh>,
    pub(super) material: AssetId<StandardMaterial>,
    pub(super) transform: Affine3A,
    pub(super) previous: Affine3A,
    /// Its held last step ([`super::RayHeldStep`]), carried in the previous
    /// transform's bottom row ([`Self::previous_row`]).
    pub(super) step: Vec3,
    /// Its instance mask ([`super::RaytracingMask`]).
    pub(super) mask: u8,
}
impl RayInstanceInput {
    /// The previous-frame transform as the GPU holds it: the affine
    /// transform, with the held step ([`super::RayHeldStep`]) in its bottom
    /// row, the w of its first three columns (no ray reads past a
    /// transformed point's xyz; `primary_glass.wesl` reads it back).
    pub(super) fn previous_row(&self) -> Mat4 {
        let mut row = Mat4::from(self.previous);
        row.x_axis.w = self.step.x;
        row.y_axis.w = self.step.y;
        row.z_axis.w = self.step.z;
        row
    }
}
impl PartialEq for RayInstanceInput {
    fn eq(&self, other: &Self) -> bool {
        self.entity == other.entity
            && self.mask == other.mask
            && self.mesh == other.mesh
            && self.material == other.material
            && self.transform.to_cols_array().map(f32::to_bits)
                == other.transform.to_cols_array().map(f32::to_bits)
            && self.previous.to_cols_array().map(f32::to_bits)
                == other.previous.to_cols_array().map(f32::to_bits)
            && self.step.to_array().map(f32::to_bits) == other.step.to_array().map(f32::to_bits)
    }
}
#[derive(PartialEq)]
struct SceneInputs {
    directional: Vec<(Entity, GpuDirectionalLight)>,
    local: Vec<(Entity, GpuLocalLight)>,
    sky: Option<AssetId<Image>>,
    sky_intensity: f32,
    ray_max: f32,
    ray_min: f32,
    alpha_testing: bool,
    medium: GpuLightMedium,
    weather: Option<AssetId<Image>>,
    dfg: AssetId<Image>,
    rings: crate::rings::RingData,
}

fn update_instance_inputs(
    cache: &mut SceneCache,
    rows: &SceneRows<'_, '_>,
    queue: &RenderQueue,
    (dependencies, roots): (bool, Option<&HashSet<Entity>>),
    blas: &BlasManager,
    materials: &StandardMaterialAssets,
    changes: &super::dependencies::Changes,
) -> (Vec<u32>, Vec<u32>) {
    let _profile = bevy_render::diagnostic::profile_scope("scene.prepare_inputs");
    cache.slots.begin();
    let mut dirty = Vec::new();
    let mut added = 0usize;
    let mut visited = 0usize;
    let (removed, roots_visited) = if let Some(roots) = roots {
        let mut retiring = Vec::new();
        for &root in roots {
            let inputs = rows.for_root(root);
            for part in cache.input_roots.replace(root, &inputs) {
                if let Some(slot) = cache.slots.get_part(part) {
                    retiring.push((part, slot));
                }
            }
            visited += inputs.len();
            for input in inputs {
                update_input_history(cache, &input, blas, materials, changes);
                added += usize::from(observe_instance(cache, input, dependencies, &mut dirty));
            }
        }
        (cache.slots.remove_parts(queue, retiring), roots.len())
    } else {
        cache.input_roots.clear();
        for input in rows.iter() {
            cache.input_roots.observe(&input);
            update_input_history(cache, &input, blas, materials, changes);
            added += usize::from(observe_instance(cache, input, dependencies, &mut dirty));
            visited += 1;
        }
        (cache.slots.finish(queue), cache.input_roots.len())
    };
    profile_inputs(roots.is_some(), roots_visited, visited);
    for slot in &removed {
        if let Some(old) = &cache.instance_inputs[slot.index as usize] {
            cache.regions.record(
                changes.old_bounds(old, history_bounds(old, blas, materials)),
                old.transform,
            );
            cache.history_stable_radius = cache.history_stable_radius.min(
                changes
                    .old_bounds(old, history_bounds(old, blas, materials))
                    .map_or(0.0, |bounds| bounds.stable_radius(old.transform)),
            );
        }
        cache.instance_inputs[slot.index as usize] = None;
    }
    profile_slots(cache, added, removed.len(), dirty.len());
    (dirty, removed.iter().map(|slot| slot.index).collect())
}
fn profile_inputs(partial: bool, roots: usize, parts: usize) {
    bevy_render::diagnostic::profile_value(
        "scene.partial_input_update",
        f64::from(partial),
        "count",
    );
    bevy_render::diagnostic::profile_value("scene.input_roots_visited", roots as f64, "count");
    bevy_render::diagnostic::profile_value("scene.input_parts_visited", parts as f64, "count");
}
fn update_input_history(
    cache: &mut SceneCache,
    input: &RayInstanceInput,
    blas: &BlasManager,
    materials: &StandardMaterialAssets,
    changes: &super::dependencies::Changes,
) {
    let previous_input = cache
        .slots
        .get_part(input.entity)
        .and_then(|slot| cache.instance_inputs[slot.index as usize].as_ref());
    // Previous-transform settling does not change an occluder.
    if changes.affects(input) || previous_input.is_none_or(|old| !same_occluder(old, input)) {
        if let Some(old) = previous_input {
            cache.regions.record(
                changes.old_bounds(old, history_bounds(old, blas, materials)),
                old.transform,
            );
        }
        cache
            .regions
            .record(history_bounds(input, blas, materials), input.transform);
        let previous_radius = previous_input.map_or(f32::INFINITY, |old| {
            changes
                .old_bounds(old, history_bounds(old, blas, materials))
                .map_or(0.0, |bounds| bounds.stable_radius(old.transform))
        });
        cache.history_stable_radius = cache
            .history_stable_radius
            .min(previous_radius)
            .min(history_distance(input, blas, materials));
    }
}
fn same_occluder(old: &RayInstanceInput, new: &RayInstanceInput) -> bool {
    old.entity == new.entity
        && old.mask == new.mask
        && old.mesh == new.mesh
        && old.material == new.material
        && old.transform.to_cols_array().map(f32::to_bits)
            == new.transform.to_cols_array().map(f32::to_bits)
}

fn history_bounds(
    input: &RayInstanceInput,
    blas: &BlasManager,
    materials: &StandardMaterialAssets,
) -> Option<super::history::Bounds> {
    let material = materials.get(&input.material)?;
    if material.emissive.red != 0.0
        || material.emissive.green != 0.0
        || material.emissive.blue != 0.0
    {
        return None;
    }
    blas.bounds.get(&input.mesh).copied()
}

fn history_distance(
    input: &RayInstanceInput,
    blas: &BlasManager,
    materials: &StandardMaterialAssets,
) -> f32 {
    let Some(material) = materials.get(&input.material) else {
        return 0.0;
    };
    // Moving an emitter can change selection probabilities and lighting anywhere.
    if material.emissive.red != 0.0
        || material.emissive.green != 0.0
        || material.emissive.blue != 0.0
    {
        return 0.0;
    }
    blas.bounds
        .get(&input.mesh)
        .map_or(0.0, |bounds| bounds.stable_radius(input.transform))
}

fn observe_instance(
    cache: &mut SceneCache,
    input: RayInstanceInput,
    dependencies: bool,
    dirty: &mut Vec<u32>,
) -> bool {
    let fresh = cache.slots.get_part(input.entity).is_none();
    let slot = cache.slots.touch_part(input.entity);
    let index = slot.index as usize;
    if cache.instance_inputs.len() <= index {
        cache.instance_inputs.resize_with(index + 1, || None);
    }
    if dependencies || cache.instance_inputs[index].as_ref() != Some(&input) {
        dirty.push(slot.index);
        cache.instance_inputs[index] = Some(input);
    }
    fresh
}
fn profile_slots(cache: &SceneCache, added: usize, removed: usize, dirty: usize) {
    let (live, free, retired) = cache.slots.counts();
    for (name, count) in [
        ("scene.slots_live", live),
        ("scene.slots_free", free),
        ("scene.slots_retired", retired),
    ] {
        bevy_render::diagnostic::profile_value(name, count as f64, "count");
    }
    bevy_render::diagnostic::profile_value("scene.slots_added", added as f64, "count");
    bevy_render::diagnostic::profile_value("scene.slots_removed", removed as f64, "count");
    bevy_render::diagnostic::profile_value("scene.slots_changed", dirty as f64, "count");
    bevy_render::diagnostic::profile_value(
        "scene.slot_capacity",
        cache.slots.capacity() as f64,
        "count",
    );
}

pub(crate) fn prepare_raytracing_scene_bindings(
    (instances_query, mut input_changes): (
        SceneRows<'_, '_>,
        super::instance_changes::RayInstanceChanges,
    ),
    directional_lights_query: Query<(Entity, &ExtractedDirectionalLight)>,
    // Point and spot lights: bevy_pbr extracts both into ExtractedPointLight
    // (spot_light_angles tells them apart; a SolarikLightCone overrides it).
    local_lights_query: Query<(
        Entity,
        &ExtractedPointLight,
        Has<SolarikUnreflectedLight>,
        Has<SolarikHollowLight>,
        Option<&SolarikLightCone>,
    )>,
    mesh_allocator: Res<MeshAllocator>,
    mut blas_manager: ResMut<BlasManager>,
    material_assets: Res<StandardMaterialAssets>,
    (collimated, detailed, gaussian, lommel, ripples, pearl, grime, plain, marks): (
        Res<CollimatedMaterials>,
        Res<DetailedRayMaterials>,
        Res<GaussianRayMaterials>,
        Res<crate::lommel::LommelRayMaterials>,
        Res<crate::water_ripples::WaterRippleMaterials>,
        Res<crate::lommel::PearlCoatMaterials>,
        Res<crate::glass_grime::GlassGrimeMaterials>,
        Res<crate::lommel::PlainCoatMaterials>,
        Res<crate::material_marks::RayMaterialMarks>,
    ),
    texture_assets: Res<RenderAssets<GpuImage>>,
    fallback_texture: Res<FallbackImage>,
    (dfg_lut, time, static_sky, extracted_images): (
        Res<DfgLut>,
        Res<bevy_time::Time>,
        Option<Res<SolarikStaticSky>>,
        Res<ExtractedAssets<GpuImage>>,
    ),
    (sky_light, near_rays, ray_fog, seen_lights, main_entities): (
        Res<SolarikSkyLight>,
        Res<SolarikNearRays>,
        Res<SolarikRayFog>,
        Res<SolarikSeenLights>,
        Query<&bevy_render::sync_world::MainEntity>,
    ),
    (alpha_testing, ray_settings, planet, atmosphere, rings, readiness, canopy): (
        Res<SolarikAlphaTesting>,
        Res<SolarikRaySettings>,
        Option<Res<crate::atmosphere::PlanetaryAtmosphere>>,
        Option<Res<crate::atmosphere::AtmosphereState>>,
        Res<crate::rings::RingShadow>,
        Res<bevy_render::scene_readiness::SceneGeometryReadiness>,
        Res<crate::filtered_canopy::CanopyGpu>,
    ),
    (render_device, diagnostics, mut scene_cache, frame, _capture_indices): (
        Res<RenderDevice>,
        Option<Res<bevy_render::diagnostic::DiagnosticsRecorder>>,
        Local<SceneCache>,
        Option<Res<bevy_diagnostic::FrameCount>>,
        Option<Res<super::CaptureSceneIndices>>,
    ),
    pipeline_cache: Res<PipelineCache>,
    render_queue: Res<RenderQueue>,
    mut raytracing_scene_bindings: ResMut<RaytracingSceneBindings>,
) {
    let frame_id = frame.as_deref().map(|f| f.0);
    raytracing_scene_bindings.has_canopy = canopy.active;
    // (before every return: the bound sky's texture keeps its view through
    // an upload written into it, which still changes its distribution)
    raytracing_scene_bindings.sky_static = static_sky.is_some() && !sky_rebuild_forced();
    if sky_light
        .image
        .as_ref()
        .is_some_and(|image| extracted_images.added.contains(&image.id()))
    {
        raytracing_scene_bindings.sky_uploads = raytracing_scene_bindings.sky_uploads.wrapping_add(1);
    }
    let _source = frame_id.and_then(bevy_render::diagnostic::profile_source_frame);
    #[cfg(feature = "graphics_debug")]
    let dense_reference = {
        let slots = scene_cache.slots.capacity();
        let tlas = scene_cache.tlas.get().map_or(0, |t| t.get().len());
        scene_cache
            .memory_profile
            .sample(&render_device, frame_id, slots, tlas);
        super::memory_profile::dense_reference()
    };
    #[cfg(not(feature = "graphics_debug"))]
    let dense_reference = false;
    let _cpu_profile = bevy_render::diagnostic::profile_scope("scene.prepare");
    bevy_render::diagnostic::profile_value(
        "scene.ray_instances",
        instances_query.len() as f64,
        "count",
    );

    // Meshes with an alpha-masked or blended material on any instance need a
    // BLAS the shader can alpha-test; the manager rebuilds the ones built the
    // other way (they are missing from the TLAS for the frame it takes).
    let opacity_profile = bevy_render::diagnostic::profile_scope("scene.prepare_opacity");
    let mut changed_roots = input_changes.collect();
    let instance_inputs_unchanged = changed_roots.is_empty();
    let mut source_pairs = None;
    if !instance_inputs_unchanged || material_assets.is_changed() || alpha_testing.is_changed() {
        let mut non_opaque_meshes: HashSet<AssetId<Mesh>> = source_pairs
            .get_or_insert_with(|| instances_query.sources())
            .iter()
            .filter(|(_, material)| {
                alpha_testing.0
                    && material_assets.get(material).is_some_and(|material| {
                        material_alpha(material).flags & MATERIAL_FLAG_OPAQUE == 0
                    })
            })
            .map(|(mesh, _)| *mesh)
            .collect();
        non_opaque_meshes.extend(readiness.alpha_requested::<Mesh>());
        blas_manager.set_non_opaque_meshes(non_opaque_meshes);
    }

    drop(opacity_profile);
    let weather = planet
        .as_deref()
        .filter(|p| p.cloud_coverage > 0.0)
        .and_then(|p| p.weather.as_ref());
    let inputs = SceneInputs {
        directional: directional_lights_query
            .iter()
            .map(|(entity, light)| (entity, GpuDirectionalLight::new(light)))
            .collect(),
        local: local_lights_query
            .iter()
            .map(|(entity, light, unreflected, hollow, cone)| {
                (entity, GpuLocalLight::new(light, unreflected, hollow, cone))
            })
            .collect(),
        sky: sky_light.image.as_ref().map(Handle::id),
        sky_intensity: sky_light.intensity,
        ray_max: ray_settings.max_distance(),
        ray_min: ray_settings.relative_min_distance(),
        alpha_testing: alpha_testing.0,
        medium: GpuLightMedium::new(
            planet.as_deref(),
            atmosphere.as_deref(),
            weather
                .and_then(|image| texture_assets.get(image.id()))
                .is_some(),
        )
        .history_key(),
        weather: weather.map(Handle::id),
        dfg: dfg_lut.texture.id(),
        rings: rings.0.clone(),
    };
    let blas_changed = scene_cache.blas_generation != blas_manager.generation;
    scene_cache.blas_generation = blas_manager.generation;
    let resources_changed = blas_changed
        || mesh_allocator.is_changed()
        || material_assets.is_changed()
        || collimated.is_changed()
        || detailed.is_changed()
        || gaussian.is_changed()
        || lommel.is_changed()
        || pearl.is_changed()
        || plain.is_changed()
        || marks.is_changed()
        || ripples.is_changed()
        || grime.is_changed()
        || texture_assets.is_changed()
        || fallback_texture.is_changed();
    // Pending geometry retains ownership but needs another full readiness pass.
    // Count retained inputs before applying membership deltas, not the new query.
    let full_inputs = !scene_cache.input_roots.initialized
        || scene_cache.slots.counts().0 != scene_cache.slots.active_indices().len();
    let dependency_profile = bevy_render::diagnostic::profile_scope("scene.prepare_dependencies");
    let changes = if instance_inputs_unchanged && !resources_changed && !full_inputs {
        super::dependencies::Changes::default()
    } else {
        scene_cache.dependencies.observe(
            source_pairs
                .get_or_insert_with(|| instances_query.sources())
                .iter()
                .copied(),
            &blas_manager,
            &material_assets,
            &texture_assets,
            (&detailed, &gaussian, &lommel),
            [inputs.sky, inputs.weather, Some(inputs.dfg)],
        )
    };
    drop(dependency_profile);
    let resource_roots = instances_query.affected_roots(&changes);
    bevy_render::diagnostic::profile_value(
        "scene.resource_roots",
        resource_roots.len() as f64,
        "count",
    );
    changed_roots.extend(resource_roots);
    let unchanged_inputs = changed_roots.is_empty() && !full_inputs;
    // Asset arrivals and BLAS compaction are publication events, not global
    // lighting changes. Used geometry/material dependencies invalidate their
    // old/new support; emitter, environment and unknown extensions remain global.
    // Known material registries are diffed by used material in Dependencies.
    // Preparing or evicting an unused terrain tile must not erase canopy GI.
    let global_history_change = changes.global
        || canopy.history_global_changed
        || scene_cache.inputs.as_ref() != Some(&inputs)
        || collimated.is_changed()
        || fallback_texture.is_changed();
    bevy_render::diagnostic::profile_value(
        "scene.history_registry_changed",
        f64::from(detailed.is_changed() || gaussian.is_changed() || lommel.is_changed()),
        "count",
    );
    bevy_render::diagnostic::profile_value(
        "scene.history_global_sources_changed",
        f64::from(global_history_change),
        "count",
    );
    scene_cache.history_stable_radius = if global_history_change {
        0.0
    } else {
        f32::INFINITY
    };
    scene_cache.regions.clear(global_history_change);
    for &[min, max] in &canopy.changed_bounds {
        let bounds = super::history::Bounds::from_extents(min, max);
        scene_cache.regions.record(bounds, Affine3A::IDENTITY);
        scene_cache.history_stable_radius = 0.0;
    }
    let (dirty_indices, removed) = if unchanged_inputs {
        profile_slots(&scene_cache, 0, 0, 0);
        profile_inputs(false, 0, 0);
        (Vec::new(), Vec::new())
    } else {
        update_instance_inputs(
            &mut scene_cache,
            &instances_query,
            &render_queue,
            (resources_changed, (!full_inputs).then_some(&changed_roots)),
            &blas_manager,
            &material_assets,
            &changes,
        )
    };
    let mut history_binding_changed = false;
    if scene_cache.history_stable_radius.is_finite() {
        raytracing_scene_bindings.history_stable_radius = scene_cache.history_stable_radius;
        raytracing_scene_bindings.history_regional = !scene_cache.regions.global;
        let packed = scene_cache.regions.packed();
        history_binding_changed =
            raytracing_scene_bindings.history_regions.get().len() != packed.len();
        raytracing_scene_bindings.history_regions.set(packed);
        history_binding_changed |= raytracing_scene_bindings
            .history_regions
            .write_buffer_changed(&render_device, &render_queue)
            .allocated;
        raytracing_scene_bindings.history_generation = raytracing_scene_bindings
            .history_generation
            .wrapping_add(1)
            .max(1);
    }
    bevy_render::diagnostic::profile_value(
        "scene.history_changed",
        f64::from(scene_cache.history_stable_radius.is_finite()),
        "count",
    );
    bevy_render::diagnostic::profile_value(
        "scene.history_full_reset",
        f64::from(scene_cache.history_stable_radius == 0.0),
        "count",
    );
    // Motion only updates this fixed-size buffer. Do it before either fast
    // return: moving weather must not rebuild the scene or reset all history.
    let motion = planet
        .as_deref()
        .map_or([Vec4::ZERO; 2], |p| p.weather_motion);
    if raytracing_scene_bindings.bind_group.is_some() {
        let sky = &mut scene_cache.storage.sky;
        if sky.get().medium.weather_motion != motion {
            sky.get_mut().medium.weather_motion = motion;
            sky.write_buffer_changed(&render_device, &render_queue);
        }
    }
    let reused = dirty_indices.is_empty()
        && !canopy.bindings_changed
        && removed.is_empty()
        && !resources_changed
        && !history_binding_changed
        && !raytracing_scene_bindings.settle_light_history
        && scene_cache.inputs.as_ref() == Some(&inputs)
        && raytracing_scene_bindings.bind_group.is_some();
    bevy_render::diagnostic::profile_value("scene.reused", f64::from(reused), "count");
    bevy_render::diagnostic::profile_value(
        "scene.dependencies_changed",
        f64::from(resources_changed),
        "count",
    );
    if reused {
        return;
    }
    let delta_allowed = !dense_reference
        && !canopy.bindings_changed
        && !full_inputs
        && !resources_changed
        && !history_binding_changed
        && !raytracing_scene_bindings.settle_light_history
        && scene_cache.inputs.as_ref() == Some(&inputs)
        && raytracing_scene_bindings.bind_group.is_some();
    if delta_allowed
        && publication_delta::try_publish(
            &mut scene_cache,
            &dirty_indices,
            &removed,
            &blas_manager,
            &render_device,
            &render_queue,
            diagnostics.as_deref(),
            &mut raytracing_scene_bindings,
            _capture_indices.is_some(),
        )
    {
        return;
    }
    bevy_render::diagnostic::profile_value("scene.delta_publication", 0.0, "count");
    scene_cache.prepared = publication_delta::PreparedSources::default();
    scene_cache.inputs = Some(inputs);
    raytracing_scene_bindings.settle_light_history = false;
    raytracing_scene_bindings.bind_group = None;
    raytracing_scene_bindings.glass_entities.clear();
    #[cfg(feature = "graphics_debug")]
    {
        raytracing_scene_bindings.debug = super::graphics_debug::SceneSnapshot::default();
    }
    raytracing_scene_bindings.has_foliage = false;
    raytracing_scene_bindings.has_refraction = false;

    let mut this_frame_entity_to_light_id = HashMap::<SceneInstance, u32>::default();
    let previous_frame_light_entities: Vec<_> = raytracing_scene_bindings
        .previous_frame_light_entities
        .drain(..)
        .collect();
    let previous_frame_light_radii: Vec<_> = raytracing_scene_bindings
        .previous_frame_light_radii
        .drain(..)
        .collect();

    if instances_query.len() == 0 {
        scene_cache.tlas.prepare(&render_device, 0);
        scene_cache.storage.active_indices.get_mut().clear();
        return;
    }

    let mut vertex_buffers = CachedBindingArray::new();
    let mut index_buffers = CachedBindingArray::new();
    let mut textures = CachedBindingArray::new();
    let mut samplers = Vec::new();
    let SceneCache {
        storage,
        tlas,
        slots,
        instance_inputs,
        prepared,
        ..
    } = &mut *scene_cache;
    let slot_capacity = slots.capacity();
    storage
        .transforms
        .get_mut()
        .resize(slot_capacity, Mat4::IDENTITY);
    storage
        .previous_frame_transforms
        .get_mut()
        .resize(slot_capacity, Mat4::IDENTITY);
    storage
        .geometry_ids
        .get_mut()
        .resize(slot_capacity, GpuInstanceGeometryIds::default());
    storage.material_ids.get_mut().resize(slot_capacity, 0);
    let tlas_required = instances_query.len();
    let (tlas, tlas_reused) = tlas.prepare(&render_device, tlas_required);
    bevy_render::diagnostic::profile_value(
        "scene.tlas_allocation_reused",
        f64::from(tlas_reused),
        "count",
    );
    let SceneStorage {
        materials,
        detail_parameters,
        transforms,
        previous_frame_transforms,
        geometry_ids,
        material_ids,
        active_indices,
        light_sources,
        directional_lights,
        local_lights,
        previous_frame_light_id_translations,
        sky: sky_buffer,
        rings: ring_buffer,
    } = storage;
    materials.get_mut().clear();
    detail_parameters.get_mut().clear();
    light_sources.get_mut().clear();
    let mut light_triangles_used: u32 = 0;
    directional_lights.get_mut().clear();
    local_lights.get_mut().clear();
    previous_frame_light_id_translations.get_mut().clear();
    let mut scan_textures = CachedBindingArray::new();
    let mut scan_samplers = Vec::new();
    let mut light_fluxes = Vec::new();
    // (beside each flux, whether the light is in sight of the camera's place,
    // SolarikSeenLights)
    let mut light_seen = Vec::new();
    let seen = |render_entity: Entity| {
        !seen_lights.entities.is_empty()
            && main_entities.get(render_entity).is_ok_and(|main| seen_lights.entities.contains(&main.id()))
    };

    let mut material_id_map: HashMap<AssetId<StandardMaterial>, u32, FixedHasher> =
        HashMap::default();
    let mut material_id = 0;
    let mut process_texture = |texture_handle: &Option<Handle<_>>| -> Option<u32> {
        match texture_handle {
            Some(texture_handle) => match texture_assets.get(texture_handle.id()) {
                Some(texture) => {
                    let (texture_id, is_new) =
                        textures.push_if_absent(texture.texture_view.deref(), texture_handle.id());
                    if is_new {
                        samplers.push(texture.sampler.deref());
                    }
                    Some(texture_id)
                }
                None => None,
            },
            None => Some(TEXTURE_MAP_NONE),
        }
    };
    let materials_profile = bevy_render::diagnostic::profile_scope("scene.prepare_materials");
    for (asset_id, material) in material_assets.iter() {
        if material_alpha(material).flags
            & (MATERIAL_FLAG_OPAQUE
                | MATERIAL_FLAG_ALPHA_MASK
                | MATERIAL_FLAG_ALPHA_BLEND
                | MATERIAL_FLAG_DIFFUSE_BLEND)
            == 0
        {
            continue;
        }
        let Some(base_color_texture_id) = process_texture(&material.base_color_texture) else {
            continue;
        };
        let Some(normal_map_texture_id) = process_texture(&material.normal_map_texture) else {
            continue;
        };
        let Some(emissive_texture_id) = process_texture(&material.emissive_texture) else {
            continue;
        };
        let Some(metallic_roughness_texture_id) =
            process_texture(&material.metallic_roughness_texture)
        else {
            continue;
        };

        // z marks a coat texture (its red channel scales the coat), w its id.
        #[allow(unused_mut)]
        let mut clearcoat = Vec4::new(material.clearcoat, material.clearcoat_perceptual_roughness, 0.0, 0.0);
        #[cfg(feature = "pbr_multi_layer_material_textures")]
        if material.clearcoat_texture.is_some() {
            let Some(texture) = process_texture(&material.clearcoat_texture) else {
                continue;
            };
            clearcoat.z = 1.0;
            clearcoat.w = texture as f32;
        }
        let mut gaussian_parameters = Vec4::ZERO;
        if let Some(extension) = gaussian.0.get(asset_id) {
            let Some(mask) = process_texture(&Some(extension.mask.clone())) else {
                continue;
            };
            gaussian_parameters = extension.parameters;
            gaussian_parameters.w = mask as f32;
        }
        let mut detail = GpuSurfaceDetail {
            textures: UVec4::splat(TEXTURE_MAP_NONE),
            ..Default::default()
        };
        if let Some(extension) = detailed.0.get(asset_id) {
            let (
                Some(cover0),
                Some(cover1),
                Some(colour),
                Some(normal),
                Some(meso_colour),
                Some(meso_normal),
            ) = (
                process_texture(&Some(extension.coverage0.clone())),
                process_texture(&Some(extension.coverage1.clone())),
                texture_assets.get(&extension.colour),
                texture_assets.get(&extension.detail),
                texture_assets.get(&extension.meso_colour),
                texture_assets.get(&extension.meso_detail),
            )
            else {
                continue;
            };
            let mut scan_ids = [0; 4];
            for (slot, (image, id)) in [
                (colour, extension.colour.id()),
                (normal, extension.detail.id()),
                (meso_colour, extension.meso_colour.id()),
                (meso_normal, extension.meso_detail.id()),
            ]
            .into_iter()
            .enumerate()
            {
                let (index, new) = scan_textures.push_if_absent(image.texture_view.deref(), id);
                if new {
                    scan_samplers.push(image.sampler.deref());
                }
                scan_ids[slot] = index;
            }
            detail.coordinates = extension.coordinates.clone();
            detail.textures = UVec4::new(cover0, cover1, scan_ids[0], scan_ids[1]);
            detail.meso = UVec4::new(scan_ids[2], scan_ids[3], 0, 0);
        }
        if let Some(extension) = ripples.0.get(asset_id) {
            let ids = extension.maps.clone().map(|map| process_texture(&Some(map)));
            if let [Some(a), Some(b), Some(c), Some(d)] = ids {
                detail.ripples = crate::water_ripples::GpuWaterRipples::new(extension, [a, b, c, d]);
            }
        }
        detail_parameters.get_mut().push(detail);
        let alpha = material_alpha(material);
        materials.get_mut().push(GpuMaterial {
            normal_map_texture_id,
            base_color_texture_id,
            emissive_texture_id,
            metallic_roughness_texture_id,

            base_color: LinearRgba::from(material.base_color).to_vec3(),
            perceptual_roughness: material.perceptual_roughness,
            emissive: material.emissive.to_vec3(),
            metallic: material.metallic,
            alpha_cutoff: alpha.cutoff,
            flags: alpha.flags
                | if lommel.0.contains(asset_id) { 32 } else { 0 }
                | if pearl.0.contains(asset_id) { 128 } else { 0 }
                | if plain.0.contains(asset_id) { 512 } else { 0 }
                | if grime.0.contains(asset_id) && alpha.flags & MATERIAL_FLAG_ALPHA_BLEND != 0 {
                    MATERIAL_FLAG_GRIME
                } else {
                    0
                }
                | mark_flags(&marks, asset_id, alpha.flags),
            base_color_alpha: LinearRgba::from(material.base_color).alpha,
            reflectance: material.reflectance,
            gaussian: gaussian_parameters,
            clearcoat,
            emission_cone: collimated
                .0
                .get(asset_id)
                .map_or(Vec4::ZERO, |cone| cone.gpu()),
        });

        material_id_map.insert(*asset_id, material_id);
        material_id += 1;
    }

    drop(materials_profile);
    if material_id == 0 {
        return;
    }

    if textures.is_empty() {
        textures.vec.push(fallback_texture.d2.texture_view.deref());
        samplers.push(fallback_texture.d2.sampler.deref());
    }

    let instances_profile = bevy_render::diagnostic::profile_scope("scene.prepare_instances");
    let dirty_transforms = super::tlas::DirtySlots::new(slot_capacity, &dirty_indices);
    let mut geometry_dirty_indices = dirty_indices.clone();
    let mut material_dirty_indices = dirty_indices.clone();
    let initialize_transforms = dense_reference
        || transforms.buffer().is_none()
        || previous_frame_transforms.buffer().is_none();
    let mut instance_id = 0;
    let mut material_transport_flags = 0;
    // Invocation-local: allocator slabs and BLAS handles cannot outlive this
    // resource snapshot. Missing sources are cached only until the next call.
    let mut mesh_sources: HashMap<AssetId<Mesh>, Option<(&Blas, GpuInstanceGeometryIds)>> =
        HashMap::default();
    for (index, input) in instance_inputs.iter().enumerate() {
        let Some(input) = input else {
            continue;
        };
        let entity = input.entity;
        let mesh = input.mesh;
        let material = input.material;
        let slot = slots
            .get_part_at(index as u32, entity)
            .expect("retained ray part at its owned address");
        let Some(material_id) = material_id_map.get(&material).copied() else {
            slots.deactivate(slot);
            continue;
        };
        let Some(material) = materials.get().get(material_id as usize) else {
            slots.deactivate(slot);
            continue;
        };

        // Resolve bindings at the first material-ready use, preserving the
        // original binding-array insertion order for every eligible source.
        let Some((_blas, geometry)) = mesh_sources
            .entry(mesh)
            .or_insert_with(|| {
                let blas = blas_manager.get(&mesh)?;
                let vertex_slice = mesh_allocator.mesh_vertex_slice(&mesh)?;
                let index_slice = mesh_allocator.mesh_index_slice(&mesh)?;
                let (vertex_buffer_id, _) = vertex_buffers.push_if_absent(
                    vertex_slice.buffer.as_entire_buffer_binding(),
                    vertex_slice.buffer.id(),
                );
                let (index_buffer_id, _) = index_buffers.push_if_absent(
                    index_slice.buffer.as_entire_buffer_binding(),
                    index_slice.buffer.id(),
                );
                Some((
                    blas,
                    GpuInstanceGeometryIds {
                        vertex_buffer_id,
                        vertex_buffer_offset: vertex_slice.range.start,
                        index_buffer_id,
                        index_buffer_offset: index_slice.range.start,
                        triangle_count: (index_slice.range.len() / 3) as u32,
                        light_index: NO_LIGHT,
                    },
                ))
            })
            .as_ref()
        else {
            slots.deactivate(slot);
            continue;
        };
        material_transport_flags |= material.flags;
        prepared.transport.add(material.flags);
        raytracing_scene_bindings.has_foliage |= alpha_testing.0 && (material.flags >> 16) != 0;
        raytracing_scene_bindings.has_refraction |=
            alpha_testing.0 && material.flags & MATERIAL_FLAG_REFRACT != 0;
        if alpha_testing.0
            && material.flags & (MATERIAL_FLAG_ALPHA_BLEND | MATERIAL_FLAG_DIFFUSE_BLEND) != 0
        {
            raytracing_scene_bindings
                .glass_entities
                .insert(entity.entity);
        }
        assert!(slot.index < (1 << 24), "TLAS custom slot capacity");
        // (a masked body's emission, a first-person player's glowing weapon,
        // is no light: at the camera, among the hands holding it, its shadow
        // rays came and went, and in a10's Jefferies tubes, the walls an arm's
        // length away, they boiled, 0.03 to 0.23; rays that meet it still
        // see it glow)
        // (and a light-only instance, `RaytracingMask::LIGHT_ONLY`, is one,
        // the light being all it is for)
        let is_light = material.emissive != Vec3::ZERO && (input.mask == 0xFF || input.mask == 0);
        let geometry = GpuInstanceGeometryIds {
            // (the source pushed below, at this index)
            light_index: if is_light { light_sources.get().len() as u32 } else { NO_LIGHT },
            ..geometry.clone()
        };
        let changed = publication_rows::write(
            index,
            input,
            (&geometry, material_id),
            (
                transforms.get_mut(),
                previous_frame_transforms.get_mut(),
                geometry_ids.get_mut(),
                material_ids.get_mut(),
            ),
            initialize_transforms || dirty_transforms.contains(slot.index),
        );
        if changed.geometry {
            geometry_dirty_indices.push(slot.index);
        }
        if changed.material {
            material_dirty_indices.push(slot.index);
        }
        let transform = transforms.get()[index];
        slots.activate(slot);

        if is_light {
            // Texture-average emission is not available on the CPU. The
            // material factor is a power estimate; PDFs remain exact.
            light_fluxes.push(
                luminance(material.emissive)
                    * blas_manager.mesh_world_area(&mesh, transform)
                    * f64::from(PI)
                    * if material.emission_cone.w > 0.0 {
                        let radius = f64::from(material.emission_cone.w);
                        radius * radius / (1.0 + radius * radius)
                    } else {
                        1.0
                    },
            );
            light_seen.push(seen(entity.entity));
            // (its triangles' place in the lighting's table, while it has room)
            let triangle_offset = if light_triangles_used + geometry.triangle_count <= LIGHT_TRIANGLE_TABLE_CAPACITY {
                light_triangles_used += geometry.triangle_count;
                light_triangles_used - geometry.triangle_count
            } else {
                NO_LIGHT_TRIANGLES
            };
            light_sources
                .get_mut()
                .push(GpuLightSource::new_emissive_mesh_light(
                    slot.index,
                    geometry.triangle_count,
                    triangle_offset,
                    input.mask == 0,
                ));

            this_frame_entity_to_light_id.insert(entity, light_sources.get().len() as u32 - 1);
            raytracing_scene_bindings
                .previous_frame_light_entities
                .push(entity);
            raytracing_scene_bindings.previous_frame_light_radii.push(0.0);
        }

        instance_id += 1;
    }

    // Readiness failures can swap active positions during the loop above.
    // Publish only after that final compact order is known.
    for (address, &index) in slots.active_indices().iter().enumerate() {
        let input = instance_inputs[index as usize]
            .as_ref()
            .expect("active input");
        let (blas, _) = mesh_sources
            .get(&input.mesh)
            .and_then(Option::as_ref)
            .expect("active source");
        // (its material's kind in the mask, from the flags the shader reads:
        // written this pass, so a material's change reaches it here)
        let flags = materials.get()[material_ids.get()[index as usize] as usize].flags;
        super::tlas::publish_slot(
            tlas,
            address as u32,
            Some(TlasInstance::new(
                blas,
                tlas_transform(&transforms.get()[index as usize]),
                index,
                instance_ray_mask(input.mask, flags),
            )),
        );
    }

    bevy_render::diagnostic::profile_value(
        "scene.mesh_sources_resolved",
        mesh_sources.len() as f64,
        "count",
    );
    bevy_render::diagnostic::profile_value(
        "scene.mesh_source_instances",
        instance_id as f64,
        "count",
    );
    bevy_render::diagnostic::profile_value("scene.publication_rows", instance_id as f64, "count");
    prepared.complete = instance_id as usize == instances_query.len();
    prepared.materials = material_id_map;
    prepared.meshes = mesh_sources
        .into_iter()
        .filter_map(|(id, source)| source.map(|(_, geometry)| (id, geometry)))
        .collect();
    drop(instances_profile);
    let active_dirty_indices = active_indices.set_indices(slots.active_indices());
    if instance_id == 0 {
        return;
    }

    for (entity, directional_light) in &directional_lights_query {
        let directional_lights = directional_lights.get_mut();
        let directional_light_id = directional_lights.len() as u32;

        let mut gpu_directional_light = GpuDirectionalLight::new(directional_light);
        gpu_directional_light.light_source_index = light_sources.get().len() as u32;
        directional_lights.push(gpu_directional_light);
        // A nominal 1 m² collection area puts lux in the same power scale
        // as local lumens. This changes variance, never emitted radiance.
        light_fluxes.push(
            luminance(directional_light.color.to_vec3())
                * f64::from(directional_light.illuminance.max(0.0)),
        );
        light_seen.push(false);

        light_sources
            .get_mut()
            .push(GpuLightSource::new_directional_light(directional_light_id));

        this_frame_entity_to_light_id.insert(entity.into(), light_sources.get().len() as u32 - 1);
        raytracing_scene_bindings
            .previous_frame_light_entities
            .push(entity.into());
        raytracing_scene_bindings.previous_frame_light_radii.push(0.0);
    }

    // Point and spot lights are sphere lights of the light's radius, in the
    // raster path's candela; a light that cannot light anything (no power)
    // is left out so it costs no candidates.
    for (entity, local_light, unreflected, hollow, cone) in &local_lights_query {
        if local_light.intensity <= 0.0 || local_light.color == LinearRgba::BLACK {
            continue;
        }
        let local_lights = local_lights.get_mut();
        let local_light_id = local_lights.len() as u32;

        // (a coned light as a spot light: its flux by its cone's solid angle)
        let spot_angles = local_light_cone(local_light, cone);
        let gpu_local_light = GpuLocalLight::new(local_light, unreflected, hollow, cone);
        let radius = gpu_local_light.radius;
        local_lights.push(gpu_local_light);
        light_fluxes.push(local_flux(
            local_light.color.to_vec3(),
            local_light.intensity,
            spot_angles,
        ));
        light_seen.push(seen(entity));

        light_sources
            .get_mut()
            .push(if spot_angles.is_some() {
                GpuLightSource::new_spot_light(local_light_id)
            } else {
                GpuLightSource::new_point_light(local_light_id)
            });

        this_frame_entity_to_light_id.insert(entity.into(), light_sources.get().len() as u32 - 1);
        raytracing_scene_bindings
            .previous_frame_light_entities
            .push(entity.into());
        raytracing_scene_bindings.previous_frame_light_radii.push(radius);
    }

    raytracing_scene_bindings.light_source_count = light_sources.get().len() as u32;
    let mut weights_scaled = false;
    for (previous_index, previous_frame_light_entity) in previous_frame_light_entities.iter().enumerate() {
        let current_frame_index = this_frame_entity_to_light_id
            .get(previous_frame_light_entity)
            .copied()
            .unwrap_or(LIGHT_NOT_PRESENT_THIS_FRAME);
        // (the radii are pushed beside the entities, so this frame's light
        // index is its place in this frame's list)
        let weight_scale = if current_frame_index == LIGHT_NOT_PRESENT_THIS_FRAME {
            1.0
        } else {
            light_history_weight_scale(
                previous_frame_light_radii.get(previous_index).copied().unwrap_or(0.0),
                raytracing_scene_bindings
                    .previous_frame_light_radii
                    .get(current_frame_index as usize)
                    .copied()
                    .unwrap_or(0.0),
            )
        };
        weights_scaled |= weight_scale != 1.0;
        previous_frame_light_id_translations
            .get_mut()
            .push(GpuLightIdTranslation { light_id: current_frame_index, weight_scale });
    }
    // (a reused frame keeps the translations as they were uploaded: settle
    // the next frame, which rebuilds them, when the lights changed or a
    // scale would otherwise be applied twice)
    raytracing_scene_bindings.settle_light_history = weights_scaled
        || previous_frame_light_entities != raytracing_scene_bindings.previous_frame_light_entities;

    if light_sources.get().len() > u16::MAX as usize {
        panic!("Too many light sources in the scene, maximum is 65535.");
    }

    // Directional lights take a fixed share of light selection. Their nominal
    // 1 m² flux is no measure of what they light: beside a level's emissive
    // surfaces the sun was chosen under 1% of the time, so sunlit ground got
    // a sun sample in few pixels and the denoiser rebuilt its shadow edges
    // from sparse samples (blocky, unstable). Each sample is still divided
    // by its actual probability, so only variance changes.
    let directional_share = std::env::var("SOLARIK_DIRECTIONAL_SHARE")
        .ok()
        .and_then(|v| v.parse::<f64>().ok())
        .unwrap_or(DIRECTIONAL_LIGHT_SHARE)
        .clamp(0.0, 0.99);
    let is_directional: Vec<bool> = light_sources
        .get()
        .iter()
        .map(|s| s.kind == LIGHT_SOURCE_KIND_DIRECTIONAL)
        .collect();
    // The other lights' weights are compressed (raised to FLUX_EXPONENT):
    // selection is global, blind to where a light shines, and by power alone
    // a level's few great emitters took nearly every sample from the small
    // lights of the rooms they don't reach. a10's space BSP: the Pillar of
    // Autumn's hull, twelve emissive materials hundreds of units long, left
    // the bridge cabin seen through its window under 1% (its world cache
    // cells found its lights by chance, and it boiled; the receding hull
    // flickered). Weighing emitters by their textures' means instead fixed
    // that but starved the Covenant boarding craft's thin glowing strips.
    // The square root does both (hull 0.45 to 0.24, the craft's noise kept
    // at 0.04). Each sample is still divided by its actual probability.
    // (SOLARIK_FLUX_EXPONENT overrides it; 1 weighs by power alone.)
    let flux_exponent = std::env::var("SOLARIK_FLUX_EXPONENT").ok().and_then(|v| v.parse::<f64>().ok()).unwrap_or(FLUX_EXPONENT);
    if flux_exponent != 1.0 {
        for (flux, &directional) in light_fluxes.iter_mut().zip(&is_directional) {
            if !directional && *flux > 0.0 {
                *flux = flux.powf(flux_exponent);
            }
        }
    }
    // The lights in sight of the camera's place take `seen_share` of the
    // selection that isn't the sun's, among themselves by power, and every
    // light keeps the rest by power (SolarikSeenLights; each sample is still
    // divided by its actual probability).
    let seen_share = std::env::var("SOLARIK_SEEN_LIGHT_SHARE")
        .ok()
        .and_then(|v| v.parse::<f64>().ok())
        .unwrap_or(f64::from(seen_lights.share))
        .clamp(0.0, 1.0);
    debug_assert_eq!(light_seen.len(), light_fluxes.len());
    let mut seen_count = 0usize;
    if seen_share > 0.0 && light_seen.len() == light_fluxes.len() {
        let (total, seen_total) = light_fluxes.iter().zip(&is_directional).zip(&light_seen).fold(
            (0.0, 0.0),
            |(t, s), ((&f, &directional), &seen)| {
                if directional || !(f > 0.0) { (t, s) } else { (t + f, if seen { s + f } else { s }) }
            },
        );
        if total > 0.0 && seen_total > 0.0 {
            for ((flux, &directional), &seen) in light_fluxes.iter_mut().zip(&is_directional).zip(&light_seen) {
                if directional || !(*flux > 0.0) {
                    continue;
                }
                let own = *flux;
                *flux = own / total * (1.0 - seen_share);
                if seen {
                    *flux += own / seen_total * seen_share;
                    seen_count += 1;
                }
            }
        }
    }
    let (directional_flux, other_flux) = light_fluxes.iter().zip(&is_directional).fold(
        (0.0, 0.0),
        |(d, o), (&f, &directional)| if directional { (d + f, o) } else { (d, o + f) },
    );
    if directional_flux > 0.0 && other_flux > 0.0 && directional_share > 0.0 {
        let scale = other_flux * directional_share / (1.0 - directional_share) / directional_flux;
        for (flux, &directional) in light_fluxes.iter_mut().zip(&is_directional) {
            if directional {
                *flux *= scale;
            }
        }
    }
    if std::env::var_os("SOLARIK_LIGHT_FLUX_LOG").is_some() {
        let total: f64 = light_fluxes.iter().sum();
        let mut ranked: Vec<(usize, f64, u32)> = light_fluxes
            .iter()
            .zip(light_sources.get().iter())
            .enumerate()
            .map(|(i, (&f, s))| (i, f, s.kind))
            .collect();
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
        let top: Vec<String> = ranked
            .iter()
            .take(12)
            .map(|(i, f, k)| format!("#{i} kind {k:#x}: {:.4}", f / total))
            .collect();
        tracing::info!("light fluxes: {} sources ({seen_count} seen, share {seen_share}), total {total:.3e}; top shares {}", light_fluxes.len(), top.join(", "));
    }
    for (source, bin) in light_sources
        .get_mut()
        .iter_mut()
        .zip(build_alias_table(&light_fluxes))
    {
        source.selection_probability = bin.probability;
        source.alias_threshold = bin.threshold;
        source.alias_index = bin.alias;
    }

    let upload_profile = bevy_render::diagnostic::profile_scope("scene.upload");
    #[cfg(feature = "graphics_debug")]
    {
        if active_indices.buffer().is_none() {
            active_indices.set_label(Some("ray_active_indices"));
            active_indices.add_usages(BufferUsages::COPY_SRC);
        }
        if materials.buffer().is_none() {
            materials.set_label(Some("scene_materials"));
            materials.add_usages(BufferUsages::COPY_SRC);
        }
        if transforms.buffer().is_none() {
            transforms.set_label(Some("scene_transforms"));
            transforms.add_usages(BufferUsages::COPY_SRC);
        }
        if previous_frame_transforms.buffer().is_none() {
            previous_frame_transforms.set_label(Some("scene_previous_transforms"));
            previous_frame_transforms.add_usages(BufferUsages::COPY_SRC);
        }
        if geometry_ids.buffer().is_none() {
            geometry_ids.set_label(Some("scene_geometry_ids"));
            geometry_ids.add_usages(BufferUsages::COPY_SRC);
        }
        if material_ids.buffer().is_none() {
            material_ids.set_label(Some("scene_material_ids"));
            material_ids.add_usages(BufferUsages::COPY_SRC);
        }
    }
    let mut batch = StorageBufferUploadBatch::default();
    let uploads = [
        active_indices.stage_buffer_indices(
            &render_device,
            &render_queue,
            &active_dirty_indices,
            &mut batch,
        ),
        materials.write_buffer_changed(&render_device, &render_queue),
        detail_parameters.write_buffer_changed(&render_device, &render_queue),
        transforms.stage_buffer_indices(&render_device, &render_queue, &dirty_indices, &mut batch),
        previous_frame_transforms.stage_buffer_indices(
            &render_device,
            &render_queue,
            &dirty_indices,
            &mut batch,
        ),
        geometry_ids.stage_buffer_indices(
            &render_device,
            &render_queue,
            &geometry_dirty_indices,
            &mut batch,
        ),
        material_ids.stage_buffer_indices(
            &render_device,
            &render_queue,
            &material_dirty_indices,
            &mut batch,
        ),
        light_sources.write_buffer_changed(&render_device, &render_queue),
        directional_lights.write_buffer_changed(&render_device, &render_queue),
        local_lights.write_buffer_changed(&render_device, &render_queue),
        previous_frame_light_id_translations.write_buffer_changed(&render_device, &render_queue),
    ];
    let (staging_bytes, staging_buffers) = batch.finish(&render_device, &render_queue);
    for (name, count) in [
        ("scene.transform_dirty_rows", dirty_indices.len()),
        ("scene.geometry_dirty_rows", geometry_dirty_indices.len()),
        ("scene.material_dirty_rows", material_dirty_indices.len()),
    ] {
        bevy_render::diagnostic::profile_value(name, count as f64, "count");
    }
    bevy_render::diagnostic::profile_value("scene.staging_bytes", staging_bytes as f64, "bytes");
    bevy_render::diagnostic::profile_value(
        "scene.staging_buffers",
        staging_buffers as f64,
        "count",
    );
    bevy_render::diagnostic::profile_value(
        "scene.upload_bytes",
        uploads.iter().map(|u| u.bytes as f64).sum(),
        "bytes",
    );
    bevy_render::diagnostic::profile_value(
        "scene.upload_ranges",
        uploads.iter().map(|u| f64::from(u.ranges)).sum(),
        "count",
    );
    bevy_render::diagnostic::profile_value(
        "scene.buffer_allocations",
        uploads.iter().filter(|u| u.allocated).count() as f64,
        "count",
    );
    drop(upload_profile);
    #[cfg(feature = "graphics_debug")]
    {
        raytracing_scene_bindings.debug = super::graphics_debug::SceneSnapshot {
            buffers: [
                ("ray_transforms", transforms.buffer()),
                (
                    "ray_previous_transforms",
                    previous_frame_transforms.buffer(),
                ),
                ("ray_geometry_ids", geometry_ids.buffer()),
                ("ray_material_ids", material_ids.buffer()),
                ("ray_active_indices", active_indices.buffer()),
                ("ray_materials", materials.buffer()),
            ]
            .into_iter()
            .filter_map(|(role, buffer)| buffer.map(|b| (role, b.clone())))
            .collect(),
            instances: instances_query.len(),
            blas_generation: blas_manager.generation,
            material_change_tick: material_assets.last_changed().get(),
            tlas_capacity: tlas.get().len(),
            tlas_active: tlas.get().iter().filter(|i| i.is_some()).count(),
            active_indices: _capture_indices
                .as_ref()
                .map_or_else(Vec::new, |_| active_indices.get().clone()),
        };
    }

    let mut command_encoder = render_device.create_command_encoder(&CommandEncoderDescriptor {
        label: Some("build_tlas_command_encoder"),
    });
    use bevy_render::diagnostic::RecordDiagnostics;
    let diagnostics = diagnostics.as_deref();
    let span = diagnostics.time_span(&mut command_encoder, "scene/tlas_build");
    command_encoder.build_acceleration_structures(&[], [&*tlas]);
    span.end(&mut command_encoder);
    render_queue.submit([command_encoder.finish()]);

    let (dfg_view, dfg_sampler) = texture_assets
        .get(&dfg_lut.texture)
        .map(|img| (&img.texture_view, &img.sampler))
        .unwrap_or((
            &fallback_texture.d2.texture_view,
            &fallback_texture.d2.sampler,
        ));

    let sky_image = sky_light
        .image
        .as_ref()
        .and_then(|image| texture_assets.get(image.id()));
    let (sky_view, sky_sampler) = sky_image
        .map(|image| (&image.texture_view, &image.sampler))
        .unwrap_or((
            &fallback_texture.cube.texture_view,
            &fallback_texture.cube.sampler,
        ));
    // The weather of the planet's cloud layer, for cloud shadows.
    let weather_image = planet
        .as_deref()
        .filter(|planet| planet.cloud_coverage > 0.0)
        .and_then(|planet| planet.weather.as_ref())
        .and_then(|image| texture_assets.get(image.id()));
    let (weather_view, weather_sampler) = weather_image
        .map(|image| (&image.texture_view, &image.sampler))
        .unwrap_or((
            &fallback_texture.cube.texture_view,
            &fallback_texture.cube.sampler,
        ));
    let sky_intensity = sky_shader_intensity(sky_light.intensity, sky_image.is_some());
    raytracing_scene_bindings.sky_source = Some(SkyDistributionKey::new(
        sky_view.id(),
        sky_sampler.id(),
        sky_image.is_some(),
        sky_intensity,
    ));
    // A storage buffer: wgpu refuses a uniform buffer in a bind group that
    // also holds binding arrays (the textures and mesh slabs above).
    sky_buffer.set(GpuSkyLight {
        intensity: sky_intensity,
        ray_max_distance: ray_settings.max_distance(),
        relative_ray_min: ray_settings.relative_min_distance(),
        material_transport_flags,
        near_rays: near_rays.centre.extend(near_rays.radius),
        near_rays_by_surface: u32::from(near_rays.by_surface),
        medium: GpuLightMedium::new(
            planet.as_deref(),
            atmosphere.as_deref(),
            weather_image.is_some(),
        ),
        fog: *ray_fog,
        time: if time_frozen() { 0.0 } else { time.elapsed_secs_wrapped() },
    });
    sky_buffer.write_buffer_changed(&render_device, &render_queue);
    ring_buffer.set(rings.0.clone());
    ring_buffer.write_buffer_changed(&render_device, &render_queue);

    if scan_textures.is_empty() {
        scan_textures
            .vec
            .push(fallback_texture.d2_array.texture_view.deref());
        scan_samplers.push(fallback_texture.d2_array.sampler.deref());
    }
    raytracing_scene_bindings.bind_group = Some(
        render_device.create_bind_group(
            "raytracing_scene_bind_group",
            &pipeline_cache.get_bind_group_layout(&raytracing_scene_bindings.bind_group_layout),
            &BindGroupEntries::sequential((
                vertex_buffers.as_slice(),
                index_buffers.as_slice(),
                textures.as_slice(),
                samplers.as_slice(),
                materials.binding().unwrap(),
                tlas.as_binding(),
                transforms.binding().unwrap(),
                previous_frame_transforms.binding().unwrap(),
                geometry_ids.binding().unwrap(),
                material_ids.binding().unwrap(),
                light_sources.binding().unwrap(),
                directional_lights.binding().unwrap(),
                local_lights.binding().unwrap(),
                previous_frame_light_id_translations.binding().unwrap(),
                dfg_view,
                dfg_sampler,
                sky_view,
                sky_sampler,
                sky_buffer.binding().unwrap(),
                weather_view,
                weather_sampler,
                scan_textures.as_slice(),
                scan_samplers.as_slice(),
                detail_parameters.binding().unwrap(),
                ring_buffer.binding().unwrap(),
                raytracing_scene_bindings.history_regions.binding().unwrap(),
                canopy
                    .sources
                    .as_ref()
                    .expect("canopy sources prepared")
                    .as_entire_binding(),
                canopy
                    .regions
                    .as_ref()
                    .expect("canopy regions prepared")
                    .as_entire_binding(),
                canopy.scene.binding().expect("canopy instances prepared"),
            )),
        ),
    );
}

impl RaytracingSceneBindings {
    pub fn new() -> Self {
        Self {
            bind_group: None,
            bind_group_layout: BindGroupLayoutDescriptor::new(
                "raytracing_scene_bind_group_layout",
                &BindGroupLayoutEntries::sequential(
                    ShaderStages::COMPUTE,
                    (
                        storage_buffer_read_only_sized(false, None).count(MAX_MESH_SLAB_COUNT),
                        storage_buffer_read_only_sized(false, None).count(MAX_MESH_SLAB_COUNT),
                        texture_2d(TextureSampleType::Float { filterable: true })
                            .count(MAX_TEXTURE_COUNT),
                        sampler(SamplerBindingType::Filtering).count(MAX_TEXTURE_COUNT),
                        storage_buffer_read_only_sized(false, None),
                        acceleration_structure(),
                        storage_buffer_read_only_sized(false, None),
                        storage_buffer_read_only_sized(false, None),
                        storage_buffer_read_only_sized(false, None),
                        storage_buffer_read_only_sized(false, None),
                        storage_buffer_read_only_sized(false, None),
                        storage_buffer_read_only_sized(false, None),
                        storage_buffer_read_only_sized(false, None),
                        storage_buffer_read_only_sized(false, None),
                        texture_2d(TextureSampleType::Float { filterable: true }),
                        sampler(SamplerBindingType::Filtering),
                        texture_cube(TextureSampleType::Float { filterable: true }),
                        sampler(SamplerBindingType::Filtering),
                        storage_buffer_read_only::<GpuSkyLight>(false),
                        texture_cube(TextureSampleType::Float { filterable: true }),
                        sampler(SamplerBindingType::Filtering),
                        texture_2d_array(TextureSampleType::Float { filterable: true })
                            .count(MAX_SCAN_ATLASES),
                        sampler(SamplerBindingType::Filtering).count(MAX_SCAN_ATLASES),
                        storage_buffer_read_only_sized(false, None),
                        storage_buffer_read_only::<crate::rings::RingData>(false),
                        storage_buffer_read_only_sized(false, None),
                        storage_buffer_read_only_sized(false, None),
                        storage_buffer_read_only_sized(false, None),
                        storage_buffer_read_only_sized(false, None),
                    ),
                ),
            ),
            previous_frame_light_entities: Vec::new(),
            previous_frame_light_radii: Vec::new(),
            settle_light_history: false,
            #[cfg(feature = "graphics_debug")]
            debug: super::graphics_debug::SceneSnapshot::default(),
            light_source_count: 0,
            sky_source: None,
            sky_uploads: 0,
            sky_static: false,
            glass_entities: HashSet::default(),
            has_foliage: false,
            has_canopy: false,
            has_refraction: false,
            history_stable_radius: 0.0,
            history_generation: 0,
            history_regional: false,
            history_regions: StorageBuffer::default(),
        }
    }
}

impl Default for RaytracingSceneBindings {
    fn default() -> Self {
        Self::new()
    }
}

impl RaytracingSceneBindings {
    /// The key of the sky distribution the bound sky gives
    /// ([`sky_distribution_stale`]); none: rebuilt every frame.
    pub(crate) fn sky_distribution_key(&self) -> Option<SkyDistributionKey> {
        self.sky_source
            .filter(|_| self.sky_static)
            .map(|key| SkyDistributionKey { uploads: self.sky_uploads, ..key })
    }
}

struct CachedBindingArray<T, I: Eq + Hash> {
    map: HashMap<I, u32>,
    vec: Vec<T>,
}

impl<T, I: Eq + Hash> CachedBindingArray<T, I> {
    fn new() -> Self {
        Self {
            map: HashMap::default(),
            vec: Vec::default(),
        }
    }

    fn push_if_absent(&mut self, item: T, item_id: I) -> (u32, bool) {
        let mut is_new = false;
        let i = *self.map.entry(item_id).or_insert_with(|| {
            is_new = true;
            let i = self.vec.len() as u32;
            self.vec.push(item);
            i
        });
        (i, is_new)
    }

    fn is_empty(&self) -> bool {
        self.vec.is_empty()
    }

    fn as_slice(&self) -> &[T] {
        self.vec.as_slice()
    }
}

type StorageBufferList<T> = StorageBuffer<Vec<T>>;

#[derive(ShaderType, Clone, Default, PartialEq)]
struct GpuInstanceGeometryIds {
    vertex_buffer_id: u32,
    vertex_buffer_offset: u32,
    index_buffer_id: u32,
    index_buffer_offset: u32,
    triangle_count: u32,
    /// The instance's light in `light_sources`, [`NO_LIGHT`] when it is
    /// none: the shader reads its selection probability there. (The row
    /// carried the probability itself, and with every emissive surface's
    /// share moving a little as the camera moves, a thousand rows were
    /// re-uploaded a frame; the index moves only when the lights do.)
    light_index: u32,
}

/// A geometry row's `light_index` when the instance is no light.
const NO_LIGHT: u32 = u32::MAX;

#[derive(ShaderType)]
struct GpuMaterial {
    normal_map_texture_id: u32,
    base_color_texture_id: u32,
    emissive_texture_id: u32,
    metallic_roughness_texture_id: u32,

    base_color: Vec3,
    perceptual_roughness: f32,
    emissive: Vec3,
    metallic: f32,
    // Upstream's vec3 padding, spent on the alpha handling the rays need.
    alpha_cutoff: f32,
    flags: u32,
    base_color_alpha: f32,
    reflectance: f32,
    emission_cone: Vec4,
    gaussian: Vec4,
    // Strength and perceptual roughness (zw unused).
    clearcoat: Vec4,
}

/// `Material.flags` bits, mirrored in `raytracing_scene_bindings.wesl`.
pub(super) const MATERIAL_FLAG_OPAQUE: u32 = 1;
const MATERIAL_FLAG_ALPHA_MASK: u32 = 2;
const MATERIAL_FLAG_ALPHA_BLEND: u32 = 4;
const MATERIAL_FLAG_DIFFUSE_BLEND: u32 = 16;
const MATERIAL_FLAG_DOUBLE_SIDED: u32 = 8;
/// A thick pane: `ALPHA_BLEND` with a positive `thickness`, through which
/// the camera sees what lies behind bent by the pane's normals, as through a
/// body of glass that deep (`cutoff` holds the depth, metres).
const MATERIAL_FLAG_REFRACT: u32 = 64;
/// A thin pane whose base colour texture is a grime layer over it
/// (`glass_grime`), not its tint or coverage.
const MATERIAL_FLAG_GRIME: u32 = 256;
/// A thin pane of which the camera sees the nearest layer alone
/// ([`crate::material_marks::RayMaterialMarks::nearest_layer`]).
const MATERIAL_FLAG_NEAREST_LAYER: u32 = 1024;
/// An emitter only reflections see
/// ([`crate::material_marks::RayMaterialMarks::reflected_glow`]).
const MATERIAL_FLAG_REFLECTED_GLOW: u32 = 2048;
/// Terrain, which a terrain pixel's sun is tested past from a point of the
/// terrain near it ([`crate::material_marks::RayMaterialMarks::soft_sun`]).
const MATERIAL_FLAG_SOFT_SUN: u32 = 4096;

/// The flags a material's marks give it
/// ([`crate::material_marks::RayMaterialMarks`]), over its
/// alpha handling `alpha_flags`: the nearest layer for a thin pane alone,
/// the soft sun for a solid surface alone (a pane is no terrain).
fn mark_flags(marks: &crate::material_marks::RayMaterialMarks, asset_id: &AssetId<StandardMaterial>, alpha_flags: u32) -> u32 {
    let mut flags = 0;
    if marks.nearest_layer.contains(asset_id) && alpha_flags & MATERIAL_FLAG_ALPHA_BLEND != 0 {
        flags |= MATERIAL_FLAG_NEAREST_LAYER;
    }
    if marks.reflected_glow.contains(asset_id) {
        flags |= MATERIAL_FLAG_REFLECTED_GLOW;
    }
    if marks.soft_sun.contains(asset_id) && alpha_flags & (MATERIAL_FLAG_ALPHA_BLEND | MATERIAL_FLAG_DIFFUSE_BLEND) == 0 {
        flags |= MATERIAL_FLAG_SOFT_SUN;
    }
    flags
}

/// How the rays treat a material's alpha: exactly one of `OPAQUE`,
/// `ALPHA_MASK` (test the base colour alpha against `cutoff`) or
/// `ALPHA_BLEND` (explicit thin glass), plus `DOUBLE_SIDED`.
/// `DIFFUSE_BLEND` shades an ordinary surface with fractional coverage.
/// `REFRACT` marks a thick `ALPHA_BLEND` pane.
/// No mode bit means raster fallback: never bind it in the TLAS.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct MaterialAlpha {
    pub(super) flags: u32,
    cutoff: f32,
}

pub(super) fn material_alpha(material: &StandardMaterial) -> MaterialAlpha {
    let (mode, cutoff) = match material.alpha_mode {
        AlphaMode::Opaque => (MATERIAL_FLAG_OPAQUE, 0.0),
        AlphaMode::Mask(cutoff) => (MATERIAL_FLAG_ALPHA_MASK, cutoff),
        AlphaMode::AlphaToCoverage => (MATERIAL_FLAG_ALPHA_MASK, 0.5),
        AlphaMode::Blend if material.specular_transmission == 1.0 => {
            (MATERIAL_FLAG_ALPHA_BLEND, 0.0)
        }
        AlphaMode::Blend if material.specular_transmission == 0.0 => {
            (MATERIAL_FLAG_DIFFUSE_BLEND, 0.0)
        }
        // Unsupported blend semantics stay in Bevy's raster pass, outside TLAS.
        AlphaMode::Blend | AlphaMode::Premultiplied | AlphaMode::Add | AlphaMode::Multiply => {
            (0, 0.0)
        }
    };
    let double_sided = if material.double_sided {
        MATERIAL_FLAG_DOUBLE_SIDED
    } else {
        0
    };
    // The high 16 flag bits hold unorm16
    // diffuse transmission. Only explicitly authored two-sided masks opt in.
    let transmission = if material.double_sided
        && matches!(material.alpha_mode, AlphaMode::Mask(_))
        && material.diffuse_transmission.is_finite()
    {
        (material.diffuse_transmission.clamp(0.0, 1.0) * 65535.0).round() as u32
    } else {
        0
    };
    let (refract, cutoff) = if mode == MATERIAL_FLAG_ALPHA_BLEND
        && material.thickness > 0.0
        && material.thickness.is_finite()
    {
        (MATERIAL_FLAG_REFRACT, material.thickness)
    } else {
        (0, cutoff)
    };
    MaterialAlpha {
        flags: mode | double_sided | refract | (transmission << 16),
        cutoff,
    }
}

/// The TLAS mask of an instance whose `RaytracingMask` is `mask` and whose
/// material's flags are `flags`: the caller's bits 0 to 2 as they are
/// (`NEAR`, `AWAY`, `REFLECTED`), bit 7 for any of its upper bits (so
/// every usual ray, whose cull mask holds bit 7, meets such an instance as
/// it met the 0xFF), and the material's kind in bits 3 to 6, each set
/// where the usual rays would meet the instance: 0x08 a pane (`ALPHA_BLEND`
/// or `DIFFUSE_BLEND`) met from near `SolarikNearRays`' centre, 0x10 a pane
/// met from elsewhere, 0x20 foliage (a diffuse transmission in the high 16
/// flag bits) met from near, 0x40 foliage met from elsewhere. A probe ray
/// culling to one of them meets that kind alone (`trace_kind_probe`, the
/// camera's glass and foliage passes); no other ray meets more or fewer
/// instances than by `mask` (unit test instance_ray_mask_keeps_every_ray).
pub(super) fn instance_ray_mask(mask: u8, flags: u32) -> u8 {
    const NEAR: u8 = 0x01;
    // (the caller's bits the usual rays meet away from the near centre:
    // all but NEAR and REFLECTED, RAY_NO_CULL's in the caller's terms)
    const AWAY: u8 = 0xFA;
    let pane = flags & (MATERIAL_FLAG_ALPHA_BLEND | MATERIAL_FLAG_DIFFUSE_BLEND) != 0;
    let foliage = flags >> 16 != 0;
    let mut result = mask & 0x07;
    if mask & 0xF8 != 0 {
        result |= 0x80;
    }
    if pane && mask & NEAR != 0 {
        result |= 0x08;
    }
    if pane && mask & AWAY != 0 {
        result |= 0x10;
    }
    if foliage && mask & NEAR != 0 {
        result |= 0x20;
    }
    if foliage && mask & AWAY != 0 {
        result |= 0x40;
    }
    result
}

/// The most emissive triangles the lighting's table of them holds
/// (realtime/light_triangles.wesl, 64 bytes each): a light past it resolves
/// its samples from its vertices as before.
pub const LIGHT_TRIANGLE_TABLE_CAPACITY: u32 = 1 << 18;
/// An emissive mesh light's `triangle_offset` when the table has no room.
const NO_LIGHT_TRIANGLES: u32 = u32::MAX;

#[derive(ShaderType, Default)]
struct GpuLightSource {
    kind: u32,
    id: u32,
    selection_probability: f32,
    alias_threshold: f32,
    alias_index: u32,
    /// An emissive mesh's first triangle in the lighting's table of emissive
    /// triangles, `NO_LIGHT_TRIANGLES` when it has none (other kinds leave
    /// it).
    triangle_offset: u32,
    /// `LIGHT_SOURCE_FLAG_*` (raytracing_scene_bindings.wesl): bit 0, a
    /// light-only instance ([`super::RaytracingMask::LIGHT_ONLY`]), which no
    /// ray meets.
    flags: u32,
}

/// [`GpuLightSource::flags`]: no ray meets it.
const LIGHT_SOURCE_FLAG_UNSEEN: u32 = 1;

impl GpuLightSource {
    fn new_emissive_mesh_light(instance_id: u32, triangle_count: u32, triangle_offset: u32, light_only: bool) -> GpuLightSource {
        if triangle_count > u16::MAX as u32 {
            panic!("Too many triangles ({triangle_count}) in an emissive mesh, maximum is 65535.");
        }

        Self {
            kind: triangle_count << 1,
            id: instance_id,
            triangle_offset,
            flags: if light_only { LIGHT_SOURCE_FLAG_UNSEEN } else { 0 },
            ..Default::default()
        }
    }

    fn new_directional_light(directional_light_id: u32) -> GpuLightSource {
        Self {
            kind: LIGHT_SOURCE_KIND_DIRECTIONAL,
            id: directional_light_id,
            ..Default::default()
        }
    }

    fn new_point_light(local_light_id: u32) -> GpuLightSource {
        Self {
            kind: LIGHT_SOURCE_KIND_POINT,
            id: local_light_id,
            ..Default::default()
        }
    }

    fn new_spot_light(local_light_id: u32) -> GpuLightSource {
        Self {
            kind: LIGHT_SOURCE_KIND_SPOT,
            id: local_light_id,
            ..Default::default()
        }
    }
}

/// `LightSource.kind` values, mirrored in `raytracing_scene_bindings.wesl`.
/// The low bit clear is an emissive mesh (upstream: the triangle count sits
/// above it); the low bit set is any other light, with the kind above it.
const LIGHT_SOURCE_KIND_DIRECTIONAL: u32 = 1;
/// The power the lights other than the sun are weighed by in selection,
/// raised to this (`prepare_raytracing_scene_bindings`).
const FLUX_EXPONENT: f64 = 0.5;
/// The share of light selection the directional lights take together, by
/// illuminance among themselves (`SOLARIK_DIRECTIONAL_SHARE` overrides it).
const DIRECTIONAL_LIGHT_SHARE: f64 = 0.5;
const LIGHT_SOURCE_KIND_POINT: u32 = 3;
const LIGHT_SOURCE_KIND_SPOT: u32 = 5;

/// The smallest sphere a point or spot light is sampled as (metres). glTF
/// and Bevy's defaults give lights a radius of 0, and the sampler needs an
/// area; at a centimetre the light is a point to anything it can light.
const LOCAL_LIGHT_MIN_RADIUS: f32 = 0.01;

/// A point or spot light as a sphere light. Mirrors `LocalLight` in
/// `raytracing_scene_bindings.wesl`.
#[derive(ShaderType, Default, Debug, Clone, Copy, PartialEq)]
struct GpuLocalLight {
    position: Vec3,
    radius: f32,
    /// Radiance of the sphere's surface: the light's intensity (candela, as
    /// `bevy_pbr` extracts it) over π r², so the sphere's intensity in every
    /// direction is the light's.
    radiance: Vec3,
    /// The sphere's area, 4π r²: the inverse pdf of a uniform area sample.
    inverse_pdf: f32,
    /// Spot cone axis (the transform's forward), unused for point lights.
    direction: Vec3,
    /// The raster path's cut-off; its smooth window is applied so the two
    /// paths agree by construction.
    range: f32,
    /// Filament's cone: cos of the outer and inner angles. -1 for both means
    /// no cone (a point light).
    cos_outer: f32,
    cos_inner: f32,
    /// 1 for a [`SolarikUnreflectedLight`]: smooth surfaces' rays pass its
    /// sphere.
    unreflected: f32,
    /// 1 for a [`SolarikHollowLight`]: nothing inside its sphere is lit by
    /// it.
    hollow: f32,
}

impl GpuLocalLight {
    fn new(
        light: &ExtractedPointLight,
        unreflected: bool,
        hollow: bool,
        cone: Option<&SolarikLightCone>,
    ) -> Self {
        let radius = light.radius.max(LOCAL_LIGHT_MIN_RADIUS);
        let area = 4.0 * PI * radius * radius;
        let radiance = light.color.to_vec3() * (light.intensity / (PI * radius * radius));
        // (a SolarikLightCone in place of the spot's angles; π is -1
        // exactly, no cone)
        let cone_cos = |angle: f32| if angle >= PI { -1.0 } else { cos(angle) };
        let (cos_inner, cos_outer) = match local_light_cone(light, cone) {
            Some((inner, outer)) => (cone_cos(inner), cone_cos(outer)),
            None => (-1.0, -1.0),
        };
        Self {
            position: light.transform.translation(),
            radius,
            radiance,
            inverse_pdf: area,
            direction: light.transform.forward().into(),
            range: light.range,
            cos_outer,
            cos_inner,
            unreflected: f32::from(u8::from(unreflected)),
            hollow: f32::from(u8::from(hollow)),
        }
    }
}

/// A light of last frame's as ReSTIR DI's temporal reservoirs find it this
/// frame. Mirrors `LightIdTranslation` in `raytracing_scene_bindings.wesl`.
#[derive(ShaderType, Default, Debug, Clone, Copy, PartialEq)]
struct GpuLightIdTranslation {
    /// Its index among this frame's light sources, or
    /// [`LIGHT_NOT_PRESENT_THIS_FRAME`].
    light_id: u32,
    /// What a reservoir's contribution weight holding it is multiplied by
    /// ([`light_history_weight_scale`]).
    weight_scale: f32,
}

/// A reservoir's contribution weight is an inverse density over its light's
/// area, and its sample is resolved again from its seed on the light as it
/// is now: a sphere whose radius went from `previous` to `radius` moved the
/// point under a scaling whose area Jacobian is (radius / previous)², so the
/// weight takes that (14 November: a bridge lightning light shrunk from
/// 0.87 m to 0.1 m read 75 times too bright through every reservoir holding
/// it, a flash of the whole bridge decaying over the history). 1 where
/// either radius is not a sphere's (0: an emissive mesh, a directional
/// light) or the scale is not finite and positive.
fn light_history_weight_scale(previous: f32, radius: f32) -> f32 {
    if previous <= 0.0 || radius <= 0.0 {
        return 1.0;
    }
    let scale = (radius / previous).powi(2);
    if scale.is_finite() && scale > 0.0 { scale } else { 1.0 }
}

#[derive(ShaderType, Default, PartialEq)]
struct GpuDirectionalLight {
    direction_to_light: Vec3,
    cos_theta_max: f32,
    luminance: Vec3,
    inverse_pdf: f32,
    /// Its index among the light sources (ReSTIR DI samples it by itself).
    light_source_index: u32,
}

impl GpuDirectionalLight {
    fn new(directional_light: &ExtractedDirectionalLight) -> Self {
        let cos_theta_max = cos(directional_light.sun_disk_angular_size / 2.0);
        let solid_angle = TAU * (1.0 - cos_theta_max);
        let luminance =
            (directional_light.color.to_vec3() * directional_light.illuminance) / solid_angle;

        Self {
            direction_to_light: directional_light.transform.back().into(),
            cos_theta_max,
            luminance,
            inverse_pdf: solid_angle,
            light_source_index: 0,
        }
    }
}

/// Mirrors `SkyLight` in `raytracing_scene_bindings.wesl`.
#[derive(ShaderType, Default)]
struct GpuSkyLight {
    intensity: f32,
    ray_max_distance: f32,
    relative_ray_min: f32,
    material_transport_flags: u32,
    near_rays: Vec4,
    medium: GpuLightMedium,
    fog: SolarikRayFog,
    /// Seconds (wrapped, as the globals' time): the water ripples' drift.
    time: f32,
    /// 1: rays from surfaces away from the first person see the body however
    /// near they start ([`SolarikNearRays::by_surface`]).
    near_rays_by_surface: u32,
}

/// Mirrors `LightMedium` in `light_medium.wesl`. Metres.
#[derive(ShaderType, Clone, Copy, Debug, PartialEq, Default)]
struct GpuLightMedium {
    centre: Vec3,
    radius: f32,
    rayleigh: Vec3,
    top: f32,
    ozone: Vec3,
    mie: f32,
    cloud: Vec4,
    physical: [Vec4; 5],
    weather_motion: [Vec4; 2],
}

/// Extinction of Earth's air at the ground, per metre: the atmosphere pass's
/// Rayleigh and ozone coefficients, and its Mie scattering over a
/// single-scattering albedo of 0.9.
const RAYLEIGH_EXTINCTION: Vec3 = Vec3::new(5.802e-6, 13.558e-6, 33.1e-6);
const OZONE_ABSORPTION: Vec3 = Vec3::new(0.65e-6, 1.881e-6, 0.085e-6);
const MIE_EXTINCTION: f32 = 3.996e-6 / 0.9;
/// Share of cloud extinction left after the droplets' forward peak is
/// counted as unscattered: the atmosphere pass's `CLOUD_DRAINE_WEIGHT`.
const CLOUD_SCALED_SHARE: f32 = 0.498_159;

impl GpuLightMedium {
    /// Motion phases evolve under the existing temporal lighting machinery;
    /// changing the flow model or actual optical medium still invalidates it.
    fn history_key(mut self) -> Self {
        self.weather_motion[0] = Vec4::ZERO;
        self
    }
    /// The air directional light crosses: that of the planetary atmosphere,
    /// when the scene has a valid one.
    fn new(
        planet: Option<&crate::atmosphere::PlanetaryAtmosphere>,
        atmosphere: Option<&crate::atmosphere::AtmosphereState>,
        weather_bound: bool,
    ) -> Self {
        let none = Self {
            centre: Vec3::ZERO,
            radius: 0.0,
            rayleigh: Vec3::ZERO,
            top: 0.0,
            ozone: Vec3::ZERO,
            mie: 0.0,
            cloud: Vec4::ZERO,
            physical: [Vec4::ZERO; 5],
            weather_motion: [Vec4::ZERO; 2],
        };
        let (Some(planet), Some(atmosphere)) = (planet, atmosphere) else {
            return none;
        };
        if planet.validate().is_err() || atmosphere.validate().is_err() {
            return none;
        }
        Self {
            physical: atmosphere.physical.map_or(
                [Vec4::ZERO; 5],
                crate::atmosphere::PhysicalAtmosphere::gpu_fields,
            ),
            weather_motion: planet.weather_motion,
            centre: planet.world_centre,
            radius: planet.radius,
            rayleigh: RAYLEIGH_EXTINCTION * atmosphere.medium.rayleigh,
            top: planet.radius + planet.height,
            ozone: OZONE_ABSORPTION * atmosphere.medium.ozone,
            mie: MIE_EXTINCTION * atmosphere.medium.mie,
            // Clouds cast shadows when a weather map gives them shape; the
            // built-in noise cover has no map to look up.
            cloud: Vec4::new(
                planet.radius + planet.cloud_base,
                planet.radius + planet.cloud_top,
                planet.cloud_extinction * CLOUD_SCALED_SHARE,
                f32::from(weather_bound),
            ),
        }
    }
}

fn tlas_transform(transform: &Mat4) -> [f32; 12] {
    transform.transpose().to_cols_array()[..12]
        .try_into()
        .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weather_phases_preserve_scene_history_but_medium_and_belts_do_not() {
        let base = GpuLightMedium::default();
        let mut moving = base;
        moving.weather_motion[0] = Vec4::new(0.4, 0.7, 0.9, 0.0);
        assert_eq!(base.history_key(), moving.history_key());
        moving.weather_motion[1].x = 0.5;
        assert_ne!(base.history_key(), moving.history_key());
        moving = base;
        moving.cloud.z = 0.01;
        assert_ne!(base.history_key(), moving.history_key());
        moving = base;
        moving.centre.x = 1.0;
        assert_ne!(base.history_key(), moving.history_key());
    }
    use bevy_transform::components::GlobalTransform;
    use bevy_transform::components::Transform;

    #[test]
    fn history_scope_uses_authored_bounds_and_rejects_unknown_or_emitting_sources() {
        use bevy_asset::{Assets, RenderAssetUsages};
        let mut meshes = Assets::<Mesh>::default();
        let mesh = meshes.add(
            Mesh::new(
                PrimitiveTopology::TriangleList,
                RenderAssetUsages::MAIN_WORLD,
            )
            .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, vec![[-1.0f32; 3], [1.0; 3]]),
        );
        let mut source = Assets::<StandardMaterial>::default();
        let material = source.add(StandardMaterial::default());
        let entity = bevy_ecs::world::World::new().spawn_empty().id();
        let input = RayInstanceInput {
            entity: entity.into(),
            mesh: mesh.id(),
            material: material.id(),
            transform: Affine3A::from_translation(Vec3::X * 1000.0),
            previous: Affine3A::IDENTITY,
            step: Vec3::ZERO,
            mask: 0xFF,
        };
        let mut blas = BlasManager::default();
        let materials = StandardMaterialAssets::extract_resource(&source);
        assert_eq!(
            history_distance(&input, &blas, &materials),
            0.0,
            "unknown geometry"
        );
        blas.bounds.insert(
            mesh.id(),
            super::super::history::Bounds::from_mesh(meshes.get(&mesh).unwrap()).unwrap(),
        );
        let radius = history_distance(&input, &blas, &materials);
        assert!(
            radius > 998.0 && radius < 999.0,
            "full authored bounds, not root distance"
        );
        let mut settled = input.clone();
        settled.previous = settled.transform;
        assert!(
            same_occluder(&input, &settled),
            "previous-transform settling preserves history"
        );
        settled.transform.translation.x = 2.0;
        assert!(!same_occluder(&input, &settled));
        assert!(
            history_distance(&settled, &blas, &materials) < 1.0,
            "old and new positions both constrain validity"
        );
        settled.entity = bevy_ecs::world::World::new().spawn_empty().id().into();
        settled.mesh = AssetId::from(bevy_asset::uuid::Uuid::from_u128(7));
        assert!(!same_occluder(&input, &settled), "source replacement");
        source.get_mut(&material).unwrap().emissive = LinearRgba::rgb(1.0, 0.0, 0.0);
        assert_eq!(
            history_distance(
                &input,
                &blas,
                &StandardMaterialAssets::extract_resource(&source)
            ),
            0.0,
            "emitter changes are global"
        );
        source.remove(material.id());
        assert_eq!(
            history_distance(
                &input,
                &blas,
                &StandardMaterialAssets::extract_resource(&source)
            ),
            0.0,
            "missing material fails closed"
        );
    }

    #[test]
    fn foliage_flags_restrict_and_quantize_authored_transmission() {
        let mut material = StandardMaterial {
            diffuse_transmission: 0.5,
            double_sided: true,
            alpha_mode: AlphaMode::Mask(0.5),
            ..Default::default()
        };
        assert_eq!(material_alpha(&material).flags >> 16, 32768);
        assert_eq!(material_alpha(&material).flags & 0xffff, 10);
        for (value, expected) in [
            (0.0, 0),
            (1.0, 65535),
            (2.0, 65535),
            (-1.0, 0),
            (f32::NAN, 0),
            (f32::INFINITY, 0),
        ] {
            material.diffuse_transmission = value;
            assert_eq!(material_alpha(&material).flags >> 16, expected);
        }
        material.diffuse_transmission = 1.0;
        material.double_sided = false;
        assert_eq!(material_alpha(&material).flags >> 16, 0);
        material.double_sided = true;
        for mode in [
            AlphaMode::Opaque,
            AlphaMode::Blend,
            AlphaMode::AlphaToCoverage,
        ] {
            material.alpha_mode = mode;
            assert_eq!(material_alpha(&material).flags >> 16, 0);
        }
        assert_eq!(GpuMaterial::min_size().get(), 112);
    }

    #[test]
    fn sky_intensity_is_zero_without_a_bound_image() {
        assert_eq!(sky_shader_intensity(1.5, true), 1.5);
        assert_eq!(sky_shader_intensity(1.5, false), 0.0);
        assert_eq!(sky_shader_intensity(-2.0, true), 0.0, "no negative sky");
        assert_eq!(sky_shader_intensity(0.0, true), 0.0);
    }

    #[test]
    fn sky_distribution_is_rebuilt_only_when_its_inputs_change() {
        let (view, sampler) = (TextureViewId::new(), SamplerId::new());
        let key = SkyDistributionKey::new(view, sampler, true, 1.5);
        assert_eq!(key, SkyDistributionKey::new(view, sampler, true, 1.5));
        assert_ne!(key, SkyDistributionKey::new(view, sampler, true, 1.25));
        assert_ne!(key, SkyDistributionKey::new(TextureViewId::new(), sampler, true, 1.5));
        assert_ne!(key, SkyDistributionKey::new(view, SamplerId::new(), true, 1.5));
        assert_ne!(key, SkyDistributionKey::new(view, sampler, false, 1.5));
        assert_ne!(key, SkyDistributionKey { uploads: 1, ..key });

        let mut built = None;
        assert!(sky_distribution_stale(&mut built, Some(key), false), "a new buffer");
        assert!(!sky_distribution_stale(&mut built, Some(key), false));
        assert!(sky_distribution_stale(&mut built, Some(key), true), "a full reset");
        let brighter = SkyDistributionKey::new(view, sampler, true, 2.0);
        assert!(sky_distribution_stale(&mut built, Some(brighter), false));
        assert!(!sky_distribution_stale(&mut built, Some(brighter), false));
        assert!(sky_distribution_stale(&mut built, None, false), "no static sky");
        assert!(sky_distribution_stale(&mut built, None, false));
        assert!(sky_distribution_stale(&mut built, Some(brighter), false));
    }

    #[test]
    fn only_explicit_blend_transmission_is_thin_glass() {
        let mut material = StandardMaterial::default();
        for mode in [
            AlphaMode::Blend,
            AlphaMode::Premultiplied,
            AlphaMode::Add,
            AlphaMode::Multiply,
        ] {
            material.alpha_mode = mode;
            for transmission in [0.5, f32::NAN, f32::INFINITY] {
                material.specular_transmission = transmission;
                assert_eq!(material_alpha(&material).flags & 7, 0);
            }
            material.specular_transmission = 0.0;
            assert_eq!(
                material_alpha(&material).flags & 23,
                if mode == AlphaMode::Blend {
                    MATERIAL_FLAG_DIFFUSE_BLEND
                } else {
                    0
                }
            );
            material.specular_transmission = 1.0;
            assert_eq!(
                material_alpha(&material).flags & 7,
                if mode == AlphaMode::Blend {
                    MATERIAL_FLAG_ALPHA_BLEND
                } else {
                    0
                }
            );
        }
    }
    #[test]
    fn material_alpha_picks_one_mode_and_keeps_double_sidedness() {
        let mut material = StandardMaterial::default();
        assert_eq!(
            material_alpha(&material),
            MaterialAlpha {
                flags: MATERIAL_FLAG_OPAQUE,
                cutoff: 0.0
            }
        );

        material.alpha_mode = AlphaMode::Mask(0.35);
        material.double_sided = true;
        assert_eq!(
            material_alpha(&material),
            MaterialAlpha {
                flags: MATERIAL_FLAG_ALPHA_MASK | MATERIAL_FLAG_DOUBLE_SIDED,
                cutoff: 0.35
            }
        );

        material.alpha_mode = AlphaMode::AlphaToCoverage;
        assert_eq!(material_alpha(&material).cutoff, 0.5);

        let mut pane = StandardMaterial {
            alpha_mode: AlphaMode::Blend,
            specular_transmission: 1.0,
            ..Default::default()
        };
        assert_eq!(material_alpha(&pane).flags, MATERIAL_FLAG_ALPHA_BLEND);
        pane.thickness = 0.25;
        assert_eq!(
            material_alpha(&pane),
            MaterialAlpha {
                flags: MATERIAL_FLAG_ALPHA_BLEND | MATERIAL_FLAG_REFRACT,
                cutoff: 0.25
            }
        );
        material.thickness = 0.25;
        assert_eq!(material_alpha(&material).flags & MATERIAL_FLAG_REFRACT, 0);
        material.thickness = 0.0;

        for blended in [
            AlphaMode::Blend,
            AlphaMode::Premultiplied,
            AlphaMode::Add,
            AlphaMode::Multiply,
        ] {
            material.alpha_mode = blended;
            let alpha = material_alpha(&material);
            assert_eq!(alpha.flags & MATERIAL_FLAG_ALPHA_BLEND, 0);
            assert_eq!(
                alpha.flags & MATERIAL_FLAG_OPAQUE,
                0,
                "{blended:?} blocks no ray"
            );
        }
    }

    #[test]
    fn instance_ray_mask_keeps_every_ray() {
        // (the cull masks of the rays: near, away (RAY_NO_CULL), and each
        // seeing RAY_MASK_REFLECTED too, a reflection's first ray; each with
        // the caller's bits it meets: an away ray none of NEAR alone, a
        // first-person weapon's panes)
        let rays = [(0x01u8, 0x01u8), (0xD2, 0xFA), (0x01 | 0x04, 0x01 | 0x04), (0xD2 | 0x04, 0xFA | 0x04)];
        let kinds = [
            (0u32, false, false),
            (MATERIAL_FLAG_ALPHA_BLEND | MATERIAL_FLAG_DOUBLE_SIDED, true, false),
            (MATERIAL_FLAG_DIFFUSE_BLEND, true, false),
            (MATERIAL_FLAG_ALPHA_MASK | MATERIAL_FLAG_DOUBLE_SIDED | (32768 << 16), false, true),
            (MATERIAL_FLAG_DIFFUSE_BLEND | (1 << 16), true, true),
            (MATERIAL_FLAG_OPAQUE | MATERIAL_FLAG_REFRACT | MATERIAL_FLAG_REFLECTED_GLOW, false, false),
        ];
        for mask in 0..=255u8 {
            for (flags, pane, foliage) in kinds {
                let result = instance_ray_mask(mask, flags);
                for (cull, met) in rays {
                    assert_eq!(
                        result & cull != 0,
                        mask & met != 0,
                        "mask {mask:#04x}, flags {flags:#x}, cull {cull:#04x}"
                    );
                }
                // (a probe meets exactly the instances of its kind a near
                // ray, or an away ray, meets)
                assert_eq!(result & 0x08 != 0, pane && mask & 0x01 != 0);
                assert_eq!(result & 0x10 != 0, pane && mask & 0xFA != 0);
                assert_eq!(result & 0x20 != 0, foliage && mask & 0x01 != 0);
                assert_eq!(result & 0x40 != 0, foliage && mask & 0xFA != 0);
                assert_eq!(result & 0x07, mask & 0x07);
                assert_eq!(result & 0x80 != 0, mask & 0xF8 != 0);
            }
        }
        // (reflected alone and light only: no kind)
        let pane = MATERIAL_FLAG_ALPHA_BLEND | (1 << 16);
        assert_eq!(instance_ray_mask(0x04, pane), 0x04);
        assert_eq!(instance_ray_mask(0, pane), 0);
        assert_eq!(instance_ray_mask(0xFF, pane), 0xFF);
        assert_eq!(instance_ray_mask(0xFF, 0), 0x87);
        // (near alone, a pane: met by near rays and the near probe only)
        assert_eq!(instance_ray_mask(0x01, pane) & 0xD2, 0);
        assert_eq!(instance_ray_mask(0x01, pane), 0x01 | 0x08 | 0x20);
    }

    #[test]
    fn soft_sun_mark_sets_its_flag_alone() {
        use crate::material_marks::RayMaterialMarks;
        let terrain = AssetId::<StandardMaterial>::from(bevy_asset::uuid::Uuid::from_u128(1));
        let other = AssetId::<StandardMaterial>::from(bevy_asset::uuid::Uuid::from_u128(2));
        let mut marks = RayMaterialMarks::default();
        let solids = [MATERIAL_FLAG_OPAQUE, MATERIAL_FLAG_ALPHA_MASK | MATERIAL_FLAG_DOUBLE_SIDED];
        let panes = [MATERIAL_FLAG_ALPHA_BLEND, MATERIAL_FLAG_DIFFUSE_BLEND];
        // (unmarked: nothing; and the other marks as they were)
        for alpha in solids.into_iter().chain(panes) {
            assert_eq!(mark_flags(&marks, &terrain, alpha), 0);
        }
        marks.soft_sun.insert(terrain);
        for alpha in solids {
            assert_eq!(mark_flags(&marks, &terrain, alpha), MATERIAL_FLAG_SOFT_SUN);
            assert_eq!(mark_flags(&marks, &other, alpha), 0);
        }
        // (a pane is no terrain)
        for alpha in panes {
            assert_eq!(mark_flags(&marks, &terrain, alpha), 0);
        }
        // (beside the others, each its own bit)
        marks.reflected_glow.insert(terrain);
        assert_eq!(mark_flags(&marks, &terrain, MATERIAL_FLAG_OPAQUE), MATERIAL_FLAG_SOFT_SUN | MATERIAL_FLAG_REFLECTED_GLOW);
        marks.nearest_layer.insert(other);
        assert_eq!(mark_flags(&marks, &other, MATERIAL_FLAG_ALPHA_BLEND), MATERIAL_FLAG_NEAREST_LAYER);
        assert_eq!(mark_flags(&marks, &other, MATERIAL_FLAG_OPAQUE), 0);
        // (clear of every other flag the material carries: its alpha
        // handling, the coats, the foliage's transmission and the mask's kinds)
        assert_eq!(
            MATERIAL_FLAG_SOFT_SUN
                & (MATERIAL_FLAG_OPAQUE
                    | MATERIAL_FLAG_ALPHA_MASK
                    | MATERIAL_FLAG_ALPHA_BLEND
                    | MATERIAL_FLAG_DOUBLE_SIDED
                    | MATERIAL_FLAG_DIFFUSE_BLEND
                    | 32
                    | MATERIAL_FLAG_REFRACT
                    | 128
                    | MATERIAL_FLAG_GRIME
                    | 512
                    | MATERIAL_FLAG_NEAREST_LAYER
                    | MATERIAL_FLAG_REFLECTED_GLOW
                    | 0xFFFF_0000),
            0
        );
        for mask in 0..=255u8 {
            assert_eq!(
                instance_ray_mask(mask, MATERIAL_FLAG_OPAQUE | MATERIAL_FLAG_SOFT_SUN),
                instance_ray_mask(mask, MATERIAL_FLAG_OPAQUE)
            );
        }
    }

    #[test]
    fn light_source_kinds_keep_the_low_bit_convention() {
        // Emissive meshes: triangle count in the upper bits, low bit clear;
        // the fork relies on this staying as upstream left it. Every other
        // light sets the low bit and picks its kind above it.
        assert_eq!(GpuLightSource::new_emissive_mesh_light(7, 12, 0, false).kind, 24);
        assert_eq!(GpuLightSource::new_directional_light(0).kind, 1);
        assert_eq!(GpuLightSource::new_point_light(3).kind, 3);
        assert_eq!(GpuLightSource::new_point_light(3).id, 3);
        assert_eq!(GpuLightSource::new_spot_light(4).kind, 5);
    }

    fn extracted_light(lumens: f32, radius: f32, spot: Option<(f32, f32)>) -> ExtractedPointLight {
        ExtractedPointLight {
            color: LinearRgba::WHITE,
            // What bevy_pbr's extract_lights stores: candela.
            intensity: lumens / (4.0 * PI),
            range: 20.0,
            radius,
            transform: GlobalTransform::from(
                Transform::from_xyz(1.0, 2.0, 3.0).looking_to(Vec3::NEG_Y, Vec3::X),
            ),
            shadow_maps_enabled: false,
            contact_shadows_enabled: false,
            shadow_depth_bias: 0.0,
            shadow_normal_bias: 0.0,
            shadow_map_near_z: 0.1,
            spot_light_angles: spot,
            volumetric: false,
            soft_shadows_enabled: false,
            affects_lightmapped_mesh_diffuse: true,
        }
    }

    #[test]
    fn point_light_photometry_matches_the_raster_path() {
        // An 800 lm bulb: I = 800 / 4π cd. A sphere of uniform radiance L and
        // radius r has intensity L π r², so a receiver facing it at distance d
        // sees I / d², the raster path's value. The sampler's estimator is
        // L × area × cos / d² over the whole sphere, whose expectation on the
        // facing side is L × π r² / d² (a quarter of the area sees the
        // receiver on average), so L × area / 4 must equal I.
        let light = GpuLocalLight::new(&extracted_light(800.0, 0.05, None), false, false, None);
        let intensity = 800.0 / (4.0 * PI);
        assert_eq!(light.radius, 0.05);
        assert!((light.radiance.x * light.inverse_pdf / 4.0 - intensity).abs() < 1e-3);
        assert_eq!(light.radiance.x, light.radiance.z, "white light");
        assert_eq!(light.position, Vec3::new(1.0, 2.0, 3.0));
        assert_eq!(light.range, 20.0);
        assert_eq!(light.cos_outer, -1.0, "a point light has no cone");
        assert_eq!(light.cos_inner, -1.0);
    }

    #[test]
    fn zero_radius_lights_get_the_floor_radius() {
        // glTF lights arrive with radius 0; the sphere must stay finite and
        // its photometry unchanged.
        let light = GpuLocalLight::new(&extracted_light(800.0, 0.0, None), false, false, None);
        assert_eq!(light.radius, LOCAL_LIGHT_MIN_RADIUS);
        let intensity = 800.0 / (4.0 * PI);
        assert!((light.radiance.x * light.inverse_pdf / 4.0 - intensity).abs() < 1e-3);
        assert!(light.radiance.x.is_finite());
    }

    #[test]
    fn a_resized_lights_history_keeps_its_brightness() {
        // A reservoir's weight made on the old sphere (its area), read on the
        // new sphere's radiance: scaled, the product is the old one's.
        let old = GpuLocalLight::new(&extracted_light(800.0, 0.87, None), false, false, None);
        let new = GpuLocalLight::new(&extracted_light(800.0, 0.1, None), false, false, None);
        let scale = light_history_weight_scale(old.radius, new.radius);
        let before = old.radiance.x * old.inverse_pdf;
        let after = new.radiance.x * old.inverse_pdf * scale;
        assert!((after / before - 1.0).abs() < 1e-4, "{after} against {before}");
        // Unchanged, and the lights that are not spheres, exactly 1.
        assert_eq!(light_history_weight_scale(0.4, 0.4), 1.0);
        assert_eq!(light_history_weight_scale(0.0, 0.0), 1.0);
        assert_eq!(light_history_weight_scale(0.0, 0.4), 1.0);
        assert_eq!(light_history_weight_scale(0.4, 0.0), 1.0);
    }

    #[test]
    fn spot_light_carries_its_cone_and_direction() {
        let inner = 0.3f32;
        let outer = 0.5f32;
        let light = GpuLocalLight::new(&extracted_light(1000.0, 0.0, Some((inner, outer))), false, false, None);
        assert!((light.cos_outer - outer.cos()).abs() < 1e-6);
        assert!((light.cos_inner - inner.cos()).abs() < 1e-6);
        // The cone points along the transform's forward axis, as bevy_pbr.
        assert!((light.direction - Vec3::NEG_Y).length() < 1e-5);
        // Same candela conversion as a point light (Bevy divides spot lumens
        // by 4π too, so a lit patch keeps its brightness when a point light
        // becomes a spot).
        let intensity = 1000.0 / (4.0 * PI);
        assert!((light.radiance.x * light.inverse_pdf / 4.0 - intensity).abs() < 1e-3);
    }

    #[test]
    fn coned_point_light_shines_past_its_horizon() {
        let (inner, outer) = (95f32.to_radians(), 97f32.to_radians());
        let plain = extracted_light(800.0, 0.05, None);
        let cone = SolarikLightCone { inner, outer };
        let light = GpuLocalLight::new(&plain, false, false, Some(&cone));
        assert!((light.cos_inner - inner.cos()).abs() < 1e-6);
        assert!((light.cos_outer - outer.cos()).abs() < 1e-6);
        assert!(light.cos_inner < 0.0 && light.cos_outer < 0.0, "wider than a hemisphere");
        assert!((light.direction - Vec3::NEG_Y).length() < 1e-5, "along the forward axis");
        // The point light's brightness inside the cone.
        let point = GpuLocalLight::new(&plain, false, false, None);
        assert_eq!(light.radiance, point.radiance);
        assert_eq!(light.inverse_pdf, point.inverse_pdf);
        // It overrides a spot light's angles.
        let spot = extracted_light(800.0, 0.05, Some((0.3, 0.5)));
        assert_eq!(GpuLocalLight::new(&spot, false, false, Some(&cone)), light);
        assert_eq!(local_light_cone(&plain, Some(&cone)), Some((inner, outer)));
        // π is the whole sphere: no cone, to the shader.
        let whole = SolarikLightCone { inner: PI, outer: PI };
        let light = GpuLocalLight::new(&plain, false, false, Some(&whole));
        assert_eq!(light.cos_outer, -1.0);
        assert_eq!(light.cos_inner, -1.0);
    }

    #[test]
    fn a_hollow_light_differs_only_by_its_flag() {
        let plain = extracted_light(800.0, 0.25, None);
        let hollow = GpuLocalLight::new(&plain, false, true, None);
        let light = GpuLocalLight::new(&plain, false, false, None);
        assert_eq!(hollow.hollow, 1.0);
        assert_eq!(light.hollow, 0.0);
        assert_eq!(GpuLocalLight { hollow: 0.0, ..hollow }, light);
    }

    #[test]
    fn light_cone_is_sanitised() {
        let angles = |inner, outer| SolarikLightCone { inner, outer }.angles();
        assert_eq!(angles(2.0, 4.0), Some((2.0, PI)), "outer at most π");
        assert_eq!(angles(1.0, 0.5), Some((0.5, 0.5)), "inner at most outer");
        assert_eq!(angles(-1.0, -1.0), Some((0.0, LIGHT_CONE_MIN_OUTER)));
        assert_eq!(angles(f32::NAN, 1.0), None);
        assert_eq!(angles(0.5, f32::INFINITY), None);
        // An unusable cone leaves the light as it was.
        let plain = extracted_light(800.0, 0.05, None);
        let bad = SolarikLightCone { inner: f32::NAN, outer: 1.0 };
        assert_eq!(
            GpuLocalLight::new(&plain, false, false, Some(&bad)),
            GpuLocalLight::new(&plain, false, false, None)
        );
    }
}
