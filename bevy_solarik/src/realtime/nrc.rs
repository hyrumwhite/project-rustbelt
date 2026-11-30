//! NVIDIA's Neural Radiance Cache (NRC) answering the diffuse GI's query
//! (feature `nrc`; `docs/nrc-integration.md` in the game's repository has the
//! design and the spike results these choices come from).
//!
//! The application adds [`SolarikNrcInitPlugin`] before `RenderPlugin` (it
//! registers the Vulkan creation callbacks) and sets
//! [`SolarikNrcSceneBounds`], and may switch NRC on and off while it runs
//! with [`SolarikNrcEnabled`] ([`SolarikNrcAvailability`] says whether it
//! can serve). Each frame the lighting node then records the
//! library's `BeginFrame`, a training pass, the GI's queries, the specular
//! GI's (`SOLARIK_NRC_SPECULAR`, on by default), the library's
//! `QueryAndTrain` and a resolve pass (`node.rs`); [`nrc_end_frame`] calls
//! `EndFrame` after the frame's submit. Any failure is logged (target `nrc`)
//! and leaves the renderer on the world cache, as without the feature.

use super::{SolarikLighting, prepare::SolarikLightingResources};
use alloc::sync::Arc;
use bevy_app::{App, Plugin};
use bevy_diagnostic::FrameCount;
use bevy_ecs::prelude::*;
use bevy_math::{UVec2, Vec3};
use bevy_render::{
    diagnostic::RecordDiagnostics,
    extract_resource::ExtractResource,
    render_resource::{
        BindGroup, BindGroupEntries, BindGroupLayoutDescriptor, BindGroupLayoutEntries, Buffer,
        BufferDescriptor, BufferUsages, CachedComputePipelineId, CachedPipelineState,
        CommandEncoderDescriptor, ComputePipeline, ComputePipelineDescriptor, PipelineCache, ShaderStages,
        binding_types::{storage_buffer_read_only_sized, storage_buffer_sized, uniform_buffer_sized},
    },
    renderer::{
        RenderContext, RenderDevice, RenderQueue,
        raw_vulkan_init::{AdditionalVulkanFeatures, RawVulkanInitSettings},
    },
};
use core::{
    num::NonZero,
    sync::atomic::{AtomicBool, Ordering},
};
use nrc_wgpu::{BufferIdx, ContextSettings, FrameSettings, Nrc, NrcContext, NrcError, NrcInitSettings};
use std::path::PathBuf;
use tracing::{error, info, warn};

/// Registers NRC's Vulkan instance and device extensions. Add it before
/// `RenderPlugin` (`DefaultPlugins`): the callbacks run when the renderer
/// creates its device. When the library or an extension is missing it logs
/// why and the renderer runs without NRC.
///
/// `SOLARIK_NRC_DIR` names the directory with the four NRC DLLs (default
/// the SDK's `Bin/x64` from build time).
pub struct SolarikNrcInitPlugin;

/// Marks NRC's extensions as enabled on the render device, in
/// [`AdditionalVulkanFeatures`].
pub struct NrcSupported;

/// Where the NRC DLLs were loaded from (the library's `depsDirectoryPath`).
#[derive(Resource, Clone)]
pub(crate) struct NrcLibraryDir(pub PathBuf);

impl Plugin for SolarikNrcInitPlugin {
    #[expect(
        unsafe_code,
        reason = "registering Vulkan creation callbacks is unsafe; NRC's only add supported extensions and features"
    )]
    fn build(&self, app: &mut App) {
        let availability = SolarikNrcAvailability::default();
        app.insert_resource(availability.clone());
        let dir = std::env::var_os("SOLARIK_NRC_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| nrc_wgpu::sdk_bin_dir().to_path_buf());
        if let Err(e) = nrc_wgpu::load_library(&dir, true) {
            error!(target: "nrc", "NRC is off: loading the library from {} failed: {e}", dir.display());
            availability.set(NrcAvailability::Unavailable);
            return;
        }

        // (the device's extensions are only worth enabling when the
        // instance's were)
        let instance_ready = Arc::new(AtomicBool::new(false));
        let device_needs_instance = Arc::clone(&instance_ready);
        let mut raw_vulkan_settings = app
            .world_mut()
            .get_resource_or_init::<RawVulkanInitSettings>();

        // SAFETY: register_instance_extensions only adds extensions the
        // loader reports as supported, and removes nothing.
        unsafe {
            raw_vulkan_settings.add_create_instance_callback(move |args, _| {
                match nrc_wgpu::register_instance_extensions(args) {
                    Ok(()) => instance_ready.store(true, Ordering::Release),
                    Err(e) => error!(target: "nrc", "NRC is off: instance extensions: {e}"),
                }
            });
        }
        // SAFETY: register_device_extensions only adds extensions and
        // features the physical device supports, and turns nothing off.
        unsafe {
            raw_vulkan_settings.add_create_device_callback(move |args, adapter, features| {
                if !device_needs_instance.load(Ordering::Acquire) {
                    features.remove::<NrcSupported>();
                    return;
                }
                match nrc_wgpu::register_device_extensions(args, adapter) {
                    Ok(()) => features.insert::<NrcSupported>(),
                    Err(e) => {
                        features.remove::<NrcSupported>();
                        error!(target: "nrc", "NRC is off: device extensions: {e}");
                    }
                }
            });
        }
        app.insert_resource(NrcLibraryDir(dir));
    }
}

/// The box every surface a ray can hit lies inside (Bevy world space,
/// metres), which NRC's position encoding spans. The application sets it per
/// level; a change resets the cache. Absent, or not a finite box with room
/// inside (a level with no structure), NRC is off and the GI reads the world
/// cache until bounds are set (it once assumed ±1000 m when absent).
#[derive(Resource, Clone, Copy, Debug, PartialEq)]
pub struct SolarikNrcSceneBounds {
    pub min: Vec3,
    pub max: Vec3,
    /// Bump when the scene inside the bounds is replaced, e.g. the level's
    /// active structure BSP changes: what the network learnt no longer
    /// describes what is there. What NRC does then is
    /// `SOLARIK_NRC_ON_SCENE_CHANGE`'s (`reset` the default: the network
    /// reset and the warm-up again; `keep` the old).
    pub generation: u32,
}

impl ExtractResource<bevy_render::RenderApp> for SolarikNrcSceneBounds {
    type Source = Self;

    fn extract_resource(source: &Self) -> Self {
        *source
    }
}

/// NRC switched on or off while the application runs (absent: on, as
/// before the switch). Off is the state of no usable
/// [`SolarikNrcSceneBounds`]: no NRC pass runs (training, queries,
/// `QueryAndTrain`, resolve) and the GI reads the world cache; besides, the
/// library's context is replaced by a fresh one, so its buffers and what the
/// network learnt are freed (a wait for the GPU, once). On again, the new
/// context is configured (the network untrained, the warm-up again: nothing
/// is kept from before it was off). NRC's pipelines are compiled at the
/// first frame it is on, not at start-up: switched on at start, the lighting
/// waits for them as for its own; switched on later, the GI reads the world
/// cache until they are compiled.
#[derive(Resource, Clone, Copy, Debug, PartialEq, Eq)]
pub struct SolarikNrcEnabled(pub bool);

