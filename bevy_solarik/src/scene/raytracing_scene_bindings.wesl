import bevy_solarik::cloud_field::weather_shadow_column;
import bevy_solarik::scene::scene_hit::SceneHit;
import bevy_solarik::scene::scene_hit::scene_miss;
import bevy_solarik::scene::scene_hit::scene_triangle;
import bevy_solarik::scene::scene_hit::scene_coarse;
import bevy_solarik::scene::scene_hit::scene_hit_is_coarse;
import bevy_solarik::scene::scene_hit::scene_hit_is_triangle;
import bevy_solarik::scene::scene_hit::SCENE_HIT_INVALID;
import bevy_solarik::scene::thin_glass::shadow_pane_energy;
import bevy_solarik::filtered_canopy_scene::forest_trace_scene_impl;
import bevy_solarik::filtered_canopy_scene::forest_next_seed;
import bevy_solarik::filtered_canopy_conditioning::ForestConditioned;
import bevy_solarik::filtered_canopy_conditioning::forest_conditioned_primary;
import bevy_solarik::scene::collimated::collimated_weight;
import bevy_solarik::ring_transport::ring_shadow;
import bevy_solarik::detail_sampling::DetailCoordinates;
import bevy_solarik::detail_sampling::sample_surface_detail;
import bevy_solarik::detail_sampling::detail_normal;
import bevy_solarik::scene::light_medium::LightMedium;
import bevy_solarik::scene::light_medium::medium_transmittance;
import bevy_solarik::scene::light_medium::cloud_transmission;
import bevy_solarik::scene::light_medium::MEDIUM_CLOUD_COLUMN;
import bevy_pbr::render::pbr_lighting::perceptualRoughnessToRoughness;
import bevy_pbr::render::pbr_functions::calculate_tbn_mikktspace;

enable wgpu_ray_query;
enable wgpu_binding_array;



struct InstanceGeometryIds {
    vertex_buffer_id: u32,
    vertex_buffer_offset: u32,
    index_buffer_id: u32,
    index_buffer_offset: u32,
    triangle_count: u32,
    // The instance's light in `light_sources`, NO_LIGHT_INDEX when none.
    light_index: u32,
}

const NO_LIGHT_INDEX = 0xFFFFFFFFu;

struct VertexBuffer { vertices: array<PackedVertex> }

struct IndexBuffer { indices: array<u32> }

struct PackedVertex {
    a: vec4<f32>,
    b: vec4<f32>,
    tangent: vec4<f32>,
}

struct Vertex {
    position: vec3<f32>,
    normal: vec3<f32>,
    uv: vec2<f32>,
    tangent: vec4<f32>,
}

fn unpack_vertex(packed: PackedVertex) -> Vertex {
    var vertex: Vertex;
    vertex.position = packed.a.xyz;
    vertex.normal = vec3(packed.a.w, packed.b.xy);
    vertex.uv = packed.b.zw;
    vertex.tangent = packed.tangent;
    return vertex;
}

struct Material {
    normal_map_texture_id: u32,
    base_color_texture_id: u32,
    emissive_texture_id: u32,
    metallic_roughness_texture_id: u32,

    base_color: vec3<f32>,
    perceptual_roughness: f32,
    emissive: vec3<f32>,
    metallic: f32,
    // Alpha handling for the rays (upstream's padding): the mask cutoff (a
    // refracting pane's depth), the MATERIAL_FLAG_* bits and the base
    // colour's alpha factor.
    alpha_cutoff: f32,
    flags: u32,
    base_color_alpha: f32,
    reflectance: f32,
    emission_cone: vec4<f32>,
    gaussian: vec4<f32>,
    // StandardMaterial's clear coat: x the coat's strength, y its perceptual
    // roughness, z 1 when a texture's red channel scales the strength, w that
    // texture.
    clearcoat: vec4<f32>,
}

// Mirrored in binder.rs. Exactly one of OPAQUE / ALPHA_MASK / ALPHA_BLEND.
const MATERIAL_FLAG_OPAQUE = 1u;
const MATERIAL_FLAG_ALPHA_MASK = 2u;
const MATERIAL_FLAG_ALPHA_BLEND = 4u;
const MATERIAL_FLAG_DIFFUSE_BLEND = 16u;
const MATERIAL_FLAG_DOUBLE_SIDED = 8u;
// An ALPHA_BLEND pane as thick as alpha_cutoff: the camera sees through it
// bent (primary_glass.wesl).
const MATERIAL_FLAG_REFRACT = 64u;
// A thin pane whose base colour texture is a grime layer over it (colour,
// coverage: ResolvedMaterial.grime), not its tint or coverage (glass_grime.rs).
const MATERIAL_FLAG_GRIME = 256u;
// A thin pane of which the camera sees the nearest layer alone, an actively
// camouflaged first-person weapon's (RayMaterialMarks::nearest_layer,
// primary_glass.wesl).
const MATERIAL_FLAG_NEAREST_LAYER = 1024u;
// An emitter only reflections see, Cortana's hologram, on an instance masked
// RAY_MASK_REFLECTED (RayMaterialMarks::reflected_glow, specular_gi.wesl).
const MATERIAL_FLAG_REFLECTED_GLOW = 2048u;
// Terrain, which a terrain pixel's sun is tested past from a point of the
// terrain near it (RayMaterialMarks::soft_sun, sampling.wesl's
// sun_soft_transmission; only with SUN_SOFT).
@if(SUN_SOFT)
const MATERIAL_FLAG_SOFT_SUN = 4096u;

const TEXTURE_MAP_NONE = 0xFFFFFFFFu;

const MIRROR_ROUGHNESS_THRESHOLD = 0.001f;

struct LightSource {
    // Low bit clear: an emissive mesh, its triangle count in the bits above
    // (upstream). Low bit set: another kind of light, selected by the bits
    // above. Mirrored in binder.rs.
    kind: u32,
    id: u32,
    selection_probability: f32,
    alias_threshold: f32,
    alias_index: u32,
    // An emissive mesh's first triangle in the lighting's table of emissive
    // triangles (realtime/light_triangles.wesl), NO_LIGHT_TRIANGLES when it
    // has none; other kinds leave it.
    triangle_offset: u32,
    // LIGHT_SOURCE_FLAG_*.
    flags: u32,
}

const LIGHT_SOURCE_KIND_EMISSIVE_MESH = 0u;
const LIGHT_SOURCE_KIND_DIRECTIONAL = 1u;
const LIGHT_SOURCE_KIND_POINT = 3u;
const LIGHT_SOURCE_KIND_SPOT = 5u;

// A light source no ray can meet: a light-only instance (an emitter the rays
// never see, its instance mask 0), sampled as a light alone.
const LIGHT_SOURCE_FLAG_UNSEEN = 1u;

fn light_source_is_emissive_mesh(light_source: LightSource) -> bool {
    return (light_source.kind & 1u) == 0u;
}

// Whether the scene has a sun. The list's length alone won't say: an empty
// list is uploaded as one zeroed element, whose index names light 0, an
// emissive mesh, which the passes then took for the sun (a false pool of
// light on c20's index hall pillar). (SOLARIK_SHADER_DEFS=PHANTOM_SUN: the
// length alone, as before.)
fn has_sun() -> bool {
@if(PHANTOM_SUN) {
    return arrayLength(&directional_lights) > 0u;
}
@if((!(PHANTOM_SUN))) {
    return arrayLength(&directional_lights) > 0u
        && light_sources[directional_lights[0].light_source_index].kind == LIGHT_SOURCE_KIND_DIRECTIONAL;
}
}

// A point or spot light as a sphere light of the light's radius, in the
// raster path's units (bevy_pbr's candela). Mirrors GpuLocalLight in
// binder.rs.
struct LocalLight {
    position: vec3<f32>,
    radius: f32,
    // Radiance of the sphere's surface, intensity / (π r²).
    radiance: vec3<f32>,
    // The sphere's area, the inverse pdf of a uniform area sample.
    inverse_pdf: f32,
    // Spot cone axis (unused for point lights).
    direction: vec3<f32>,
    // The raster path's cut-off (its smooth window applies).
    range: f32,
    // cos of the outer and inner cone angles; -1 for both means no cone.
    cos_outer: f32,
    cos_inner: f32,
    // 1 for a light smooth surfaces' rays pass (SolarikUnreflectedLight).
    unreflected: f32,
    // 1 for a light that lights nothing inside its own sphere
    // (SolarikHollowLight).
    hollow: f32,
}

// The sky: a cubemap in the scene's radiance units, scaled by `intensity`
// (0 when the scene has no sky).
struct SkyLight {
    intensity: f32,
    ray_max_distance: f32,
    relative_ray_min: f32,
    material_transport_flags: u32,
    // Rays leaving within w (metres) of xyz see only the instances with
    // RAY_MASK_NEAR (SolarikNearRays): not a first-person player's body.
    near_rays: vec4<f32>,
    // The air of the planet the scene stands on, which directional light
    // crosses on its way to a surface. No medium when its radius is zero.
    medium: LightMedium,
    // Fog over the specular paths' hits (SolarikRayFog, ray_fog.wesl).
    fog: RayFog,
    // Seconds: the water ripples' drift.
    time: f32,
    // 1: rays from surfaces away from the first person see the body
    // however near they start (near_rays_cull); 0: the distance rule alone.
    near_rays_by_surface: u32,
}

struct RayFog {
    atmospheric_color: vec4<f32>,
    atmospheric: vec4<f32>,
    plane: vec4<f32>,
    planar_color: vec4<f32>,
    planar: vec4<f32>,
    lit: vec4<f32>,
}

struct DirectionalLight {
    direction_to_light: vec3<f32>,
    cos_theta_max: f32,
    luminance: vec3<f32>,
    inverse_pdf: f32,
    // Its index among the light sources.
    light_source_index: u32,
}

const LIGHT_NOT_PRESENT_THIS_FRAME = 0xFFFFFFFFu;

