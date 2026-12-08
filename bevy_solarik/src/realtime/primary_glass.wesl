import bevy_solarik::filtered_canopy_scene::forest_set_seed;
import bevy_solarik::scene::scene_hit::scene_hit_is_miss;
import bevy_solarik::scene::raytracing_scene_bindings::scene_hit_material;
import bevy_solarik::scene::raytracing_scene_bindings::scene_hit_alpha;
import bevy_solarik::scene::raytracing_scene_bindings::primary_ray_cone;
import bevy_solarik::scene::raytracing_scene_bindings::advance_ray_cone;
import bevy_solarik::scene::raytracing_scene_bindings::resolve_ray_hit_filtered;
import bevy_solarik::scene::raytracing_scene_bindings::scene_hit_ripples;
import bevy_solarik::scene::thin_glass::thin_glass_weights;
import bevy_solarik::scene::thin_glass::offset_thin_glass_ray;
import bevy_solarik::realtime::gbuffer_utils::reconstruct_world_position;
import bevy_solarik::realtime::gbuffer_utils::ResolvedGPixel;
import bevy_solarik::scene::raytracing_scene_bindings::emitted_radiance;
import bevy_solarik::scene::raytracing_scene_bindings::trace_glass_ray;
import bevy_solarik::scene::raytracing_scene_bindings::trace_kind_probe;
import bevy_solarik::scene::raytracing_scene_bindings::RAY_MASK_PANE_NEAR;
import bevy_solarik::scene::raytracing_scene_bindings::RAY_MASK_PANE;
import bevy_solarik::scene::raytracing_scene_bindings::materials;
import bevy_solarik::scene::raytracing_scene_bindings::material_ids;
import bevy_solarik::scene::raytracing_scene_bindings::MATERIAL_FLAG_ALPHA_BLEND;
import bevy_solarik::scene::raytracing_scene_bindings::MATERIAL_FLAG_DIFFUSE_BLEND;
import bevy_solarik::scene::raytracing_scene_bindings::MATERIAL_FLAG_REFRACT;
import bevy_solarik::scene::raytracing_scene_bindings::MATERIAL_FLAG_NEAREST_LAYER;
import bevy_solarik::scene::raytracing_scene_bindings::resolve_material_alpha;
import bevy_solarik::scene::raytracing_scene_bindings::load_vertices;
import bevy_solarik::scene::raytracing_scene_bindings::transform_positions;
import bevy_solarik::scene::raytracing_scene_bindings::ray_uv_width;
import bevy_solarik::scene::raytracing_scene_bindings::sample_texture_rgba_filtered;
import bevy_solarik::scene::raytracing_scene_bindings::geometry_ids;
import bevy_solarik::scene::raytracing_scene_bindings::transforms;
import bevy_solarik::scene::raytracing_scene_bindings::previous_frame_transforms;
import bevy_solarik::scene::raytracing_scene_bindings::TEXTURE_MAP_NONE;
import bevy_solarik::scene::raytracing_scene_bindings::MATERIAL_FLAG_GRIME;
import bevy_solarik::scene::scene_hit::scene_hit_is_triangle;
import bevy_solarik::scene::scene_hit::SceneHit;
import bevy_solarik::scene::raytracing_scene_bindings::resolve_ray_hit_full;
import bevy_solarik::scene::raytracing_scene_bindings::RAY_T_MIN;
import bevy_solarik::scene::raytracing_scene_bindings::ray_epsilon;
import bevy_solarik::scene::raytracing_scene_bindings::surface_ray_epsilon;
import bevy_solarik::scene::raytracing_scene_bindings::ray_max_distance;
import bevy_solarik::scene::raytracing_scene_bindings::sky_light;
import bevy_solarik::scene::ray_fog::fog_ray_segment;
import bevy_solarik::scene::ray_fog::ray_fog_active;
import bevy_solarik::realtime::specular_gi::trace_glossy_path;
import bevy_solarik::realtime::surface_path::shade_surface_path;
import bevy_solarik::realtime::world_cache_query::query_world_cache;
import bevy_solarik::realtime::world_cache_query::query_world_cache_spread;
import bevy_solarik::realtime::world_cache_query::WORLD_CACHE_CELL_LIFETIME;
import bevy_solarik::realtime::realtime_bindings::view_output;
import bevy_solarik::realtime::realtime_bindings::depth_buffer;
import bevy_solarik::realtime::realtime_bindings::view;
import bevy_solarik::realtime::realtime_bindings::constants;
import bevy_solarik::realtime::realtime_bindings::primary_background;
import bevy_solarik::scene::sampling::is_finite_f32;
@if((DLSS_RR_GUIDE_BUFFERS)) import bevy_solarik::realtime::resolve_dlss_rr_textures::resolve_pane_guides;
import bevy_pbr::render::utils::rand_f;
import bevy_render::maths::PI;

enable wgpu_ray_query;

