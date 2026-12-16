import bevy_solarik::realtime::tuning::CACHE_HISTORY_CLAMP;
import bevy_solarik::realtime::tuning::CACHE_DROP_DETECT;
import bevy_solarik::realtime::tuning::CACHE_DROP_THRESHOLD;
import bevy_solarik::realtime::tuning::CACHE_DROP_FLOOR;
@if((CACHE_FIRST_LIGHT)) import bevy_solarik::realtime::tuning::DI_COLD_CELL_SAMPLES;
import bevy_solarik::filtered_canopy_scene::forest_set_seed;
import bevy_solarik::scene::scene_hit::scene_hit_is_miss;
@if((RAY_MATERIAL_FOOTPRINTS)) import bevy_solarik::scene::raytracing_scene_bindings::primary_ray_cone;
@if((RAY_MATERIAL_FOOTPRINTS)) import bevy_solarik::scene::raytracing_scene_bindings::advance_ray_cone;
@if((RAY_MATERIAL_FOOTPRINTS)) import bevy_solarik::scene::raytracing_scene_bindings::resolve_ray_hit_filtered;
import bevy_core_pipeline::tonemapping::tonemapping_luminance as luminance;
import bevy_pbr::render::utils::sample_cosine_hemisphere;
import bevy_render::maths::PI;
import bevy_solarik::scene::sampling::calculate_resolved_light_contribution;
import bevy_solarik::scene::sampling::resolve_light_sample;
import bevy_solarik::scene::sampling::LightSample;
import bevy_solarik::scene::sampling::is_finite_f32;
import bevy_solarik::scene::raytracing_scene_bindings::light_sources;
import bevy_solarik::scene::raytracing_scene_bindings::directional_lights;
import bevy_solarik::scene::raytracing_scene_bindings::has_sun;
import bevy_pbr::render::utils::rand_u;
import bevy_solarik::scene::sampling::trace_hit_light_transmission_with_support;
import bevy_solarik::scene::raytracing_scene_bindings::HIT_RAY_T_MIN;
import bevy_solarik::scene::sampling::trace_shadow_transmission_impl;
import bevy_solarik::scene::raytracing_scene_bindings::trace_ray;
import bevy_solarik::scene::raytracing_scene_bindings::resolve_ray_hit_full;
import bevy_solarik::scene::raytracing_scene_bindings::sample_sky;
import bevy_solarik::scene::raytracing_scene_bindings::RAY_T_MIN;
import bevy_solarik::scene::raytracing_scene_bindings::ray_epsilon;
import bevy_solarik::scene::raytracing_scene_bindings::ray_max_distance;
import bevy_solarik::realtime::world_cache_priority::selected_world_cache_cell_count;
import bevy_solarik::realtime::world_cache_priority::PRIORITY_UPDATED_COUNT;
import bevy_solarik::realtime::world_cache_query::WORLD_CACHE_MAX_TEMPORAL_SAMPLES;
import bevy_solarik::realtime::world_cache_query::WORLD_CACHE_DIRECT_LIGHT_SAMPLES_PER_UPDATE;
import bevy_solarik::realtime::world_cache_query::WORLD_CACHE_HISTORY_FRAMES;
import bevy_solarik::realtime::world_cache_query::WORLD_CACHE_MAX_GI_RAY_DISTANCE;
import bevy_solarik::realtime::world_cache_query::WORLD_CACHE_CELL_UPDATES_SOFT_CAP;
import bevy_solarik::realtime::world_cache_query::query_two_sided_world_cache_with_support;
import bevy_solarik::realtime::world_cache_query::cell_key_normal;
import bevy_solarik::realtime::realtime_bindings::world_cache_light_slots;
import bevy_solarik::realtime::world_cache_query::WORLD_CACHE_NO_LIGHT;
import bevy_solarik::realtime::world_cache_query::WORLD_CACHE_SLOT_FADE;
import bevy_solarik::realtime::world_cache_query::world_cache_slot;
import bevy_solarik::realtime::world_cache_query::world_cache_slot_light;
import bevy_solarik::realtime::world_cache_query::world_cache_slot_weight;
import bevy_solarik::realtime::world_cache_query::world_cache_slot_probabilities;
import bevy_solarik::realtime::world_cache_query::world_cache_slots_found;
import bevy_solarik::realtime::light_ris::sample_random_light_ris;
import bevy_solarik::realtime::realtime_bindings::view;
import bevy_solarik::realtime::realtime_bindings::constants;
import bevy_solarik::realtime::realtime_bindings::world_cache_active_cells_count;
import bevy_solarik::realtime::realtime_bindings::world_cache_a;
import bevy_solarik::realtime::realtime_bindings::world_cache_b;
import bevy_solarik::realtime::realtime_bindings::world_cache_life;
import bevy_solarik::realtime::realtime_bindings::world_cache_geometry_data;
import bevy_solarik::realtime::realtime_bindings::world_cache_radiance;
import bevy_solarik::realtime::realtime_bindings::world_cache_luminance_deltas;
import bevy_solarik::realtime::realtime_bindings::world_cache_active_cells_new_radiance;
import bevy_solarik::realtime::world_cache_estimate::trace_cache_gi_bounce;
import bevy_solarik::realtime::world_cache_estimate::cache_gi_bounce_sample;
import bevy_solarik::realtime::world_cache_estimate::world_cache_sun_irradiance;
@if((CACHE_MISS_CONTINUE)) import bevy_solarik::realtime::world_cache_estimate::extend_cache_gi_ray;
@if((CACHE_MISS_CONTINUE)) import bevy_solarik::realtime::world_cache_estimate::world_cache_estimate_tile;