// A light of last frame's as ReSTIR DI's temporal reservoirs find it: its
// index this frame (LIGHT_NOT_PRESENT_THIS_FRAME if gone), and what a
// reservoir's contribution weight holding it is multiplied by, (r / r_old)^2
// for a sphere light whose radius changed, 1 for the rest (binder.rs
// light_history_weight_scale). An empty list uploads one zeroed element,
// read only for last frame's empty reservoirs, whose weight stays 0.
struct LightIdTranslation {
    light_id: u32,
    weight_scale: f32,
}

@group(0) @binding(0) var<storage> vertex_buffers: binding_array<VertexBuffer>;
@group(0) @binding(1) var<storage> index_buffers: binding_array<IndexBuffer>;
@group(0) @binding(2) var textures: binding_array<texture_2d<f32>>;
@group(0) @binding(3) var samplers: binding_array<sampler>;
@group(0) @binding(4) var<storage> materials: array<Material>;
@group(0) @binding(5) var tlas: acceleration_structure;
@group(0) @binding(6) var<storage> transforms: array<mat4x4<f32>>; // TODO: Use mat3x4<f32>?
@group(0) @binding(7) var<storage> previous_frame_transforms: array<mat4x4<f32>>; // TODO: Use mat3x4<f32>?
@group(0) @binding(8) var<storage> geometry_ids: array<InstanceGeometryIds>;
@group(0) @binding(9) var<storage> material_ids: array<u32>; // TODO: Store material_id in instance_custom_data instead?
@group(0) @binding(10) var<storage> light_sources: array<LightSource>;
@group(0) @binding(11) var<storage> directional_lights: array<DirectionalLight>;
@group(0) @binding(12) var<storage> local_lights: array<LocalLight>;
@group(0) @binding(13) var<storage> previous_frame_light_id_translations: array<LightIdTranslation>;
@group(0) @binding(14) var brdf_dfg_lut: texture_2d<f32>;
@group(0) @binding(15) var brdf_dfg_lut_sampler: sampler;
@group(0) @binding(16) var sky_texture: texture_cube<f32>;
@group(0) @binding(17) var sky_sampler: sampler;
@group(0) @binding(18) var<storage> sky_light: SkyLight; // storage: uniforms can't share a group with binding arrays
// The planet's weather cube, as the atmosphere pass reads it: R cover, G
// cloud-top height as a fraction of the cloud layer, B extinction scale.
@group(0) @binding(19) var weather_texture: texture_cube<f32>;
@group(0) @binding(20) var weather_sampler: sampler;

struct SurfaceDetailParameters {
    coordinates: DetailCoordinates,
    textures: vec4u,
    // Mesoscale colour (x) and detail (y) atlas indices.
    meso: vec4u,
    // A water pane's ripples (below; here rather than in a binding of their
    // own, which was past the primary glass pass's storage buffer limit).
    ripples: WaterRipples,
}
@group(0) @binding(23) var<storage> surface_details: array<SurfaceDetailParameters>;

// A water pane's ripples (water_ripples.rs), by material: up to four bump
// maps, each tiled its repeats times over their sum, drifting and offset,
// summed by weight; the sum tiled at its scale over the material's texture
// coordinates, itself drifting, and each of its mip levels faded toward flat
// by its level over the last times the fade (Halo's water shader).
struct WaterRipples {
    maps: vec4u,
    // scale, drift (u, v), 1 if enabled
    sum: vec4f,
    // repeats, offset (u, v), weight
    ripples: array<vec4f, 4>,
    drifts: array<vec4f, 4>,
    // levels, fade, level-of-detail bias, size (texels)
    mipmaps: vec4f,
}

// A ripple's bump at the sum's coordinate `uv`, sampled at the level of
// detail of `width` (the sum's texture units across the ray's footprint;
// none for the finest).
fn water_ripple_bump(ripples: WaterRipples, index: u32, uv: vec2f, width: f32) -> vec3f {
    let r = ripples.ripples[index];
    let id = ripples.maps[index];
    let coordinate = uv * r.x + sky_light.time * ripples.drifts[index].xy + r.yz;
    let size = vec2f(textureDimensions(textures[id], 0));
    let lod = clamp(log2(max(width * r.x * max(size.x, size.y), 1.0)), 0.0, f32(textureNumLevels(textures[id]) - 1u));
    return textureSampleLevel(textures[id], samplers[id], coordinate, lod).rgb * 2.0 - 1.0;
}

// `normal` bent by a water material's ripples at `uv`. `gradient_u` and
// `gradient_v` are the texture coordinates' gradients (per metre, in the
// world), `footprint` the ray's width there (metres); none takes the sum's
// last, most faded level, and its maps' coarsest.
fn water_ripple_normal(ripples: WaterRipples, uv: vec2f, gradient_u: vec3f, gradient_v: vec3f, footprint: f32, normal: vec3f) -> vec3f {
    let sum_uv = uv * ripples.sum.x + sky_light.time * ripples.sum.yz;
    // (the sum's texture units across the footprint)
    let width = select(1.0, footprint * max(length(gradient_u), length(gradient_v)) * ripples.sum.x, footprint > 0.0);
    var bump = vec3f(0.0);
    for (var i = 0u; i < 4u; i++) {
        if ripples.ripples[i].w > 0.0 {
            bump += water_ripple_bump(ripples, i, sum_uv, width) * ripples.ripples[i].w;
        }
    }
    let levels = ripples.mipmaps.x;
    let level = clamp(log2(max(width * ripples.mipmaps.w, 1e-6)) - ripples.mipmaps.z, 0.0, levels - 1.0);
    let fade = select(0.0, level / max(levels - 1.0, 1.0) * ripples.mipmaps.y, levels > 1.0);
    let faded = mix(bump, vec3f(0.0, 0.0, 1.0), fade);
    if length(faded) < 1e-4 || length(gradient_u) < 1e-12 || length(gradient_v) < 1e-12 { return normal; }
    let n = normalize(faded);
    // (the bump's x along u, y along v, in the surface)
    let t = normalize(gradient_u - normal * dot(gradient_u, normal));
    let b = normalize(gradient_v - normal * dot(gradient_v, normal));
    return normalize(t * n.x + b * n.y + normal * n.z);
}

// Whether a hit's material ripples (a water pane's, water_ripples.rs).
fn scene_hit_ripples(ray_hit: SceneHit) -> bool {
    if !scene_hit_is_triangle(ray_hit) { return false; }
    return surface_details[material_ids[ray_hit.triangle.slot]].ripples.sum.w > 0.5;
}
// Eight old/new unions, two vec4s each. A zero w denotes an empty octant.
@group(0) @binding(25) var<storage> scene_history_regions: array<vec4f>;
fn scene_support_is_valid(position: vec3f, radius: f32) -> bool {
    if !(radius >= 0.0 && radius < 3.4e38) || !all(abs(position) < vec3f(3.4e38)) { return false; }
    for (var region = 0u; region < 8u; region++) {
        let lower = scene_history_regions[region*2u];
        if lower.w == 0.0 { continue; }
        let upper = scene_history_regions[region*2u+1u];
        let delta = max(max(lower.xyz-position, position-upper.xyz), vec3f(0.0));
        if !(length(delta) > radius) { return false; }
    }
    return true;
}

// Radiance arriving from the sky along `direction` (world space, pointing
// away from the surface), for a ray that left the scene. Black when the
// scene has no sky. Cube maps are left-handed, so z is negated the way
// Bevy's skybox and environment map shaders do it.
fn sample_sky(direction: vec3<f32>) -> vec3<f32> {
    let cube_direction = vec3(direction.xy, -direction.z);
    return textureSampleLevel(sky_texture, sky_sampler, cube_direction, 0.0).rgb * sky_light.intensity;
}

// Share of a directional light that reaches `origin` from `direction`
// through the planet's air: a low sun is dimmer and redder at the ground
// than a high one. One when the scene has no planetary atmosphere.
fn directional_light_transmittance(origin: vec3<f32>, direction: vec3<f32>) -> vec3<f32> {
    return medium_transmittance(sky_light.medium, origin, direction) * cloud_shadow(origin, direction) * ring_shadow(origin, direction);
}

// Distance along `direction` at which a ray from `p`, inside a sphere of
// `radius` about the origin, leaves it.
fn sphere_exit(p: vec3<f32>, direction: vec3<f32>, radius: f32) -> f32 {
    let b = dot(p, direction);
    return -b + sqrt(max(b * b - dot(p, p) + radius * radius, 0.0));
}

// Share of a directional light that the planet's cloud lets through to
// `origin`: the cloud is looked up where the ray to the light crosses its
// base and the middle of its depth, so a shadow lies down-sun of its cloud
// and further away the lower the sun. Partial cover shades that share of
// the light. The world's axes are taken to be the planet's body-fixed axes.
fn cloud_shadow(origin: vec3<f32>, direction: vec3<f32>) -> f32 {
    let m = sky_light.medium;
    if m.radius <= 0.0 || m.cloud.w <= 0.0 { return 1.0; }
    let p = origin - m.centre;
    let column = weather_shadow_column(p,direction,m.cloud.x,m.cloud.y,
        m.weather_motion,weather_texture,weather_sampler);
    return 1.0-column.x*(1.0-cloud_transmission(column.z,m.cloud.z*column.y));
}

const RAY_T_MIN = 0.001f;
const RAY_T_MAX = 100000.0f;

// Raster positions are reconstructed with f32 matrix products/division. A
// fixed millimetre vanishes at planetary magnitudes. Reconstruction also depends
// on camera distance when the surface itself is near the render origin. Eight
// f32 epsilons provide an allowance for rigid camera-relative arithmetic.
// The caller supplies separate raster subpixel uncertainty; it is not f32 error.
// This is not a general sheared-instance or shading-normal geometry bound.
// Only the visibility origin moves; the BRDF and physical surface do not.
fn offset_surface_ray(position: vec3<f32>, normal: vec3<f32>, camera_position: vec3<f32>, raster_error: f32) -> vec3<f32> {
    let magnitude = max(max(abs(position.x), abs(position.y)), abs(position.z));
    let reconstruction_scale = max(magnitude, distance(position, camera_position));
    let offset_distance = max(RAY_T_MIN, reconstruction_scale * 0.00000095367431640625 + raster_error);
    return position + normal * offset_distance;
}

