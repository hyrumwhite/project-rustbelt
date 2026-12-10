import bevy_solarik::filtered_canopy_scene::forest_set_seed;
import bevy_solarik::scene::scene_hit::scene_hit_is_miss;
import bevy_solarik::scene::raytracing_scene_bindings::scene_hit_material;
import bevy_solarik::scene::raytracing_scene_bindings::scene_hit_alpha;
@if((RAY_MATERIAL_FOOTPRINTS)) import bevy_solarik::scene::raytracing_scene_bindings::primary_ray_cone;
@if((RAY_MATERIAL_FOOTPRINTS)) import bevy_solarik::scene::raytracing_scene_bindings::advance_ray_cone;
@if((RAY_MATERIAL_FOOTPRINTS)) import bevy_solarik::scene::raytracing_scene_bindings::scatter_ray_cone;
@if((RAY_MATERIAL_FOOTPRINTS)) import bevy_solarik::scene::raytracing_scene_bindings::resolve_ray_hit_filtered;
import bevy_core_pipeline::tonemapping::tonemapping_luminance as luminance;
import bevy_pbr::render::pbr_functions::calculate_diffuse_color;
import bevy_pbr::render::pbr_functions::calculate_F0;
import bevy_pbr::render::utils::rand_f;
import bevy_render::maths::orthonormalize;
import bevy_render::maths::PI;
import bevy_render::view::View;
import bevy_solarik::scene::brdf::evaluate_brdf;
import bevy_solarik::scene::brdf::evaluate_base_specular_brdf;
import bevy_solarik::scene::brdf::evaluate_clearcoat_brdf;
import bevy_solarik::scene::brdf::clearcoat_albedo;
import bevy_solarik::scene::brdf::clearcoat_roughness;
import bevy_solarik::scene::brdf::CLEARCOAT_MIN_PERCEPTUAL_ROUGHNESS;
import bevy_solarik::scene::brdf::sample_glossy_lobes;
import bevy_solarik::realtime::surface_path::shade_surface_scattering_vertices;
import bevy_solarik::realtime::gbuffer_utils::gpixel_resolve;
import bevy_solarik::realtime::gbuffer_utils::pixel_keeps_side;
import bevy_solarik::realtime::gbuffer_utils::ResolvedGPixel;
import bevy_solarik::realtime::gbuffer_utils::pixel_ray_offset;
import bevy_solarik::realtime::gbuffer_utils::gpixel_sharp_coat;
@if((VISUALIZE_COAT_MARKS)) import bevy_solarik::realtime::gbuffer_utils::gpixel_pearl_coat;
@if((VISUALIZE_COAT_MARKS)) import bevy_solarik::realtime::gbuffer_utils::gpixel_plain_coat;
@if((CELL_LOOKUP_GEOMETRIC)) import bevy_solarik::realtime::gbuffer_utils::pixel_geometric_normal;
import bevy_solarik::scene::sampling::analytic_light_radiance;
import bevy_solarik::scene::ray_fog::ray_fog_active;
import bevy_solarik::scene::ray_fog::fog_ray_segment;
import bevy_solarik::scene::raytracing_scene_bindings::sky_light;
import bevy_solarik::scene::raytracing_scene_bindings::near_rays_mark_pixel;
import bevy_solarik::scene::sampling::shade_gi_connection;
import bevy_solarik::scene::sampling::sample_random_light_transmitted;
import bevy_solarik::scene::sampling::shade_gi_connection_from;
import bevy_solarik::scene::raytracing_scene_bindings::pixel_ray_origin;
import bevy_solarik::scene::raytracing_scene_bindings::PIXEL_GI_RAY_T_MIN;
import bevy_solarik::scene::sampling::random_emissive_light_solid_angle_pdf;
import bevy_solarik::scene::sampling::sample_ggx_vndf;
import bevy_solarik::scene::sampling::ggx_vndf_pdf;
import bevy_solarik::scene::sampling::ggx_vndf_sample_invalid;
import bevy_solarik::scene::sampling::power_heuristic;
import bevy_solarik::scene::thin_glass::thin_glass_weights;
import bevy_solarik::scene::thin_glass::sample_thin_glass;
import bevy_solarik::scene::thin_glass::offset_thin_glass_ray;
import bevy_solarik::scene::raytracing_scene_bindings::emitted_radiance;
import bevy_solarik::scene::raytracing_scene_bindings::trace_glass_ray_seeing;
import bevy_solarik::scene::raytracing_scene_bindings::RAY_MASK_REFLECTED;
import bevy_solarik::scene::raytracing_scene_bindings::MATERIAL_FLAG_REFLECTED_GLOW;
import bevy_solarik::scene::raytracing_scene_bindings::materials;
import bevy_solarik::scene::raytracing_scene_bindings::material_ids;
import bevy_solarik::scene::raytracing_scene_bindings::MATERIAL_FLAG_ALPHA_BLEND;
import bevy_solarik::scene::raytracing_scene_bindings::MATERIAL_FLAG_DIFFUSE_BLEND;
import bevy_solarik::scene::raytracing_scene_bindings::resolve_material_alpha;
import bevy_solarik::scene::raytracing_scene_bindings::resolve_ray_hit_full;
import bevy_solarik::scene::raytracing_scene_bindings::sample_sky;
import bevy_solarik::scene::raytracing_scene_bindings::ResolvedRayHitFull;
import bevy_solarik::scene::raytracing_scene_bindings::RAY_T_MIN;
import bevy_solarik::scene::raytracing_scene_bindings::ray_epsilon;
import bevy_solarik::scene::raytracing_scene_bindings::ray_max_distance;
import bevy_solarik::scene::raytracing_scene_bindings::MIRROR_ROUGHNESS_THRESHOLD;
import bevy_solarik::realtime::world_cache_query::query_world_cache;
import bevy_solarik::realtime::world_cache_query::query_world_cache_spread;
import bevy_solarik::realtime::world_cache_query::cell_key_normal;
import bevy_solarik::realtime::world_cache_query::find_world_cache_cell;
import bevy_solarik::realtime::world_cache_query::find_world_cache_cell_once;
import bevy_solarik::realtime::world_cache_query::quantize_normal;
import bevy_solarik::realtime::world_cache_query::world_cache_slot_light;
import bevy_solarik::realtime::world_cache_query::world_cache_slot_probabilities;
import bevy_solarik::realtime::world_cache_query::WORLD_CACHE_NO_LIGHT;
import bevy_solarik::realtime::realtime_bindings::world_cache_light_slots;
import bevy_solarik::realtime::world_cache_query::get_cell_size;
import bevy_solarik::realtime::world_cache_query::WORLD_CACHE_CELL_LIFETIME;
@if((CACHE_MISS_CONTINUE)) import bevy_solarik::realtime::world_cache_estimate::continue_world_cache_miss;
@if((CACHE_MISS_CONTINUE)) import bevy_solarik::realtime::world_cache_estimate::world_cache_estimate_tile;
@if((CACHE_MISS_CONTINUE)) import bevy_solarik::realtime::tuning::CACHE_MISS_SITES;
import bevy_solarik::realtime::realtime_bindings::world_cache_geometry_data;
import bevy_solarik::scene::sampling::trace_point_visibility;
import bevy_solarik::realtime::realtime_bindings::view_output;
import bevy_solarik::realtime::realtime_bindings::gi_reservoirs_a;
import bevy_solarik::realtime::realtime_bindings::gbuffer;
import bevy_solarik::realtime::realtime_bindings::depth_buffer;
import bevy_solarik::realtime::realtime_bindings::view;
import bevy_solarik::realtime::realtime_bindings::constants;
import bevy_solarik::realtime::tuning::SPECULAR_REUSE_ROUGHNESS;
import bevy_solarik::realtime::tuning::SPECULAR_SHARP_ROUGHNESS;
import bevy_solarik::realtime::tuning::SPECULAR_SHARP_COATS;
@if((DLSS_RR_GUIDE_BUFFERS)) import bevy_solarik::realtime::realtime_bindings::diffuse_albedo;
@if((DLSS_RR_GUIDE_BUFFERS)) import bevy_solarik::realtime::realtime_bindings::specular_albedo;
@if((DLSS_RR_GUIDE_BUFFERS)) import bevy_solarik::realtime::realtime_bindings::normal_roughness;
@if((DLSS_RR_GUIDE_BUFFERS)) import bevy_solarik::realtime::realtime_bindings::specular_motion_vectors;
@if((DLSS_RR_GUIDE_BUFFERS)) import bevy_solarik::realtime::realtime_bindings::previous_view;
@if((DLSS_RR_GUIDE_BUFFERS)) import bevy_solarik::realtime::resolve_dlss_rr_textures::env_brdf_approx2;
@if((NRC_SPECULAR)) import bevy_solarik::realtime::nrc::nrc_constants;
@if((NRC_SPECULAR)) import bevy_solarik::realtime::nrc::NrcPackedQueryPathInfo;
@if((NRC_SPECULAR)) import bevy_solarik::realtime::nrc::nrc_encode_log_luv_hdr;
@if((NRC_SPECULAR)) import bevy_solarik::realtime::nrc::nrc_write_query_path_info;
@if((NRC_SPECULAR)) import bevy_solarik::realtime::nrc::nrc_specular_bound;
@if((NRC_SPECULAR)) import bevy_solarik::realtime::nrc_query::write_nrc_query_record;
@if((NRC_SPECULAR)) import bevy_solarik::scene::ray_fog::fog_ray_segment_transmittance;