import bevy_solarik::scene::raytracing_scene_bindings::near_rays_mark_away;

enable wgpu_ray_query;




@compute @workgroup_size(64, 1, 1)
fn sample_di(@builtin(workgroup_id) workgroup_id: vec3<u32>, @builtin(global_invocation_id) active_cell_id: vec3<u32>) {
    if active_cell_id.x >= selected_world_cache_cell_count() { return; }

    let cell_index = world_cache_a[active_cell_id.x];
    let geometry_data = world_cache_geometry_data[cell_index];
    var rng = cell_index + constants.frame_index;
    forest_set_seed(vec2u(cell_index,constants.frame_index^0x4173bda1u));
    // (a cell is a world surface: its rays see the first-person body
    // however near the camera it is, as the pixels' do, near_rays_cull;
    // SOLARIK_SHADER_DEFS=NEAR_RAYS_CELLS_BY_DISTANCE, a diagnostic: the
    // distance rule alone for the cells)
@if((!(NEAR_RAYS_CELLS_BY_DISTANCE))) {
    near_rays_mark_away();
}

    // Several shadow-tested lights an update, each from a tile of its own: a
    // cell's single light sample (one of the level's hundreds of emitters)
    // was noisy enough to set the whole cache, which feeds itself, drifting.
    // (each light found in sight goes in the cell's slots by how much it
    // lights the cell, world_cache_slots_found; the search draws candidates
    // from them too, as ReSTIR DI does: the lights that reach this place)
    var new_radiance = vec4(0.0);
    let found_slots = world_cache_light_slots[cell_index];
    let slot_probabilities = world_cache_slot_probabilities(found_slots);
    var light_slots = found_slots;
    for (var j = 0u; j < 4u; j++) {
        if world_cache_slot_light(light_slots[j]) != WORLD_CACHE_NO_LIGHT {
            light_slots[j] = world_cache_slot(light_slots[j], world_cache_slot_weight(light_slots[j]) * WORLD_CACHE_SLOT_FADE);
        }
    }
    for (var i = 0u; i < WORLD_CACHE_DIRECT_LIGHT_SAMPLES_PER_UPDATE; i++) {
        var seen_light = WORLD_CACHE_NO_LIGHT;
        var seen_weight = 0.0;
        let sample = sample_random_light_ris(geometry_data.world_position, geometry_data.world_normal, workgroup_id.xy + vec2(0u, i * 7919u), found_slots, slot_probabilities, &rng, &seen_light, &seen_weight);
        new_radiance = vec4(new_radiance.rgb + sample.rgb, max(new_radiance.w, sample.w));
        if seen_light != WORLD_CACHE_NO_LIGHT {
            light_slots = world_cache_slots_found(light_slots, seen_light, seen_weight);
        }
    }
    world_cache_light_slots[cell_index] = light_slots;
@if(CACHE_FIRST_LIGHT) {
    // A young cell that finds its first light drops the samples it took
    // before, its blend this update replacing them: searching the whole
    // level's tiles blind it found little, and those dark samples stayed in
    // its mean (1/n of each) for some updates, the cache, and every bounce
    // read from it, coming back slowly after a reset (a small part of it at
    // a10's escape pod: 2 to 3 points of the blotch measure over the first
    // frames). Not a warm start's count, which is not a whole number.
    // (restir_di's DI_SEED_CELLS does the same for the slots it gives a
    // cell. On the frames reset bit 4 says: node.rs, cold_cells)
    let samples = world_cache_radiance[cell_index].a;
    if (constants.reset & 16u) != 0u
        && all(found_slots == vec4(WORLD_CACHE_NO_LIGHT)) && any(light_slots != vec4(WORLD_CACHE_NO_LIGHT))
        && samples < f32(DI_COLD_CELL_SAMPLES) && fract(samples) == 0.0 {
        world_cache_radiance[cell_index].a = 0.0;
    }
}
    new_radiance = vec4(new_radiance.rgb / f32(WORLD_CACHE_DIRECT_LIGHT_SAMPLES_PER_UPDATE), new_radiance.w);
    // The sun by itself, one shadow-tested sample an update (the tiles hold
    // none, presample_light_tiles: indoors, behind the hull, the sun's
    // fixed share of them took half the candidates and lit nothing;
    // world_cache_estimate's world_cache_sun_irradiance, which
    // CACHE_MISS_CONTINUE's estimate shares)
    if has_sun() {
        new_radiance = vec4(new_radiance.rgb + world_cache_sun_irradiance(geometry_data.world_position, geometry_data.world_normal, &rng), new_radiance.w);
    }

    world_cache_active_cells_new_radiance[active_cell_id.x] = new_radiance;
}