impl ExtractResource<bevy_render::RenderApp> for SolarikNrcEnabled {
    type Source = Self;

    fn extract_resource(source: &Self) -> Self {
        *source
    }
}

/// Whether NRC can serve this run, as far as is known yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NrcAvailability {
    /// The renderer has not created its device and initialized NRC yet.
    Starting,
    /// The library, the device's extensions and a context are in place.
    Ready,
    /// The library, an extension, the initialization or a later call
    /// failed (the log, target `nrc`, says which): NRC is off for the run.
    Unavailable,
}

/// What NRC is doing this frame, for an application's display
/// ([`SolarikNrcAvailability::status`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NrcStatus {
    /// Switched off, unavailable, or not started: the world cache serves.
    Off,
    /// Switched on; its pipelines are compiling (the world cache serves
    /// meanwhile, unless NRC was on at start-up, when the lighting waits).
    Compiling,
    /// Switched on and compiled, but not configured: no view yet, or no
    /// usable [`SolarikNrcSceneBounds`] (a main menu): the world cache serves.
    WaitingForScene,
    /// Configured and training; the world cache serves until the warm-up
    /// (`SOLARIK_NRC_WARMUP`) has passed.
    WarmingUp,
    /// NRC's answers are used.
    Serving,
}

/// The atomics [`SolarikNrcAvailability`] shares.
#[derive(Debug, Default)]
struct NrcShared {
    availability: core::sync::atomic::AtomicU8,
    status: core::sync::atomic::AtomicU8,
}

/// [`NrcAvailability`] and [`NrcStatus`] for the main world:
/// [`SolarikNrcInitPlugin`] inserts it, the render world sets it (shared, so
/// it reads the render world's latest).
#[derive(Resource, Clone, Debug, Default)]
pub struct SolarikNrcAvailability(Arc<NrcShared>);

impl SolarikNrcAvailability {
    pub fn get(&self) -> NrcAvailability {
        match self.0.availability.load(Ordering::Acquire) {
            1 => NrcAvailability::Ready,
            2 => NrcAvailability::Unavailable,
            _ => NrcAvailability::Starting,
        }
    }

    fn set(&self, availability: NrcAvailability) {
        let value = match availability {
            NrcAvailability::Starting => 0,
            NrcAvailability::Ready => 1,
            NrcAvailability::Unavailable => 2,
        };
        self.0.availability.store(value, Ordering::Release);
    }

    /// What NRC did in the render world's latest frame.
    pub fn status(&self) -> NrcStatus {
        match self.0.status.load(Ordering::Acquire) {
            1 => NrcStatus::Compiling,
            2 => NrcStatus::WaitingForScene,
            3 => NrcStatus::WarmingUp,
            4 => NrcStatus::Serving,
            _ => NrcStatus::Off,
        }
    }

    fn set_status(&self, status: NrcStatus) {
        let value = match status {
            NrcStatus::Off => 0,
            NrcStatus::Compiling => 1,
            NrcStatus::WaitingForScene => 2,
            NrcStatus::WarmingUp => 3,
            NrcStatus::Serving => 4,
        };
        self.0.status.store(value, Ordering::Release);
    }
}

/// Sets [`SolarikNrcAvailability::status`] from the render world's state
/// (after `prepare_nrc` and the pipelines' queue, each frame).
pub(crate) fn publish_status(
    state: &NrcState,
    ids: Option<&NrcPipelineIds>,
    cache: &PipelineCache,
    frame: u32,
) {
    let Some(availability) = &state.availability else {
        return;
    };
    let status = if !state.wants_pipelines() {
        NrcStatus::Off
    } else if ids.is_none_or(|ids| any_pending(ids, cache)) {
        NrcStatus::Compiling
    } else if state.bind_group.is_none() {
        NrcStatus::WaitingForScene
    } else if !state.warm(frame) {
        NrcStatus::WarmingUp
    } else {
        NrcStatus::Serving
    };
    availability.set_status(status);
}

/// The pipelines the NRC frame adds (`node.rs` queues them when
/// [`NrcState`] exists).
pub(crate) struct NrcPipelineIds {
    /// `restir_gi`'s `initial_and_temporal` with `NRC`: the initial sample
    /// only, its query written instead of the world cache read.
    pub gi_initial: CachedComputePipelineId,
    /// `nrc_training.wesl`'s `nrc_train`.
    pub training: CachedComputePipelineId,
    /// `restir_gi`'s `nrc_resolve_and_temporal` (with `NRC_SPECULAR` when
    /// the specular query is on: it adds the specular slot's answers too).
    pub resolve: CachedComputePipelineId,
    /// `specular_gi` with `NRC` and `NRC_SPECULAR`, when the specular query
    /// is on: its glossy path's cache read becomes a query in the pixel's
    /// second slot, so it runs before `QueryAndTrain`.
    pub specular: Option<CachedComputePipelineId>,
    /// The same with `DLSS_RR_GUIDE_BUFFERS` (its guide textures at group 3,
    /// NRC's buffers at group 2), for the views with ray reconstruction.
    pub specular_psr: Option<CachedComputePipelineId>,
    /// `specular_gi` with `NRC_SPECULAR_REUSE`: the second stage, after the
    /// GI's spatial pass, for the rough surfaces whose lobe reuses the ReSTIR
    /// GI reservoir (no NRC bindings).
    pub specular_reuse: Option<CachedComputePipelineId>,
    /// The same with `DLSS_RR_GUIDE_BUFFERS` (guide textures at group 2).
    pub specular_reuse_psr: Option<CachedComputePipelineId>,
}

impl NrcPipelineIds {
    fn all(&self) -> impl Iterator<Item = CachedComputePipelineId> {
        [self.gi_initial, self.training, self.resolve]
            .into_iter()
            .chain(self.specular)
            .chain(self.specular_psr)
            .chain(self.specular_reuse)
            .chain(self.specular_reuse_psr)
    }
}

/// [`NrcPipelineIds`]' pipelines described at start-up and queued at the
/// first frame NRC is on ([`SolarikNrcEnabled`]): queued at start-up they
/// held the start's compile (and the viewer's loading cover) about a
/// thousand frames longer whether NRC was wanted or not.
pub(crate) struct NrcPipelineDescriptors {
    pub gi_initial: ComputePipelineDescriptor,
    pub training: ComputePipelineDescriptor,
    pub resolve: ComputePipelineDescriptor,
    pub specular: Option<ComputePipelineDescriptor>,
    pub specular_psr: Option<ComputePipelineDescriptor>,
    pub specular_reuse: Option<ComputePipelineDescriptor>,
    pub specular_reuse_psr: Option<ComputePipelineDescriptor>,
}

impl NrcPipelineDescriptors {
    pub(crate) fn queue(self, cache: &PipelineCache) -> NrcPipelineIds {
        NrcPipelineIds {
            gi_initial: cache.queue_compute_pipeline(self.gi_initial),
            training: cache.queue_compute_pipeline(self.training),
            resolve: cache.queue_compute_pipeline(self.resolve),
            specular: self.specular.map(|d| cache.queue_compute_pipeline(d)),
            specular_psr: self.specular_psr.map(|d| cache.queue_compute_pipeline(d)),
            specular_reuse: self.specular_reuse.map(|d| cache.queue_compute_pipeline(d)),
            specular_reuse_psr: self.specular_reuse_psr.map(|d| cache.queue_compute_pipeline(d)),
        }
    }
}