enable wgpu_ray_query;





// (a tuning knob from the environment, SOLARIK_SPECULAR_REUSE_ROUGHNESS in
// hundredths, 30 by default: above it a surface reuses the diffuse GI's
// reservoir instead of tracing a glossy path, and a glossy path ends at it)
const DIFFUSE_GI_REUSE_ROUGHNESS_THRESHOLD: f32 = SPECULAR_REUSE_ROUGHNESS;
const SPECULAR_GI_FOR_DI_ROUGHNESS_THRESHOLD: f32 = 0.0225;
const BLURRY_LEAF_ROUGHNESS: f32 = 0.05;

// NRC_SPECULAR (docs/nrc-integration.md, "Specular GI on the query"): where
// the main lobe's glossy path would end in the world cache it writes an NRC
// query instead, into the pixel's second query path slot (the GI's initial
// pass has the first), and nrc_resolve_and_temporal adds the answer times
// the prefix throughput to the view after QueryAndTrain. One slot a pixel:
// the clear coat's path, called second, keeps the world cache, which
// `nrc_specular_slot_open` (true only while the main lobe is traced) tells
// it. The prefix gathers the path's factors as they are applied, from the
// query outward: the throughput to the hit, the first segment's fog, the
// lobe's 1 / pdf and the surface's BRDF; the query index stays 0xffffffff
// where the path ended elsewhere.
@if((NRC_SPECULAR))
var<private> nrc_specular_slot_open: bool = false;
@if((NRC_SPECULAR))
var<private> nrc_specular_query_index: u32 = 0xffffffffu;
@if((NRC_SPECULAR))
var<private> nrc_specular_prefix: vec3<f32> = vec3(0.0);
// (SOLARIK_NRC_CLAMP, pad1's high 16 bits, 0 off: what the world cache path
// would have added for the query, as a factor of the prefix, in the answer's
// own units: the hit's base_color / PI times the touched cell's irradiance,
// exposed, over the hit's albedo + F0. The factors the path applies after the
// termination (the fog's transmittance, 1 / pdf, the surface's BRDF) are the
// prefix's and the cache path's alike, so the bound holds as the prefix
// grows. To the resolve in nrc_specular_bound, LogLuv, a word a pixel.)
@if((NRC_SPECULAR))
var<private> nrc_specular_bound_factor: vec3<f32> = vec3(0.0);