@compute @workgroup_size(64, 1, 1)
fn sample_gi(@builtin(workgroup_id) workgroup_id: vec3<u32>, @builtin(global_invocation_id) active_cell_id: vec3<u32>) {
    if active_cell_id.x >= selected_world_cache_cell_count() { return; }

    let cell_index = world_cache_a[active_cell_id.x];
    let geometry_data = world_cache_geometry_data[cell_index];
    var rng = cell_index + constants.frame_index;
    forest_set_seed(vec2u(cell_index,constants.frame_index^0x79b4da17u));
    // (as sample_di's)
@if((!(NEAR_RAYS_CELLS_BY_DISTANCE))) {
    near_rays_mark_away();
}

@if(CACHE_MISS_CONTINUE) {
    // (the light tile the GI ray's estimate draws its light sample from, if
    // it makes one: the workgroup's, a tile past sample_di's four)
    world_cache_estimate_tile = workgroup_id.xy + vec2(0u, WORLD_CACHE_DIRECT_LIGHT_SAMPLES_PER_UPDATE * 7919u);
}
    var pending = world_cache_active_cells_new_radiance[active_cell_id.x];
    var rays = 1u;
@if(CACHE_SHADE_SECOND_RAY) {
    // A cell whose direct sample found nothing this update (the sun behind
    // the canyon wall, no emitter in reach) is lit by what its bounce ray
    // finds alone, sky above all, and one cosine ray an update of a half
    // hidden sky is a noisy estimate of it: such a cell traces two and takes
    // their mean (docs/boiling-plan.md, Phase 4; the cost is a ray on the
    // cells in shade only).
    if all(pending.rgb == vec3(0.0)) { rays = 2u; }
}
    for (var i = 0u; i < rays; i++) {
        let sample = sample_gi_ray(cell_index, geometry_data.world_position, geometry_data.world_normal, &rng);
        pending = vec4(pending.rgb + sample.rgb / f32(rays), max(pending.w, sample.w));
    }
    world_cache_active_cells_new_radiance[active_cell_id.x] = pending;
}

// One cosine-weighted bounce ray from a cell: its radiance (sky or the cache
// at the hit, through any thin panes) and the support distance it saw. (The
// ray traced and resolved by world_cache_estimate's trace_cache_gi_bounce,
// which CACHE_MISS_CONTINUE's estimate shares.)
fn sample_gi_ray(cell_index: u32, world_position: vec3<f32>, world_normal: vec3<f32>, rng: ptr<function, u32>) -> vec4<f32> {
    let bounce = trace_cache_gi_bounce(world_position, world_normal, rng);
    if !bounce.reads_cache {
        return bounce.sample;
    }
    let cell_life = atomicLoad(&world_cache_life[cell_index]);
    var radiance = query_two_sided_world_cache_with_support(bounce.hit_position, bounce.hit_key_normal, bounce.hit_diffuse_transmission, view.world_position, bounce.ray_t, cell_life, rng);
@if(CACHE_MISS_CONTINUE) {
    // (CACHE_MISS_CONTINUE with CACHE_MISS_SITES bit 4: a miss at the hit
    // continued one bounce, world_cache_estimate's extend_cache_gi_ray)
    radiance = extend_cache_gi_ray(radiance, bounce, cell_life, rng);
}
    return cache_gi_bounce_sample(bounce, radiance);
}

