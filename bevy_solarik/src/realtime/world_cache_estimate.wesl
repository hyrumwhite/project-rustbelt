import bevy_solarik::scene::scene_hit::scene_hit_is_miss;
@if((RAY_MATERIAL_FOOTPRINTS)) import bevy_solarik::scene::raytracing_scene_bindings::primary_ray_cone;
@if((RAY_MATERIAL_FOOTPRINTS)) import bevy_solarik::scene::raytracing_scene_bindings::resolve_ray_hit_filtered;
import bevy_pbr::render::utils::sample_cosine_hemisphere;
import bevy_pbr::render::utils::rand_u;
import bevy_render::maths::PI;
import bevy_solarik::scene::sampling::calculate_resolved_light_contribution;
import bevy_solarik::scene::sampling::resolve_light_sample;
import bevy_solarik::scene::sampling::LightSample;
import bevy_solarik::scene::sampling::trace_hit_light_transmission_with_support;
import bevy_solarik::scene::sampling::trace_shadow_transmission_impl;
import bevy_solarik::scene::raytracing_scene_bindings::light_sources;
import bevy_solarik::scene::raytracing_scene_bindings::directional_lights;
@if((CACHE_MISS_CONTINUE)) import bevy_solarik::scene::raytracing_scene_bindings::has_sun;
import bevy_solarik::scene::raytracing_scene_bindings::HIT_RAY_T_MIN;
import bevy_solarik::scene::raytracing_scene_bindings::trace_ray;
import bevy_solarik::scene::raytracing_scene_bindings::resolve_ray_hit_full;
import bevy_solarik::scene::raytracing_scene_bindings::sample_sky;
import bevy_solarik::scene::raytracing_scene_bindings::ray_epsilon;
import bevy_solarik::scene::raytracing_scene_bindings::ray_max_distance;
import bevy_solarik::realtime::world_cache_query::WORLD_CACHE_MAX_GI_RAY_DISTANCE;
import bevy_solarik::realtime::world_cache_query::cell_key_normal;
@if((CACHE_MISS_CONTINUE)) import bevy_solarik::realtime::world_cache_query::query_two_sided_world_cache_with_support;
@if((CACHE_MISS_CONTINUE)) import bevy_solarik::realtime::world_cache_query::world_cache_query_samples;
@if((CACHE_MISS_CONTINUE)) import bevy_solarik::realtime::world_cache_query::world_cache_query_cell;
@if((CACHE_MISS_CONTINUE)) import bevy_solarik::realtime::world_cache_query::world_cache_query_irradiance;
@if((CACHE_MISS_CONTINUE)) import bevy_solarik::realtime::world_cache_query::WORLD_CACHE_NO_LIGHT;
@if((CACHE_MISS_CONTINUE)) import bevy_solarik::realtime::world_cache_query::world_cache_slot_probabilities;
@if((CACHE_MISS_CONTINUE)) import bevy_solarik::realtime::realtime_bindings::world_cache_light_slots;
@if((CACHE_MISS_CONTINUE)) import bevy_solarik::realtime::light_ris::sample_random_light_ris;
@if((CACHE_MISS_CONTINUE)) import bevy_solarik::realtime::tuning::CACHE_MISS_SAMPLES;
@if((CACHE_MISS_CONTINUE)) import bevy_solarik::realtime::tuning::CACHE_MISS_SITES;
import bevy_solarik::realtime::realtime_bindings::view;

// The world cache's one-bounce path pieces shared by its update and, with
// CACHE_MISS_CONTINUE, by the passes that read it: the cache's bounce ray
// traced to its cache read (world_cache_update's sample_gi_ray), the sun's
// sample (its sample_di), and a one-sample path-traced estimate of a point's
// incident irradiance in the cache's units (estimate_point_irradiance), which
// the switch puts where the cache has nothing yet. The idea is NVIDIA SHaRC's,
// re-expressed for this cell-driven cache (docs/nrc-integration.md, "Plan B").
enable wgpu_ray_query;

// One cosine-weighted bounce ray from a surface point, traced and resolved up
// to its cache read: `sample` is the ray's sample as it stands (the sky's on a
// miss, black at a hit beyond WORLD_CACHE_MAX_GI_RAY_DISTANCE or one to be
// read; w the support distance it saw), and where `reads_cache` the hit to
// read the cache at (cache_gi_bounce_sample makes the sample from the read).
struct CacheGiBounce {
    sample: vec4<f32>,
    reads_cache: bool,
    hit_position: vec3<f32>,
    hit_key_normal: vec3<f32>,
    hit_diffuse_transmission: f32,
    // (the panes' transmission on the way times the hit's base colour)
    hit_weight: vec3<f32>,
    // (from the ray's start to the hit)
    hit_distance: f32,
    ray_t: f32,
}