@compute @workgroup_size(8, 8, 1)
fn specular_gi(@builtin(global_invocation_id) global_id: vec3<u32>) {
    if any(global_id.xy >= vec2u(view.main_pass_viewport.zw)) { return; }

    let pixel_index = global_id.x + global_id.y * u32(view.main_pass_viewport.z);
    var rng = pixel_index + constants.frame_index;
    forest_set_seed(vec2u(pixel_index,constants.frame_index^0x57a7619bu));
@if(NRC_SPECULAR) {
    // The resolve reads every pixel's second slot each frame: an empty path
    // info first, before any return (the sky, a rough surface that reuses
    // the GI reservoir, a path that ends elsewhere leave it so).
    let nrc_slot = u32(view.main_pass_viewport.z) * u32(view.main_pass_viewport.w) + pixel_index;
    nrc_write_query_path_info(nrc_slot, NrcPackedQueryPathInfo(0u, 0xffffffffu));
}

    let depth = textureLoad(depth_buffer, global_id.xy, 0);
    if depth == 0.0 {
        return;
    }
    let gpixel = textureLoad(gbuffer, global_id.xy, 0);
    let surface = gpixel_resolve(gpixel, depth, global_id.xy, view.main_pass_viewport.zw, view.world_from_clip);
    near_rays_mark_pixel(gpixel.a);
// With NRC's specular query the pass runs in two stages: this one
// (NRC_SPECULAR) before QueryAndTrain for the surfaces that trace a glossy
// path, and NRC_SPECULAR_REUSE at the usual place, after the GI's spatial
// pass, for the rough surfaces whose lobe reuses this frame's ReSTIR GI
// reservoir (glossy_lobe reads gi_reservoirs_a, which spatial_and_shade
// writes; read before it, the reservoir is last frame's or unresolved).
@if(NRC_SPECULAR) {
    if surface.material.roughness > DIFFUSE_GI_REUSE_ROUGHNESS_THRESHOLD { return; }
}
@if(NRC_SPECULAR_REUSE) {
    if surface.material.roughness <= DIFFUSE_GI_REUSE_ROUGHNESS_THRESHOLD { return; }
}

    let wo_unnormalized = view.world_position - surface.world_position;
    let wo_length = length(wo_unnormalized);
    let wo = wo_unnormalized / wo_length;
    let ray_offset = pixel_ray_offset(gpixel.a, global_id.xy, depth, surface.world_position, surface.world_normal,
        view.world_position, view.main_pass_viewport.zw, view.world_from_clip);

@if(NRC_SPECULAR) {
    nrc_specular_slot_open = true;
}
    let lobe = glossy_lobe(global_id.xy, pixel_index, surface, false, false, ray_offset, wo, wo_length, &rng);
    var radiance = lobe.radiance * evaluate_base_specular_brdf(wo, lobe.wi, surface.world_normal, surface.material);
@if(NRC_SPECULAR) {
    nrc_specular_slot_open = false;
    if nrc_specular_query_index != 0xffffffffu {
        // The surface's BRDF, as the lobe's radiance just took it; no
        // exposure: the answer is exposed radiance already.
        let prefix = nrc_specular_prefix * evaluate_base_specular_brdf(wo, lobe.wi, surface.world_normal, surface.material);
        nrc_write_query_path_info(nrc_slot, NrcPackedQueryPathInfo(nrc_encode_log_luv_hdr(max(prefix, vec3(0.0))), nrc_specular_query_index));
        if (nrc_constants.pad1 >> 16u) != 0u {
            nrc_specular_bound[pixel_index] = nrc_encode_log_luv_hdr(max(nrc_specular_bound_factor, vec3(0.0)));
        }
    }
}
    // A clear coat's reflection: its own path, as a surface of the coat's roughness.
    if clearcoat_albedo(surface.material, 1.0) > 0.0 {
        var coat_surface = surface;
        coat_surface.material.perceptual_roughness = max(surface.material.clearcoat_perceptual_roughness, CLEARCOAT_MIN_PERCEPTUAL_ROUGHNESS);
        coat_surface.material.roughness = clearcoat_roughness(surface.material);
        coat_surface.material.metallic = 0.0;
        coat_surface.material.clearcoat = 0.0;
        // (the coat marked sharp in the G-buffer, both coat bits;
        // SHARP_COAT_MARK_IGNORED the old)
        var coat_sharp = gpixel_sharp_coat(gpixel);
@if(SHARP_COAT_MARK_IGNORED) {
        coat_sharp = false;
}
        let coat = glossy_lobe(global_id.xy, pixel_index, coat_surface, true, coat_sharp, ray_offset, wo, wo_length, &rng);
        radiance += coat.radiance * evaluate_clearcoat_brdf(wo, coat.wi, surface.world_normal, surface.material);
    }
    radiance *= view.exposure;

// (VISUALIZE_CACHE_AGE is drawn by restir_gi's initial pass)
@if(VISUALIZE_DI_PICK) {
    return;
}
@if(VISUALIZE_LIGHT_NEAR) {
    return;
}
@if((SUN_SOFT && (VISUALIZE_SUN_SOFT || VISUALIZE_SUN_SOFT_FACES))) {
    return;
}
@if(VISUALIZE_CACHE_AGE) {
    return;
}
// (and VISUALIZE_GI_GUIDE, restir_gi's initial pass)
@if(GI_GUIDE && VISUALIZE_GI_GUIDE) {
    return;
}
// (SOLARIK_SHADER_DEFS=VIEW_NO_SPECULAR_GI, a diagnostic: the specular GI
// left out of the view, NRC's specular query as written, to split a picture
// into its parts with VIEW_NO_DI and VIEW_NO_DIFFUSE_GI; restir_gi leaves
// out NRC's specular answer with it)
@if(!(VIEW_NO_SPECULAR_GI)) {
    var pixel_color = textureLoad(view_output, global_id.xy);
    pixel_color += vec4(radiance, 0.0);
    textureStore(view_output, global_id.xy, pixel_color);
}

// (SOLARIK_SHADER_DEFS=VISUALIZE_CELL_KEY_PROBE: where the cell for this
// pixel's surface is keyed. Green: found at the surface's own normal key
// (floor(2n) of its shading normal, or with CELL_LOOKUP_GEOMETRIC its
// geometric normal). Else the first neighbouring normal key, each component
// off by -1, 0 or 1, that holds a cell, as a colour: (offset + 1) / 2 per
// component, so grey is none... and magenta if no neighbouring key holds
// one either. The pixel's key itself: VISUALIZE_NORMAL_KEY, (key + 2) / 4.)
@if(VISUALIZE_CELL_KEY_PROBE) {
    var probe_normal = surface.world_normal;
@if(CELL_LOOKUP_GEOMETRIC) {
    probe_normal = pixel_geometric_normal(global_id.xy, depth, surface.world_normal, view.main_pass_viewport.zw, view.world_from_clip, depth_buffer);
}
    // (grey-coded, with a calibration strip in the top rows, so the picture
    // decodes exactly through the tonemapper: scripts/boil/view_shares.py.
    // Code 27 = found at its own key, 28 = none, else the offset's index
    // x + 3 y + 9 z, each component + 1)
    var code = 28u;
    if find_world_cache_cell(surface.world_position, probe_normal, view.world_position, &rng) >= 0 {
        code = 27u;
    } else {
        let own = quantize_normal(probe_normal);
        for (var i = 0u; i < 27u && code == 28u; i++) {
            let offset = vec3(f32(i % 3u), f32((i / 3u) % 3u), f32(i / 9u)) - 1.0;
            if all(offset == vec3(0.0)) { continue; }
            if find_world_cache_cell_once(surface.world_position, probe_normal, own + offset, view.world_position, &rng) >= 0 {
                code = i;
            }
        }
    }
    textureStore(view_output, global_id.xy, vec4(vec3(debug_grey_code(f32(code), 32.0, global_id.xy)), 1.0));
}
@if(VISUALIZE_NORMAL_KEY) {
    var key_normal = surface.world_normal;
@if(CELL_LOOKUP_GEOMETRIC) {
    key_normal = pixel_geometric_normal(global_id.xy, depth, surface.world_normal, view.main_pass_viewport.zw, view.world_from_clip, depth_buffer);
}
    // (grey-coded as the probe: the key's components + 2, as x + 4 y + 16 z)
    let key = quantize_normal(key_normal) + 2.0;
    textureStore(view_output, global_id.xy, vec4(vec3(debug_grey_code(key.x + 4.0 * key.y + 16.0 * key.z, 64.0, global_id.xy)), 1.0));
}
// (SOLARIK_SHADER_DEFS=VISUALIZE_CELL_LEAK: whether the cache cell at this
// pixel's surface keeps its position somewhere the surface can't see (behind
// a wall, inside a rock): red if so, green if in sight, magenta for no cell)
@if(VISUALIZE_CELL_LEAK) {
    var debug_normal = surface.world_normal;
@if(CELL_LOOKUP_GEOMETRIC) {
    debug_normal = pixel_geometric_normal(global_id.xy, depth, surface.world_normal, view.main_pass_viewport.zw, view.world_from_clip, depth_buffer);
}
    let debug_cell = find_world_cache_cell(surface.world_position, debug_normal, view.world_position, &rng);
    var debug_colour = vec3(1.0, 0.0, 1.0);
    if debug_cell >= 0 {
        let cell_position = world_cache_geometry_data[debug_cell].world_position;
        let seen = trace_point_visibility(surface.world_position + surface.world_normal * ray_offset, cell_position + world_cache_geometry_data[debug_cell].world_normal * ray_epsilon(cell_position));
        debug_colour = vec3(1.0 - seen, seen, 0.0);
    }
    textureStore(view_output, global_id.xy, vec4(debug_colour * 0.5, 1.0));
}
// (SOLARIK_SHADER_DEFS=VISUALIZE_COAT_MARKS: the G-buffer's coat marks, flat
// in place of the picture: magenta both coat bits (a thin film marked sharp),
// green the pearl bit alone, blue the plain bit alone, yellow a clear coat
// by its material with neither bit, else the base colour at a quarter)
@if(VISUALIZE_COAT_MARKS) {
    // (halved at the store as the neighbouring views, so the base colour
    // comes out at a quarter)
    var coat_colour = surface.material.base_color * 0.5;
    if gpixel_sharp_coat(gpixel) {
        coat_colour = vec3(1.0, 0.0, 1.0);
    } else if gpixel_pearl_coat(gpixel) {
        coat_colour = vec3(0.0, 1.0, 0.0);
    } else if gpixel_plain_coat(gpixel) {
        coat_colour = vec3(0.0, 0.0, 1.0);
    } else if clearcoat_albedo(surface.material, 1.0) > 0.0 {
        coat_colour = vec3(1.0, 1.0, 0.0);
    }
    textureStore(view_output, global_id.xy, vec4(coat_colour * 0.5, 1.0));
}

@if(VISUALIZE_WORLD_CACHE) {
    textureStore(view_output, global_id.xy, vec4(query_world_cache(surface.world_position, surface.world_normal, view.world_position, ray_max_distance(), WORLD_CACHE_CELL_LIFETIME, &rng) * view.exposure, 1.0));
}
// (SOLARIK_SHADER_DEFS=VISUALIZE_CELL_LIGHTS: the lights each pixel's cell
// offers ReSTIR DI, a colour each by its share; magenta where it finds no
// cell, black where the cell has none)
@if(VISUALIZE_CELL_LIGHTS) {
    var debug_normal = surface.world_normal;
@if(CELL_LOOKUP_GEOMETRIC) {
    debug_normal = pixel_geometric_normal(global_id.xy, depth, surface.world_normal, view.main_pass_viewport.zw, view.world_from_clip, depth_buffer);
}
    let debug_cell = find_world_cache_cell(surface.world_position, debug_normal, view.world_position, &rng);
    var debug_colour = vec3(1.0, 0.0, 1.0);
    if debug_cell >= 0 {
        let slots = world_cache_light_slots[debug_cell];
        let p = world_cache_slot_probabilities(slots);
        debug_colour = vec3(0.0);
        for (var j = 0u; j < 4u; j++) {
            let light = world_cache_slot_light(slots[j]);
            if light != WORLD_CACHE_NO_LIGHT {
                var h = light * 747796405u + 2891336453u;
                h = ((h >> ((h >> 28u) + 4u)) ^ h) * 277803737u;
                h = (h >> 22u) ^ h;
                debug_colour += p[j] * vec3(f32(h & 255u), f32((h >> 8u) & 255u), f32((h >> 16u) & 255u)) / 255.0;
            }
        }
    }
    textureStore(view_output, global_id.xy, vec4(debug_colour * 0.5, 1.0));
}
}