// One reflected path a pixel, however many panes it crosses: each pane
// offers its reflection (`offer_reflection`), one is kept by weighted
// reservoir sampling, and its path stands for them all, weighted by their
// sum over its own share. Unbiased; panes that reflect alike (a slab's two
// faces, stacked sheets) give almost the same path, so almost no noise. On
// a10's bridge monitor (two sheets across the screen) the pass took 8.2 ms
// with a path for every pane, 6.5 ms with one.
var<private> reflection_sum: f32;
var<private> reflection_luminance: f32;
var<private> reflection_weight: vec3f;
var<private> reflection_surface: ResolvedGPixel;
var<private> reflection_distance: f32;
var<private> reflection_wi: vec3f;

// (the first offer is always kept, the random number still drawn: rand_f
// at or over 1, one call in two million, failed the test where the sum is
// the offer's own, nothing was chosen and the entry traced a zeroed surface
// and weighted it 0 times infinity, one NaN pixel, which DLSS Ray
// Reconstruction's history spread into a black region that grew with
// movement until it covered the view; seen 13 November 2026 with the first
// person camouflaged on a50. The entry traces only a chosen reflection and
// guards its store. SOLARIK_SHADER_DEFS=GLASS_UNGUARDED the old, all three;
// RAND_F_UNBOUNDED the old rand_f, bevy_pbr's utils.wesl)
fn offer_reflection(weight: vec3f, surface: ResolvedGPixel, distance: f32, wi: vec3f, rng: ptr<function, u32>) {
    let luminance = dot(weight, vec3(0.2126, 0.7152, 0.0722));
    if luminance <= 0.0 { return; }
    reflection_sum += luminance;
@if(GLASS_UNGUARDED) {
    let chosen = rand_f(rng) * reflection_sum < luminance;
}
@if(!(GLASS_UNGUARDED)) {
    let chosen = rand_f(rng) * reflection_sum < luminance || reflection_luminance <= 0.0;
}
    if chosen {
        reflection_luminance = luminance;
        reflection_weight = weight;
        reflection_surface = surface;
        reflection_distance = distance;
        reflection_wi = wi;
    }
}




@compute @workgroup_size(8, 8, 1)
fn primary_glass(@builtin(global_invocation_id) id: vec3<u32>) {
    if any(id.xy >= vec2u(view.main_pass_viewport.zw)) { return; }
    let origin = reconstruct_world_position(id.xy, 1.0, view.main_pass_viewport.zw, view.world_from_clip);
    let along_ray = reconstruct_world_position(id.xy, 0.5, view.main_pass_viewport.zw, view.world_from_clip);
    let direction = normalize(along_ray - origin);
    let depth = textureLoad(depth_buffer, id.xy, 0);
    var distance = ray_max_distance();
    // (where the background is a surface, w 1; the sky, 0)
    var background_point = vec4(0.0);
    if depth > 0.0 {
        let background_position = reconstruct_world_position(id.xy, depth, view.main_pass_viewport.zw, view.world_from_clip);
        // (short of the depth's surface by surface_ray_epsilon, without the
        // raster's share, whose normal this pass doesn't decode; the
        // background met short of its depth is caught below,
        // HIDDEN_SURFACE_TOLERANCE)
        distance = max(0.0, dot(background_position - origin, direction) - surface_ray_epsilon(background_position, view.world_position, 0.0));
        background_point = vec4(background_position, 1.0);
    }
    var rng = id.x + id.y * u32(view.main_pass_viewport.z) + constants.frame_index;
    forest_set_seed(vec2u(id.x+id.y*u32(view.main_pass_viewport.z),constants.frame_index^0x71478d15u));
    let background = textureLoad(view_output, id.xy);
    reflection_sum = 0.0;
    reflection_luminance = 0.0;
    var radiance = composite_primary_glass(id.xy, origin, direction, distance, background.rgb / view.exposure, background_point, &rng);
    // (diagnostic, SOLARIK_SHADER_DEFS=PROBE_CHECK: every pixel traced in
    // full, and one where a pane was met although the probe misses painted
    // a magenta of 1000, white once tone mapped: there must be none.
    // PROBE_CHECK_WRONG with it probes among the foliage in the panes'
    // place, to see the check itself: every pane is then painted)
@if(PROBE_CHECK) {
@if(PROBE_CHECK_WRONG) {
    let probed = distance > RAY_T_MIN && trace_kind_probe(origin, direction, RAY_T_MIN, distance, true, 0x20u, 0x40u);
}
@if(!(PROBE_CHECK_WRONG)) {
    let probed = distance > RAY_T_MIN && trace_kind_probe(origin, direction, RAY_T_MIN, distance, true, RAY_MASK_PANE_NEAR, RAY_MASK_PANE);
}
    if radiance.a > 0.0 && !probed {
        radiance = vec4(vec3(1000.0, 0.0, 1000.0) / view.exposure, radiance.a);
    }
}
    // (diagnostics, SOLARIK_SHADER_DEFS: GLASS_VIEW_REFLECTION the panes'
    // reflected light alone, as weighted; GLASS_VIEW_MIRROR the reflected
    // path's radiance unweighted, a mirror's; GLASS_NO_REFLECTION none)
    var reflection = vec3(0.0);
@if(!(GLASS_NO_REFLECTION)) {
@if(GLASS_UNGUARDED) {
    var reflection_chosen = reflection_sum > 0.0;
}
@if(!(GLASS_UNGUARDED)) {
    var reflection_chosen = reflection_sum > 0.0 && reflection_luminance > 0.0;
}
    // (SOLARIK_SHADER_DEFS=GLASS_NEAR_NO_REFLECTION, a diagnostic: none for
    // a first-person pane)
@if(GLASS_NEAR_NO_REFLECTION) {
    let near_rays = sky_light.near_rays;
    if near_rays.w > 0.0 && length(reflection_surface.world_position - near_rays.xyz) < near_rays.w { reflection_chosen = false; }
}
    if reflection_chosen {
        let reflected = trace_glossy_path(id.xy, reflection_surface, ray_epsilon(reflection_surface.world_position), reflection_distance, reflection_wi, 1.0, true, &rng);
        reflection = reflection_weight * (reflection_sum / reflection_luminance) * reflected;
@if(GLASS_VIEW_MIRROR) {
        reflection = reflected;
}
    }
}
@if(GLASS_VIEW_REFLECTION || GLASS_VIEW_MIRROR) {
    radiance = vec4(reflection, radiance.a);
}
@if(!(GLASS_VIEW_REFLECTION || GLASS_VIEW_MIRROR)) {
    radiance = vec4(radiance.rgb + reflection, radiance.a);
}
    // (no non-finite value into the picture: the pixel as it came, else
    // black; see offer_reflection)
@if(!(GLASS_UNGUARDED)) {
    if !(is_finite_f32(radiance.r) && is_finite_f32(radiance.g) && is_finite_f32(radiance.b)) {
        let incoming = background.rgb / view.exposure;
        if is_finite_f32(incoming.r) && is_finite_f32(incoming.g) && is_finite_f32(incoming.b) {
            radiance = vec4(incoming, radiance.a);
        } else {
            radiance = vec4(vec3(0.0), radiance.a);
        }
    }
}
    textureStore(view_output, id.xy, vec4(radiance.rgb * view.exposure, background.a));
@if(DLSS_RR_GUIDE_BUFFERS) {
    if radiance.a > 0.0 { resolve_pane_guides(id.xy); }
}
}