// A G-buffer pixel's shadow-ray origin: offset_surface_ray's, then drawn back
// along the camera's ray by twice its offset distance (SURFACE_RAY_PULL); the
// shadow rays that leave it start at SURFACE_RAY_T_MIN, not RAY_T_MIN
// (sampling.wesl's trace_surface_light_transmission). At a concave corner, a
// door's foot on the floor, the pixel's point lies within RAY_T_MIN of the
// other surface, or by the reconstruction's own error (up to half a
// millimetre at a10's door, 111 m from the origin) a hair behind it, and a
// ray toward a light behind that surface (a10's sun, below its floors)
// skipped it and lit the pixel: a line of single bright pixels along the
// seam, about one a scanline, on a10's doors and Jefferies tubes and in
// corners on other levels (26 November 2026). The camera's ray reached the
// point unobstructed, so a point drawn back along it is in front of both
// surfaces; the normal's offset keeps the pixel's own surface behind the
// origin, so no t_min is needed against it. (Drawn back along the camera's
// ray, not along the surface: a shading normal tilted by its normal map
// took a point moved along its plane under the true surface, and a10's tube
// grew lit blotches.) Not where the normal faces away from the camera, a
// two-sided leaf seen from its back: the pull would take the origin through
// the leaf to the camera's side, and a30's bushes, lit through from the
// normal's side, went dull. (Kept apart from offset_surface_ray, whose
// offset along the normal tests/ray_offset.rs bounds.)
// (SOLARIK_SHADER_DEFS=SURFACE_RAY_CORNER_LEAK the old: no pull, RAY_T_MIN)
fn surface_ray_origin(position: vec3<f32>, normal: vec3<f32>, camera_position: vec3<f32>, raster_error: f32, keep_side: bool) -> vec3<f32> {
    var origin = offset_surface_ray(position, normal, camera_position, raster_error);
@if((!(SURFACE_RAY_CORNER_LEAK))) {
    origin = pull_toward_camera(origin, position, normal, camera_position, keep_side);
}
    return origin;
}
// (the pull: `origin` the pixel's point offset along its normal; drawn back
// along the camera's ray by twice that offset, half the way to the camera at
// the most, where the normal faces the camera)
// Where it faces away and the pixel does not `keep_side` (gbuffer_utils'
// pixel_keeps_side: not a leaf, not a two-sided surface seen from its back),
// the normal is a normal map's, tilted past the view at a
// grazing look: a10's door faces seen steeply from above, its tube's ribs,
// had normals leaning down and away by a quarter or more, and the offset
// along them put the origin a few tenths of a millimetre under the floor
// the face stands on, so the sun below lit a dashed line at the foot (29
// November 2026, the third round: "still visible at some angles", "a focal
// point for light to gather"). There the origin is the point moved along the
// camera's ray alone, by the offset and the pull together: the camera saw
// the point, so that is in front of every surface at it. A leaf seen from
// its back keeps the offset to its normal's side and no pull (a30's bushes,
// lit through, went dull when the origin crossed to the camera's side), and
// so does a two-sided cut-out seen from its back (a30's bushes and fir
// branches are not marked thin, and went darker in 8800 pixels when moved
// too; a cosine threshold on the normal's lean still left 2200).
// (SOLARIK_SHADER_DEFS=SURFACE_RAY_AWAY_KEPT the old: the offset along the
// normal whichever way it faces)
// Where it faces the camera the origin is on the camera's ray too, by the
// offset and the pull together, divided by how squarely the normal faces
// the camera (at least a third: up to three times as far at a glancing
// look, where the ray leaves the surface slowly): d40's Jefferies tubes had
// a pale line one pixel wide along the top of each wall, under the 15 cm
// ceiling strip that roofs it (10 December 2026). Their normal map leans
// the wall's normal up by about half, so the offset along it lifted the
// origin faster than the pull, drawn back along a camera ray climbing
// gently to the seam, lowered it; at the pixels within about 0.1 mm of the
// strip the origin ended a tenth of a millimetre above the strip, the sun
// overhead (the level viewer draws no rock above it) reached the wall top,
// and the upscaler joined those single pixels into a line. Every point of
// the camera's ray short of the pixel is in front of every surface.
// (SOLARIK_SHADER_DEFS=SURFACE_RAY_ALONG_NORMAL the old: the offset along
// the normal, then the pull)
fn pull_toward_camera(origin: vec3<f32>, position: vec3<f32>, normal: vec3<f32>, camera_position: vec3<f32>, keep_side: bool) -> vec3<f32> {
    let to_camera = camera_position - position;
    let camera_distance = length(to_camera);
    if !(camera_distance > 0.0) { return origin; }
    let offset_distance = length(origin - position);
    let facing = dot(normal, to_camera) / camera_distance;
    if facing > 0.0 {
@if(SURFACE_RAY_ALONG_NORMAL) {
        return origin + to_camera * (min(SURFACE_RAY_PULL * offset_distance, 0.5 * camera_distance) / camera_distance);
}
@if((!(SURFACE_RAY_ALONG_NORMAL))) {
        let along = (1.0 + SURFACE_RAY_PULL) * offset_distance / max(facing, 1.0 / (1.0 + SURFACE_RAY_PULL));
        return position + to_camera * (min(along, 0.5 * camera_distance) / camera_distance);
}
    }
@if((!(SURFACE_RAY_AWAY_KEPT))) {
    if !keep_side {
        return position + to_camera * (min((1.0 + SURFACE_RAY_PULL) * offset_distance, 0.5 * camera_distance) / camera_distance);
    }
}
    return origin;
}
const SURFACE_RAY_PULL: f32 = 2.0;
@if(SURFACE_RAY_CORNER_LEAK)
const SURFACE_RAY_T_MIN: f32 = RAY_T_MIN;
@if((!(SURFACE_RAY_CORNER_LEAK)))
const SURFACE_RAY_T_MIN: f32 = 0.0;

// The same corner for the indirect rays (29 November 2026: the line was
// fainter but still there, reddish, and the tube's sun blobs stayed). ReSTIR
// GI's ray and its connection to the reservoir's sample, and specular GI's
// first ray and its reuse of that connection, left a pixel's point along
// its normal (gbuffer_utils' pixel_ray_offset) and started at RAY_T_MIN, so
// at a door's foot the floor within a millimetre was skipped and the pixel
// took light from under the level: the alarm lamps' and flames' red
// bounce, a line of it along every concave seam. Now drawn back toward the
// camera as surface_ray_origin is (pixel_ray_origin) and started at
// PIXEL_GI_RAY_T_MIN. (SOLARIK_SHADER_DEFS=GI_RAY_CORNER_LEAK the old for
// these alone; SURFACE_RAY_CORNER_LEAK the old for everything)
fn pixel_ray_origin(position: vec3<f32>, normal: vec3<f32>, camera_position: vec3<f32>, ray_offset: f32, keep_side: bool) -> vec3<f32> {
    var origin = position + normal * ray_offset;
@if((!(SURFACE_RAY_CORNER_LEAK || GI_RAY_CORNER_LEAK))) {
    origin = pull_toward_camera(origin, position, normal, camera_position, keep_side);
}
    return origin;
}
@if((SURFACE_RAY_CORNER_LEAK || GI_RAY_CORNER_LEAK))
const PIXEL_GI_RAY_T_MIN: f32 = RAY_T_MIN;
@if((!(SURFACE_RAY_CORNER_LEAK || GI_RAY_CORNER_LEAK)))
const PIXEL_GI_RAY_T_MIN: f32 = 0.0;
// And for a ray from a ray's hit, a world cache cell's point or a path's
// vertex, offset along its normal by ray_epsilon: the hit is exact (no
// depth to reconstruct, no camera ray to draw back along), but a hit at a
// wall's foot is as near the floor, and a cell made there took the sun
// through the floor and lit every pixel that read it, a blob for the
// cell's life. Started at HIT_RAY_T_MIN: the offset keeps the hit's own
// surface behind the origin. (SOLARIK_SHADER_DEFS=CACHE_RAY_CORNER_LEAK the
// old for these alone)
@if((SURFACE_RAY_CORNER_LEAK || CACHE_RAY_CORNER_LEAK))
const HIT_RAY_T_MIN: f32 = RAY_T_MIN;
@if((!(SURFACE_RAY_CORNER_LEAK || CACHE_RAY_CORNER_LEAK)))
const HIT_RAY_T_MIN: f32 = 0.0;

// RAY_T_MAX retains the historical default for external shader compatibility.
fn ray_max_distance() -> f32 { return sky_light.ray_max_distance; }

// How far the realtime passes' rays leave a surface and stop short of one: a
// fixed millimetre is inside f32's error a few kilometres from the origin (an
// ulp is a quarter of a millimetre at 4000 m, and a position comes from
// products of several), where rays met their own surfaces and whole regions
// of a ship 2 km away and the terrain under it went dark, changing frame to
// frame (14 November 2026). RAY_OFFSET_SCALE of the position's magnitude,
// never under RAY_T_MIN (exactly RAY_T_MIN within 1048 m of the origin at
// the default 2^-20), for a position known to f32's precision: a ray's hit,
// a light's point, a cache cell.
// (SOLARIK_SHADER_DEFS=RAY_OFFSET_FIXED the old millimetre, here and in
// surface_ray_epsilon; offset_surface_ray, ReSTIR DI's, is not switched)
fn ray_epsilon(position: vec3<f32>) -> f32 {
    var epsilon = max(RAY_T_MIN, max(max(abs(position.x), abs(position.y)), abs(position.z)) * RAY_OFFSET_SCALE);
@if(RAY_OFFSET_FIXED) {
    epsilon = RAY_T_MIN;
}
    return epsilon;
}

// ray_epsilon for a position reconstructed from the G-buffer's depth:
// offset_surface_ray's distance (the camera's distance counted too, and the
// raster's snapping, `raster_error`, gbuffer_utils' pixel_ray_offset), at
// RAY_OFFSET_SCALE.
fn surface_ray_epsilon(position: vec3<f32>, camera_position: vec3<f32>, raster_error: f32) -> f32 {
    let magnitude = max(max(abs(position.x), abs(position.y)), abs(position.z));
    let reconstruction_scale = max(magnitude, distance(position, camera_position));
    var epsilon = max(RAY_T_MIN, reconstruction_scale * RAY_OFFSET_SCALE + raster_error);
@if(RAY_OFFSET_FIXED) {
    epsilon = RAY_T_MIN;
}
    return epsilon;
}