// A debug view's code, 0 to `levels` - 1, as a grey the picture decodes
// exactly through the tonemapper (scripts/boil/view_shares.py): the codes
// span greys 0.15 to 0.8, and the left edge's eight columns hold a strip
// from 0 at the top to 1 at the bottom to read the tonemapper's curve from.
// (The top rows held the strip, and the glass and foliage passes, which
// draw after this one, overwrote its right half in b40's shaft.)
fn debug_grey_code(code: f32, levels: f32, pixel: vec2<u32>) -> f32 {
    if pixel.x < 8u {
        return (f32(pixel.y) + 0.5) / view.main_pass_viewport.w;
    }
    return 0.15 + 0.65 * (code + 0.5) / levels;
}

struct GlossyLobe {
    // Incoming radiance over the sample's density (a mirror's: as it is).
    radiance: vec3<f32>,
    wi: vec3<f32>,
}

// One sample of a glossy lobe of `surface.material.roughness`. (`ray_offset`:
// how far its rays leave the pixel's surface, pixel_ray_offset; `coat`: the
// lobe is a clear coat's, `surface` carrying the coat's roughness;
// `coat_sharp`: the coat is marked sharp, gpixel_sharp_coat)
fn glossy_lobe(pixel_id: vec2<u32>, pixel_index: u32, surface: ResolvedGPixel, coat: bool, coat_sharp: bool, ray_offset: f32, wo: vec3<f32>, wo_length: f32, rng: ptr<function, u32>) -> GlossyLobe {
    var radiance: vec3<f32>;
    var wi: vec3<f32>;
    if surface.material.roughness > DIFFUSE_GI_REUSE_ROUGHNESS_THRESHOLD {
        // Surface is very rough, reuse the ReSTIR GI reservoir
        let gi_reservoir = gi_reservoirs_a[pixel_index];
        wi = normalize(gi_reservoir.sample_point_world_position - surface.world_position);
        // (from the pixel's point drawn back toward the camera, and from
        // PIXEL_GI_RAY_T_MIN: raytracing_scene_bindings' pixel_ray_origin)
        radiance = shade_gi_connection_from(pixel_ray_origin(surface.world_position, surface.world_normal, view.world_position, ray_offset, pixel_keeps_side(pixel_id, textureLoad(depth_buffer, pixel_id, 0), surface.world_position, surface.world_normal, surface.material.diffuse_transmission > 0.0, view.world_position, view.main_pass_viewport.zw, view.world_from_clip, depth_buffer)), PIXEL_GI_RAY_T_MIN,
            gi_reservoir.sample_point_world_position, gi_reservoir.radiance, gi_reservoir.unbiased_contribution_weight);
    } else {
        // Surface is glossy or mirror-like, trace a new path
        let TBN = orthonormalize(surface.world_normal);
        let T = TBN[0];
        let B = TBN[1];
        let N = TBN[2];
        let wo_tangent = vec3(dot(wo, T), dot(wo, B), dot(wo, N));
        let wi_tangent = sample_ggx_vndf(wo_tangent, surface.material.roughness, rng);
        if ggx_vndf_sample_invalid(wi_tangent) {
            wi = vec3(0.0);
            radiance = vec3(0.0);
        } else {
            wi = wi_tangent.x * T + wi_tangent.y * B + wi_tangent.z * N;
            let pdf = ggx_vndf_pdf(wo_tangent, wi_tangent, surface.material.roughness);

            // (a sharp surface's path ends in the world cache as a pane's
            // reflection does, trace_glossy_path's `pane_reflection`: the
            // main lobe's always, a perfect mirror's too; a clear coat's only
            // where the pixel is marked (the G-buffer's two coat bits both
            // set, the Elites' armour in the viewer, since 18 November) or
            // with SOLARIK_SPECULAR_SHARP_COATS=1 for every coat, since every
            // coat in Halo is under the knob and Chief's armour read as a
            // mirror; SOLARIK_SPECULAR_SHARP_ROUGHNESS=0 the old)
            let sharp = surface.material.roughness < SPECULAR_SHARP_ROUGHNESS && (!coat || coat_sharp || SPECULAR_SHARP_COATS != 0u);
            radiance = trace_glossy_path(pixel_id, surface, ray_offset, wo_length, wi, pdf, sharp, rng);
            if surface.material.roughness > MIRROR_ROUGHNESS_THRESHOLD {
                radiance /= pdf;
@if(NRC_SPECULAR) {
                if nrc_specular_slot_open { nrc_specular_prefix /= pdf; }
}
            }
        }
    }
    return GlossyLobe(radiance, wi);
}