/// What NRC does when [`SolarikNrcSceneBounds::generation`] changes
/// (`SOLARIK_NRC_ON_SCENE_CHANGE`, `reset` the default). A structure BSP
/// switch replaces the geometry and lights at the same coordinates; kept,
/// the network answered from the old BSP for a second or more after it,
/// bright and tinted (a10's 1 to 2 and b40's 0 to 4 arrived 37 to 40% too
/// bright with a cast). A reset network with the warm-up's world cache
/// fallback follows the cache's own arrival, as NRC off does; `fallback`
/// does too, but keeps the old BSP's knowledge for rooms not yet seen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SceneChange {
    /// `keep` (the old): nothing; the network answers on with what it
    /// learnt of the old scene while it trains on the new.
    Keep,
    /// `fallback`: the warm-up again (its trained frames counted from
    /// zero), the GI reading the world cache while the network trains on
    /// the new scene, then NRC's answers again.
    Fallback,
    /// `reset` (the default): the network reset, as for new bounds (a
    /// reconfigure with `request_reset`), and the warm-up again.
    Reset,
}

impl SceneChange {
    fn from_env() -> Self {
        match std::env::var("SOLARIK_NRC_ON_SCENE_CHANGE").unwrap_or_default().trim().to_ascii_lowercase().as_str() {
            "keep" => Self::Keep,
            "fallback" => Self::Fallback,
            "" | "reset" => Self::Reset,
            other => {
                warn!(target: "nrc", "SOLARIK_NRC_ON_SCENE_CHANGE={other:?} isn't keep, fallback or reset; reset");
                Self::Reset
            }
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Keep => "keep",
            Self::Fallback => "fallback",
            Self::Reset => "reset",
        }
    }
}

/// The render world's NRC: the library's context and what the passes bind.
#[derive(Resource)]
pub struct NrcState {
    // (the context holds an Arc of the library too; this one keeps it for
    // the state's lifetime whatever the context does)
    _nrc: Arc<Nrc>,
    context: NrcContext,
    /// The settings last configured.
    settings: Option<ContextSettings>,
    /// The `FrameCount` at the last configure: the warm-up counted from it
    /// with `SOLARIK_NRC_WARMUP_FROM_CONFIGURE=1` (the old).
    configured_frame: Option<u32>,
    /// Frames since the last configure in which `QueryAndTrain` was
    /// recorded: the warm-up counts these. The NRC pipelines compile for
    /// many seconds after a configure (`NrcReadiness::Pending`), so counted
    /// from the configure the warm-up had run out before the first training
    /// frame and the GI took the untrained network's answers.
    trained_frames: u32,
    /// `SOLARIK_NRC_WARMUP_FROM_CONFIGURE=1`: the warm-up counted in frames
    /// since the configure, trained or not (the old).
    warmup_from_configure: bool,
    /// `SOLARIK_NRC_CLAMP=<k>` (1.5 the default; 0 off, the old): the GI's
    /// answer, and with the specular query the specular slot's, is clamped
    /// per channel to within k times what the world cache cell at the same
    /// point would have given (and no less than a k-th of it). The network
    /// follows a sudden change of light about a second late and then swings
    /// past it (a plasma rifle's light lingered a second after it stopped,
    /// then 17% of the pixels went near black for 1.5 s); the cell follows
    /// within a few updates, so the answer is held to it (at 1.5 the curve
    /// was NRC off's, at 2 between). Also against a network answering wrongly
    /// where it has not trained. To the shader in the high 16 bits of `pad1`,
    /// 8.8 fixed point.
    clamp: f32,
    /// The specular clamp's bound, one word a pixel (LogLuv; see
    /// `specular_gi.wesl`'s query): binding 7 of the NRC bind group, made at
    /// each configure for the frame's pixels when the specular query and the
    /// clamp are both on, else one word.
    specular_bounds: Option<Buffer>,
    /// `SolarikNrcSceneBounds::generation` as last seen (`None` before the
    /// first configure, which never counts as a change).
    seen_generation: Option<u32>,
    /// What a change of the generation does (`SOLARIK_NRC_ON_SCENE_CHANGE`).
    on_scene_change: SceneChange,
    /// Trained frames after a configure or a scene change (any mode) with
    /// the boosted training settings (`SOLARIK_NRC_BOOST_FRAMES`, 0 the
    /// default, off, the old), and how many of them are left.
    boost_frames: u32,
    boost_left: u32,
    /// The boosted settings: `SOLARIK_NRC_BOOST_ITERATIONS` (4, NVIDIA's
    /// default and at most 4: the training buffers are sized for it by
    /// `compute_ideal_training_dimensions`), `_LEARNING_RATE` (1e-2),
    /// `_ATTENUATION` (1.0).
    boost_iterations: u32,
    boost_learning_rate: f32,
    boost_attenuation: f32,
    /// Whether the last `begin_frame` was warm: the frame it turns warm is
    /// logged once per transition.
    was_warm: bool,
    /// The view the context is configured for (one view only).
    view: Option<Entity>,
    /// `NrcConstants` (96 bytes), written each frame after `BeginFrame`.
    constants: Buffer,
    /// The two counters (queries, training records) the shaders add to:
    /// device local, copied into the library's Counter buffer before
    /// `QueryAndTrain`. The library's own is in host memory, where every
    /// shader atomic is a PCI Express round trip (0.6 to 1.2 ms a frame).
    counters: Buffer,
    pub(crate) bind_group_layout: BindGroupLayoutDescriptor,
    /// Rebuilt on every configure: the library's buffers may be new.
    bind_group: Option<BindGroup>,
    frame_settings: FrameSettings,
    training_dimensions: [u32; 2],
    /// Trained frames after a configure during which the GI reads the world
    /// cache (`SOLARIK_NRC_WARMUP`, default 120; see `trained_frames`): an
    /// untrained network's answers are worse than the cache's.
    ///
    /// The training knobs read the environment too while they are tuned
    /// (`SOLARIK_NRC_ITERATIONS` 2, `SOLARIK_NRC_LEARNING_RATE` 5e-3,
    /// `SOLARIK_NRC_ATTENUATION` 0.5, `SOLARIK_NRC_PRIMARY` 0.05); see
    /// `docs/nrc-integration.md`.
    warmup_frames: u32,
    /// Light samples at each training vertex (`SOLARIK_NRC_LIGHT_SAMPLES`,
    /// default 1; the world cache takes four an update), to the shader as
    /// `pad1`'s low 16 bits.
    light_samples: u32,
    /// Light candidates from the tile at each training vertex's resampled
    /// light sample (`SOLARIK_NRC_TILE_CANDIDATES`, default 32; the cache
    /// update takes 128), to the shader as `pad2`.
    tile_candidates: u32,
    /// `SOLARIK_NRC_FREEZE=1`: stop training once the warm-up is over (a
    /// diagnostic: whether the wander is the network drifting or its answers
    /// varying from point to point).
    freeze_after_warmup: bool,
    /// The specular GI's glossy paths query NRC where they would read the
    /// world cache (`SOLARIK_NRC_SPECULAR=0` turns it off): a second query
    /// slot a pixel (`samples_per_pixel: 2`) and the specular pass moved
    /// ahead of `QueryAndTrain`.
    specular: bool,
    /// With the specular query on, the world cache's `sample_gi` pass can be
    /// left out once the warm-up has passed (`SOLARIK_NRC_DROP_CACHE_GI=1`;
    /// off by default): the NRC path no longer reads the cells' bounce light,
    /// but the glass's grime and the clear coat's termination still do, and
    /// the pass measured only 0.1 to 0.2 ms once the cells were kept alive
    /// by the touch, so the cells keep their bounce light.
    drop_cache_gi: bool,
    /// `BeginFrame` was submitted this frame, so `EndFrame` is due.
    recorded_this_frame: bool,
    /// A call failed; NRC stays off for the session.
    disabled: bool,
    warned_views: bool,
    /// NRC is off for want of usable scene bounds (none, or not a finite
    /// box): logged once a transition, the next configure a reset.
    off_for_bounds: bool,
    /// The last configure reset the network (or was the first) and so
    /// `trained_frames` at 0 means it has learnt nothing yet: a scene change
    /// then is absorbed, not a second reset.
    reset_untrained: bool,
    /// [`SolarikNrcEnabled`] as `prepare_nrc` last read it (`None` before
    /// its first run).
    enabled: Option<bool>,
    /// NRC is switched off ([`SolarikNrcEnabled`]): logged once a
    /// transition; the context replaced by a fresh one.
    off_for_switch: bool,
    /// The lighting waits for NRC's pipelines while they compile (they were
    /// asked for at start-up and have not been switched off since); else
    /// the GI reads the world cache until they are compiled.
    hold_for_pipelines: bool,
    /// The main world's [`SolarikNrcAvailability`], set here.
    availability: Option<SolarikNrcAvailability>,
}