// (in units of 2^-24 from the environment, SOLARIK_RAY_OFFSET_SCALE, 16 by
// default; 2^-20 where a pipeline passes none, the path tracer's)
@if((RAY_OFFSET_SCALE))
const RAY_OFFSET_SCALE: f32 = f32(constants::RAY_OFFSET_SCALE) / 16777216.0;
@if((!(RAY_OFFSET_SCALE)))
const RAY_OFFSET_SCALE: f32 = 0.00000095367431640625;

// (every instance but those only reflections see, RAY_MASK_REFLECTED: no
// other instance carries that bit alone, so for every other one this is the
// 0xFF it was. Bits 0 to 2 are the caller's RaytracingMask; bits 3 to 7 the
// binder's, binder.rs instance_ray_mask: bit 7 for any of the caller's
// upper bits, 3 to 6 the material's kind below). Nor those near rays alone
// see (RaytracingMask::NEAR alone, a first-person weapon's panes): bit 0
// and the near kinds' bits 3 and 5 are left out, every other instance
// carrying bit 1 or 7 (and the away kinds' 4 and 6 only beside them).
// (0xFB was the old: an instance of NEAR alone was met by every ray)
const RAY_NO_CULL = 0xD2u;
const RAY_MASK_NEAR = 0x01u;
// Instances a reflection's first ray alone meets (RaytracingMask::REFLECTED):
// trace_glass_ray_seeing's `also_seen`.
const RAY_MASK_REFLECTED = 0x04u;
// Instances by their material's kind, each set where the usual rays meet the
// instance, from near (RAY_MASK_NEAR's rays) or from elsewhere (RAY_NO_CULL's):
// a pane (ALPHA_BLEND or DIFFUSE_BLEND) and foliage (a diffuse transmission,
// the flags' high 16 bits). For trace_kind_probe alone; no other ray's cull
// mask sees them apart.
const RAY_MASK_PANE_NEAR = 0x08u;
const RAY_MASK_PANE = 0x10u;
const RAY_MASK_FOLIAGE_NEAR = 0x20u;
const RAY_MASK_FOLIAGE = 0x40u;

// Whether the rays being traced leave from a surface away from the first
// person (SolarikNearRays::by_surface): every ray then sees the player's
// body, however near the camera it starts. Set by the passes that trace from
// G-buffer pixels (near_rays_mark_pixel) and from the world cache's cells
// (near_rays_mark_away); false, the distance rule alone, everywhere else
// (rays from the camera, the first-person arms and weapon). A wall within
// the near sphere lost the body's shadow in a sharp disc that grew as the
// player came closer (report of 6 December 2026, a10).
var<private> near_rays_surface_away: bool = false;
// A G-buffer pixel of a surface away from the first person: Bevy's deferred
// fog flag (deferred/types.wesl), which the viewer clears on the first-person
// arms' and weapon's pixels (their raster entities' TransmittedShadowReceiver;
// nothing here fogs by Bevy's flag).
const GBUFFER_NEAR_RAYS_AWAY: u32 = 0x02000000u;
fn near_rays_mark_pixel(gbuffer_a: u32) {
    near_rays_surface_away = sky_light.near_rays_by_surface != 0u && (gbuffer_a & GBUFFER_NEAR_RAYS_AWAY) != 0u;
}
fn near_rays_mark_away() {
    near_rays_surface_away = sky_light.near_rays_by_surface != 0u;
}
// The cull mask of a ray leaving `ray_origin`: `near_bits` within the near
// sphere from a first-person surface (or the camera), `away_bits` otherwise.
fn near_rays_cull(ray_origin: vec3<f32>, near_bits: u32, away_bits: u32) -> u32 {
    let near = sky_light.near_rays;
    return select(away_bits, near_bits, !near_rays_surface_away && near.w > 0.0 && distance(ray_origin, near.xyz) < near.w);
}

fn trace_ray(ray_origin: vec3<f32>, ray_direction: vec3<f32>, ray_t_min: f32, ray_t_max: f32, ray_flag: u32) -> SceneHit {
    return trace_ray_impl(ray_origin, ray_direction, ray_t_min, ray_t_max, ray_flag, false);
}

// Camera and pathtracer bounce rays can interact with glass. Shadow and
// realtime GI callers retain trace_ray's transparent-to-light behavior.
fn trace_glass_ray(ray_origin: vec3<f32>, ray_direction: vec3<f32>, ray_t_min: f32, ray_t_max: f32) -> SceneHit {
    return trace_ray_impl(ray_origin, ray_direction, ray_t_min, ray_t_max, RAY_FLAG_NONE, true);
}

fn scene_hit_from_triangle(hit: RayIntersection) -> SceneHit {
    if hit.kind == RAY_QUERY_INTERSECTION_NONE { return scene_miss(); }
    if hit.kind == RAY_QUERY_INTERSECTION_TRIANGLE {
        return scene_triangle(hit.t, hit.instance_custom_data, hit.primitive_index, hit.barycentrics, hit.front_face);
    }
    var invalid = scene_miss();
    invalid.kind = SCENE_HIT_INVALID;
    return invalid;
}
fn trace_ray_impl(ray_origin: vec3<f32>, ray_direction: vec3<f32>, ray_t_min: f32, ray_t_max: f32, ray_flag: u32, include_glass: bool) -> SceneHit {
    return trace_ray_query(ray_origin,ray_direction,ray_t_min,ray_t_max,ray_flag,include_glass,false);
}
fn trace_primary_ray(ray_origin:vec3f,ray_direction:vec3f,ray_t_min:f32,ray_t_max:f32,ray_flag:u32)->SceneHit {
    return trace_ray_query(ray_origin,ray_direction,ray_t_min,ray_t_max,ray_flag,false,true);
}
struct PrimaryCanopyRay { background:SceneHit, canopy:ForestConditioned, maximum:f32 }
fn trace_primary_conditioned(origin:vec3f,direction:vec3f,minimum:f32,maximum:f32,flags:u32)->PrimaryCanopyRay {
    let background=scene_hit_from_triangle(trace_triangle_ray_impl(origin,direction,minimum,maximum,flags,false));
    let clipped=select(min(maximum,ray_max_distance()),background.t,scene_hit_is_triangle(background));
    let canopy=forest_conditioned_primary(origin,direction,minimum,clipped,forest_next_seed());
    return PrimaryCanopyRay(background,canopy,clipped);
}
fn trace_ray_query(ray_origin:vec3f,ray_direction:vec3f,ray_t_min:f32,ray_t_max:f32,ray_flag:u32,include_glass:bool,primary:bool)->SceneHit {
    let triangle=scene_hit_from_triangle(trace_triangle_ray_impl(ray_origin, ray_direction, ray_t_min, ray_t_max, ray_flag, include_glass));
    let maximum=select(min(ray_t_max,ray_max_distance()),triangle.t,scene_hit_is_triangle(triangle));
    let event=forest_trace_scene_impl(ray_origin,ray_direction,ray_t_min,maximum,forest_next_seed(),primary);
    if event.event.normal_hit.w>0.0 {return scene_coarse(event);}
    return triangle;
}
// trace_glass_ray, also meeting the instances masked `also_seen` (0: none
// more, trace_glass_ray itself; RAY_MASK_REFLECTED: a reflection's first ray,
// specular_gi.wesl's trace_unfogged_glossy_path)
fn trace_glass_ray_seeing(ray_origin: vec3f, ray_direction: vec3f, ray_t_min: f32, ray_t_max: f32, also_seen: u32) -> SceneHit {
    let triangle = scene_hit_from_triangle(trace_triangle_ray_masked(ray_origin, ray_direction, ray_t_min, ray_t_max, RAY_FLAG_NONE, true, also_seen));
    let maximum = select(min(ray_t_max, ray_max_distance()), triangle.t, scene_hit_is_triangle(triangle));
    let event = forest_trace_scene_impl(ray_origin, ray_direction, ray_t_min, maximum, forest_next_seed(), false);
    if event.event.normal_hit.w > 0.0 { return scene_coarse(event); }
    return triangle;
}
fn trace_triangle_ray_impl(ray_origin: vec3<f32>, ray_direction: vec3<f32>, ray_t_min: f32, ray_t_max: f32, ray_flag: u32, include_glass: bool) -> RayIntersection {
    return trace_triangle_ray_masked(ray_origin, ray_direction, ray_t_min, ray_t_max, ray_flag, include_glass, 0u);
}
// (`also_seen`: instance mask bits the ray meets besides its usual ones)
fn trace_triangle_ray_masked(ray_origin: vec3<f32>, ray_direction: vec3<f32>, ray_t_min: f32, ray_t_max: f32, ray_flag: u32, include_glass: bool, also_seen: u32) -> RayIntersection {
    let minimum = max(ray_t_min, max(max(abs(ray_origin.x), abs(ray_origin.y)), abs(ray_origin.z)) * sky_light.relative_ray_min);
    let maximum = min(ray_t_max, ray_max_distance());
    if minimum > maximum {
        var miss: RayIntersection;
        return miss;
    }
    let cull_mask = near_rays_cull(ray_origin, RAY_MASK_NEAR, RAY_NO_CULL) | also_seen;
    let ray = RayDesc(ray_flag, cull_mask, minimum, maximum, ray_origin, ray_direction);
    var rq: ray_query;
    rayQueryInitialize(&rq, tlas, ray);
    // Opaque geometry commits in hardware and never shows up here. Meshes
    // with an alpha-masked or blended material are built non-opaque, and each
    // of their hits is a candidate the shader confirms or drops. Glass is
    // committed only by the explicit glass-aware traversal.
    while rayQueryProceed(&rq) {
        let candidate = rayQueryGetCandidateIntersection(&rq);
        if candidate.kind == RAY_QUERY_INTERSECTION_TRIANGLE && candidate_is_solid(candidate, include_glass, ray_origin, ray_direction) {
            rayQueryConfirmIntersection(&rq);
        }
    }
    return rayQueryGetCommittedIntersection(&rq);
}