// A glossy path's radiance, its first hit fogged (SolarikRayFog) for the way
// beyond the surface it leaves; a path to the sky is left as it is (the
// application's fog covers its level's surfaces only).
// (`pane_reflection`: a pane's or water's reflection, primary_glass's one
// path a pixel, which can't afford NEE's noise among a level's many lights
// (c10's windows, seen at a slant, reflected black, a speck where a light
// was found): the first opaque surface it meets that is not a mirror ends it
// in the world cache, its emission and its base colour times the cache's
// irradiance; further panes, leaves and mirrors are followed as any path's.
// Also true for a sharp opaque surface's own path, roughness under
// SPECULAR_SHARP_ROUGHNESS (Chief's visor; a clear coat's only where the
// pixel is marked, the G-buffer's two coat bits both set, or with
// SOLARIK_SPECULAR_SHARP_COATS=1 for every coat): the first lit
// surface its mirror-sharp lobe met took one light sample among the level's
// lights, a speck in fifty pixels that the denoiser smeared into a flat dull
// colour, play feedback of 14 November 2026;
// SOLARIK_SPECULAR_SHARP_ROUGHNESS=0 the old)
// (`initial_ray_offset`: how far the first ray leaves `primary_surface`, a
// pixel's pixel_ray_offset, a pane's hit's ray_epsilon)
fn trace_glossy_path(pixel_id: vec2<u32>, primary_surface: ResolvedGPixel, initial_ray_offset: f32, initial_ray_t: f32, initial_wi: vec3<f32>, initial_p_bounce: f32, pane_reflection: bool, rng: ptr<function, u32>) -> vec3<f32> {
    var first_hit = vec4(0.0);
    let radiance = trace_unfogged_glossy_path(pixel_id, primary_surface, initial_ray_offset, initial_ray_t, initial_wi, initial_p_bounce, pane_reflection, rng, &first_hit);
    if first_hit.w <= 0.0 || !ray_fog_active() { return radiance; }
    let forward = -normalize(view.world_from_view[2].xyz);
    let surface_depth = dot(primary_surface.world_position - view.world_position, forward);
    let plane = sky_light.fog.plane;
@if(NRC_SPECULAR) {
    // The query's answer is fogged as the rest of the path's radiance, less
    // the in-scatter, which the radiance returned here carries once.
    if nrc_specular_slot_open && nrc_specular_query_index != 0xffffffffu {
        nrc_specular_prefix *= fog_ray_segment_transmittance(surface_depth, dot(plane.xyz, primary_surface.world_position) - plane.w,
            first_hit.w, dot(plane.xyz, first_hit.xyz) - plane.w);
    }
}
    return fog_ray_segment(radiance, surface_depth, dot(plane.xyz, primary_surface.world_position) - plane.w,
        first_hit.w, dot(plane.xyz, first_hit.xyz) - plane.w, view.exposure);
}

