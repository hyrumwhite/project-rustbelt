import bevy_render::view::View;
import bevy_pbr::prepass::bindings::PreviousViewUniforms;
import bevy_solarik::scene::sampling::LightSample;

enable wgpu_ray_query;



@group(1) @binding(0) var view_output: texture_storage_2d<rgba16float, read_write>;
@group(1) @binding(1) var<storage, read_write> light_tile_samples: array<LightSample>;
@group(1) @binding(2) var<storage, read_write> light_tile_resolved_samples: array<ResolvedLightSamplePacked>;
@group(1) @binding(3) var di_reservoirs_a: texture_storage_2d<rgba32uint, read_write>;
@group(1) @binding(4) var di_reservoirs_b: texture_storage_2d<rgba32uint, read_write>;
@group(1) @binding(5) var<storage, read_write> gi_reservoirs_a: array<Reservoir>;
@group(1) @binding(6) var<storage, read_write> gi_reservoirs_b: array<Reservoir>;
@group(1) @binding(7) var gbuffer: texture_2d<u32>;
@group(1) @binding(8) var depth_buffer: texture_depth_2d;
@group(1) @binding(9) var motion_vectors: texture_2d<f32>;
@group(1) @binding(10) var previous_gbuffer: texture_2d<u32>;
@group(1) @binding(11) var previous_depth_buffer: texture_depth_2d;
@group(1) @binding(12) var<uniform> view: View;
@group(1) @binding(13) var<uniform> previous_view: PreviousViewUniforms;

@group(1) @binding(14) var<storage, read_write> world_cache_checksums: array<atomic<u32>, constants::WORLD_CACHE_SIZE>;
@if((WORLD_CACHE_NON_ATOMIC_LIFE_BUFFER))
@group(1) @binding(15) var<storage, read_write> world_cache_life: array<u32, constants::WORLD_CACHE_SIZE>;
@if((!(WORLD_CACHE_NON_ATOMIC_LIFE_BUFFER)))
@group(1) @binding(15) var<storage, read_write> world_cache_life: array<atomic<u32>, constants::WORLD_CACHE_SIZE>;
@group(1) @binding(16) var<storage, read_write> world_cache_radiance: array<vec4<f32>, constants::WORLD_CACHE_SIZE>;
@group(1) @binding(17) var<storage, read_write> world_cache_geometry_data: array<WorldCacheGeometryData, constants::WORLD_CACHE_SIZE>;
@group(1) @binding(18) var<storage, read_write> world_cache_luminance_deltas: array<f32, constants::WORLD_CACHE_SIZE>;
@group(1) @binding(19) var<storage, read_write> world_cache_active_cells_new_radiance: array<vec4<f32>, constants::WORLD_CACHE_SIZE>;
@group(1) @binding(20) var<storage, read_write> world_cache_a: array<u32, constants::WORLD_CACHE_SIZE>;
@if((WORLD_CACHE_PRIORITY_ATOMIC_BUFFER))
@group(1) @binding(21) var<storage, read_write> world_cache_b: array<atomic<u32>, 1024u>;
@if((!(WORLD_CACHE_PRIORITY_ATOMIC_BUFFER)))
@group(1) @binding(21) var<storage, read_write> world_cache_b: array<u32, 1024u>;
@group(1) @binding(22) var<storage, read_write> world_cache_active_cell_indices: array<u32, constants::WORLD_CACHE_SIZE>;
@group(1) @binding(23) var<storage, read_write> world_cache_active_cells_count: u32;
// (binding 24 is sky_sampling.wesl's)
// The lit picture before the camera's panes: what refracting panes bend.
@group(1) @binding(25) var primary_background: texture_2d<f32>;
// Per world cache cell, four lights (light source indices) its direct light
// updates found in sight, from which ReSTIR DI draws candidates by place.
@group(1) @binding(26) var<storage, read_write> world_cache_light_slots: array<vec4<u32>, constants::WORLD_CACHE_SIZE>;
// Lit fog (lit_fog.wesl): this frame's scattered light (its alpha the
// pixel's view depth), its accumulation in two textures taken in turn by the
// frame's parity, and the scratch texture the a-trous prefilter's levels
// take in turn with lit_fog_raw. (binding 31 is light_triangles.wesl's)
@group(1) @binding(27) var lit_fog_raw: texture_storage_2d<rgba16float, read_write>;
@group(1) @binding(28) var lit_fog_history_a: texture_storage_2d<rgba16float, read_write>;
@group(1) @binding(29) var lit_fog_history_b: texture_storage_2d<rgba16float, read_write>;
@group(1) @binding(30) var lit_fog_scratch: texture_storage_2d<rgba16float, read_write>;