// How near the background surface (a fraction of its distance) a surface the
// rays meet is taken for it.
const HIDDEN_SURFACE_TOLERANCE = 0.02;

// Front-to-back camera panes split both lobes deterministically. Reflected
// paths retain the existing bounded glossy estimator; transmission reuses
// the already shaded opaque/sky pixel. Inputs and output are scene radiance.
fn composite_primary_glass(pixel_id: vec2u, initial_origin: vec3f, direction: vec3f, max_distance: f32, unbent_background: vec3f, background_point: vec4f, rng: ptr<function, u32>) -> vec4f {
    var origin = initial_origin;
    // (the first pane, where it is within the near rays' reach of the camera
    // (SolarikNearRays: a first-person weapon's), w 1)
    var near_pane = vec4(0.0);
    var background = unbent_background;
    var refracted = false;
    // (the ray's width: the panes' texture filtering with footprints, and
    // always a water pane's ripples' level of detail)
    var cone = primary_ray_cone(view.clip_from_view, view.main_pass_viewport.zw, distance(initial_origin, view.world_position));
    var transmission = vec3(1.0);
    var radiance = vec3(0.0);
    var has_glass = 0.0;
    // (whether the ray has met a pane marked to show its nearest layer
    // alone: an actively camouflaged first-person weapon and arms, glass of
    // many closed parts, whose inner parts, far faces and the hands inside
    // the grip each added a reflection, layer over layer; its later layers
    // are passed through as if absent, other panes behind it composite as
    // before. SOLARIK_SHADER_DEFS=CAMOUFLAGE_ALL_LAYERS the old, every
    // layer)
    var nearest_layer_met = false;
    // (a ray that meets no pane before the background, most of the picture,
    // is answered by a probe among the panes' instances alone,
    // trace_kind_probe, in place of a trace of the whole scene: every way
    // out of the loop before a pane returns the background as it came with
    // alpha 0, and a pane is met only by a committed hit on an instance of a
    // pane's material, over the same range and seen as the probe sees it.
    // SOLARIK_SHADER_DEFS=GLASS_UNPROBED the old, the full trace for every
    // pixel)
@if(!(GLASS_UNPROBED || PROBE_CHECK)) {
    let first_remaining = max_distance - dot(origin - initial_origin, direction);
    if first_remaining > RAY_T_MIN && !trace_kind_probe(origin, direction, RAY_T_MIN, first_remaining, true, RAY_MASK_PANE_NEAR, RAY_MASK_PANE) {
        return vec4(radiance + transmission * behind_near_pane(background, near_pane, background_point), has_glass);
    }
}
    for (var i = 0u; i <= 32u; i += 1u) {
        let remaining = max_distance - dot(origin - initial_origin, direction);
        if remaining <= RAY_T_MIN { return vec4(radiance + transmission * behind_near_pane(background, near_pane, background_point), has_glass); }
        let ray = trace_glass_ray(origin, direction, RAY_T_MIN, remaining);
        if scene_hit_is_miss(ray) { return vec4(radiance + transmission * behind_near_pane(background, near_pane, background_point), has_glass); }
        let material = scene_hit_material(ray);
        cone = advance_ray_cone(cone, ray.t);
        if (material.flags & (MATERIAL_FLAG_ALPHA_BLEND | MATERIAL_FLAG_DIFFUSE_BLEND)) == 0u {
            // Raster depth bounds this query. An earlier opaque hit was omitted
            // by raster (e.g. a building's back-facing wall), so sky/background
            // cannot stand in for its radiance. Preserve nonglass pixels.
            if has_glass == 0.0 { return vec4(background, 0.0); }
            // (the background's surface itself, met short of its depth, the
            // depth buffer's and the rays' geometry apart: in stripes across
            // all a pane let through, each shaded by one noisy path, hatched
            // c10's tinted structures and cost a third of the pass)
            if background_point.w > 0.0 && distance(origin + direction * ray.t, background_point.xyz)
                <= HIDDEN_SURFACE_TOLERANCE * distance(background_point.xyz, initial_origin) {
                return vec4(radiance + transmission * behind_near_pane(background, near_pane, background_point), has_glass);
            }
@if(RAY_MATERIAL_FOOTPRINTS) {
            let hidden = resolve_ray_hit_filtered(ray, direction, cone);
}
@if(!(RAY_MATERIAL_FOOTPRINTS)) {
            let hidden = resolve_ray_hit_full(ray);
}
            // (one path: the denoiser takes this pixel's light as any other's.
            // A water pane's floor is such a surface, under all of it: c10's
            // swamp took 13.5 ms with four, 5.0 with one)
            let opaque_radiance = shade_surface_path(hidden, -direction, rng);
            return vec4(radiance + transmission * opaque_radiance, has_glass);
        }
        if i == 32u { break; }
@if(!(CAMOUFLAGE_ALL_LAYERS)) {
        if (material.flags & MATERIAL_FLAG_NEAREST_LAYER) != 0u {
            if nearest_layer_met {
                // (on from the hit along the ray: the next trace's minimum
                // distance passes the face)
                origin += direction * ray.t;
                continue;
            }
            nearest_layer_met = true;
        }
}
        var hit = resolve_ray_hit_filtered(ray, direction, cone);
        let near = sky_light.near_rays;
        // (a first-person pane's grime, the needler's needles', filtered by
        // its footprint: see near_pane_grime)
        if near.w > 0.0 && length(hit.world_position - near.xyz) < near.w {
            hit.material.grime = near_pane_grime(ray, direction, cone, hit.uv, hit.material.grime);
        }
        if has_glass == 0.0 && near.w > 0.0 && distance(hit.world_position, near.xyz) < near.w {
            near_pane = vec4(hit.world_position, 1.0);
        }
        has_glass = 1.0;
        let alpha = clamp(scene_hit_alpha(ray, hit.uv), 0.0, 1.0);
        if (material.flags & MATERIAL_FLAG_REFRACT) != 0u {
            // A thick pane: its front reflects; what lies behind it is the
            // picture there, bent. (Once: its far side, or another body
            // behind it, would bend a picture that is already bent.)
            if !refracted {
                refracted = true;
                let normal = liquid_normal(hit.world_normal, hit.world_position, direction);
                let weights = thin_glass_weights(-direction, normal, hit.material.base_color, alpha, hit.material.reflectance);
                radiance += transmission * alpha * emitted_radiance(hit.material, -direction);
                if weights.a > 0.0 {
                    var surface = ResolvedGPixel(hit.world_position, normal, hit.material);
                    surface.material.roughness = 0.0;
                    surface.material.metallic = 0.0;
                    offer_reflection(transmission * weights.a, surface, length(hit.world_position - initial_origin), reflect(direction, normal), rng);
                }
                background = refracted_background(hit.world_position, direction, normal, material.alpha_cutoff, hit.material.reflectance, background);
                transmission *= weights.rgb;
                if all(transmission <= vec3(0.0)) { return vec4(radiance, has_glass); }
            }
            origin = offset_thin_glass_ray(hit.world_position, hit.geometric_world_normal, direction, ray_epsilon(hit.world_position));
            continue;
        }
        if (material.flags & MATERIAL_FLAG_DIFFUSE_BLEND) != 0u {
            var surface_radiance = vec3(0.0);
            if alpha > 0.0 {
                for (var sample = 0u; sample < 4u; sample += 1u) {
                    surface_radiance += shade_surface_path(hit, -direction, rng);
                }
            }
            radiance += transmission * alpha * (surface_radiance / 4.0);
            transmission *= 1.0 - alpha;
            if all(transmission <= vec3(0.0)) { return vec4(radiance, has_glass); }
            origin = offset_thin_glass_ray(hit.world_position, hit.geometric_world_normal, direction, ray_epsilon(hit.world_position));
            continue;
        }
        // (a water pane reflects about its rippled normal, toward the
        // camera; a ray it would send into the water reflects about the
        // flat surface instead)
        let facing = faceForward(hit.geometric_world_normal, direction, hit.geometric_world_normal);
        var pane_normal = hit.geometric_world_normal;
        if scene_hit_ripples(ray) {
            let rippled = faceForward(hit.world_normal, direction, hit.world_normal);
            if dot(reflect(direction, rippled), facing) > 0.0 {
                pane_normal = rippled;
            }
        }
        // (its grime layer over it, Halo's glass's diffuse map, lit as its
        // lightmap lights it in Halo: a diffuse surface where it covers the
        // pane, lit by the world cache (a path for it cost a30's glass floor
        // 2.5 ms); what it covers is hidden. The film takes the light of
        // both sides, what falls on the side looked at and what falls on the
        // far side and scatters through it: lit from the near side alone, a
        // grimy pane in a dim room with a bright space behind showed almost
        // nothing. The far side's cell is the same point under the opposite
        // normal, the cells keyed by both, as a leaf's back is.
        // SOLARIK_SHADER_DEFS=GLASS_GRIME_ONE_SIDED the old, the near side
        // alone. Each side's read is one cell, grime_irradiance; the spread
        // read of the pane reflections (query_world_cache_spread) was tried
        // here too, cost 0.29 ms at a10's bridge and showed no gain, the
        // film already steady by the single cell;
        // SOLARIK_SHADER_DEFS=GLASS_GRIME_SPREAD turns it on; GLASS_GRIME_OFF,
        // a diagnostic: the film unlit, black where it covers)
        let grime = hit.material.grime;
        if grime.a > 0.0 {
            let grime_ray_t = length(hit.world_position - initial_origin);
            // (a first-person pane's, the needler's needles: see
            // near_grime_irradiance)
            let near_grime = near.w > 0.0 && distance(hit.world_position, near.xyz) < near.w;
            // (how far the pane moved since the last frame, or else its
            // instance's held last step: see grime_irradiance)
            let pane_motion = pane_step(ray, hit.world_position - hit.previous_frame_world_position);
            var irradiance = vec3(0.0);
            if near_grime {
                irradiance = near_grime_irradiance(hit.world_position, facing, grime_ray_t, pane_motion, rng);
@if(!(GLASS_GRIME_ONE_SIDED)) {
                irradiance += near_grime_irradiance(hit.world_position, -facing, grime_ray_t, pane_motion, rng);
}
            } else {
                irradiance = grime_irradiance(hit.world_position, facing, grime_ray_t, pane_motion, rng);
@if(!(GLASS_GRIME_ONE_SIDED)) {
                irradiance += grime_irradiance(hit.world_position, -facing, grime_ray_t, pane_motion, rng);
}
            }
@if(GLASS_GRIME_OFF) {
            irradiance = vec3(0.0);
}
            radiance += transmission * grime.a * grime.rgb / PI * irradiance;
            transmission *= 1.0 - grime.a;
        }
        let weights = thin_glass_weights(-direction, pane_normal, hit.material.base_color, alpha, hit.material.reflectance);
        radiance += transmission * alpha * emitted_radiance(hit.material, -direction);
        if weights.a > 0.0 {
            let wi = reflect(direction, pane_normal);
            let normal = faceForward(pane_normal, direction, pane_normal);
            var surface = ResolvedGPixel(hit.world_position, normal, hit.material);
            // Smooth dielectric delta: owns reflected emission and never PSR.
            surface.material.roughness = 0.0;
            surface.material.metallic = 0.0;
            offer_reflection(transmission * weights.a, surface, length(hit.world_position - initial_origin), wi, rng);
        }
        transmission *= weights.rgb;
        if all(transmission <= vec3(0.0)) { return vec4(radiance, has_glass); }
        origin = offset_thin_glass_ray(hit.world_position, hit.geometric_world_normal, direction, ray_epsilon(hit.world_position));
    }
    // A bounded chain cannot assume unvisited panes are transparent.
    return vec4(radiance, has_glass);
}