// (`first_hit`: where the first ray met a surface, and how far it went; w 0
// for none)
fn trace_unfogged_glossy_path(pixel_id: vec2<u32>, primary_surface: ResolvedGPixel, initial_ray_offset: f32, initial_ray_t: f32, initial_wi: vec3<f32>, initial_p_bounce: f32, pane_reflection: bool, rng: ptr<function, u32>, first_hit: ptr<function, vec4<f32>>) -> vec3<f32> {
    var first_ray = true;
    // (the very first ray alone leaves the surface's point: PIXEL_GI_RAY_T_MIN)
    var from_surface = true;
    var radiance = vec3(0.0);
    var throughput = vec3(1.0);

    // (the first ray from the surface's point drawn back toward the camera,
    // and from PIXEL_GI_RAY_T_MIN: raytracing_scene_bindings'
    // pixel_ray_origin; a pane's reflection's surface is on the camera's ray
    // too)
    var ray_origin = pixel_ray_origin(primary_surface.world_position, primary_surface.world_normal, view.world_position, initial_ray_offset,
        select(pixel_keeps_side(pixel_id, textureLoad(depth_buffer, pixel_id, 0), primary_surface.world_position, primary_surface.world_normal, primary_surface.material.diffuse_transmission > 0.0, view.world_position, view.main_pass_viewport.zw, view.world_from_clip, depth_buffer),
            primary_surface.material.diffuse_transmission > 0.0, pane_reflection));
    var wi = initial_wi;
    var p_bounce = initial_p_bounce;
    var previous_scatter_position = primary_surface.world_position;
    var path_roughness = primary_surface.material.roughness;
@if(RAY_MATERIAL_FOOTPRINTS) {
    var cone = scatter_ray_cone(
        primary_ray_cone(view.clip_from_view, view.main_pass_viewport.zw, initial_ray_t),
        0.0, primary_surface.material.roughness);
}
    var glass_interactions = 0u;
    var delta_reflection = false;
    var analytic_owned = primary_surface.material.roughness <= SPECULAR_GI_FOR_DI_ROUGHNESS_THRESHOLD;
    // (the first ray alone, leaving the reflecting surface, meets the glows
    // only reflections see (RaytracingMask::REFLECTED: Cortana's hologram,
    // which no other ray meets); one it meets adds its emission and the ray
    // goes on through it, as Halo adds her picture over what is behind her,
    // her far side unseen. `glow_t`: the way to it, for the first hit's fog.
    // With none in the scene the first ray's mask meets nothing more)
    var sees_reflected_glows = true;
    var glow_t = 0.0;

@if(DLSS_RR_GUIDE_BUFFERS) {
    var mirror_rotations = reflection_matrix(primary_surface.world_normal);
    var psr_finished = false;
}

    // Three opaque bounces; thin panes have their own bounded budget.
    for (var i = 0u; i < 3u;) {
        // Trace ray
        let ray = trace_glass_ray_seeing(ray_origin, wi, select(RAY_T_MIN, PIXEL_GI_RAY_T_MIN, from_surface), ray_max_distance(), select(0u, RAY_MASK_REFLECTED, sees_reflected_glows));
        from_surface = false;
        sees_reflected_glows = false;
        if first_ray {
            first_ray = false;
            if !scene_hit_is_miss(ray) {
                *first_hit = vec4(ray_origin + wi * ray.t, glow_t + ray.t);
            }
        }
        radiance += throughput * analytic_light_radiance(ray_origin, wi,
            select(ray.t, ray_max_distance(), scene_hit_is_miss(ray)), analytic_owned, previous_scatter_position);
        if scene_hit_is_miss(ray) {
            // The ray left the scene: it sees the sky. Nothing else samples
            // the sky for this lobe (the sky is not in the light list), so
            // the whole contribution belongs here.
            radiance += throughput * sample_sky(wi);
            break;
        }
@if(RAY_MATERIAL_FOOTPRINTS) {
        cone = advance_ray_cone(cone, ray.t);
        let ray_hit = resolve_ray_hit_filtered(ray, wi, cone);
}
@if(!(RAY_MATERIAL_FOOTPRINTS)) {
        let ray_hit = resolve_ray_hit_full(ray);
}
        let material = scene_hit_material(ray);
        // (a glow only reflections see: its light, whole (it is no light
        // source, which NEE could have found), and on through it; the first
        // hit is what lies beyond)
        if (material.flags & MATERIAL_FLAG_REFLECTED_GLOW) != 0u {
            radiance += throughput * emitted_radiance(ray_hit.material, -wi);
            if glass_interactions >= 32u { break; }
            glass_interactions += 1u;
            glow_t += ray.t;
            first_ray = true;
            *first_hit = vec4(0.0);
            ray_origin = offset_thin_glass_ray(ray_hit.world_position,
                ray_hit.geometric_world_normal, wi, ray_epsilon(ray_hit.world_position));
            continue;
        }
        if (material.flags & MATERIAL_FLAG_DIFFUSE_BLEND) != 0u {
@if(DLSS_RR_GUIDE_BUFFERS) {
            psr_finished = true;
}
            let alpha = clamp(scene_hit_alpha(ray, ray_hit.uv), 0.0, 1.0);
            if rand_f(rng) >= alpha {
                if glass_interactions >= 32u { break; }
                glass_interactions += 1u;
                p_bounce *= 1.0 - alpha;
                ray_origin = offset_thin_glass_ray(ray_hit.world_position,
                    ray_hit.geometric_world_normal, wi, ray_epsilon(ray_hit.world_position));
                continue;
            }
        }
        if (material.flags & MATERIAL_FLAG_ALPHA_BLEND) != 0u {
            if glass_interactions >= 32u { break; }
            glass_interactions += 1u;
            let alpha = clamp(scene_hit_alpha(ray, ray_hit.uv), 0.0, 1.0);
            let emission_weight = select(
                emissive_mis_weight(i, primary_surface.material.roughness, p_bounce, ray_hit, previous_scatter_position),
                1.0, delta_reflection);
            radiance += throughput * emission_weight * alpha * emitted_radiance(ray_hit.material, -wi);
            let weights = thin_glass_weights(-wi, ray_hit.geometric_world_normal,
                ray_hit.material.base_color, alpha, ray_hit.material.reflectance);
            let next = sample_thin_glass(-wi, ray_hit.geometric_world_normal,
                ray_hit.material.base_color, alpha, ray_hit.material.reflectance, rand_f(rng));
            throughput *= next.throughput;
            if all(throughput <= vec3(0.0)) { break; }
@if(RAY_MATERIAL_FOOTPRINTS) {
            if next.reflected { cone = scatter_ray_cone(cone, ray_hit.normal_spread, 0.0); }
}
            wi = next.wi;
            ray_origin = offset_thin_glass_ray(ray_hit.world_position,
                ray_hit.geometric_world_normal, wi, ray_epsilon(ray_hit.world_position));
            // Straight transmission keeps the preceding NEE competition; a
            // delta reflection bends away from it and owns subsequent emission.
            delta_reflection = delta_reflection || next.reflected;
            analytic_owned = analytic_owned || next.reflected;
            if next.reflected { previous_scatter_position = ray_hit.world_position; }
            if !next.reflected { p_bounce *= 1.0 - weights.a; }
@if(DLSS_RR_GUIDE_BUFFERS) {
            // A stochastic glass branch cannot provide stable single-surface
            // PSR guides. Retain the raster primary guides for this path.
            psr_finished = true;
}
            continue;
        }
        glass_interactions = 0u;

        let TBN = orthonormalize(ray_hit.world_normal);
        let T = TBN[0];
        let B = TBN[1];
        let N = TBN[2];

        let wo = -wi;
        let wo_tangent = vec3(dot(wo, T), dot(wo, B), dot(wo, N));

        // Add emissive contribution
        let mis_weight = select(emissive_mis_weight(i, primary_surface.material.roughness, p_bounce, ray_hit, previous_scatter_position), 1.0, delta_reflection);
        radiance += throughput * mis_weight * emitted_radiance(ray_hit.material, -wi);

        // Should not perform NEE for mirror-like surfaces
        let surface_perfect_mirror = ray_hit.material.roughness <= MIRROR_ROUGHNESS_THRESHOLD && ray_hit.material.metallic > 0.9999;

        // Primary surface replacement for perfect mirrors
        // https://developer.nvidia.com/blog/rendering-perfect-reflections-and-refractions-in-path-traced-games/#primary_surface_replacement
@if(DLSS_RR_GUIDE_BUFFERS) {
        if !psr_finished && primary_surface.material.roughness <= MIRROR_ROUGHNESS_THRESHOLD && primary_surface.material.metallic > 0.9999 {
            if surface_perfect_mirror {
                mirror_rotations = mirror_rotations * reflection_matrix(ray_hit.world_normal);
            } else {
                psr_finished = true;
                replace_primary_surface(pixel_id, ray_hit, mirror_rotations, primary_surface.world_position);
            }
        }
}

        // Two-sided leaf radiance cannot terminate in the one-sided cache.
        // The incoming emission/MIS and PSR above remain owned by this path;
        // continue scattering with the bounded two-sided surface estimator.
        // A blurry reflection's (roughness above BLURRY_LEAF_ROUGHNESS)
        // takes the leaf's direct light alone: its bounces were most of the
        // pass's cost where such a surface faced foliage (a30's Forerunner
        // metal by its pines, 4.8 ms to 2.4) and changed nothing seen.
        if ray_hit.material.diffuse_transmission > 0.0 || ray_hit.material.lommel {
            let leaf_vertices = select(4u, 1u, primary_surface.material.roughness > BLURRY_LEAF_ROUGHNESS);
            radiance += throughput * shade_surface_scattering_vertices(ray_hit, wo, leaf_vertices, rng);
            break;
        }

        // Terminate path in the world cache if the ray is long enough and the path spread is large enough
        var rng_copy = *rng;
        let world_cache_cell_size = get_cell_size(ray_hit.world_position, view.world_position, &rng_copy);
        let ray_longer_than_cell = ray.t > sqrt(3.0) * world_cache_cell_size;

        var ends_in_cache = i == 2u || (ray_longer_than_cell && path_roughness > DIFFUSE_GI_REUSE_ROUGHNESS_THRESHOLD);
        // (a pane's reflection ends at its first opaque hit that is not a
        // mirror, however smooth or near: that removed the salt and pepper of
        // the light sample and the bounce there (a10's bridge monitors) and
        // saved time, but the moving blobs stayed: they are the world
        // cache's cells seen one by one in the reflection, which is why the
        // read below is the spread one (query_world_cache_spread;
        // SOLARIK_SHADER_DEFS=GLASS_REFLECTION_ONE_CELL the single cell).
        // Glossy highlights on what it reflects are lost. The block's NRC
        // query never runs for a pane's: the slot is the specular pass's
        // main lobe's, whose own sharp path asks it as any path of its does.
        // A sharp opaque surface's own path ends here too: trace_glossy_path.
        // SOLARIK_SHADER_DEFS=GLASS_REFLECTION_PATHS the old, a rough hit
        // farther than a cell alone)
@if(GLASS_REFLECTION_PATHS) {
        ends_in_cache = ends_in_cache || (pane_reflection && ray_longer_than_cell
            && ray_hit.material.roughness > DIFFUSE_GI_REUSE_ROUGHNESS_THRESHOLD);
}
@if(!(GLASS_REFLECTION_PATHS)) {
        ends_in_cache = ends_in_cache || (pane_reflection && !surface_perfect_mirror);
}
        if ends_in_cache {
@if(NRC_SPECULAR) {
            // The main lobe's path asks NRC instead, once it has warmed up
            // (pad0): the answer is the hit's outgoing radiance toward the
            // path, so the prefix is the throughput to here (times the hit's
            // albedo + F0, write_nrc_query_record's learn_irradiance factor),
            // not the cache's base_color / PI. The resolve adds it.
            if nrc_specular_slot_open && nrc_specular_query_index == 0xffffffffu && nrc_constants.pad0 != 0u {
                // (the cell at the hit made or renewed as the cache read
                // below would, the value unused: ReSTIR DI's cell lights
                // need the cells this read kept alive)
                // (and with SOLARIK_NRC_CLAMP its value the bound of the
                // answer; nrc_specular_bound_factor)
                let touched = query_world_cache(ray_hit.world_position, cell_key_normal(ray_hit.geometric_world_normal, ray_hit.triangle_world_normal), view.world_position, ray.t, WORLD_CACHE_CELL_LIFETIME, rng);
                let record = write_nrc_query_record(ray_hit, wo, throughput);
                nrc_specular_query_index = record.query_index;
                nrc_specular_prefix = record.prefix_throughput;
                if (nrc_constants.pad1 >> 16u) != 0u {
                    nrc_specular_bound_factor = ray_hit.material.base_color / PI * touched * view.exposure
                        / max(record.albedo_specular, vec3(1e-6));
                }
                break;
            }
}
            let diffuse_brdf = ray_hit.material.base_color / PI;
            let cache_normal = cell_key_normal(ray_hit.geometric_world_normal, ray_hit.triangle_world_normal);
            var cache_irradiance = vec3(0.0);
@if(GLASS_REFLECTION_ONE_CELL) {
            cache_irradiance = query_world_cache(ray_hit.world_position, cache_normal, view.world_position, ray.t, WORLD_CACHE_CELL_LIFETIME, rng);
}
@if(!(GLASS_REFLECTION_ONE_CELL)) {
            if pane_reflection {
                cache_irradiance = query_world_cache_spread(ray_hit.world_position, cache_normal, view.world_position, ray.t, WORLD_CACHE_CELL_LIFETIME, rng);
            } else {
                cache_irradiance = query_world_cache(ray_hit.world_position, cache_normal, view.world_position, ray.t, WORLD_CACHE_CELL_LIFETIME, rng);
            }
}
@if(CACHE_MISS_CONTINUE) {
            // (CACHE_MISS_CONTINUE with CACHE_MISS_SITES bit 2: a miss at a
            // rough hit's single cell read continued one bounce,
            // world_cache_estimate's continue_world_cache_miss; a pane's
            // reflection, read spread, is left as it is)
            if (CACHE_MISS_SITES & 2u) != 0u && !pane_reflection {
                world_cache_estimate_tile = pixel_id / 8u;
                cache_irradiance = continue_world_cache_miss(vec4(cache_irradiance, 0.0), ray_hit.world_position, cache_normal, 0.0, WORLD_CACHE_CELL_LIFETIME, rng).rgb;
            }
}
            radiance += throughput * diffuse_brdf * cache_irradiance;
            break;
        } else if !surface_perfect_mirror {
            // Sample direct lighting (NEE)
            let shadow_sample = sample_random_light_transmitted(ray_hit.world_position,
                ray_hit.world_normal, ray_hit.geometric_world_normal, rng);
            let direct_lighting = shadow_sample.light;
            let direct_lighting_brdf = evaluate_brdf(wo, direct_lighting.wi, ray_hit.world_normal, ray_hit.material);
            let mis_weight = nee_mis_weight(direct_lighting.solid_angle_pdf, direct_lighting.brdf_rays_can_hit, wo_tangent, direct_lighting.wi, ray_hit, TBN, shadow_sample.continuation_probability);
            radiance += throughput * mis_weight * direct_lighting.radiance * direct_lighting.inverse_pdf * direct_lighting_brdf;
        }

@if(RAY_MATERIAL_FOOTPRINTS) {
        cone = scatter_ray_cone(cone, ray_hit.normal_spread, ray_hit.material.roughness);
}
        // Sample new ray direction from the GGX BRDF for next bounce
        let glossy = sample_glossy_lobes(wo_tangent, ray_hit.material, rng);
        let wi_tangent = glossy.xyz;
        if ggx_vndf_sample_invalid(wi_tangent) { break; }
        wi = wi_tangent.x * T + wi_tangent.y * B + wi_tangent.z * N;
        ray_origin = ray_hit.world_position + (ray_hit.geometric_world_normal * ray_epsilon(ray_hit.world_position));

        // Update throughput for next bounce
        p_bounce = glossy.w;
        throughput *= evaluate_brdf(wo, wi, N, ray_hit.material);
        if ray_hit.material.roughness > MIRROR_ROUGHNESS_THRESHOLD {
            throughput /= p_bounce;
        }
        path_roughness += ray_hit.material.roughness;
        previous_scatter_position = ray_hit.world_position;
        delta_reflection = surface_perfect_mirror;
        analytic_owned = surface_perfect_mirror;
        i += 1u;

        // Russian roulette for early termination
        let p = luminance(throughput);
        if rand_f(rng) > p { break; }
        throughput /= p;
    }

    return radiance;
}