impl NrcState {
    /// Whether the specular GI writes NRC queries (`SOLARIK_NRC_SPECULAR`):
    /// `node.rs` then adds the specular pipelines and `NRC_SPECULAR` to the
    /// resolve.
    pub(crate) fn specular_query(&self) -> bool {
        self.specular
    }

    /// Whether the warm-up since the last configure has passed at `frame`
    /// (the shaders use NRC's answers from then on, `pad0`).
    fn warm(&self, frame: u32) -> bool {
        if self.warmup_from_configure {
            let since_configure = self.configured_frame.map_or(0, |f| frame.wrapping_sub(f));
            return since_configure >= self.warmup_frames;
        }
        self.trained_frames >= self.warmup_frames
    }

    /// `pad1`: the light samples in the low 16 bits, the clamp's k in the
    /// high 16 as 8.8 fixed point (no pad word is free; 0 there is the clamp
    /// off, so the word is the old one with `SOLARIK_NRC_CLAMP=0`).
    fn pad1(&self) -> u32 {
        let k = (self.clamp * 256.0).round().clamp(0.0, 65535.0) as u32;
        (self.light_samples & 0xffff) | (k << 16)
    }

    /// Logs a failed NRC call once and turns NRC off for the session.
    fn fail(&mut self, what: &str, e: &NrcError) {
        if !self.disabled {
            error!(target: "nrc", "NRC is off for this session: {what} failed: {e}");
        }
        self.disable();
    }

    /// NRC off for the session (a failure), the main world told.
    fn disable(&mut self) {
        self.disabled = true;
        self.bind_group = None;
        if let Some(availability) = &self.availability {
            availability.set(NrcAvailability::Unavailable);
        }
    }

    /// Whether NRC's pipelines are wanted: switched on, and not failed.
    pub(crate) fn wants_pipelines(&self) -> bool {
        !self.disabled && self.enabled == Some(true)
    }
}

/// Copies the library directory into the render world (the plugin that
/// found it ran before the render app existed).
pub(crate) fn copy_library_dir(app: &mut App) {
    if let Some(dir) = app.world().get_resource::<NrcLibraryDir>().cloned() {
        app.sub_app_mut(bevy_render::RenderApp).insert_resource(dir);
    }
    // (and the availability, which the render world sets)
    if let Some(availability) = app.world().get_resource::<SolarikNrcAvailability>().cloned() {
        app.sub_app_mut(bevy_render::RenderApp).insert_resource(availability);
    }
}