// (a first-person pane's grime layer sampled by the footprint of its pixel's
// ray: the rays' materials are read at
// their finest level unless SOLARIK_RAY_MATERIAL_FILTERING is on, and the
// needler's needles' grime (b30's glass map) is a speckle finer than a
// render pixel, so the camera's jitter put another sample of it in each
// pixel each frame; standing still the denoiser averaged it out, but a
// pane's pixel's history follows the world seen through it (its guides and
// motion are the background's), so in motion the needles boiled (29 November
// 2026). Filtered it is the speckle's mean with its larger marks.
// The footprint's stretch on a slanted facet is capped at NEAR_PANE_SLANT
// times, the filter being round: the needles' bright facet edges are such
// facets, and blurred by their full stretch they were lost.
// SOLARIK_SHADER_DEFS=GLASS_NEAR_FOOTPRINT_OLD the old, the finest level as
// any pane's; GLASS_NEAR_FOOTPRINT_2 twice as wide, uncapped)
@if(GLASS_NEAR_FOOTPRINT_2)
const NEAR_PANE_FOOTPRINT: f32 = 2.0;
@if(!GLASS_NEAR_FOOTPRINT_2)
const NEAR_PANE_FOOTPRINT: f32 = 1.0;
@if(GLASS_NEAR_FOOTPRINT_2)
const NEAR_PANE_SLANT: f32 = 10000.0;
@if(!GLASS_NEAR_FOOTPRINT_2)
const NEAR_PANE_SLANT: f32 = 2.0;
fn near_pane_grime(ray: SceneHit, direction: vec3f, cone: vec2f, uv: vec2f, grime: vec4f) -> vec4f {
@if(GLASS_NEAR_FOOTPRINT_OLD) {
    return grime;
}
@if(!GLASS_NEAR_FOOTPRINT_OLD) {
    if !scene_hit_is_triangle(ray) { return grime; }
    let material = materials[material_ids[ray.triangle.slot]];
    if material.base_color_texture_id == TEXTURE_MAP_NONE || (material.flags & MATERIAL_FLAG_GRIME) == 0u { return grime; }
    let vertices = load_vertices(geometry_ids[ray.triangle.slot], ray.triangle.primitive);
    let world = transform_positions(transforms[ray.triangle.slot], vertices);
    let face = normalize(cross(world[1] - world[0], world[2] - world[0]));
    let footprint = cone.x * NEAR_PANE_FOOTPRINT / max(abs(dot(face, direction)), 1.0 / NEAR_PANE_SLANT);
    return sample_texture_rgba_filtered(material.base_color_texture_id, uv, ray_uv_width(vertices, world, footprint));
}
}