// Whether a ray meets any instance of a kind at all (`near_bit` and
// `away_bit`: the kind's pair of mask bits, RAY_MASK_PANE_NEAR and
// RAY_MASK_PANE or RAY_MASK_FOLIAGE_NEAR and RAY_MASK_FOLIAGE), over the
// range and by the confirm rule trace_triangle_ray_masked would use (with
// no `also_seen`): a pass whose work is all on that kind skips a pixel whose
// probe misses, at the cost of a walk among that kind's instances alone. Any
// hit will do, so it stops at the first.
fn trace_kind_probe(ray_origin: vec3f, ray_direction: vec3f, ray_t_min: f32, ray_t_max: f32, include_glass: bool, near_bit: u32, away_bit: u32) -> bool {
    let minimum = max(ray_t_min, max(max(abs(ray_origin.x), abs(ray_origin.y)), abs(ray_origin.z)) * sky_light.relative_ray_min);
    let maximum = min(ray_t_max, ray_max_distance());
    if minimum > maximum { return false; }
    let cull_mask = near_rays_cull(ray_origin, near_bit, away_bit);
    var rq: ray_query;
    rayQueryInitialize(&rq, tlas, RayDesc(RAY_FLAG_TERMINATE_ON_FIRST_HIT, cull_mask, minimum, maximum, ray_origin, ray_direction));
    while rayQueryProceed(&rq) {
        let candidate = rayQueryGetCandidateIntersection(&rq);
        if candidate.kind == RAY_QUERY_INTERSECTION_TRIANGLE && candidate_is_solid(candidate, include_glass, ray_origin, ray_direction) {
            rayQueryConfirmIntersection(&rq);
        }
    }
    let committed = rayQueryGetCommittedIntersection(&rq);
    return committed.kind != RAY_QUERY_INTERSECTION_NONE;
}

// A shadow ray's straight-through energy (rgb, and a: the probability of
// the competing BSDF path) in one traversal: panes' energies multiply, in
// any order, and the first solid hit (or one dimming it to nothing) ends it.
// (It was a trace from each pane to the next, ordered: a50's Covenant ship,
// its glowing panes in every room, 2.8 ms a frame over the lighting passes.)
// Non-opaque geometry is built without duplicate candidates, so each pane
// counts once. (`distance`: the furthest t that could have affected it; the
// nearest blocker's with `closest`, else any blocker's, ending sooner)
struct TransmissionRay { energy: vec4<f32>, distance: f32 }
fn trace_transmission_ray(ray_origin: vec3f, ray_direction: vec3f, ray_t_max: f32, include_coverage: bool, closest: bool) -> TransmissionRay {
    return trace_transmission_ray_from(ray_origin, ray_direction, RAY_T_MIN, ray_t_max, include_coverage, closest);
}
// (`ray_t_min`: where the ray starts, RAY_T_MIN but for a ray from a G-buffer
// pixel's surface_ray_origin, SURFACE_RAY_T_MIN)
fn trace_transmission_ray_from(ray_origin: vec3f, ray_direction: vec3f, ray_t_min: f32, ray_t_max: f32, include_coverage: bool, closest: bool) -> TransmissionRay {
    let minimum = max(ray_t_min, max(max(abs(ray_origin.x), abs(ray_origin.y)), abs(ray_origin.z)) * sky_light.relative_ray_min);
    let maximum = min(ray_t_max, ray_max_distance());
    if minimum > maximum { return TransmissionRay(vec4(1.0), max(ray_t_max, 0.0)); }
    let cull_mask = near_rays_cull(ray_origin, RAY_MASK_NEAR, RAY_NO_CULL);
    var rq: ray_query;
    let flags = select(RAY_FLAG_TERMINATE_ON_FIRST_HIT, RAY_FLAG_NONE, closest);
    rayQueryInitialize(&rq, tlas, RayDesc(flags, cull_mask, minimum, maximum, ray_origin, ray_direction));
    var energy = vec4(1.0);
    while rayQueryProceed(&rq) {
        let candidate = rayQueryGetCandidateIntersection(&rq);
        if candidate.kind != RAY_QUERY_INTERSECTION_TRIANGLE { continue; }
        let material = materials[material_ids[candidate.instance_custom_data]];
        let glass = (material.flags & MATERIAL_FLAG_ALPHA_BLEND) != 0u;
        let diffuse = (material.flags & MATERIAL_FLAG_DIFFUSE_BLEND) != 0u;
        if !glass && !diffuse {
            if candidate_is_solid(candidate, false, ray_origin, ray_direction) { rayQueryConfirmIntersection(&rq); }
            continue;
        }
        if diffuse && !include_coverage { continue; }
        let hit = resolve_ray_hit_full(scene_triangle(candidate.t, candidate.instance_custom_data,
            candidate.primitive_index, candidate.barycentrics, candidate.front_face));
        let alpha = clamp(resolve_material_alpha(material, hit.uv), 0.0, 1.0);
        energy *= shadow_pane_energy(glass, -ray_direction, hit.geometric_world_normal,
            hit.material.base_color, alpha, hit.material.reflectance, include_coverage);
        if all(energy.rgb <= vec3(0.0)) { rayQueryConfirmIntersection(&rq); }
    }
    let committed = rayQueryGetCommittedIntersection(&rq);
    if committed.kind != RAY_QUERY_INTERSECTION_NONE { return TransmissionRay(vec4(0.0), committed.t); }
    // (a canopy is solid to light)
    let canopy = forest_trace_scene_impl(ray_origin, ray_direction, RAY_T_MIN, maximum, forest_next_seed(), false);
    if canopy.event.normal_hit.w > 0.0 { return TransmissionRay(vec4(0.0), maximum); }
    return TransmissionRay(energy, max(ray_t_max, 0.0));
}

// Alpha test for a candidate hit on non-opaque geometry.
fn candidate_is_solid(candidate: RayIntersection, include_glass: bool, origin: vec3f, direction: vec3f) -> bool {
    let material = materials[material_ids[candidate.instance_custom_data]];
    let glass = (material.flags & MATERIAL_FLAG_ALPHA_BLEND) != 0u;
    if glass && !include_glass { return false; }
    let diffuse = (material.flags & MATERIAL_FLAG_DIFFUSE_BLEND) != 0u;
    if !glass && !diffuse && (material.flags & MATERIAL_FLAG_ALPHA_MASK) == 0u { return true; }
    let barycentrics = vec3(1.0 - candidate.barycentrics.x - candidate.barycentrics.y, candidate.barycentrics);
    let vertices = load_vertices(geometry_ids[candidate.instance_custom_data], candidate.primitive_index);
    let uv = mat3x2(vertices[0].uv, vertices[1].uv, vertices[2].uv) * barycentrics;
    let alpha = resolve_material_alpha(material, uv);
    if diffuse {
        // Camera/glossy paths resolve coverage themselves. Other callers use
        // stochastic alpha with a stable hash of the ray and instance (PBRT style).
        if include_glass { return alpha > 0.0; }
        let o = bitcast<vec3u>(origin);
        let d = bitcast<vec3u>(direction);
        var h = o.x ^ (o.y * 1664525u) ^ (o.z * 1013904223u)
            ^ d.x ^ (d.y * 2246822519u) ^ (d.z * 3266489917u)
            ^ (candidate.instance_custom_data * 374761393u);
        h = (h ^ (h >> 16u)) * 2246822519u;
        h = (h ^ (h >> 13u)) * 3266489917u;
        h = h ^ (h >> 16u);
        return f32(h >> 8u) * (1.0 / 16777216.0) < clamp(alpha, 0.0, 1.0);
    }
    // Zero-coverage glass is a hole, and must not consume a path interaction.
    return select(alpha >= material.alpha_cutoff, alpha > 0.0, glass);
}

// The soft sun's rays (SUN_SOFT, sampling.wesl's sun_soft_transmission).
// Whether terrain's outside faces are the ray queries' front faces (the
// BSP's winding through halo_to_bevy and the instance transform, as
// VISUALIZE_SUN_SOFT_FACES shows it on the level): the probe culls the other
// side, and from inside the rock the terminator lets the other side out.
@if(SUN_SOFT)
const SUN_SOFT_OUTSIDE_FRONT: bool = true;

// Where the probe landed: on terrain (`landed`), at `position`, its
// triangle's plane normal `normal` turned to the probe's start; `clamped`:
// its start was lowered under rock over the pixel; `sighted`: too little
// room for that, its landing checked by the pixel's line of sight instead;
// `refused`: the pixel did not see it (sampling.wesl's sun_soft_landing).
@if(SUN_SOFT)
struct SunSoftLanding {
    landed: bool,
    position: vec3f,
    normal: vec3f,
    clamped: bool,
    sighted: bool,
    refused: bool,
}

// The soft sun's probe: the closest surface facing its start, passing
// through panes as trace_ray does (no canopy: the terrain is the question,
// and the canopy's shadow is the pixel's own ray's); landed only on terrain
// (MATERIAL_FLAG_SOFT_SUN), its plane normal from the triangle's three
// world positions (a hit's geometric_world_normal is the interpolated vertex
// normal), the hit itself never resolved.
@if(SUN_SOFT)
fn trace_sun_soft_probe(ray_origin: vec3f, ray_direction: vec3f, ray_t_max: f32) -> SunSoftLanding {
    var landing = SunSoftLanding(false, vec3f(0.0), vec3f(0.0), false, false, false);
    let minimum = max(RAY_T_MIN, max(max(abs(ray_origin.x), abs(ray_origin.y)), abs(ray_origin.z)) * sky_light.relative_ray_min);
    let maximum = min(ray_t_max, ray_max_distance());
    if minimum > maximum { return landing; }
    let cull_mask = near_rays_cull(ray_origin, RAY_MASK_NEAR, RAY_NO_CULL);
    var flags = RAY_FLAG_CULL_BACK_FACING;
    if !SUN_SOFT_OUTSIDE_FRONT { flags = RAY_FLAG_CULL_FRONT_FACING; }
    var rq: ray_query;
    rayQueryInitialize(&rq, tlas, RayDesc(flags, cull_mask, minimum, maximum, ray_origin, ray_direction));
    while rayQueryProceed(&rq) {
        let candidate = rayQueryGetCandidateIntersection(&rq);
        if candidate.kind == RAY_QUERY_INTERSECTION_TRIANGLE && candidate_is_solid(candidate, false, ray_origin, ray_direction) {
            rayQueryConfirmIntersection(&rq);
        }
    }
    let committed = rayQueryGetCommittedIntersection(&rq);
    if committed.kind != RAY_QUERY_INTERSECTION_TRIANGLE { return landing; }
    let instance = committed.instance_custom_data;
    if (materials[material_ids[instance]].flags & MATERIAL_FLAG_SOFT_SUN) == 0u { return landing; }
    let world = transform_positions(transforms[instance], load_vertices(geometry_ids[instance], committed.primitive_index));
    let face = cross(world[1] - world[0], world[2] - world[0]);
    let length_squared = dot(face, face);
    if !(length_squared > 0.0) { return landing; }
    let normal = face * inverseSqrt(length_squared);
    landing.landed = true;
    landing.position = ray_origin + ray_direction * committed.t;
    landing.normal = select(normal, -normal, dot(normal, ray_direction) > 0.0);
    return landing;
}

