mod extract;
#[cfg(feature = "graphics_debug")]
pub mod graphics_debug;
mod lit_fog_composite;
#[cfg(feature = "nrc")]
mod nrc;
mod node;
mod prepare;
#[cfg(feature = "graphics_debug")]
pub mod query_capture;

use crate::SolarikPlugins;
use bevy_app::{App, Plugin};
use bevy_asset::embedded_asset;
use bevy_camera::Hdr;
use bevy_core_pipeline::{
    core_3d::{main_opaque_pass_3d, main_transparent_pass_3d},
    prepass::{
        DeferredPrepass, DeferredPrepassDoubleBuffer, DepthPrepass, DepthPrepassDoubleBuffer,
        MotionVectorPrepass,
    },
    schedule::{Core3d, Core3dSystems},
};
use bevy_ecs::{component::Component, reflect::ReflectComponent, schedule::IntoScheduleConfigs};
use bevy_pbr::DefaultOpaqueRendererMethod;
use bevy_reflect::{Reflect, std_traits::ReflectDefault};
use bevy_render::{
    ExtractSchedule, Render, RenderApp, RenderStartup, RenderSystems, renderer::RenderDevice,
};
use bevy_shader::load_shader_library;
use extract::extract_solari_lighting;
use node::{
    PrimaryGlassViews, init_solari_lighting_pipelines, prepare_primary_glass,
    restore_primary_glass,
};
use prepare::prepare_solari_lighting_resources;
pub use prepare::SolarikLightingResources;
/// The lighting's systems, for ordering against: `solarik_lighting::<true>`
/// is the last, after which the main texture holds the lit picture and the
/// transparent pass has not drawn yet.
pub use node::solarik_lighting;
use tracing::warn;

#[cfg(feature = "nrc")]
pub use nrc::{
    NrcAvailability, NrcState, NrcStatus, NrcSupported, SolarikNrcAvailability, SolarikNrcEnabled, SolarikNrcInitPlugin,
    SolarikNrcSceneBounds,
};

/// Raytraced direct and indirect lighting.
///
/// When using this plugin, it's highly recommended to set `shadow_maps_enabled: false` on all lights, as Solarik replaces
/// traditional shadow mapping.
pub struct SolarikLightingPlugin;

impl Plugin for SolarikLightingPlugin {
    fn build(&self, app: &mut App) {
        load_shader_library!(app, "gbuffer_utils.wesl");
        load_shader_library!(app, "primary_light_trace.wesl");
        load_shader_library!(app, "realtime_bindings.wesl");
        load_shader_library!(app, "presample_light_tiles.wesl");
        load_shader_library!(app, "light_triangles.wesl");
        embedded_asset!(app, "restir_di.wesl");
        embedded_asset!(app, "restir_gi.wesl");
        load_shader_library!(app, "sky_sampling.wesl");
        load_shader_library!(app, "specular_gi.wesl");
        embedded_asset!(app, "primary_glass.wesl");
        embedded_asset!(app, "lit_fog.wesl");
        embedded_asset!(app, "lit_fog_composite.wesl");
        embedded_asset!(app, "primary_foliage.wesl");
        load_shader_library!(app, "foliage_math.wesl");
        load_shader_library!(app, "surface_path.wesl");
        load_shader_library!(app, "tuning.wesl");
        load_shader_library!(app, "world_cache_query.wesl");
        load_shader_library!(app, "light_ris.wesl");
        load_shader_library!(app, "world_cache_estimate.wesl");
        embedded_asset!(app, "world_cache_compact.wesl");
        load_shader_library!(app, "world_cache_priority.wesl");
        embedded_asset!(app, "world_cache_update.wesl");

        load_shader_library!(app, "resolve_dlss_rr_textures.wesl");

        #[cfg(feature = "nrc")]
        {
            load_shader_library!(app, "nrc.wesl");
            load_shader_library!(app, "nrc_query.wesl");
            embedded_asset!(app, "nrc_training.wesl");
            app.add_plugins((
                bevy_render::extract_resource::ExtractResourcePlugin::<SolarikNrcSceneBounds>::default(),
                bevy_render::extract_resource::ExtractResourcePlugin::<SolarikNrcEnabled>::default(),
            ));
        }

        app.insert_resource(DefaultOpaqueRendererMethod::deferred());
    }