// (the world cache's irradiance for a pane's grime on one side: one cell,
// query_world_cache; GLASS_GRIME_SPREAD the four cells around the point,
// query_world_cache_spread, as the pane reflections read it: 0.29 ms at
// a10's bridge and no gain seen.
// A moving pane, `motion` its step since the last frame, reads cells about
// GLASS_GRIME_MOVING_FRAMES times its step wide, blending two along the step
// and two levels of detail: the cells are keyed by world place, so a pane
// carried along (c10's lift floor, levels\c10\shaders\glass floor, five to
// twenty centimetres a frame) crossed the nearest level's 15 cm cells every
// frame or two and was lit by cells always new, a mottle of cell-sized
// blotches boiling under the player while the lift ran (the user's report of
// 7 December 2026, c10_1796699935844: still on a stopped lift it was fine).
// The pane's pixels carry the background's guides and motion, so the
// denoiser's history did not steady it either. Wide cells alone
// (GLASS_GRIME_MOVING_ONE_CELL, the nearest whole level, no dither) left the
// whole floor stepping in brightness each time it crossed into a new row of
// them, all its pixels at once; so the blend along the step: the two points a
// cell apart along it that hold the pixel's point between them, fixed in the
// world while the pane passes (one is the other's successor when it wraps),
// weighted by where between them the point is, a cell read from a weight of
// nothing, and so made and lit, a cell's width before it counts in full. One
// whole level (GLASS_GRIME_MOVING_ONE_LEVEL) still stepped, now and then for
// a single frame, as the lift sped up and as its step from frame to frame
// wavered across a level's bound; the two levels round the step's own are
// blended by where between them it lies. Four lookups a side for a moving
// pane's pixel, against one. SOLARIK_SHADER_DEFS=GLASS_GRIME_MOVING_FINE the
// old, the camera's level whatever the pane does)
@if(GLASS_GRIME_MOVING_16)
const GLASS_GRIME_MOVING_FRAMES: f32 = 16.0;
@if(!GLASS_GRIME_MOVING_16)
const GLASS_GRIME_MOVING_FRAMES: f32 = 32.0;
const GLASS_GRIME_MOVING_THRESHOLD: f32 = 0.001;
fn grime_irradiance(position: vec3f, normal: vec3f, ray_t: f32, motion: vec3f, rng: ptr<function, u32>) -> vec3f {
@if(!GLASS_GRIME_MOVING_FINE) {
    let moved = length(motion);
    // (the level whose cells are about GLASS_GRIME_MOVING_FRAMES steps wide,
    // as a fraction, and the camera's own at the point, get_cell_size's: a
    // pane slower than that keeps the ordinary read)
    let level = log2(max(moved * GLASS_GRIME_MOVING_FRAMES / WORLD_CACHE_BASE_CELL, 1e-6));
    let camera_level = log2(1.0 + distance(position, view.world_position) / 15.0);
    if moved > GLASS_GRIME_MOVING_THRESHOLD && level > camera_level {
        let along = motion / moved;
@if(GLASS_GRIME_MOVING_ONE_CELL) {
        return moving_grime_cell(position, normal, along, ray_t, round(level), true, rng);
}
@if(GLASS_GRIME_MOVING_ONE_LEVEL && !GLASS_GRIME_MOVING_ONE_CELL) {
        return moving_grime_cell(position, normal, along, ray_t, round(level), false, rng);
}
@if(!(GLASS_GRIME_MOVING_ONE_CELL || GLASS_GRIME_MOVING_ONE_LEVEL)) {
        let lower = floor(level);
        let finer = moving_grime_cell(position, normal, along, ray_t, lower, false, rng);
        let coarser = moving_grime_cell(position, normal, along, ray_t, lower + 1.0, false, rng);
        return mix(finer, coarser, level - lower);
}
    }
}
    return grime_query(position, normal, view.world_position, ray_t, rng);
}