@compute @workgroup_size(64, 1, 1)
fn blend_new_samples(@builtin(global_invocation_id) active_cell_id: vec3<u32>) {
    let selected_count = selected_world_cache_cell_count();
    if active_cell_id.x >= selected_count { return; }

    let cell_index = world_cache_a[active_cell_id.x];

    let old_radiance = world_cache_radiance[cell_index];
    let pending = world_cache_active_cells_new_radiance[active_cell_id.x];
    let new_radiance = pending.rgb;
    let luminance_delta = world_cache_luminance_deltas[cell_index];

    // https://bsky.app/profile/gboisse.bsky.social/post/3m5blga3ftk2a
    var sample_count = min(old_radiance.a + 1.0, WORLD_CACHE_MAX_TEMPORAL_SAMPLES);
    let update_probability = min(1.0, f32(WORLD_CACHE_CELL_UPDATES_SOFT_CAP) / f32(world_cache_active_cells_count));
    let history = cache_history_length(sample_count, luminance(old_radiance.rgb), luminance(new_radiance), luminance_delta, update_probability);
    var blend_amount = 1.0 / history;
    // (the history the blend used is the history kept: a cell that followed
    // a change, a grenade's flash, keeps a short one, and lets the flash go
    // as fast as it took it; with the count climbing regardless, the flash
    // sat in a 32-sample history and left over a second: the change
    // detector's delta is smoothed and was slow to see the drop)
    if CACHE_HISTORY_CLAMP != 0u {
        // (never below the floor: a cell rebuilding from one sample boiled)
        sample_count = min(sample_count, max(history, f32(CACHE_DROP_FLOOR)));
    }
    if (constants.reset & 1u) != 0u {
        blend_amount = 1.0;
    }

    let blended_radiance = mix(old_radiance.rgb, new_radiance, blend_amount);
    let blended_luminance_delta = select(mix(luminance_delta, luminance(blended_radiance) - luminance(old_radiance.rgb), 1.0 / 8.0), 0.0, (constants.reset & 1u) != 0u);

    // Exponential history retains old contributions unless fully replaced.
    // Round support outward; nonfinite support deliberately fails local reuse.
    // (A non-finite new radiance is an update that didn't happen: blended, it
    // stays in the cell for good, and the cache's rays spread it to every
    // cell; b40's shaft went black so. The count of updated cells below still
    // counts it.)
    let finite = is_finite_f32(new_radiance.r) && is_finite_f32(new_radiance.g) && is_finite_f32(new_radiance.b);
    if finite {
        let new_support = pending.w * 1.00001 + 0.01;
        let old_support = world_cache_geometry_data[cell_index].support_radius;
        world_cache_geometry_data[cell_index].support_radius = select(
            max(old_support, new_support), new_support, blend_amount == 1.0);
        world_cache_radiance[cell_index] = vec4(blended_radiance, sample_count);
        world_cache_luminance_deltas[cell_index] = blended_luminance_delta;
        world_cache_geometry_data[cell_index].last_traced_frame = constants.render_frame;
    }
    if active_cell_id.x % 64u == 0u {
        atomicAdd(&world_cache_b[PRIORITY_UPDATED_COUNT], min(64u, selected_count - active_cell_id.x));
    }
}

// Convert the history horizon from rendered frames to successful cell updates.
// Otherwise the update budget silently stretches history as the cache grows.
fn cache_history_length(sample_count: f32, old_luminance: f32, new_luminance: f32, luminance_delta: f32, update_probability: f32) -> f32 {
    // The history shortens as the cell's light changes: in proportion to the
    // change (an eighth root made every single-sample update's noise read as
    // a change, keeping a few samples where 32 were meant).
    let alpha = abs(luminance_delta) / max(old_luminance, 0.001);
    var max_sample_count = mix(WORLD_CACHE_MAX_TEMPORAL_SAMPLES, 1.0, saturate(alpha));
    if CACHE_DROP_DETECT != 0u {
        // (a drop seen the update it comes: the smoothed delta takes updates
        // to see a flash end, and the cell held the flash meanwhile, for
        // seconds in a closed room. Only a drop past the threshold counts,
        // a bolt passing or a sample's dip not at all, and what it leaves
        // is the floor at most: cut to a sample by every passing light, a
        // hallway after a firefight boiled)
        let threshold = f32(CACHE_DROP_THRESHOLD) / 100.0;
        let drop = max(old_luminance - new_luminance, 0.0) / max(old_luminance, 0.001);
        let past = saturate((drop - threshold) / max(1.0 - threshold, 0.01));
        max_sample_count = min(max_sample_count, mix(WORLD_CACHE_MAX_TEMPORAL_SAMPLES, f32(CACHE_DROP_FLOOR), past));
    }
    // (and at most WORLD_CACHE_HISTORY_FRAMES frames' updates: at 16, a big
    // cache, a cell updated one frame in four, kept four samples)
    let frame_limited_samples = max(1.0, WORLD_CACHE_HISTORY_FRAMES * clamp(update_probability, 0.0, 1.0));
    return max(1.0, min(sample_count, min(max_sample_count, frame_limited_samples)));
}