    fn finish(&self, app: &mut App) {
        let render_app = app.sub_app_mut(RenderApp);

        let render_device = render_app.world().resource::<RenderDevice>();
        let features = render_device.features();
        if !features.contains(SolarikPlugins::required_wgpu_features()) {
            warn!(
                "SolarikLightingPlugin not loaded. GPU lacks support for required features: {:?}.",
                SolarikPlugins::required_wgpu_features().difference(features)
            );
            return;
        }

        // NRC's systems: none of them acts without the state init_nrc
        // inserts, which needs SolarikNrcInitPlugin's device
        #[cfg(feature = "nrc")]
        {
            nrc::copy_library_dir(app);
            app.sub_app_mut(RenderApp)
                .add_systems(
                    RenderStartup,
                    nrc::init_nrc.before(init_solari_lighting_pipelines),
                )
                .add_systems(
                    Render,
                    (nrc::prepare_nrc, node::queue_nrc_pipelines)
                        .chain()
                        .in_set(RenderSystems::PrepareResources)
                        .after(prepare_solari_lighting_resources),
                )
                .add_systems(Render, nrc::nrc_end_frame.after(RenderSystems::Render));
        }
        let render_app = app.sub_app_mut(RenderApp);

        render_app
            .init_resource::<PrimaryGlassViews>()
            .add_systems(
                Render,
                restore_primary_glass
                    .after(RenderSystems::PrepareViews)
                    .before(RenderSystems::Queue),
            )
            .add_systems(
                Render,
                prepare_primary_glass
                    .after(RenderSystems::PrepareResources)
                    .before(RenderSystems::PrepareResourcesBatchPhases),
            )
            .add_systems(RenderStartup, (init_solari_lighting_pipelines, lit_fog_composite::init_lit_fog_composite))
            .add_systems(ExtractSchedule, extract_solari_lighting)
            .add_systems(
                Render,
                prepare_solari_lighting_resources.in_set(RenderSystems::PrepareResources),
            )
            .add_systems(
                Core3d,
                (solarik_lighting::<false>, solarik_lighting::<true>)
                    // Bevy 0.19 queues deferred alpha masks in the forward main
                    // pass too. Resolve after it so raster lighting cannot
                    // overwrite masked pixels. Depth-zero pixels retain sky.
                    .chain()
                    .after(main_opaque_pass_3d)
                    // (what the application draws in the transmissive
                    // phase, its sky's layers, is behind the camera's panes,
                    // which this composites over what is behind them)
                    .after(bevy_pbr::main_transmissive_pass_3d)
                    .after(crate::atmosphere::AtmosphereBackground)
                    .before(main_transparent_pass_3d)
                    .in_set(Core3dSystems::MainPass),
            )
            // (lit fog, after the denoiser, which runs in EarlyPostProcess)
            .add_systems(
                Core3d,
                lit_fog_composite::lit_fog_composite
                    .in_set(Core3dSystems::PostProcess)
                    .before(bevy_core_pipeline::tonemapping::tonemapping),
            );
    }
}

/// A component for a 3d camera entity to enable the Solarik raytraced lighting system.
///
/// Must be used with `CameraMainTextureUsages::default().with(TextureUsages::STORAGE_BINDING)`, and
/// `Msaa::Off`.
#[derive(Component, Reflect, Clone)]
#[reflect(Component, Default, Clone)]
#[require(
    Hdr,
    DeferredPrepass,
    DepthPrepass,
    MotionVectorPrepass,
    DeferredPrepassDoubleBuffer,
    DepthPrepassDoubleBuffer
)]
pub struct SolarikLighting {
    /// Set to true to delete the saved temporal history (past frames).
    ///
    /// Useful for preventing ghosting when the history is no longer
    /// representative of the current frame, such as a change of scene.
    /// Discards both screen-space reservoirs and world-cache history, so it is
    /// also suitable after coordinate-origin or material discontinuities; a
    /// camera cut in the same place wants `reset_view`, which keeps the cache.
    /// GPU allocations and the camera entity are retained.
    ///
    /// After setting this to true, it will automatically be toggled
    /// back to false at the end of the frame.
    pub reset: bool,
    /// Set to true to delete the screen-space history alone (ReSTIR DI's and
    /// GI's reservoirs, the GI guide's neighbours, lit fog's history: what is
    /// reprojected by pixel), keeping the world cache, which is in world
    /// space and holds across a camera cut in the same place. Reset bit 3 in
    /// the shaders. `reset` covers it. Toggled back to false like `reset`.
    pub reset_view: bool,
    /// Set to true for a scene that changes all the time (a game: lights
    /// culled, moving and flashing, emissive and occluding objects in
    /// motion): its changes keep the temporal history instead of discarding
    /// it, which the history then follows over its frames (DI's reservoirs
    /// translate light ids, GI's samples age out, cache cells are traced
    /// again), as upstream Solari does. Discarding it at every change leaves
    /// a scene that never stops changing with almost no history, its
    /// indirect light noisy. Only `reset` (and the first frame) discards it.
    pub dynamic_scene: bool,
}

impl Default for SolarikLighting {
    fn default() -> Self {
        Self {
            reset: true, // No temporal history on the first frame
            reset_view: false,
            dynamic_scene: false,
        }
    }
}