// (a moving pane's grime light from cells of one whole level of detail:
// get_cell_size's level is log2(1 + distance / 15) from the point to the view
// position given it, so a stand-in view position along the normal at the
// distance whose level is the one wanted, a twentieth past the whole level so
// its cubed dither (1e-4) almost never steps up; blended between the two
// points a cell apart along the pane's step, or the point's own cell alone
// with `single`; see grime_irradiance)
fn moving_grime_cell(position: vec3f, normal: vec3f, along: vec3f, ray_t: f32, level: f32, single: bool, rng: ptr<function, u32>) -> vec3f {
    let size = WORLD_CACHE_BASE_CELL * exp2(level);
    let stand_in = 15.0 * (exp2(level + 0.05) - 1.0);
    if single {
        return grime_query(position, normal, position + normal * stand_in, ray_t, rng);
    }
    let f = fract(dot(position, along) / size);
    let behind = position - along * (f * size);
    let ahead = behind + along * size;
    let from_behind = grime_query(behind, normal, behind + normal * stand_in, ray_t, rng);
    let from_ahead = grime_query(ahead, normal, ahead + normal * stand_in, ray_t, rng);
    return mix(from_behind, from_ahead, f);
}

// (a pane's step for its grime: its point's own since the last frame, or,
// where that is nothing, its instance's last step held a few frames
// (RayHeldStep, the bottom row of its previous transform): a drawn frame
// that repeats the bridged game's last frame moves nothing, and the lift's
// floor read its standing cells every other frame, flashing whole (7 December
// 2026, at 2560x1440). SOLARIK_SHADER_DEFS=GLASS_GRIME_STEP_UNHELD the
// frame's own step alone)
fn pane_step(ray: SceneHit, own: vec3f) -> vec3f {
@if(GLASS_GRIME_STEP_UNHELD) {
    return own;
}
@if(!GLASS_GRIME_STEP_UNHELD) {
    if length(own) > GLASS_GRIME_MOVING_THRESHOLD || !scene_hit_is_triangle(ray) { return own; }
    let previous = previous_frame_transforms[ray.triangle.slot];
    return vec3(previous[0].w, previous[1].w, previous[2].w);
}
}