// How far a ray goes before the closest surface facing its start, by the
// probe's rule (any solid surface, panes passed, the far side culled, no
// canopy); `ray_t_max` if none: the room above a terrain pixel for the
// probe's start (sampling.wesl's sun_soft_landing).
@if(SUN_SOFT)
fn trace_sun_soft_clearance(ray_origin: vec3f, ray_direction: vec3f, ray_t_max: f32) -> f32 {
    let minimum = max(RAY_T_MIN, max(max(abs(ray_origin.x), abs(ray_origin.y)), abs(ray_origin.z)) * sky_light.relative_ray_min);
    let maximum = min(ray_t_max, ray_max_distance());
    if minimum > maximum { return ray_t_max; }
    let cull_mask = near_rays_cull(ray_origin, RAY_MASK_NEAR, RAY_NO_CULL);
    var flags = RAY_FLAG_CULL_BACK_FACING;
    if !SUN_SOFT_OUTSIDE_FRONT { flags = RAY_FLAG_CULL_FRONT_FACING; }
    var rq: ray_query;
    rayQueryInitialize(&rq, tlas, RayDesc(flags, cull_mask, minimum, maximum, ray_origin, ray_direction));
    while rayQueryProceed(&rq) {
        let candidate = rayQueryGetCandidateIntersection(&rq);
        if candidate.kind == RAY_QUERY_INTERSECTION_TRIANGLE && candidate_is_solid(candidate, false, ray_origin, ray_direction) {
            rayQueryConfirmIntersection(&rq);
        }
    }
    let committed = rayQueryGetCommittedIntersection(&rq);
    return select(ray_t_max, committed.t, committed.kind == RAY_QUERY_INTERSECTION_TRIANGLE);
}

// Whether the sun reaches a point past terrain alone (MATERIAL_FLAG_SOFT_SUN;
// everything else is passed): every terrain face blocks it, or from `inside`
// the rock (the terminator) only outside faces do, and inside faces further
// than `reach` along the ray (0: none), the rock it starts in letting the
// light out where it is no thicker than that.
@if(SUN_SOFT)
fn trace_sun_terrain_visibility(ray_origin: vec3f, ray_direction: vec3f, inside: bool, reach: f32) -> f32 {
    let minimum = max(RAY_T_MIN, max(max(abs(ray_origin.x), abs(ray_origin.y)), abs(ray_origin.z)) * sky_light.relative_ray_min);
    let maximum = ray_max_distance();
    if minimum > maximum { return 1.0; }
    let cull_mask = near_rays_cull(ray_origin, RAY_MASK_NEAR, RAY_NO_CULL);
    var rq: ray_query;
    rayQueryInitialize(&rq, tlas, RayDesc(RAY_FLAG_FORCE_NO_OPAQUE | RAY_FLAG_TERMINATE_ON_FIRST_HIT, cull_mask, minimum, maximum, ray_origin, ray_direction));
    while rayQueryProceed(&rq) {
        let candidate = rayQueryGetCandidateIntersection(&rq);
        if candidate.kind != RAY_QUERY_INTERSECTION_TRIANGLE { continue; }
        let material = materials[material_ids[candidate.instance_custom_data]];
        if (material.flags & MATERIAL_FLAG_SOFT_SUN) == 0u { continue; }
        if inside && candidate.front_face != SUN_SOFT_OUTSIDE_FRONT && (reach <= 0.0 || candidate.t <= reach) { continue; }
        if (material.flags & MATERIAL_FLAG_ALPHA_MASK) != 0u && !candidate_is_solid(candidate, false, ray_origin, ray_direction) { continue; }
        rayQueryConfirmIntersection(&rq);
    }
    let committed = rayQueryGetCommittedIntersection(&rq);
    return select(1.0, 0.0, committed.kind != RAY_QUERY_INTERSECTION_NONE);
}

// trace_transmission_ray from a pixel's surface_ray_origin (so from
// SURFACE_RAY_T_MIN) with every coverage (`include_coverage`) and any
// blocker (not `closest`), passing terrain (MATERIAL_FLAG_SOFT_SUN): the
// sun's transport from a terrain pixel past everything but terrain, which
// trace_sun_terrain_visibility answers for. Opaque geometry is a candidate
// here too (RAY_FLAG_FORCE_NO_OPAQUE), so that terrain can be passed.
@if(SUN_SOFT)
fn trace_transmission_ray_past_terrain(ray_origin: vec3f, ray_direction: vec3f, ray_t_max: f32) -> vec4f {
    let minimum = max(SURFACE_RAY_T_MIN, max(max(abs(ray_origin.x), abs(ray_origin.y)), abs(ray_origin.z)) * sky_light.relative_ray_min);
    let maximum = min(ray_t_max, ray_max_distance());
    if minimum > maximum { return vec4(1.0); }
    let cull_mask = near_rays_cull(ray_origin, RAY_MASK_NEAR, RAY_NO_CULL);
    var rq: ray_query;
    rayQueryInitialize(&rq, tlas, RayDesc(RAY_FLAG_TERMINATE_ON_FIRST_HIT | RAY_FLAG_FORCE_NO_OPAQUE, cull_mask, minimum, maximum, ray_origin, ray_direction));
    var energy = vec4(1.0);
    while rayQueryProceed(&rq) {
        let candidate = rayQueryGetCandidateIntersection(&rq);
        if candidate.kind != RAY_QUERY_INTERSECTION_TRIANGLE { continue; }
        let material = materials[material_ids[candidate.instance_custom_data]];
        let glass = (material.flags & MATERIAL_FLAG_ALPHA_BLEND) != 0u;
        let diffuse = (material.flags & MATERIAL_FLAG_DIFFUSE_BLEND) != 0u;
        if !glass && !diffuse {
            if (material.flags & MATERIAL_FLAG_SOFT_SUN) != 0u { continue; }
            if candidate_is_solid(candidate, false, ray_origin, ray_direction) { rayQueryConfirmIntersection(&rq); }
            continue;
        }
        let hit = resolve_ray_hit_full(scene_triangle(candidate.t, candidate.instance_custom_data,
            candidate.primitive_index, candidate.barycentrics, candidate.front_face));
        let alpha = clamp(resolve_material_alpha(material, hit.uv), 0.0, 1.0);
        energy *= shadow_pane_energy(glass, -ray_direction, hit.geometric_world_normal,
            hit.material.base_color, alpha, hit.material.reflectance, true);
        if all(energy.rgb <= vec3(0.0)) { rayQueryConfirmIntersection(&rq); }
    }
    let committed = rayQueryGetCommittedIntersection(&rq);
    if committed.kind != RAY_QUERY_INTERSECTION_NONE { return vec4(0.0); }
    // (a canopy is solid to light)
    let canopy = forest_trace_scene_impl(ray_origin, ray_direction, RAY_T_MIN, maximum, forest_next_seed(), false);
    if canopy.event.normal_hit.w > 0.0 { return vec4(0.0); }
    return energy;
}

fn resolve_material_alpha(material: Material, uv: vec2<f32>) -> f32 {
    var alpha = material.base_color_alpha;
    if material.base_color_texture_id != TEXTURE_MAP_NONE && (material.flags & MATERIAL_FLAG_GRIME) == 0u {
        alpha *= sample_texture_alpha(material.base_color_texture_id, uv);
    }
    return alpha;
}

// Diameter in metres plus diameter growth per metre, not a radius.
fn primary_ray_cone(projection: mat4x4f, pixels: vec2f, distance: f32) -> vec2f {
    let slope = max(2.0 / max(abs(projection[0][0]) * pixels.x, 1.0),
                    2.0 / max(abs(projection[1][1]) * pixels.y, 1.0));
    return vec2f(max(distance, 0.0) * slope, slope);
}
fn advance_ray_cone(cone: vec2f, distance: f32) -> vec2f {
    return vec2f(abs(cone.x + max(distance, 0.0) * cone.y), cone.y);
}
// Inverse transpose without assuming orthonormal or uniformly scaled instances.
fn ray_normal_matrix(m: mat3x3f) -> mat3x3f {
    let cofactor = mat3x3f(cross(m[1], m[2]), cross(m[2], m[0]), cross(m[0], m[1]));
    let determinant = dot(m[0], cofactor[0]);
    return cofactor * select(-1.0, 1.0, determinant >= 0.0);
}
fn ray_inverse_scale_bound(m: mat3x3f) -> f32 {
    let c0 = cross(m[1],m[2]); let c1 = cross(m[2],m[0]); let c2 = cross(m[0],m[1]);
    // Frobenius norm bounds the inverse's largest singular value, including shear.
    return sqrt(dot(c0,c0)+dot(c1,c1)+dot(c2,c2)) / max(abs(dot(m[0],c0)), 1e-20);
}
fn scatter_ray_cone(cone: vec2f, normal_spread: f32, roughness: f32) -> vec2f {
    return vec2f(cone.x, max(cone.y + 2.0 * normal_spread, 2.0 * roughness));
}
fn ray_texture_lod(id: u32, uv_width: vec2f) -> f32 {
    let texels = uv_width * vec2f(textureDimensions(textures[id], 0));
    return clamp(log2(max(max(texels.x, texels.y), 1.0)), 0.0,
        f32(textureNumLevels(textures[id]) - 1u));
}
fn sample_texture_filtered(id: u32, uv: vec2f, width: vec2f) -> vec3f {
    return textureSampleLevel(textures[id], samplers[id], uv, ray_texture_lod(id, width)).rgb;
}
fn sample_texture_rgba_filtered(id: u32, uv: vec2f, width: vec2f) -> vec4f {
    return textureSampleLevel(textures[id], samplers[id], uv, ray_texture_lod(id, width));
}
// A triangle's two UV gradients in world space, including nonuniform scale.
fn ray_uv_width(vertices: array<Vertex,3>, positions: array<vec3f,3>, width: f32) -> vec2f {
    let e0 = positions[1] - positions[0];
    let e1 = positions[2] - positions[0];
    let n = cross(e0, e1);
    let inverse_area_squared = 1.0 / max(dot(n,n), 1e-30);
    let a = cross(e1,n) * inverse_area_squared;
    let b = cross(n,e0) * inverse_area_squared;
    let u = vertices[1].uv - vertices[0].uv;
    let v = vertices[2].uv - vertices[0].uv;
    return width * vec2f(length(a*u.x + b*v.x), length(a*u.y + b*v.y));
}
fn sample_texture(id: u32, uv: vec2<f32>) -> vec3<f32> {
    return textureSampleLevel(textures[id], samplers[id], uv, 0.0).rgb; // TODO: Mipmap
}