fn trace_cache_gi_bounce(world_position: vec3<f32>, world_normal: vec3<f32>, rng: ptr<function, u32>) -> CacheGiBounce {
    var bounce = CacheGiBounce(vec4(0.0), false, vec3(0.0), vec3(0.0), 0.0, vec3(0.0), 0.0, 0.0);
    let ray_direction = sample_cosine_hemisphere(world_normal, rng);
    // Traced to the end of the world so that geometry beyond the GI ray
    // distance is not mistaken for sky; such far hits contribute nothing, as
    // upstream's shorter ray had them.
    let offset = ray_epsilon(world_position);
    let origin = world_position + world_normal * offset;
    let ray = trace_ray(origin, ray_direction, HIT_RAY_T_MIN, ray_max_distance(), RAY_FLAG_NONE);
    // trace_ray skips thin panes when finding the endpoint. Apply their energy
    // to this new cache sample once, excluding the endpoint itself (stopped
    // the hit's ray_epsilon short of it; the support, w, is the way from the
    // cell to the hit: the origin's offset and the ray's t)
    let margin = select(ray_epsilon(origin + ray_direction * ray.t), offset, scene_hit_is_miss(ray));
    let connection_distance = select(ray.t - margin, ray_max_distance(), scene_hit_is_miss(ray));
    bounce.sample = vec4(0.0, 0.0, 0.0, connection_distance + (margin + offset));
    let transmission = trace_shadow_transmission_impl(origin, ray_direction, connection_distance, false).rgb;
    if scene_hit_is_miss(ray) {
        // Escaped to the sky: cosine sampling turns radiance into irradiance
        // with a factor of pi, the same units the cached direct light is in.
        bounce.sample = vec4(transmission * PI * sample_sky(ray_direction), bounce.sample.w);
    } else if ray.t <= WORLD_CACHE_MAX_GI_RAY_DISTANCE {
@if(RAY_MATERIAL_FOOTPRINTS) {
        let cone = primary_ray_cone(view.clip_from_view, view.main_pass_viewport.zw, distance(world_position, view.world_position) + ray.t);
        let ray_hit = resolve_ray_hit_filtered(ray, ray_direction, cone);
}
@if(!(RAY_MATERIAL_FOOTPRINTS)) {
        let ray_hit = resolve_ray_hit_full(ray);
}
        bounce.reads_cache = true;
        bounce.hit_position = ray_hit.world_position;
        bounce.hit_key_normal = cell_key_normal(ray_hit.geometric_world_normal, ray_hit.triangle_world_normal);
        bounce.hit_diffuse_transmission = ray_hit.material.diffuse_transmission;
        bounce.hit_weight = transmission * ray_hit.material.base_color;
        bounce.hit_distance = distance(world_position, ray_hit.world_position);
        bounce.ray_t = ray.t;
    }
    return bounce;
}

// The bounce's sample from its cache read (`radiance`, the two-sided query's
// irradiance and support): the hit's albedo and the panes' transmission times
// the irradiance, the support out to the read's.
fn cache_gi_bounce_sample(bounce: CacheGiBounce, radiance: vec4<f32>) -> vec4<f32> {
    return vec4(bounce.hit_weight * radiance.rgb, max(bounce.sample.w, bounce.hit_distance + radiance.w));
}

// The sun by itself, one shadow-tested sample (sample_di's; the caller checks
// has_sun()): its irradiance at the point, black when it is behind the
// surface or in shadow.
fn world_cache_sun_irradiance(world_position: vec3<f32>, world_normal: vec3<f32>, rng: ptr<function, u32>) -> vec3<f32> {
    let light_id = directional_lights[0].light_source_index;
    let resolved = resolve_light_sample(LightSample(light_id << 16u, rand_u(rng)), light_sources[light_id]);
    let sun = calculate_resolved_light_contribution(resolved, world_position, world_normal);
    let contribution = sun.radiance * saturate(dot(sun.wi, world_normal)) * sun.inverse_pdf;
    if any(contribution > vec3(0.0)) {
        // (from HIT_RAY_T_MIN: a cell made at a wall's foot took the sun
        // through the floor, raytracing_scene_bindings' HIT_RAY_T_MIN)
        let shadow = trace_hit_light_transmission_with_support(world_position + (world_normal * ray_epsilon(world_position)), resolved.world_position);
        return contribution * shadow.energy.rgb;
    }
    return vec3(0.0);
}

// (CACHE_MISS_CONTINUE) The light tile key the estimate's light sample draws
// its tile by (sample_random_light_ris's workgroup id): set by each pass
// before it asks for an estimate (the cache update's workgroup with a tile
// past sample_di's four, a pixel pass's 8x8 tile).
@if(CACHE_MISS_CONTINUE) {
var<private> world_cache_estimate_tile: vec2<u32>;
}