// (the world cache's nearest level's cell size, get_cell_size's base)
const WORLD_CACHE_BASE_CELL: f32 = 0.15;

fn grime_query(position: vec3f, normal: vec3f, view_position: vec3f, ray_t: f32, rng: ptr<function, u32>) -> vec3f {
@if(GLASS_GRIME_SPREAD) {
    return query_world_cache_spread(position, normal, view_position, ray_t, WORLD_CACHE_CELL_LIFETIME, rng);
}
@if(!(GLASS_GRIME_SPREAD)) {
    return query_world_cache(position, normal, view_position, ray_t, WORLD_CACHE_CELL_LIFETIME, rng);
}
}

// (a first-person pane's grime's light: as any pane's, its own cells, unless
// SOLARIK_SHADER_DEFS=GLASS_NEAR_GRIME_ANCHORED, an option tried for the
// needles' boil in motion (29 November 2026): every such pixel reads the same
// few cells round the camera, of the level of detail NEAR_GRIME_CELL_DISTANCE
// away (1.2 m), with a fixed jitter, the light round the player under the
// pixel's facet's normal; it measured no steadier than the pane's own cells
// once the grime's texture was filtered (near_pane_grime), the boil being
// the texture's. GLASS_NEAR_GRIME_OFF, a diagnostic: none)
const NEAR_GRIME_CELL_DISTANCE: f32 = 105.0;
fn near_grime_irradiance(position: vec3f, normal: vec3f, ray_t: f32, motion: vec3f, rng: ptr<function, u32>) -> vec3f {
@if(GLASS_NEAR_GRIME_OFF) {
    return vec3(0.0);
}
@if(GLASS_NEAR_GRIME_ANCHORED && !GLASS_NEAR_GRIME_OFF) {
    // (the same lookups for every pixel and frame: a fixed seed for the
    // spread's angle, the jitter and the level's dither)
    var fixed = 0x2545f491u;
    let anchor = view.world_position;
    return query_world_cache_spread(anchor, normal, anchor + normal * NEAR_GRIME_CELL_DISTANCE, max(ray_t, NEAR_GRIME_CELL_DISTANCE), WORLD_CACHE_CELL_LIFETIME, &fixed);
}
@if(!(GLASS_NEAR_GRIME_ANCHORED || GLASS_NEAR_GRIME_OFF)) {
    return grime_irradiance(position, normal, ray_t, motion, rng);
}
}

