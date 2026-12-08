mod assembly;
mod input_roots;
mod instance_rows;
pub use assembly::{RAY_STEP_HOLD, RayHeldStep, RaytracingAssembly3d, RaytracingAssemblyPart};
mod binder;
mod blas;
pub mod collimated;
mod dependencies;
mod extract;
pub(crate) mod history;
mod instance_changes;
pub mod placement;

/// Enable full active-index receipts only for an explicit diagnostic capture.
#[derive(bevy_ecs::resource::Resource)]
pub struct CaptureSceneIndices;

#[cfg(feature = "graphics_debug")]
pub mod graphics_debug;
mod light_sampling;
#[cfg(feature = "graphics_debug")]
mod memory_profile;
mod ray_settings;
mod tlas;
mod types;

use bevy_shader::load_shader_library;
pub use binder::{LIGHT_TRIANGLE_TABLE_CAPACITY, RaytracingSceneBindings, SolarikAlphaTesting, SolarikNearRays, SolarikRayFog, SolarikSeenLights, SolarikLightCone, SolarikSkyLight, SolarikStaticSky, SolarikUnreflectedLight, SolarikHollowLight};
pub(crate) use binder::{SkyDistributionKey, sky_distribution_stale};
pub use ray_settings::SolarikRaySettings;
pub use types::{RaytracingMask, RaytracingMesh3d};

use crate::SolarikPlugins;
use bevy_app::{App, Plugin};
use bevy_ecs::schedule::{IntoScheduleConfigs, SystemSet};
use bevy_render::{
    ExtractSchedule, GpuResourceAppExt, Render, RenderApp, RenderSystems,
    extract_resource::ExtractResourcePlugin,
    mesh::{
        RenderMesh,
        allocator::{MeshAllocatorSettings, allocate_and_free_meshes},
    },
    render_asset::prepare_assets,
    render_resource::BufferUsages,
    renderer::RenderDevice,
};
use binder::prepare_raytracing_scene_bindings;
use blas::BlasManager;
// (public, with the set below: the game's cpu_times marks the BLAS builds' and
// the scene bindings' time)
pub use blas::{compact_raytracing_blas, prepare_raytracing_blas};

/// The set `prepare_raytracing_scene_bindings` runs in (the TLAS's instances,
/// the materials, the light lists and the bindings), for ordering against it.
#[derive(SystemSet, Clone, Debug, PartialEq, Eq, Hash)]
pub struct PrepareSceneBindings;
pub use blas::{SolarikDeformableMeshes, SolarikSkinnedRefits};
use extract::{StandardMaterialAssets, extract_raytracing_scene};
use tracing::warn;

/// Creates acceleration structures and binding arrays of resources for raytracing.
pub struct RaytracingScenePlugin;