fn emissive_mis_weight(i: u32, initial_roughness: f32, p_bounce: f32, ray_hit: ResolvedRayHitFull, previous_position: vec3<f32>) -> f32 {
    if i != 0u {
        let p_light = random_emissive_light_solid_angle_pdf(ray_hit, previous_position);
        return power_heuristic(p_bounce, p_light);
    } else {
        // The first bounce gets MIS weight 0.0 or 1.0 depending on if ReSTIR DI shaded using the specular lobe or not
        if initial_roughness <= SPECULAR_GI_FOR_DI_ROUGHNESS_THRESHOLD {
            return 1.0;
        }
        // Above it, shared with ReSTIR DI by the power heuristic, as the
        // later bounces are, DI taking the rest (restir_di's
        // glossy_light_weight). (SOLARIK_SHADER_DEFS=DI_GLOSSY_UNSHARED: 0,
        // DI's whole, as before; DI_GLOSSY_RAY_ONLY, a diagnostic: 1 for a
        // light DI could have picked, whose share DI then leaves.)
@if(DI_GLOSSY_UNSHARED) {
        return 0.0;
}
@if((!(DI_GLOSSY_UNSHARED))) {
        let p_light = random_emissive_light_solid_angle_pdf(ray_hit, previous_position);
@if(DI_GLOSSY_RAY_ONLY) {
        if p_light > 0.0 { return 1.0; }
}
        return power_heuristic(p_bounce, p_light);
}
    }
}