// What a first-person pane lets through, fogged (SolarikRayFog) from the
// pane to the surface behind it. The application fogs such a pane's pixel at
// the pane's own depth (the needler's needles: the game draws the weapon
// after its fog, so the needles stay clear); the surface behind them would
// otherwise be left unfogged, the needles a clear window through the fog.
// Elsewhere, and in front of the sky, the background is left as it is.
fn behind_near_pane(background: vec3f, near_pane: vec4f, background_point: vec4f) -> vec3f {
    if near_pane.w <= 0.0 || background_point.w <= 0.0 || !ray_fog_active() { return background; }
    let forward = -normalize(view.world_from_view[2].xyz);
    let pane_depth = dot(near_pane.xyz - view.world_position, forward);
    let background_depth = dot(background_point.xyz - view.world_position, forward);
    let plane = sky_light.fog.plane;
    return fog_ray_segment(background, pane_depth, dot(plane.xyz, near_pane.xyz) - plane.w,
        max(background_depth - pane_depth, 0.0), dot(plane.xyz, background_point.xyz) - plane.w, view.exposure);
}

// How far a refracting pane's normal sways (a liquid's surface), and how
// finely and fast it ripples (per metre, per second at 60 frames a second).
const LIQUID_SWAY = 0.12;
const LIQUID_RIPPLES = 7.0;
const LIQUID_FLOW = 2.0;

// A refracting pane's normal, toward the camera, rippling as it flows.
fn liquid_normal(normal: vec3f, position: vec3f, direction: vec3f) -> vec3f {
    // (render_frame counts frames: there is no clock here)
    let t = f32(constants.render_frame % 1000000u) / 60.0 * LIQUID_FLOW;
    let p = position * LIQUID_RIPPLES;
    let ripple = vec3(
        sin(p.y + t + sin(p.z * 1.3 + t * 0.7)),
        sin(p.z + t * 0.8 + sin(p.x * 1.1 - t * 0.6)),
        sin(p.x - t * 0.9 + sin(p.y * 0.9 + t * 0.5)),
    );
    let swayed = normalize(normal + LIQUID_SWAY * ripple);
    return faceForward(swayed, direction, swayed);
}

// The picture behind a pane `depth` thick at `position`, seen along
// `direction` through its `normal`: where the ray bent into it would come
// out, projected (Bevy's screen-space transmission). Parts of the picture
// nearer than the pane don't show through it; with none, the unbent one.
fn refracted_background(position: vec3f, direction: vec3f, normal: vec3f, depth: f32, reflectance: f32, unbent: vec3f) -> vec3f {
    // (its index from its reflectance: f0 = 0.16 reflectance^2)
    let root_f0 = clamp(0.4 * reflectance, 0.0, 0.9);
    let bent = refract(direction, normal, (1.0 - root_f0) / (1.0 + root_f0));
    let pane_clip = view.clip_from_world * vec4(position, 1.0);
    let clip = view.clip_from_world * vec4(position + bent * depth, 1.0);
    if clip.w <= 0.0 || pane_clip.w <= 0.0 { return unbent; }
    let pane_depth = pane_clip.z / pane_clip.w;
    let size = view.main_pass_viewport.zw;
    let pixel = ((clip.xy / clip.w) * vec2(0.5, -0.5) + 0.5) * size - 0.5;
    if any(pixel < vec2(0.0)) || any(pixel > size - 1.0) { return unbent; }
    let corner = vec2u(floor(pixel));
    let f = fract(pixel);
    var sum = vec3(0.0);
    var weight = 0.0;
    for (var tap = 0u; tap < 4u; tap += 1u) {
        let offset = vec2u(tap & 1u, tap >> 1u);
        let at = min(corner + offset, vec2u(size) - 1u);
        // (reversed depth: nearer is greater)
        if textureLoad(depth_buffer, at, 0) > pane_depth { continue; }
        let w = select(1.0 - f.x, f.x, offset.x == 1u) * select(1.0 - f.y, f.y, offset.y == 1u);
        sum += w * textureLoad(primary_background, at, 0).rgb;
        weight += w;
    }
    if weight <= 0.0001 { return unbent; }
    return sum / weight / view.exposure;
}