fn sample_texture_alpha(id: u32, uv: vec2<f32>) -> f32 {
    return textureSampleLevel(textures[id], samplers[id], uv, 0.0).a;
}

struct ResolvedMaterial {
    base_color: vec3<f32>,
    emissive: vec3<f32>,
    reflectance: f32,
    perceptual_roughness: f32,
    roughness: f32,
    metallic: f32,
    diffuse_transmission: f32,
    emission_cone: vec4<f32>,
    gaussian_weight: f32,
    lommel: bool,
    // A clear coat over the surface (brdf.wesl): its strength (0 none) and
    // perceptual roughness.
    clearcoat: f32,
    clearcoat_perceptual_roughness: f32,
    // The coat is the second thin film (brdf.wesl's THIN_FILM_PEARL).
    pearl_coat: bool,
    // The coat is plain, a 4% dielectric's (no thin film).
    plain_coat: bool,
    // A thin pane's grime layer (MATERIAL_FLAG_GRIME): colour, coverage.
    grime: vec4<f32>,
}

fn emitted_radiance(material: ResolvedMaterial, outgoing: vec3<f32>) -> vec3<f32> {
    return material.emissive * collimated_weight(material.emission_cone, outgoing);
}

struct ResolvedRayHitFull {
    world_position: vec3<f32>,
    previous_frame_world_position: vec3<f32>,
    world_normal: vec3<f32>,
    geometric_world_normal: vec3<f32>,
    world_tangent: vec4<f32>,
    uv: vec2<f32>,
    triangle_area: f32,
    // Actual triangle normal for area/solid-angle Jacobians, never normal-mapped.
    triangle_world_normal: vec3<f32>,
    triangle_count: u32,
    light_probability: f32,
    material: ResolvedMaterial,
    @if((RAY_MATERIAL_FOOTPRINTS)) ray_cone: vec2f, 
    @if((RAY_MATERIAL_FOOTPRINTS)) normal_spread: f32, 
}

fn resolve_material(material: Material, uv: vec2<f32>) -> ResolvedMaterial {
    return resolve_material_filtered(material, uv, vec2f(0.0));
}
fn resolve_material_filtered(material: Material, uv: vec2f, uv_width: vec2f) -> ResolvedMaterial {
    var m: ResolvedMaterial;

    m.base_color = material.base_color.rgb;
    m.grime = vec4(0.0);
    if material.base_color_texture_id != TEXTURE_MAP_NONE {
        if (material.flags & MATERIAL_FLAG_GRIME) != 0u {
            m.grime = sample_texture_rgba_filtered(material.base_color_texture_id, uv, uv_width);
        } else {
            m.base_color *= sample_texture_filtered(material.base_color_texture_id, uv, uv_width);
        }
    }

    m.emission_cone = material.emission_cone;
    m.emissive = material.emissive.rgb;
    if material.emissive_texture_id != TEXTURE_MAP_NONE {
        m.emissive *= sample_texture_filtered(material.emissive_texture_id, uv, uv_width);
    }

    m.reflectance = material.reflectance;
    m.lommel = (material.flags & 32u) != 0u;
    m.pearl_coat = (material.flags & 128u) != 0u;
    m.plain_coat = (material.flags & 512u) != 0u;
    // Realtime estimators opt in only once both hemispheres are supported.
@if(FOLIAGE_TRANSMISSION) {
    m.diffuse_transmission = f32(material.flags >> 16u) / 65535.0;
}
@if(!(FOLIAGE_TRANSMISSION)) {
    m.diffuse_transmission = 0.0;
}

    m.perceptual_roughness = material.perceptual_roughness;
    m.metallic = material.metallic;
    if material.metallic_roughness_texture_id != TEXTURE_MAP_NONE {
        let metallic_roughness = sample_texture_filtered(material.metallic_roughness_texture_id, uv, uv_width);
        m.perceptual_roughness *= metallic_roughness.g;
        m.metallic *= metallic_roughness.b;
    }

    m.gaussian_weight = 0.0;
    if material.gaussian.z > 0.0 {
        m.gaussian_weight = sample_texture_alpha(u32(material.gaussian.w), uv);
        m.reflectance = mix(m.reflectance, material.gaussian.x, m.gaussian_weight);
        m.perceptual_roughness = mix(m.perceptual_roughness, material.gaussian.y, m.gaussian_weight);
    }
    m.roughness = m.perceptual_roughness * m.perceptual_roughness;
    m.clearcoat = material.clearcoat.x;
    if material.clearcoat.z > 0.0 && m.clearcoat > 0.0 {
        m.clearcoat *= sample_texture_filtered(u32(material.clearcoat.w), uv, uv_width).r;
    }
    m.clearcoat_perceptual_roughness = material.clearcoat.y;

    return m;
}

fn resolve_ray_hit_full(ray_hit: SceneHit) -> ResolvedRayHitFull {
    return resolve_ray_hit_filtered(ray_hit, vec3f(0.0), vec2f(0.0));
}
// Unknown tags never address triangle or material storage.
// This scene-level policy must include every representation when coarse events publish.
fn scene_requires_ordered_transport() -> bool {
    return (sky_light.material_transport_flags & (MATERIAL_FLAG_ALPHA_BLEND | MATERIAL_FLAG_DIFFUSE_BLEND)) != 0u;
}
fn scene_hit_material(ray_hit: SceneHit) -> Material {
    if scene_hit_is_coarse(ray_hit) {
        var m:Material;m.flags=MATERIAL_FLAG_OPAQUE|MATERIAL_FLAG_DOUBLE_SIDED;
        m.base_color=ray_hit.coarse.event.color_coverage.xyz;m.base_color_alpha=1.0;
        m.perceptual_roughness=pow(ray_hit.coarse.event.surface.x,0.25);
        m.metallic=ray_hit.coarse.event.surface.y;m.reflectance=ray_hit.coarse.event.surface.z;
        return m;
    }
    if !scene_hit_is_triangle(ray_hit) { var invalid: Material; return invalid; }
    return materials[material_ids[ray_hit.triangle.slot]];
}
fn scene_hit_alpha(ray_hit: SceneHit, uv: vec2f) -> f32 {
    if scene_hit_is_coarse(ray_hit) {return 1.0;}
    if !scene_hit_is_triangle(ray_hit) { return 0.0; }
    return resolve_material_alpha(scene_hit_material(ray_hit), uv);
}
fn resolve_ray_hit_filtered(ray_hit: SceneHit, direction: vec3f, cone: vec2f) -> ResolvedRayHitFull {
    if scene_hit_is_coarse(ray_hit) {
        let event=ray_hit.coarse.event;
        var hit:ResolvedRayHitFull;
        hit.world_position=event.position_distance.xyz;
        hit.previous_frame_world_position=ray_hit.coarse.previous_position;
        hit.world_normal=event.normal_hit.xyz;
        if dot(hit.world_normal,direction)>0.0 {hit.world_normal=-hit.world_normal;}
        hit.geometric_world_normal=hit.world_normal;hit.triangle_world_normal=hit.world_normal;
        hit.material.base_color=event.color_coverage.xyz;
        hit.material.perceptual_roughness=pow(event.surface.x,0.25);
        hit.material.roughness=sqrt(event.surface.x);
        hit.material.metallic=event.surface.y;hit.material.reflectance=event.surface.z;
@if(FOLIAGE_TRANSMISSION) {
        hit.material.diffuse_transmission=event.surface.w;
}
@if(RAY_MATERIAL_FOOTPRINTS) {
        hit.ray_cone=cone;
}
        return hit;
    }
    if !scene_hit_is_triangle(ray_hit) { var invalid: ResolvedRayHitFull; return invalid; }
    let barycentrics = vec3(1.0 - ray_hit.triangle.barycentrics.x - ray_hit.triangle.barycentrics.y, ray_hit.triangle.barycentrics);
    var hit = resolve_triangle_data_filtered(ray_hit.triangle.slot, ray_hit.triangle.primitive, barycentrics, direction, cone);
    // A double-sided surface hit from behind is shaded as the side the ray
    // arrived on (the rasteriser does the same for the gbuffer); a
    // single-sided back face keeps upstream's raw normal.
    let material = materials[material_ids[ray_hit.triangle.slot]];
    if !ray_hit.triangle.front_face && (material.flags & MATERIAL_FLAG_DOUBLE_SIDED) != 0u {
        hit.world_normal = -hit.world_normal;
        hit.geometric_world_normal = -hit.geometric_world_normal;
    }
    return hit;
}