impl Plugin for RaytracingScenePlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<crate::surface_detail::SurfaceDetailPlugin>() {
            app.add_plugins(crate::surface_detail::SurfaceDetailPlugin);
        }
        if !app.is_plugin_added::<collimated::CollimatedEmissionPlugin>() {
            app.add_plugins(collimated::CollimatedEmissionPlugin);
        }
        app.add_plugins(crate::gaussian::GaussianDielectricPlugin);
        app.add_plugins(crate::lommel::LommelSeeligerPlugin);
        app.add_plugins(crate::water_ripples::WaterRipplesPlugin);
        app.add_plugins(crate::glass_grime::GlassGrimePlugin);
        app.add_plugins(crate::material_marks::MaterialMarksPlugin);
        app.add_plugins(crate::material::MaterialRegistrationPlugin);
        app.add_plugins(crate::publication::PublicationPlugin);
        app.add_plugins(crate::rings::RingPlugin);
        app.add_plugins(crate::filtered_canopy::CanopyPlugin);
        crate::coarse_scene::load_shader(app);
        crate::load_cloud_field(app);
        load_shader_library!(app, "brdf.wesl");
        load_shader_library!(app, "light_medium.wesl");
        load_shader_library!(app, "ray_fog.wesl");
        load_shader_library!(app, "thin_glass.wesl");
        load_shader_library!(app, "scene_hit.wesl");
        load_shader_library!(app, "raytracing_scene_bindings.wesl");
        load_shader_library!(app, "sampling.wesl");

        // The sky is optional; the resource exists so the binder can read it
        // (no image = no sky, upstream behaviour).
        app.add_systems(bevy_app::First, assembly::previous_transforms);
        app.add_systems(
            bevy_app::PostUpdate,
            assembly::held_steps.after(bevy_transform::TransformSystems::Propagate),
        );
        app.init_resource::<bevy_render::scene_readiness::SceneGeometryReadiness>();
        app.init_resource::<SolarikSkyLight>();
        app.init_resource::<SolarikNearRays>();
        app.init_resource::<SolarikRayFog>();
        app.init_resource::<SolarikSeenLights>();
        app.init_resource::<SolarikAlphaTesting>();
        app.init_resource::<SolarikRaySettings>();
        app.init_resource::<SolarikDeformableMeshes>();
        app.add_plugins(bevy_render::extract_component::ExtractComponentPlugin::<SolarikUnreflectedLight>::default());
        app.add_plugins(bevy_render::extract_component::ExtractComponentPlugin::<SolarikHollowLight>::default());
        app.add_plugins(bevy_render::extract_component::ExtractComponentPlugin::<SolarikLightCone>::default());
    }

    fn finish(&self, app: &mut App) {
        let render_app = app.sub_app_mut(RenderApp);
        let render_device = render_app.world().resource::<RenderDevice>();
        let features = render_device.features();
        if !features.contains(SolarikPlugins::required_wgpu_features()) {
            warn!(
                "RaytracingScenePlugin not loaded. GPU lacks support for required features: {:?}.",
                SolarikPlugins::required_wgpu_features().difference(features)
            );
            return;
        }

        let readiness = app
            .world()
            .resource::<bevy_render::scene_readiness::SceneGeometryReadiness>()
            .clone();
        app.sub_app_mut(RenderApp).insert_resource(readiness);
        app.add_plugins((
            ExtractResourcePlugin::<StandardMaterialAssets>::default(),
            ExtractResourcePlugin::<SolarikSkyLight>::default(),
            ExtractResourcePlugin::<SolarikNearRays>::default(),
            ExtractResourcePlugin::<SolarikRayFog>::default(),
            ExtractResourcePlugin::<SolarikSeenLights>::default(),
            ExtractResourcePlugin::<SolarikAlphaTesting>::default(),
            ExtractResourcePlugin::<SolarikRaySettings>::default(),
            ExtractResourcePlugin::<SolarikDeformableMeshes>::default(),
        ));

        let render_app = app.sub_app_mut(RenderApp);

        render_app
            .world_mut()
            .resource_mut::<MeshAllocatorSettings>()
            .extra_buffer_usages |= BufferUsages::BLAS_INPUT | BufferUsages::STORAGE;
        render_app.init_resource::<SolarikSkyLight>();
        render_app.init_resource::<SolarikNearRays>();
        render_app.init_resource::<SolarikRayFog>();
        render_app.init_resource::<SolarikAlphaTesting>();
        render_app.init_resource::<SolarikRaySettings>();
        render_app.init_resource::<SolarikDeformableMeshes>();
        render_app.init_resource::<SolarikSkinnedRefits>();

        render_app
            .init_gpu_resource::<BlasManager>()
            .init_gpu_resource::<StandardMaterialAssets>()
            .insert_resource(RaytracingSceneBindings::new())
            .add_systems(
                ExtractSchedule,
                (extract_raytracing_scene, assembly::extract, binder::extract_static_sky),
            )
            .add_systems(
                Render,
                (
                    prepare_raytracing_blas
                        .in_set(RenderSystems::PrepareAssets)
                        .before(prepare_assets::<RenderMesh>)
                        .after(allocate_and_free_meshes),
                    compact_raytracing_blas
                        .in_set(RenderSystems::PrepareAssets)
                        .after(prepare_raytracing_blas),
                    // (Before the views are prepared, not in the prepare set
                    // after them: preparing the views acquires the window's
                    // texture, which waits until the GPU has finished the
                    // previous frame, and the scene's 2 to 3 ms done after
                    // that wait were 2 to 3 ms the GPU then sat idle for.
                    // Everything this reads is extracted or prepared with the
                    // assets.)
                    prepare_raytracing_scene_bindings
                        .after(RenderSystems::PrepareAssets)
                        .before(RenderSystems::PrepareMeshes)
                        .in_set(PrepareSceneBindings)
                        .after(crate::filtered_canopy::PrepareCanopy),
                    blas::publish_readiness
                        .in_set(RenderSystems::PrepareResources)
                        .after(prepare_raytracing_scene_bindings),
                ),
            );
    }
}