// (CACHE_MISS_CONTINUE) A one-sample path-traced estimate of the incident
// irradiance at a surface point under `world_normal`, in the cache's units, w
// a support distance as sample_gi_ray's: one light sample by
// sample_random_light_ris (the slots of cell `cell` if it is one, else none: a
// cell's slots are what its own updates found in sight; one sample, so not
// divided as sample_di divides its four by four), the sun's sample as
// sample_di takes it, and one cosine bounce ray as sample_gi_ray's (the sky's
// on a miss, the panes' transmission, the hit's base colour times the cache
// there). That last read is a plain query, whatever it returns taken, black
// included: no continuation of its own. The light slots and the cells are
// left as they are, but the query makes or renews the hit's cell as any query
// does (the query side channel is the bounce's after this). `cell_lifetime`
// is that query's lifetime.
@if(CACHE_MISS_CONTINUE)
fn estimate_point_irradiance(world_position: vec3<f32>, world_normal: vec3<f32>, cell: i32, cell_lifetime: u32, rng: ptr<function, u32>) -> vec4<f32> {
    var slots = vec4(WORLD_CACHE_NO_LIGHT);
    if cell >= 0 {
        slots = world_cache_light_slots[u32(cell)];
    }
    let slot_probabilities = world_cache_slot_probabilities(slots);
    var seen_light = WORLD_CACHE_NO_LIGHT;
    var seen_weight = 0.0;
    var estimate = sample_random_light_ris(world_position, world_normal, world_cache_estimate_tile, slots, slot_probabilities, rng, &seen_light, &seen_weight);
    if has_sun() {
        estimate = vec4(estimate.rgb + world_cache_sun_irradiance(world_position, world_normal, rng), estimate.w);
    }
    let bounce = trace_cache_gi_bounce(world_position, world_normal, rng);
    var gi = bounce.sample;
    if bounce.reads_cache {
        let radiance = query_two_sided_world_cache_with_support(bounce.hit_position, bounce.hit_key_normal, bounce.hit_diffuse_transmission, view.world_position, bounce.ray_t, cell_lifetime, rng);
        gi = cache_gi_bounce_sample(bounce, radiance);
    }
    return vec4(estimate.rgb + gi.rgb, max(estimate.w, gi.w));
}

// (CACHE_MISS_CONTINUE) A two-sided query's result (`radiance`, from front
// and back sides weighted by the surface's diffuse transmission) with its
// front side's irradiance (`front`, as the cell held it) replaced by
// `estimate`; the back side's kept, the support the larger of the two.
@if(CACHE_MISS_CONTINUE)
fn world_cache_replace_front(radiance: vec4<f32>, front: vec3<f32>, front_weight: f32, estimate: vec4<f32>) -> vec4<f32> {
    if front_weight >= 1.0 {
        return vec4(estimate.rgb, max(radiance.w, estimate.w));
    }
    return vec4(radiance.rgb - front_weight * front + front_weight * estimate.rgb, max(radiance.w, estimate.w));
}

// (CACHE_MISS_CONTINUE) Whether the last query was a miss: no cell (-1), a
// cell just made or never updated (0), or one with fewer than
// CACHE_MISS_SAMPLES samples (4 takes in a warm-started birth too, its count
// just under 4).
@if(CACHE_MISS_CONTINUE)
fn world_cache_query_missed() -> bool {
    return world_cache_query_samples < max(f32(CACHE_MISS_SAMPLES), 1.0);
}

// (CACHE_MISS_CONTINUE) A query's result (`radiance`, rgb and support) where
// the query just made was a miss: its front side (the side under
// `world_normal`, weighted 1 - `diffuse_transmission`) replaced by
// estimate_point_irradiance at the point, the path continued one bounce
// where the cache has nothing yet; as it was otherwise. Call it straight
// after the query (it reads the query side channel). The estimate is not
// written into the cell.
@if(CACHE_MISS_CONTINUE)
fn continue_world_cache_miss(radiance: vec4<f32>, world_position: vec3<f32>, world_normal: vec3<f32>, diffuse_transmission: f32, cell_lifetime: u32, rng: ptr<function, u32>) -> vec4<f32> {
    let front_weight = 1.0 - diffuse_transmission;
    if !(front_weight > 0.0) || !world_cache_query_missed() {
        return radiance;
    }
    let front = world_cache_query_irradiance;
    let estimate = estimate_point_irradiance(world_position, world_normal, world_cache_query_cell, cell_lifetime, rng);
    return world_cache_replace_front(radiance, front, front_weight, estimate);
}

// (CACHE_MISS_CONTINUE with CACHE_MISS_SITES bit 4) The cache's own GI ray
// (sample_gi_ray) at its hit, after its query there (`radiance`): a miss
// continued as continue_world_cache_miss does, at the hit under its cell's
// key normal, the query's lifetime the ray's cell's.
@if(CACHE_MISS_CONTINUE)
fn extend_cache_gi_ray(radiance: vec4<f32>, bounce: CacheGiBounce, cell_lifetime: u32, rng: ptr<function, u32>) -> vec4<f32> {
    if (CACHE_MISS_SITES & 4u) == 0u {
        return radiance;
    }
    return continue_world_cache_miss(radiance, bounce.hit_position, bounce.hit_key_normal, bounce.hit_diffuse_transmission, cell_lifetime, rng);
}