fn nee_mis_weight(p_light: f32, brdf_rays_can_hit: bool, wo_tangent: vec3<f32>, wi: vec3<f32>, ray_hit: ResolvedRayHitFull, TBN: mat3x3<f32>, continuation_probability: f32) -> f32 {
    if !brdf_rays_can_hit {
        return 1.0;
    }

    let T = TBN[0];
    let B = TBN[1];
    let N = TBN[2];
    let wi_tangent = vec3(dot(wi, T), dot(wi, B), dot(wi, N));

    let p_bounce = ggx_vndf_pdf(wo_tangent, wi_tangent, ray_hit.material.roughness);
    return power_heuristic(p_light, p_bounce * continuation_probability);
}

// https://en.wikipedia.org/wiki/Householder_transformation
@if((DLSS_RR_GUIDE_BUFFERS))
fn reflection_matrix(plane_normal: vec3f) -> mat3x3<f32> {
    // N times Nᵀ.
    let n_nt = mat3x3<f32>(
        plane_normal * plane_normal.x,
        plane_normal * plane_normal.y,
        plane_normal * plane_normal.z,
    );
    let identity_matrix = mat3x3<f32>(1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0);
    return identity_matrix - n_nt * 2.0;
}

@if((DLSS_RR_GUIDE_BUFFERS))
fn replace_primary_surface(pixel_id: vec2<u32>, ray_hit: ResolvedRayHitFull, mirror_rotations: mat3x3<f32>, primary_surface_world_position: vec3<f32>) {
    // Simplification: Apply all rotations in the chain around the first mirror, rather than applying each rotation around its respective mirror
    let virtual_position = (mirror_rotations * (ray_hit.world_position - primary_surface_world_position)) + primary_surface_world_position;
    let virtual_previous_frame_position = (mirror_rotations * (ray_hit.previous_frame_world_position - primary_surface_world_position)) + primary_surface_world_position;
    let specular_motion_vector = calculate_motion_vector(virtual_position, virtual_previous_frame_position);

    let F0 = calculate_F0(ray_hit.material.base_color, ray_hit.material.metallic, vec3(ray_hit.material.reflectance));
    let wo = normalize(view.world_position - virtual_position);
    let virtual_normal = normalize(mirror_rotations * ray_hit.world_normal);

    textureStore(specular_motion_vectors, pixel_id, vec4(specular_motion_vector, vec2(0.0)));
    textureStore(diffuse_albedo, pixel_id, vec4(calculate_diffuse_color(ray_hit.material.base_color, ray_hit.material.metallic, 0.0, 0.0), 0.0));
    textureStore(specular_albedo, pixel_id, vec4(env_brdf_approx2(F0, ray_hit.material.roughness, virtual_normal, wo), 0.0));
    textureStore(normal_roughness, pixel_id, vec4(virtual_normal, ray_hit.material.perceptual_roughness));
}

@if((DLSS_RR_GUIDE_BUFFERS))
fn calculate_motion_vector(world_position: vec3<f32>, previous_world_position: vec3<f32>) -> vec2<f32> {
    let clip_position_t = view.unjittered_clip_from_world * vec4(world_position, 1.0);
    let clip_position = clip_position_t.xy / clip_position_t.w;
    let previous_clip_position_t = previous_view.clip_from_world * vec4(previous_world_position, 1.0);
    let previous_clip_position = previous_clip_position_t.xy / previous_clip_position_t.w;
    // These motion vectors are used as offsets to UV positions and are stored
    // in the range -1,1 to allow offsetting from the one corner to the
    // diagonally-opposite corner in UV coordinates, in either direction.
    // A difference between diagonally-opposite corners of clip space is in the
    // range -2,2, so this needs to be scaled by 0.5. And the V direction goes
    // down where clip space y goes up, so y needs to be flipped.
    return (clip_position - previous_clip_position) * vec2(0.5, -0.5);
}