/// Initializes the library and a context on the render device when the
/// device was created with NRC's extensions.
pub fn init_nrc(
    mut commands: Commands,
    features: Option<Res<AdditionalVulkanFeatures>>,
    dir: Option<Res<NrcLibraryDir>>,
    availability: Option<Res<SolarikNrcAvailability>>,
    render_device: Res<RenderDevice>,
) {
    let availability = availability.map(|a| a.clone());
    let unavailable = || {
        if let Some(availability) = &availability {
            availability.set(NrcAvailability::Unavailable);
        }
    };
    let Some(dir) = dir else {
        unavailable();
        return;
    };
    if !features.is_some_and(|f| f.has::<NrcSupported>()) {
        warn!(target: "nrc", "NRC is off: the render device was created without its extensions");
        unavailable();
        return;
    }
    let nrc = match Nrc::initialize(&NrcInitSettings::new(dir.0.clone())) {
        Ok(nrc) => nrc,
        Err(e) => {
            error!(target: "nrc", "NRC is off: Initialize failed: {e}");
            unavailable();
            return;
        }
    };
    let context = match NrcContext::new(&nrc, render_device.wgpu_device()) {
        Ok(context) => context,
        Err(e) => {
            error!(target: "nrc", "NRC is off: creating the context failed: {e}");
            unavailable();
            return;
        }
    };
    if let Some(availability) = &availability {
        availability.set(NrcAvailability::Ready);
    }
    let constants = render_device.create_buffer(&BufferDescriptor {
        label: Some("solarik_nrc_constants"),
        size: size_of::<nrc_wgpu::NrcConstants>() as u64,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let counters = render_device.create_buffer(&BufferDescriptor {
        label: Some("solarik_nrc_counters"),
        size: 8,
        usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let bind_group_layout = BindGroupLayoutDescriptor::new(
        "solarik_nrc_bind_group_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (
                // 0 nrc_constants
                uniform_buffer_sized(false, NonZero::new(size_of::<nrc_wgpu::NrcConstants>() as u64)),
                // 1 query path info, 2 training path info, 3 training path vertices,
                // 4 query radiance params
                storage_buffer_sized(false, None),
                storage_buffer_sized(false, None),
                storage_buffer_sized(false, None),
                storage_buffer_sized(false, None),
                // 5 the device-local counters
                storage_buffer_sized(false, None),
                // 6 the answers
                storage_buffer_read_only_sized(false, None),
                // 7 the specular clamp's bounds (Solarik's own, a word a pixel)
                storage_buffer_sized(false, None),
            ),
        ),
    );
    let warmup_frames = env_or("SOLARIK_NRC_WARMUP", 120u32);
    let light_samples = env_or("SOLARIK_NRC_LIGHT_SAMPLES", 1u32).clamp(1, 16);
    let freeze_after_warmup = env_or("SOLARIK_NRC_FREEZE", 0u32) != 0;
    let tile_candidates = env_or("SOLARIK_NRC_TILE_CANDIDATES", 32u32).clamp(1, 128);
    let specular = env_or("SOLARIK_NRC_SPECULAR", 1u32) != 0;
    let drop_cache_gi = specular && env_or("SOLARIK_NRC_DROP_CACHE_GI", 0u32) != 0;
    let warmup_from_configure = env_or("SOLARIK_NRC_WARMUP_FROM_CONFIGURE", 0u32) != 0;
    // (k under 1 would make the band's ends cross; 255 is what 8.8 holds;
    // 1.5 the default, measured against a light switched off, see
    // NrcState::clamp; 0 off, the old)
    let clamp = env_or("SOLARIK_NRC_CLAMP", 1.5f32);
    let clamp = if clamp.is_finite() && clamp > 0.0 { clamp.clamp(1.0, 255.0) } else { 0.0 };
    let on_scene_change = SceneChange::from_env();
    let boost_frames = env_or("SOLARIK_NRC_BOOST_FRAMES", 0u32);
    let boost_iterations = env_or("SOLARIK_NRC_BOOST_ITERATIONS", 4u32).clamp(1, 4);
    let boost_learning_rate = env_or("SOLARIK_NRC_BOOST_LEARNING_RATE", 1e-2f32);
    let boost_attenuation = env_or("SOLARIK_NRC_BOOST_ATTENUATION", 1.0f32);
    let frame_settings = FrameSettings {
        // (the shaders hand NRC exposed radiance, which averages 0.1 to 1)
        max_expected_average_radiance_value: 1.0,
        train_the_cache: true,
        // (the query side's heuristic, used by restir_gi's
        // NRC_QUERY_AT_SPREAD: query once the path's spread has passed this
        // times the primary vertex's, else bounce once more)
        termination_heuristic_threshold: env_or("SOLARIK_NRC_QUERY_THRESHOLD", 0.1f32),
        training_termination_heuristic_threshold: 0.1,
        proportion_unbiased: 1.0 / 16.0,
        // (the training knobs, from the environment while they are tuned;
        // the defaults are half the library's: the measured breathing in
        // stills at a10's corridor and b30's passage went with them, see
        // docs/nrc-integration.md)
        num_training_iterations: env_or("SOLARIK_NRC_ITERATIONS", 2u32),
        learning_rate: env_or("SOLARIK_NRC_LEARNING_RATE", 5e-3f32),
        self_training_attenuation: env_or("SOLARIK_NRC_ATTENUATION", 0.5f32),
        proportion_primary_segments_to_train_on: env_or("SOLARIK_NRC_PRIMARY", 0.05f32),
        ..FrameSettings::default()
    };
    info!(
        target: "nrc",
        "NRC training: {} iterations, learning rate {}, self-training attenuation {}, primary segments {}, {light_samples} light sample(s) a vertex, {tile_candidates} tile candidates, query threshold {}",
        frame_settings.num_training_iterations,
        frame_settings.learning_rate,
        frame_settings.self_training_attenuation,
        frame_settings.proportion_primary_segments_to_train_on,
        frame_settings.termination_heuristic_threshold,
    );
    info!(
        target: "nrc",
        "NRC initialized from {} (warm-up {warmup_frames} {} frames; specular query {}, the cache's GI pass {} after the warm-up; answer clamp {})",
        dir.0.display(),
        if warmup_from_configure { "configured" } else { "trained" },
        if specular { "on" } else { "off" },
        if drop_cache_gi { "dropped" } else { "kept" },
        if clamp > 0.0 {
            format!(
                "within {clamp} times the cache cell{}: the network follows a sudden change of light about a second late and then swings past it, the cell within a few updates; SOLARIK_NRC_CLAMP=0 off, the old",
                if specular { ", the GI's and the specular query's" } else { "" },
            )
        } else {
            "off".to_owned()
        },
    );
    info!(
        target: "nrc",
        "NRC on a scene change: {}{}; boosted training {}",
        on_scene_change.name(),
        match on_scene_change {
            SceneChange::Reset => " (the default)",
            SceneChange::Keep => " (the old)",
            SceneChange::Fallback => "",
        },
        if boost_frames > 0 {
            format!("for {boost_frames} trained frames ({boost_iterations} iterations, learning rate {boost_learning_rate}, self-training attenuation {boost_attenuation})")
        } else {
            "off".to_owned()
        },
    );
    commands.insert_resource(NrcState {
        _nrc: nrc,
        context,
        settings: None,
        configured_frame: None,
        trained_frames: 0,
        warmup_from_configure,
        clamp,
        specular_bounds: None,
        seen_generation: None,
        on_scene_change,
        boost_frames,
        boost_left: 0,
        boost_iterations,
        boost_learning_rate,
        boost_attenuation,
        was_warm: false,
        view: None,
        constants,
        counters,
        bind_group_layout,
        bind_group: None,
        frame_settings,
        training_dimensions: [0, 0],
        warmup_frames,
        light_samples,
        tile_candidates,
        freeze_after_warmup,
        specular,
        drop_cache_gi,
        recorded_this_frame: false,
        disabled: false,
        warned_views: false,
        off_for_bounds: false,
        reset_untrained: false,
        enabled: None,
        off_for_switch: false,
        hold_for_pipelines: false,
        availability,
    });
}

/// An environment variable parsed as `T`, or `default` when unset or unparsable.
fn env_or<T: std::str::FromStr>(name: &str, default: T) -> T {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(default)
}

/// Configures the context for the lighting view when its size or the scene
/// bounds change (a hitch, allowed then), and rebuilds the bind group.
pub fn prepare_nrc(
    state: Option<ResMut<NrcState>>,
    views: Query<(Entity, &SolarikLightingResources), With<SolarikLighting>>,
    bounds: Option<Res<SolarikNrcSceneBounds>>,
    enabled: Option<Res<SolarikNrcEnabled>>,
    frame_count: Res<FrameCount>,
    pipeline_cache: Res<PipelineCache>,
    render_device: Res<RenderDevice>,
) {
    let Some(mut state) = state else {
        return;
    };
    if state.disabled {
        return;
    }

    // Switched on or off (SolarikNrcEnabled; absent, on). Off: the state of
    // no usable bounds below, NRC's passes skipped (NrcFrame::prepare's Off
    // without a bind group), and the context replaced by a fresh one, so
    // the buffers and the network are freed and switching on again starts
    // from an untrained network.
    let enabled = enabled.is_none_or(|e| e.0);
    if state.enabled.is_none() {
        // (the first frame: asked for at start-up, the lighting waits for
        // the pipelines as for its own)
        state.hold_for_pipelines = enabled;
        info!(target: "nrc", "NRC {} at start-up (SolarikNrcEnabled)", if enabled { "on" } else { "off" });
    }
    state.enabled = Some(enabled);
    if !enabled {
        state.hold_for_pipelines = false;
        if !state.off_for_switch {
            state.off_for_switch = true;
            let configured = state.settings.is_some();
            info!(
                target: "nrc",
                "NRC off at frame {}: switched off; the world cache serves{}",
                frame_count.0,
                if configured { ", the context freed" } else { "" },
            );
            if configured {
                // (the old context waits for the GPU and is destroyed with
                // its buffers as it is dropped)
                state.bind_group = None;
                state.specular_bounds = None;
                match NrcContext::new(&state._nrc, render_device.wgpu_device()) {
                    Ok(context) => state.context = context,
                    Err(e) => {
                        state.fail("creating a new context", &e);
                        return;
                    }
                }
                state.settings = None;
                state.configured_frame = None;
                state.trained_frames = 0;
                state.reset_untrained = false;
                state.boost_left = 0;
                state.was_warm = false;
            }
        }
        state.bind_group = None;
        state.seen_generation = None;
        return;
    }
    if core::mem::take(&mut state.off_for_switch) {
        info!(target: "nrc", "NRC on at frame {}: switched on; configuring a new context (untrained, the warm-up again)", frame_count.0);
    }
    // One view only: the one configured, while it lasts, else the first.
    if views.iter().count() > 1 && !state.warned_views {
        warn!(target: "nrc", "NRC serves one view; the other Solarik views use the world cache");
        state.warned_views = true;
    }
    let view = state
        .view
        .and_then(|v| views.get(v).ok())
        .or_else(|| views.iter().next());
    let Some((view, resources)) = view else {
        return;
    };
    let view_size: UVec2 = resources.view_size;
    if view_size.x == 0 || view_size.y == 0 {
        return;
    }

    // No usable scene (no bounds, or bounds that are not a finite box with
    // room inside: a level with no structure, the main menu's, folded its
    // BSPs' bounds into infinities and NRC was configured over them): NRC
    // off, the view on the world cache (NrcFrame::prepare's Off without a
    // bind group), until bounds come; the next configure then resets, as
    // new bounds do, and the generation seen is forgotten.
    let bounds = bounds.as_deref().copied();
    let Some(bounds) = bounds.filter(|b| usable_bounds(b.min, b.max)) else {
        if !state.off_for_bounds {
            info!(
                target: "nrc",
                "NRC off at frame {}: {}; the world cache serves until the application sets them",
                frame_count.0,
                match bounds {
                    Some(b) => format!("the scene bounds {:?}..{:?} are not a finite box", b.min, b.max),
                    None => "no SolarikNrcSceneBounds".to_owned(),
                },
            );
            state.off_for_bounds = true;
        }
        state.bind_group = None;
        state.seen_generation = None;
        return;
    };
    // (bounds after none: the bind group is gone, so the configure below
    // runs this frame; with a reset if the context was configured before)
    let returned = core::mem::take(&mut state.off_for_bounds);
    if returned {
        info!(target: "nrc", "NRC: scene bounds {:?}..{:?} at frame {}; configuring", bounds.min, bounds.max, frame_count.0);
    }
    let reset_after_off = returned && state.settings.is_some();
    let generation = bounds.generation;
    let (bounds_min, bounds_max) = (bounds.min.to_array(), bounds.max.to_array());
    let frame_dimensions = view_size.to_array();
    let training_dimensions = match nrc_wgpu::compute_ideal_training_dimensions(frame_dimensions, 0, 0.0)
    {
        Ok(d) => d,
        Err(e) => {
            state.fail("ComputeIdealTrainingDimensions", &e);
            return;
        }
    };
    let mut wanted = ContextSettings {
        learn_irradiance: true,
        include_direct_lighting: true,
        request_reset: false,
        scene_bounds_min: bounds_min,
        scene_bounds_max: bounds_max,
        // (`SOLARIK_NRC_FEATURE_SIZE`, metres: the hash grid's finest level;
        // coarser smooths the answers from point to point)
        smallest_resolvable_feature_size: env_or("SOLARIK_NRC_FEATURE_SIZE", 0.01f32),
        frame_dimensions,
        training_dimensions,
        // (the library sizes the query path info and radiance params
        // buffers by it: the GI's slot, and the specular pass's second)
        samples_per_pixel: if state.specular { 2 } else { 1 },
        max_path_vertices: 8,
    };
    let bounds_changed = state.settings.is_some_and(|last| {
        last.scene_bounds_min != wanted.scene_bounds_min || last.scene_bounds_max != wanted.scene_bounds_max
    });
    let unchanged = state.settings.is_some_and(|last| {
        ContextSettings { request_reset: false, ..last } == wanted
    });
    // The scene inside the bounds replaced (SolarikNrcSceneBounds::
    // generation; not the first configure, and not with new bounds, whose
    // reset below covers it): SOLARIK_NRC_ON_SCENE_CHANGE's. Read before the
    // early return, so unchanged settings don't swallow it.
    let scene_changed = state.settings.is_some()
        && state.seen_generation.is_some_and(|seen| seen != generation)
        && !bounds_changed;
    // (absorbed: a change that comes after a reset and before any training
    // frame since it finds a network that has learnt nothing of the old
    // scene; a10's load reset it for the new bounds and the game's first BSP
    // on the new map came a frame later as a switch, resetting again. A
    // switch once training has run still acts)
    let absorbed = scene_changed && state.reset_untrained && state.trained_frames == 0;
    if absorbed {
        info!(
            target: "nrc",
            "NRC: the scene changed (generation {generation}) at frame {} before any training since the reset; nothing to undo",
            frame_count.0,
        );
    }
    let mut reset_for_scene = false;
    if scene_changed && !absorbed {
        info!(
            target: "nrc",
            "NRC: the scene changed (generation {generation}) at frame {}: {}",
            frame_count.0,
            state.on_scene_change.name(),
        );
        state.boost_left = state.boost_frames;
        match state.on_scene_change {
            SceneChange::Keep => {}
            SceneChange::Fallback => {
                state.trained_frames = 0;
                state.configured_frame = Some(frame_count.0);
            }
            SceneChange::Reset => reset_for_scene = true,
        }
    }
    state.seen_generation = Some(generation);
    if unchanged && state.view == Some(view) && state.bind_group.is_some() && !reset_for_scene {
        return;
    }
    // (a new level: what the network learnt describes the old one; or
    // SOLARIK_NRC_ON_SCENE_CHANGE=reset's new scene; or bounds again after
    // none)
    wanted.request_reset = bounds_changed || reset_for_scene || reset_after_off;
    // (a first configure's network is as new as a reset one)
    let untrained = wanted.request_reset || state.settings.is_none();
    if let Err(e) = state.context.configure(&wanted) {
        state.fail("Configure", &e);
        return;
    }
    let bind_group = {
        let Some(buffers) = state.context.buffers() else {
            state.fail("Configure", &NrcError::NotConfigured);
            return;
        };
        let wanted_buffers = [
            BufferIdx::QueryPathInfo,
            BufferIdx::TrainingPathInfo,
            BufferIdx::TrainingPathVertices,
            BufferIdx::QueryRadianceParams,
            BufferIdx::QueryRadiance,
            BufferIdx::Counter,
        ];
        if let Some(missing) = wanted_buffers.into_iter().find(|&i| buffers.get(i).is_none()) {
            error!(target: "nrc", "NRC is off for this session: no {missing:?} buffer after Configure");
            state.disable();
            return;
        }
        let buffer = |i| &buffers.get(i).expect("checked above").buffer;
        // (the specular clamp's bounds: a word a pixel of the frame, written
        // by the specular query pass and read by the resolve; one word when
        // either is off, nothing then writes or reads it)
        let bound_words = if state.specular && state.clamp > 0.0 {
            u64::from(frame_dimensions[0]) * u64::from(frame_dimensions[1])
        } else {
            1
        };
        let specular_bounds = render_device.create_buffer(&BufferDescriptor {
            label: Some("solarik_nrc_specular_bounds"),
            size: bound_words * 4,
            usage: BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let bind_group = render_device.create_bind_group(
            "solarik_nrc_bind_group",
            &pipeline_cache.get_bind_group_layout(&state.bind_group_layout),
            &BindGroupEntries::sequential((
                state.constants.as_entire_binding(),
                buffer(BufferIdx::QueryPathInfo).as_entire_binding(),
                buffer(BufferIdx::TrainingPathInfo).as_entire_binding(),
                buffer(BufferIdx::TrainingPathVertices).as_entire_binding(),
                buffer(BufferIdx::QueryRadianceParams).as_entire_binding(),
                state.counters.as_entire_binding(),
                buffer(BufferIdx::QueryRadiance).as_entire_binding(),
                specular_bounds.as_entire_binding(),
            )),
        );
        (bind_group, specular_bounds)
    };
    let (bind_group, specular_bounds) = bind_group;
    state.specular_bounds = Some(specular_bounds);
    info!(
        target: "nrc",
        "NRC configured: {}x{} frame, {}x{} training, bounds {bounds_min:?}..{bounds_max:?}{}, {:.1} MB",
        frame_dimensions[0],
        frame_dimensions[1],
        training_dimensions[0],
        training_dimensions[1],
        if wanted.request_reset { " (reset)" } else { "" },
        state.context.buffers().map_or(0, nrc_wgpu::NrcBuffers::total_size) as f64 / 1e6,
    );
    state.bind_group = Some(bind_group);
    state.settings = Some(wanted);
    state.training_dimensions = training_dimensions;
    state.configured_frame = Some(frame_count.0);
    state.trained_frames = 0;
    state.reset_untrained = untrained;
    state.boost_left = state.boost_frames;
    state.view = Some(view);
}

/// Whether scene bounds are a box NRC's position encoding can span: every
/// component finite and the box not empty or inverted.
fn usable_bounds(min: Vec3, max: Vec3) -> bool {
    min.is_finite() && max.is_finite() && min.cmplt(max).all()
}

/// `EndFrame`, after the frame's command buffers were submitted.
pub fn nrc_end_frame(state: Option<ResMut<NrcState>>, render_queue: Res<RenderQueue>) {
    let Some(mut state) = state else {
        return;
    };
    if !core::mem::take(&mut state.recorded_this_frame) {
        return;
    }
    if let Err(e) = state.context.end_frame(&render_queue) {
        state.fail("EndFrame", &e);
    }
}

/// Whether an NRC pipeline is still compiling. One that failed counts as
/// done: the node then falls back to the world cache.
pub(crate) fn pipelines_pending(
    ids: Option<&NrcPipelineIds>,
    state: Option<&NrcState>,
    cache: &PipelineCache,
) -> bool {
    let (Some(ids), Some(state)) = (ids, state) else {
        return false;
    };
    !state.disabled && state.hold_for_pipelines && any_pending(ids, cache)
}

/// Whether any of NRC's pipelines is still compiling.
fn any_pending(ids: &NrcPipelineIds, cache: &PipelineCache) -> bool {
    ids.all().any(|id| {
        matches!(
            cache.get_compute_pipeline_state(id),
            CachedPipelineState::Queued | CachedPipelineState::Creating(_)
        )
    })
}

/// What the lighting node needs for an NRC frame.
pub(crate) struct NrcFrame<'a> {
    state: ResMut<'a, NrcState>,
    bind_group: BindGroup,
    gi_initial: &'a ComputePipeline,
    training: &'a ComputePipeline,
    resolve: &'a ComputePipeline,
    specular: Option<&'a ComputePipeline>,
    specular_psr: Option<&'a ComputePipeline>,
    specular_reuse: Option<&'a ComputePipeline>,
    specular_reuse_psr: Option<&'a ComputePipeline>,
}

/// Whether the node runs this frame with NRC.
pub(crate) enum NrcReadiness<'a> {
    Ready(NrcFrame<'a>),
    /// Its pipelines are compiling: the node waits, as for its own.
    Pending,
    /// The world cache path, as without NRC.
    Off,
}

impl<'a> NrcFrame<'a> {
    /// NRC for `view` this frame: ready when the context is configured for
    /// it at `view_size` and its pipelines compiled.
    pub(crate) fn prepare(
        state: Option<ResMut<'a, NrcState>>,
        ids: Option<&NrcPipelineIds>,
        cache: &'a PipelineCache,
        view: Entity,
        view_size: UVec2,
    ) -> NrcReadiness<'a> {
        let (Some(mut state), Some(ids)) = (state, ids) else {
            return NrcReadiness::Off;
        };
        if state.disabled
            || state.view != Some(view)
            || state.settings.map(|s| s.frame_dimensions) != Some(view_size.to_array())
        {
            return NrcReadiness::Off;
        }
        let Some(bind_group) = state.bind_group.clone() else {
            return NrcReadiness::Off;
        };
        let pipeline = |id| cache.get_compute_pipeline(id);
        // (a specular pipeline asked for must be there too: the resolve
        // reads the specular slot either way)
        let optional = |id: Option<CachedComputePipelineId>| match id {
            Some(id) => pipeline(id).map(Some),
            None => Some(None),
        };
        if let (
            Some(gi_initial),
            Some(training),
            Some(resolve),
            Some(specular),
            Some(specular_psr),
            Some(specular_reuse),
            Some(specular_reuse_psr),
        ) = (
            pipeline(ids.gi_initial),
            pipeline(ids.training),
            pipeline(ids.resolve),
            optional(ids.specular),
            optional(ids.specular_psr),
            optional(ids.specular_reuse),
            optional(ids.specular_reuse_psr),
        ) {
            return NrcReadiness::Ready(NrcFrame {
                state,
                bind_group,
                gi_initial,
                training,
                resolve,
                specular,
                specular_psr,
                specular_reuse,
                specular_reuse_psr,
            });
        }
        // (compiling: the frame waits while NRC was asked for at start-up,
        // else the world cache serves until they are done)
        if any_pending(ids, cache) {
            return if state.hold_for_pipelines { NrcReadiness::Pending } else { NrcReadiness::Off };
        }
        error!(target: "nrc", "NRC is off for this session: its pipelines failed to compile (the log above says why)");
        state.disable();
        NrcReadiness::Off
    }

    pub(crate) fn bind_group(&self) -> &BindGroup {
        &self.bind_group
    }

    pub(crate) fn gi_initial_pipeline(&self) -> &'a ComputePipeline {
        self.gi_initial
    }

    pub(crate) fn training_pipeline(&self) -> &'a ComputePipeline {
        self.training
    }

    pub(crate) fn resolve_pipeline(&self) -> &'a ComputePipeline {
        self.resolve
    }

    /// The specular pass that writes NRC queries, when the specular query is
    /// on (`psr`: the view's DLSS ray reconstruction variant). The node then
    /// runs it before `QueryAndTrain` instead of after the GI.
    pub(crate) fn specular_pipeline(&self, psr: bool) -> Option<&'a ComputePipeline> {
        if psr { self.specular_psr } else { self.specular }
    }

    /// The specular pass's second stage, at the usual place after the GI's
    /// spatial pass, when the first ran ahead of `QueryAndTrain`: the rough
    /// surfaces that reuse this frame's ReSTIR GI reservoir.
    pub(crate) fn specular_reuse_pipeline(&self, psr: bool) -> Option<&'a ComputePipeline> {
        if psr { self.specular_reuse_psr } else { self.specular_reuse }
    }

    /// Whether the world cache's `sample_gi` pass is left out this frame:
    /// the specular query on, `SOLARIK_NRC_DROP_CACHE_GI=1`, and the
    /// warm-up over (until then the shaders read the cache instead, and the
    /// cells need their bounce light for it).
    pub(crate) fn drops_cache_gi(&self, frame: u32) -> bool {
        self.specular.is_some() && self.state.drop_cache_gi && self.state.warm(frame)
    }

    /// The training pass's workgroups (8x8 threads, one per training path).
    pub(crate) fn training_workgroups(&self) -> (u32, u32) {
        let [x, y] = self.state.training_dimensions;
        (x.div_ceil(8), y.div_ceil(8))
    }

    /// Records `BeginFrame` in an encoder of its own (wgpu panics when raw
    /// Vulkan commands share an encoder with its own), writes the frame's
    /// constants (after `BeginFrame`: the unpack multiplier follows the frame
    /// settings) and clears the counters. False when NRC failed and the
    /// frame must take the world cache path.
    pub(crate) fn begin_frame(
        &mut self,
        ctx: &mut RenderContext,
        render_device: &RenderDevice,
        render_queue: &RenderQueue,
        frame: u32,
    ) -> bool {
        let state = &mut *self.state;
        let mut encoder = render_device.create_command_encoder(&CommandEncoderDescriptor {
            label: Some("solarik_nrc_begin_frame"),
        });
        let warm = state.warm(frame);
        if warm && !state.was_warm {
            info!(target: "nrc", "NRC warm at frame {frame} ({} trained frames since the configure or scene change)", state.trained_frames);
        }
        state.was_warm = warm;
        let mut frame_settings = FrameSettings {
            train_the_cache: !(state.freeze_after_warmup && warm),
            ..state.frame_settings
        };
        // (SOLARIK_NRC_BOOST_FRAMES: NVIDIA's undamped training for a while
        // after a configure or a scene change, to learn the new scene faster)
        if state.boost_left > 0 {
            frame_settings.num_training_iterations = state.boost_iterations;
            frame_settings.learning_rate = state.boost_learning_rate;
            frame_settings.self_training_attenuation = state.boost_attenuation;
        }
        if let Err(e) = state.context.begin_frame(&mut encoder, &frame_settings) {
            state.fail("BeginFrame", &e);
            return false;
        }
        ctx.add_command_buffer(encoder.finish());
        state.recorded_this_frame = true;

        let mut constants = match state.context.shader_constants() {
            Ok(constants) => constants,
            Err(e) => {
                state.fail("PopulateShaderConstants", &e);
                return false;
            }
        };
        // pad0: whether the GI uses NRC's answers yet (else the world cache)
        constants.pad[0] = u32::from(warm);
        // pad1: light samples at each training vertex (low 16 bits) and
        // SOLARIK_NRC_CLAMP's k (high 16, 8.8 fixed point; 0 off)
        constants.pad[1] = state.pad1();
        // pad2: tile candidates at each training vertex's light sample
        constants.pad[2] = state.tile_candidates;
        render_queue.write_buffer(&state.constants, 0, bytemuck::bytes_of(&constants));
        ctx.command_encoder().clear_buffer(&state.counters, 0, None);
        true
    }

    /// Copies the frame's counters into the library's Counter buffer and
    /// records `QueryAndTrain` in an encoder of its own. False when NRC
    /// failed (it is then off from the next frame).
    pub(crate) fn query_and_train(
        &mut self,
        ctx: &mut RenderContext,
        render_device: &RenderDevice,
        diagnostics: &impl RecordDiagnostics,
    ) -> bool {
        let state = &mut *self.state;
        let Some(buffers) = state.context.buffers() else {
            state.fail("QueryAndTrain", &NrcError::NotConfigured);
            return false;
        };
        let Some(counter) = buffers.get(BufferIdx::Counter) else {
            state.fail("QueryAndTrain", &NrcError::NotConfigured);
            return false;
        };
        // (HALO_RT_CACHE_LOG diagnostics: this frame's query count and the
        // first words of the records and of the last frame's answers, as
        // the game prints them)
        let word = |index: u64| index * 4..index * 4 + 4;
        diagnostics.record_u32(ctx.command_encoder(), &state.counters.slice(word(0)), "solarik_lighting/nrc_queries");
        for (index, name, offset, float) in [
            (BufferIdx::QueryRadiance, "nrc_answer0", 0, true),
            (BufferIdx::QueryRadianceParams, "nrc_query0_position_x", 0, true),
            (BufferIdx::QueryRadianceParams, "nrc_query0_albedo_r", 8, true),
            (BufferIdx::TrainingPathVertices, "nrc_vertex0_radiance", 0, false),
            (BufferIdx::TrainingPathVertices, "nrc_vertex0_throughput", 1, false),
            (BufferIdx::TrainingPathInfo, "nrc_path0_packed", 0, false),
        ] {
            if let Some(buffer) = buffers.get(index) {
                let name = format!("solarik_lighting/{name}");
                if float {
                    diagnostics.record_f32(ctx.command_encoder(), &buffer.buffer.slice(word(offset)), name);
                } else {
                    diagnostics.record_u32(ctx.command_encoder(), &buffer.buffer.slice(word(offset)), name);
                }
            }
        }
        ctx.command_encoder()
            .copy_buffer_to_buffer(&state.counters, 0, &counter.buffer, 0, 8);
        let mut encoder = render_device.create_command_encoder(&CommandEncoderDescriptor {
            label: Some("solarik_nrc_query_and_train"),
        });
        // (report_loss is broken on Vulkan in SDK 0.16: InternalError)
        if let Err(e) = state.context.query_and_train(&mut encoder, false) {
            state.fail("QueryAndTrain", &e);
            return false;
        }
        ctx.add_command_buffer(encoder.finish());
        // (the warm-up counts trained frames; the next begin_frame reads it)
        state.trained_frames = state.trained_frames.saturating_add(1);
        state.boost_left = state.boost_left.saturating_sub(1);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scene_bounds_must_be_a_finite_box() {
        assert!(usable_bounds(Vec3::new(-10.0, -2.0, -5.0), Vec3::new(10.0, 2.0, 5.0)));
        // (the main menu's: no structure, its fold left at infinities)
        assert!(!usable_bounds(Vec3::NEG_INFINITY, Vec3::INFINITY));
        assert!(!usable_bounds(Vec3::INFINITY, Vec3::NEG_INFINITY));
        assert!(!usable_bounds(Vec3::new(f32::NAN, 0.0, 0.0), Vec3::ONE));
        // (empty or inverted on any axis)
        assert!(!usable_bounds(Vec3::ZERO, Vec3::new(1.0, 0.0, 1.0)));
        assert!(!usable_bounds(Vec3::ONE, Vec3::ZERO));
    }
}