// The DLSS guide textures: group 2, or group 3 in the specular pass with
// NRC_SPECULAR, which binds NRC's buffers at group 2 as every NRC pass does
// (nrc.wesl).
@if((DLSS_RR_GUIDE_BUFFERS && !NRC_SPECULAR))
@group(2) @binding(0) var diffuse_albedo: texture_storage_2d<rgba8unorm, write>;
@if((DLSS_RR_GUIDE_BUFFERS && !NRC_SPECULAR))
@group(2) @binding(1) var specular_albedo: texture_storage_2d<rgba8unorm, write>;
@if((DLSS_RR_GUIDE_BUFFERS && !NRC_SPECULAR))
@group(2) @binding(2) var normal_roughness: texture_storage_2d<rgba16float, write>;
@if((DLSS_RR_GUIDE_BUFFERS && !NRC_SPECULAR))
@group(2) @binding(3) var dlss_rr_depth: texture_storage_2d<r32float, write>;
@if((DLSS_RR_GUIDE_BUFFERS && !NRC_SPECULAR))
@group(2) @binding(4) var specular_motion_vectors: texture_storage_2d<rg16float, write>;
@if((DLSS_RR_GUIDE_BUFFERS && NRC_SPECULAR))
@group(3) @binding(0) var diffuse_albedo: texture_storage_2d<rgba8unorm, write>;
@if((DLSS_RR_GUIDE_BUFFERS && NRC_SPECULAR))
@group(3) @binding(1) var specular_albedo: texture_storage_2d<rgba8unorm, write>;
@if((DLSS_RR_GUIDE_BUFFERS && NRC_SPECULAR))
@group(3) @binding(2) var normal_roughness: texture_storage_2d<rgba16float, write>;
@if((DLSS_RR_GUIDE_BUFFERS && NRC_SPECULAR))
@group(3) @binding(3) var dlss_rr_depth: texture_storage_2d<r32float, write>;
@if((DLSS_RR_GUIDE_BUFFERS && NRC_SPECULAR))
@group(3) @binding(4) var specular_motion_vectors: texture_storage_2d<rg16float, write>;

// frame_index retains the renderer's scrambled RNG seed. It is not a clock.
// reset bit 0: all history; bit 1: geometry changed; bit 2: regional support available;
// bit 3: the screen-space history alone (a camera cut: the reservoirs, their
// guides and lit fog's history dropped, the world cache kept); bit 4: the cold
// cells' help on (node.rs's cold_cells: restir_di's DI_SEED_CELLS and
// DI_COLD_TILES, the cache's CACHE_FIRST_LIGHT and CACHE_WARM_SLOTS).
// A finite stable_radius bounds the region untouched by changed occluders.
struct PushConstants { frame_index: u32, reset: u32, render_frame: u32, stable_radius: f32 }
var<immediate> constants: PushConstants;

// Don't adjust the size of this struct without also adjusting `prepare::RESOLVED_LIGHT_SAMPLE_STRUCT_SIZE`.
struct ResolvedLightSamplePacked {
    world_position_x: f32,
    world_position_y: f32,
    world_position_z: f32,
    world_normal: u32,
    radiance: u32,
    inverse_pdf: f32,
    // Point/spot lights: octahedral cone axis, cos(outer)/cos(inner) as two
    // f16, and the range (negative for every other kind of light: an
    // emissive mesh's farthest corner distance negated,
    // presample_light_tiles.wesl).
    spot_direction: u32,
    spot_cos: u32,
    range: f32,
    // (a point/spot light's source sphere's radius, 0 for the others: the
    // receiver inside it, sampling.wesl calculate_resolved_light_contribution)
    source_radius: f32,
}

// Don't adjust the size of this struct without also adjusting `prepare::GI_RESERVOIR_STRUCT_SIZE`.
struct Reservoir {
    sample_point_world_position: vec3<f32>,
    // Frames since this endpoint radiance was sampled; preserved by spatial reuse.
    sample_age: f32,
    radiance: vec3<f32>,
    confidence_weight: f32,
    sample_point_world_normal: vec3<f32>,
    unbiased_contribution_weight: f32,
    // Sphere about sample_point_world_position enclosing retained dependencies.
    @if((REGIONAL_HISTORY)) support_radius: f32, 
}

struct WorldCacheGeometryData {
    world_position: vec3<f32>,
    last_traced_frame: u32,
    world_normal: vec3<f32>,
    // Conservative support of every contribution retained in radiance.
    support_radius: f32
}