fn load_vertices(instance_geometry_ids: InstanceGeometryIds, triangle_id: u32) -> array<Vertex, 3> {
    let index_buffer = &index_buffers[instance_geometry_ids.index_buffer_id].indices;
    let vertex_buffer = &vertex_buffers[instance_geometry_ids.vertex_buffer_id].vertices;

    let indices_i = (triangle_id * 3u) + vec3(0u, 1u, 2u) + instance_geometry_ids.index_buffer_offset;
    let indices = vec3((*index_buffer)[indices_i.x], (*index_buffer)[indices_i.y], (*index_buffer)[indices_i.z]) + instance_geometry_ids.vertex_buffer_offset;

    return array<Vertex, 3>(
        unpack_vertex((*vertex_buffer)[indices.x]),
        unpack_vertex((*vertex_buffer)[indices.y]),
        unpack_vertex((*vertex_buffer)[indices.z])
    );
}

fn transform_positions(transform: mat4x4<f32>, vertices: array<Vertex, 3>) -> array<vec3<f32>, 3> {
    return array<vec3<f32>, 3>(
        (transform * vec4(vertices[0].position, 1.0)).xyz,
        (transform * vec4(vertices[1].position, 1.0)).xyz,
        (transform * vec4(vertices[2].position, 1.0)).xyz
    );
}

fn resolve_triangle_data_full(instance_id: u32, triangle_id: u32, barycentrics: vec3<f32>) -> ResolvedRayHitFull {
    return resolve_triangle_data_filtered(instance_id, triangle_id, barycentrics, vec3f(0.0), vec2f(0.0));
}
fn resolve_triangle_data_filtered(instance_id: u32, triangle_id: u32, barycentrics: vec3f, direction: vec3f, cone: vec2f) -> ResolvedRayHitFull {
    let material_id = material_ids[instance_id];
    let material = materials[material_id];

    let transform = transforms[instance_id];
    let previous_frame_transform = previous_frame_transforms[instance_id];

    let instance_geometry_ids = geometry_ids[instance_id];
    let vertices = load_vertices(instance_geometry_ids, triangle_id);

    let world_vertices = transform_positions(transform, vertices);
    let world_position = mat3x3(world_vertices[0], world_vertices[1], world_vertices[2]) * barycentrics;

    let previous_frame_world_vertices = transform_positions(previous_frame_transform, vertices);
    let previous_frame_world_position = mat3x3(previous_frame_world_vertices[0], previous_frame_world_vertices[1], previous_frame_world_vertices[2]) * barycentrics;

    let uv = mat3x2(vertices[0].uv, vertices[1].uv, vertices[2].uv) * barycentrics;
    var footprint = 0.0;
@if(RAY_MATERIAL_FOOTPRINTS) {
    let face_normal = normalize(cross(world_vertices[1]-world_vertices[0], world_vertices[2]-world_vertices[0]));
    footprint = cone.x / max(abs(dot(face_normal, direction)), 0.0001);
}
    let uv_width = ray_uv_width(vertices, world_vertices, footprint);

    let object_linear = mat3x3f(transform[0].xyz, transform[1].xyz, transform[2].xyz);
    let normal_matrix = ray_normal_matrix(object_linear);
    let local_tangent = mat3x3(vertices[0].tangent.xyz, vertices[1].tangent.xyz, vertices[2].tangent.xyz) * barycentrics;
    let world_tangent = vec4(
        normalize(mat3x3(transform[0].xyz, transform[1].xyz, transform[2].xyz) * local_tangent),
        vertices[0].tangent.w * select(-1.0, 1.0, determinant(object_linear) >= 0.0),
    );

    let local_normal = mat3x3(vertices[0].normal, vertices[1].normal, vertices[2].normal) * barycentrics; // TODO: Use barycentric lerp, ray_hit.object_to_world, cross product geo normal
    var world_normal = normalize(normal_matrix * local_normal);
    let geometric_world_normal = world_normal;
    var normal_variance = 0.0;
    var normal_spread = 0.0;
@if(RAY_MATERIAL_FOOTPRINTS) {
    let edge0 = world_vertices[1] - world_vertices[0];
    let edge1 = world_vertices[2] - world_vertices[0];
    let face = cross(edge0, edge1);
    let covector0 = cross(edge1,face) / max(dot(face,face),1e-30);
    let covector1 = cross(face,edge0) / max(dot(face,face),1e-30);
    let n0 = normalize(normal_matrix * vertices[0].normal);
    let dn0 = normalize(normal_matrix * vertices[1].normal) - n0;
    let dn1 = normalize(normal_matrix * vertices[2].normal) - n0;
    let curvature_squared = max(dot(covector0,covector0)*dot(dn0,dn0)
        + dot(covector1,covector1)*dot(dn1,dn1) + 2.0*dot(covector0,covector1)*dot(dn0,dn1), 0.0);
    normal_spread = sqrt(curvature_squared) * footprint;
    normal_variance = min(normal_spread*normal_spread/12.0, 1.0);
}
    if material.normal_map_texture_id != TEXTURE_MAP_NONE {
        let TBN = calculate_tbn_mikktspace(world_normal, world_tangent);
        let T = TBN[0];
        let B = TBN[1];
        let N = TBN[2];
        var Nt = sample_texture_filtered(material.normal_map_texture_id, uv, uv_width) * 2.0 - 1.0;
@if(RAY_MATERIAL_FOOTPRINTS) {
        // Unrenormalized normal mips retain the first moment. Two-channel maps
        // retain the geometric variance fallback when their stored Z is constant.
        normal_variance += max(1.0-dot(Nt,Nt), 0.0)
            * min(ray_texture_lod(material.normal_map_texture_id, uv_width), 1.0);
}
        Nt.z = sqrt(max(1.0 - dot(Nt.xy, Nt.xy), 0.0)); // Reconstruct Z to support two-channel normal maps
        world_normal = normalize(Nt.x * T + Nt.y * B + Nt.z * N);
    }

    let triangle_edge0 = world_vertices[0] - world_vertices[1];
    let triangle_edge1 = world_vertices[0] - world_vertices[2];
    let triangle_area = length(cross(triangle_edge0, triangle_edge1)) / 2.0;

    var resolved_material = resolve_material_filtered(material, uv, uv_width);
    let detail = surface_details[material_id];
    if detail.textures.x != TEXTURE_MAP_NONE {
        let rotation = mat3x3(transform[0].xyz, transform[1].xyz, transform[2].xyz);
        let p = mat3x3(vertices[0].position, vertices[1].position, vertices[2].position) * barycentrics;
        let n = normalize(transpose(rotation) * world_normal);
        // Material coordinates retain their f64-derived phase. Convert the
        // world footprint to the material frame with an inverse-scale bound.
        let inverse_scale = ray_inverse_scale_bound(rotation);
        let sampled = sample_surface_detail(
            detail.textures.z, detail.textures.w, detail.textures.z,
            detail.meso.x, detail.meso.y,
            detail.coordinates, p, n, footprint * inverse_scale,
            textureSampleLevel(textures[detail.textures.x], samplers[detail.textures.x], uv, ray_texture_lod(detail.textures.x, uv_width)),
            textureSampleLevel(textures[detail.textures.y], samplers[detail.textures.y], uv, ray_texture_lod(detail.textures.y, uv_width)));
        resolved_material.base_color = clamp(resolved_material.base_color * sampled.colour, vec3f(0.0), vec3f(1.0));
        resolved_material.perceptual_roughness = clamp(resolved_material.perceptual_roughness * mix(sampled.roughness, 1.0, resolved_material.gaussian_weight), 0.02, 1.0);
        resolved_material.roughness = resolved_material.perceptual_roughness * resolved_material.perceptual_roughness;
        world_normal = normalize(normal_matrix * detail_normal(n, sampled.gradient));
    }
    let ripples = surface_details[material_id].ripples;
    if ripples.sum.w > 0.5 {
        let e0 = world_vertices[1] - world_vertices[0];
        let e1 = world_vertices[2] - world_vertices[0];
        let face = cross(e0, e1);
        let inverse_area_squared = 1.0 / max(dot(face, face), 1e-30);
        let a = cross(e1, face) * inverse_area_squared;
        let b = cross(face, e0) * inverse_area_squared;
        let du = vertices[1].uv - vertices[0].uv;
        let dv = vertices[2].uv - vertices[0].uv;
        let face_normal = normalize(face);
        let ripple_footprint = cone.x / max(abs(dot(face_normal, direction)), 0.0001);
        world_normal = water_ripple_normal(ripples, uv, a * du.x + b * dv.x, a * du.y + b * dv.y, ripple_footprint, geometric_world_normal);
    }
@if(RAY_MATERIAL_FOOTPRINTS) {
    // Add unresolved normal variance in GGX alpha-squared space.
    resolved_material.roughness = sqrt(min(1.0,
        resolved_material.roughness * resolved_material.roughness + normal_variance));
    resolved_material.perceptual_roughness = sqrt(resolved_material.roughness);
}
    // An exit aperture emits from the face toward its optical axis only.
    if material.emission_cone.w > 0.0 && dot(cross(triangle_edge0, triangle_edge1), material.emission_cone.xyz) <= 0.0 {
        resolved_material.emissive = vec3(0.0);
    }

    var resolved: ResolvedRayHitFull;
    resolved.world_position = world_position;
    resolved.previous_frame_world_position = previous_frame_world_position;
    resolved.world_normal = world_normal;
    resolved.geometric_world_normal = geometric_world_normal;
    resolved.world_tangent = world_tangent;
    resolved.uv = uv;
    resolved.triangle_area = triangle_area;
    resolved.triangle_world_normal = normalize(cross(triangle_edge0, triangle_edge1));
    resolved.triangle_count = instance_geometry_ids.triangle_count;
    resolved.light_probability = 0.0;
    if instance_geometry_ids.light_index != NO_LIGHT_INDEX && instance_geometry_ids.light_index < arrayLength(&light_sources) {
        resolved.light_probability = light_sources[instance_geometry_ids.light_index].selection_probability;
    }
    resolved.material = resolved_material;
@if(RAY_MATERIAL_FOOTPRINTS) {
    resolved.ray_cone = cone;
    resolved.normal_spread = normal_spread;
}
    return resolved;
}
