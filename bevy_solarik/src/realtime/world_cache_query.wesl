import bevy_pbr::render::utils::rand_f;
import bevy_solarik::realtime::tuning::CACHE_TILE_CANDIDATES;
import bevy_solarik::realtime::tuning::CACHE_SEARCH_STEPS;
import bevy_solarik::realtime::tuning::CACHE_CELL_LIFETIME;
@if((CACHE_MISS_COARSER)) import bevy_solarik::realtime::tuning::CACHE_MISS_COARSER_LEVELS;
import bevy_pbr::render::utils::rand_vec2f;
import bevy_render::maths::orthonormalize;
import bevy_solarik::realtime::realtime_bindings::world_cache_life;
import bevy_solarik::realtime::realtime_bindings::world_cache_checksums;
import bevy_solarik::realtime::realtime_bindings::world_cache_radiance;
import bevy_solarik::realtime::realtime_bindings::world_cache_geometry_data;
import bevy_solarik::realtime::realtime_bindings::world_cache_light_slots;
@if((CACHE_WARM_SLOTS)) import bevy_solarik::realtime::realtime_bindings::constants as query_constants;
import bevy_solarik::realtime::realtime_bindings::world_cache_luminance_deltas;
import bevy_solarik::realtime::realtime_bindings::world_cache_a;
import bevy_solarik::realtime::realtime_bindings::world_cache_b;
import bevy_solarik::realtime::realtime_bindings::world_cache_active_cell_indices;
import bevy_solarik::realtime::realtime_bindings::world_cache_active_cells_count;
import bevy_solarik::realtime::realtime_bindings::WorldCacheGeometryData;

enable wgpu_ray_query;



/// How responsive the world cache is to changes in lighting (higher is less responsive but more stable, lower is more responsive but less stable)
const WORLD_CACHE_MAX_TEMPORAL_SAMPLES: f32 = 32.0;
/// How many direct light samples each cell takes when updating each frame
/// (SOLARIK_CACHE_TILE_CANDIDATES, tuning.wesl)
const WORLD_CACHE_DIRECT_LIGHT_SAMPLE_COUNT: u32 = CACHE_TILE_CANDIDATES;
// Shadow-tested light samples a cell takes each update.
const WORLD_CACHE_DIRECT_LIGHT_SAMPLES_PER_UPDATE: u32 = 4u;
// How many rendered frames a cell's history may span, in updates.
const WORLD_CACHE_HISTORY_FRAMES: f32 = 128.0;
/// Maximum amount of distance to trace GI rays between two cache cells
const WORLD_CACHE_MAX_GI_RAY_DISTANCE: f32 = 50.0;
/// Soft upper limit on the amount of cache cells to update each frame
const WORLD_CACHE_CELL_UPDATES_SOFT_CAP: u32 = 40000u;

/// Maximum amount of frames a cell can live for without being queried
/// (SOLARIK_CACHE_CELL_LIFETIME, tuning.wesl, 10 by default; at least 1)
const WORLD_CACHE_CELL_LIFETIME: u32 = max(CACHE_CELL_LIFETIME, 1u);
/// Maximum amount of attempts to find a cache entry after a hash collision
/// (SOLARIK_CACHE_SEARCH_STEPS, tuning.wesl, 3 by default; at least 1)
const WORLD_CACHE_MAX_SEARCH_STEPS: u32 = max(CACHE_SEARCH_STEPS, 1u);

/// Size of a cache cell at the lowest LOD in meters
const WORLD_CACHE_POSITION_BASE_CELL_SIZE: f32 = 0.15;
/// How fast the world cache transitions between LODs as a function of distance to the camera
const WORLD_CACHE_POSITION_LOD_SCALE: f32 = 15.0;

/// Marker value for an empty cell
const WORLD_CACHE_EMPTY_CELL: u32 = 0u;

// (query_world_cache_spread's lookups' distance from the point, in cells: far
// enough that two of the four rarely share a cell after the query's own
// half-cell jitter)
const WORLD_CACHE_SPREAD_RADIUS: f32 = 1.25;

// (CACHE_WARM_START) A new cell starts from its parent's radiance (the cell
// one level of detail coarser at the same point and normal) when the parent
// has had at least WORLD_CACHE_WARM_START_MIN_SAMPLES updates, as worth
// WORLD_CACHE_WARM_START_SAMPLES samples: its first real update then blends
// at about 1/5 instead of replacing a zero with one GI ray and four light
// samples. The sample count stored is WORLD_CACHE_WARM_START_MARK, just
// under four, a value no ordinary cell holds (their counts are whole
// numbers, min(a + 1, 32) from 0): world_cache_priority_bucket reads it as
// still unlit, so the cell keeps its first-light update, and that update's
// a + 1 (4.999) clears the mark and blends at 1/4.999.
@if(CACHE_WARM_START)
const WORLD_CACHE_WARM_START_SAMPLES: f32 = 4.0;
@if(CACHE_WARM_START)
const WORLD_CACHE_WARM_START_MARK: f32 = WORLD_CACHE_WARM_START_SAMPLES - 0.001;
@if(CACHE_WARM_START)
const WORLD_CACHE_WARM_START_MIN_SAMPLES: f32 = 4.0;

// Cache entries remain incident irradiance for one oriented hemisphere.
// Apply the authored thin-leaf split only at consumption, never to stored
// entries. Opposite normals select independent geometry, visibility and history.
// The coefficient is already clamped/quantized by material resolution.
@if((!WORLD_CACHE_NON_ATOMIC_LIFE_BUFFER))
fn query_two_sided_world_cache(world_position: vec3<f32>, world_normal: vec3<f32>, diffuse_transmission: f32, view_position: vec3<f32>, ray_t: f32, cell_lifetime: u32, rng: ptr<function, u32>) -> vec3<f32> {
    // Preserve both the opaque result and its random-number consumption.
    if diffuse_transmission == 0.0 {
        return query_world_cache(world_position, world_normal, view_position, ray_t, cell_lifetime, rng);
    }
    var irradiance = vec3(0.0);
    if diffuse_transmission < 1.0 {
        irradiance = (1.0 - diffuse_transmission) * query_world_cache(world_position, world_normal, view_position, ray_t, cell_lifetime, rng);
    }
@if(CACHE_MISS_CONTINUE) {
    // (the query side channel reports the front side's cell, the back's
    // query below would overwrite it)
    let front_samples = world_cache_query_samples;
    let front_cell = world_cache_query_cell;
    let front_irradiance = world_cache_query_irradiance;
    let back = query_world_cache(world_position, -world_normal, view_position, ray_t, cell_lifetime, rng);
    world_cache_query_samples = front_samples;
    world_cache_query_cell = front_cell;
    world_cache_query_irradiance = front_irradiance;
    return irradiance + diffuse_transmission * back;
}
@if(!(CACHE_MISS_CONTINUE)) {
    return irradiance + diffuse_transmission * query_world_cache(world_position, -world_normal, view_position, ray_t, cell_lifetime, rng);
}
}

// Radius is relative to the requested endpoint, including cache quantization
// and jitter. Transitive irradiance carries its complete previous support.
@if((!WORLD_CACHE_NON_ATOMIC_LIFE_BUFFER))
fn query_two_sided_world_cache_with_support(world_position: vec3<f32>, world_normal: vec3<f32>, diffuse_transmission: f32, view_position: vec3<f32>, ray_t: f32, cell_lifetime: u32, rng: ptr<function, u32>) -> vec4<f32> {
    if diffuse_transmission == 0.0 {
        return query_world_cache_with_support(world_position, world_normal, view_position, ray_t, cell_lifetime, rng);
    }
    var front = vec4(0.0);
    if diffuse_transmission < 1.0 {
        front = query_world_cache_with_support(world_position, world_normal, view_position, ray_t, cell_lifetime, rng);
        front = vec4((1.0 - diffuse_transmission) * front.rgb, front.w);
    }
@if(CACHE_MISS_CONTINUE) {
    // (the query side channel reports the front side's cell, as above)
    let front_samples = world_cache_query_samples;
    let front_cell = world_cache_query_cell;
    let front_irradiance = world_cache_query_irradiance;
}
    let back = query_world_cache_with_support(world_position, -world_normal, view_position, ray_t, cell_lifetime, rng);
@if(CACHE_MISS_CONTINUE) {
    world_cache_query_samples = front_samples;
    world_cache_query_cell = front_cell;
    world_cache_query_irradiance = front_irradiance;
}
    return vec4(front.rgb + diffuse_transmission * back.rgb, max(front.w, back.w));
}

@if((!WORLD_CACHE_NON_ATOMIC_LIFE_BUFFER))
fn query_world_cache(world_position_in: vec3<f32>, world_normal: vec3<f32>, view_position: vec3<f32>, ray_t: f32, cell_lifetime: u32, rng: ptr<function, u32>) -> vec3<f32> {
    return query_world_cache_with_support(world_position_in, world_normal, view_position, ray_t, cell_lifetime, rng).rgb;
}

// (for a view that shows single cells magnified, a pane's reflection or the
// grime on a pane: four cells read around the point, on a circle of
// WORLD_CACHE_SPREAD_RADIUS cells in the surface's plane at a random angle,
// and the brightest and the darkest dropped, the two between averaged: one
// spiking cell, or one cell just made and still black, never shows. The
// lighting read this way is blurred over about half a metre at the nearest
// LOD. Each lookup is an ordinary query, its own jitter and keeping its cell
// alive)
@if((!WORLD_CACHE_NON_ATOMIC_LIFE_BUFFER))
fn query_world_cache_spread(world_position: vec3<f32>, world_normal: vec3<f32>, view_position: vec3<f32>, ray_t: f32, cell_lifetime: u32, rng: ptr<function, u32>) -> vec3<f32> {
    let cell_size = get_cell_size(world_position, view_position, rng);
    let TBN = orthonormalize(world_normal);
    let angle = rand_f(rng) * 6.2831853;
    var sum = vec3(0.0);
    var brightest = vec3(0.0);
    var darkest = vec3(0.0);
    var brightest_luminance = 0.0;
    var darkest_luminance = 0.0;
    for (var k = 0u; k < 4u; k++) {
        let a = angle + f32(k) * 1.5707963;
        let p = world_position + (cos(a) * TBN[0] + sin(a) * TBN[1]) * cell_size * WORLD_CACHE_SPREAD_RADIUS;
        let value = query_world_cache(p, world_normal, view_position, ray_t, cell_lifetime, rng);
        let value_luminance = dot(value, vec3(0.2126, 0.7152, 0.0722));
        sum += value;
        // (the first lookup starts both and the second replaces one of
        // them, the brightest if brighter, else the darkest, so the two are
        // always different lookups, equal values included)
        if k == 0u {
            brightest = value;
            brightest_luminance = value_luminance;
            darkest = value;
            darkest_luminance = value_luminance;
        } else if k == 1u {
            if value_luminance > brightest_luminance {
                brightest = value;
                brightest_luminance = value_luminance;
            } else {
                darkest = value;
                darkest_luminance = value_luminance;
            }
        } else if value_luminance > brightest_luminance {
            brightest = value;
            brightest_luminance = value_luminance;
        } else if value_luminance < darkest_luminance {
            darkest = value;
            darkest_luminance = value_luminance;
        }
    }
    return (sum - brightest - darkest) * 0.5;
}

// (VISUALIZE_CACHE_AGE: the samples in the cell the last query found, 0 for
// one it made, -1 for none, -3 for a read CACHE_MISS_COARSER answered from a
// coarser cell)
@if(VISUALIZE_CACHE_AGE) {
var<private> world_cache_debug_samples: f32;
}

// (CACHE_MISS_CONTINUE: the query side channel, what the
// last query answered from, for world_cache_estimate.wesl: the samples in its
// cell, -1 for no cell (the probes ran out), 0 for a cell just made without a
// warm start or one never updated, WORLD_CACHE_WARM_START_MARK for a
// warm-started birth; the cell's index, -1 for none; and the irradiance it
// returned. A two-sided query reports its front side's.)
@if(CACHE_MISS_CONTINUE) {
var<private> world_cache_query_samples: f32;
var<private> world_cache_query_cell: i32;
var<private> world_cache_query_irradiance: vec3<f32>;
}

@if((!WORLD_CACHE_NON_ATOMIC_LIFE_BUFFER))
fn query_world_cache_with_support(world_position_in: vec3<f32>, world_normal: vec3<f32>, view_position: vec3<f32>, ray_t: f32, cell_lifetime: u32, rng: ptr<function, u32>) -> vec4<f32> {
@if(VISUALIZE_CACHE_AGE) {
    world_cache_debug_samples = -1.0;
}
@if(CACHE_MISS_CONTINUE) {
    world_cache_query_samples = -1.0;
    world_cache_query_cell = -1;
    world_cache_query_irradiance = vec3(0.0);
}
    var world_position = world_position_in;
    var cell_size = get_cell_size(world_position, view_position, rng);

@if(WORLD_CACHE_FIRST_BOUNCE_LIGHT_LEAK_PREVENTION) {
    if ray_t < cell_size {
        // Prevent light leaks
        cell_size = WORLD_CACHE_POSITION_BASE_CELL_SIZE;
    }
}

@if(!NO_JITTER_WORLD_CACHE) {
    // Jitter query point, which essentially blurs the cache a bit so it's not so grid-like
    // https://tomclabault.github.io/blog/2025/regir, jitter_world_position_tangent_plane
    let TBN = orthonormalize(world_normal);
    let offset = (rand_vec2f(rng) * 2.0 - 1.0) * cell_size * 0.5;
    world_position += offset.x * TBN[0] + offset.y * TBN[1];
    cell_size = get_cell_size(world_position, view_position, rng);
}

    let world_position_quantized = bitcast<vec3<u32>>(quantize_position(world_position, cell_size));
    let world_normal_quantized = bitcast<vec3<u32>>(quantize_normal(world_normal));
    var key = compute_key(world_position_quantized, world_normal_quantized);
    let checksum = compute_checksum(world_position_quantized, world_normal_quantized);

    for (var i = 0u; i < WORLD_CACHE_MAX_SEARCH_STEPS; i++) {
        let existing_checksum = atomicCompareExchangeWeak(&world_cache_checksums[key], WORLD_CACHE_EMPTY_CELL, checksum).old_value;

        // Cell already exists or is empty - reset lifetime
        if existing_checksum == checksum || existing_checksum == WORLD_CACHE_EMPTY_CELL {
@if(!WORLD_CACHE_QUERY_ATOMIC_MAX_LIFETIME) {
            atomicStore(&world_cache_life[key], cell_lifetime);
}
@if(!(!WORLD_CACHE_QUERY_ATOMIC_MAX_LIFETIME)) {
            atomicMax(&world_cache_life[key], cell_lifetime);
}
        }

        if existing_checksum == checksum {
            // Cache entry already exists - get radiance
            let geometry = world_cache_geometry_data[key];
@if(VISUALIZE_CACHE_AGE) {
            world_cache_debug_samples = world_cache_radiance[key].a;
}
@if(CACHE_MISS_CONTINUE) {
            world_cache_query_samples = world_cache_radiance[key].a;
            world_cache_query_cell = i32(key);
            world_cache_query_irradiance = world_cache_radiance[key].rgb;
}
@if(CACHE_MISS_COARSER) {
            // (CACHE_MISS_COARSER: a cell with no sample yet answers from a
            // coarser level's cell, find_world_cache_coarser)
            if world_cache_radiance[key].a == 0.0 {
                let coarser = find_world_cache_coarser(world_position, geometry.world_position, cell_size, world_normal_quantized, 1u);
                if coarser >= 0 {
                    return world_cache_coarser_answer(u32(coarser), geometry.world_position, world_position_in);
                }
            }
}
            return vec4(world_cache_radiance[key].rgb,
                geometry.support_radius + distance(world_position_in, geometry.world_position));
        } else if existing_checksum == WORLD_CACHE_EMPTY_CELL {
            // Cell is empty - initialize it
@if(VISUALIZE_CACHE_AGE) {
            world_cache_debug_samples = 0.0;
}
@if(CACHE_MISS_CONTINUE) {
            world_cache_query_samples = 0.0;
            world_cache_query_cell = i32(key);
}
            // (CACHE_CELL_UNJITTERED: the cell keeps the query's own point,
            // on its surface; the jittered point, half a cell off in the
            // tangent plane, lay inside a rock or behind a wall for 38% of
            // b40's canyon wall and the cell's rays started there)
@if(CACHE_CELL_UNJITTERED) {
            world_cache_geometry_data[key].world_position = world_position_in;
}
@if(!CACHE_CELL_UNJITTERED) {
            world_cache_geometry_data[key].world_position = world_position;
}
            world_cache_geometry_data[key].world_normal = world_normal;
            world_cache_geometry_data[key].last_traced_frame = 0u;
            world_cache_geometry_data[key].support_radius = 0.0;
            world_cache_light_slots[key] = vec4(WORLD_CACHE_NO_LIGHT);
@if(CACHE_WARM_START) {
            // (the parent of the jittered point the key was made from: the
            // cell grids are powers of two of the base size, so this is the
            // next level's cell that holds the whole of this one)
            let parent = find_world_cache_parent(world_position, cell_size, world_normal_quantized);
@if(CACHE_WARM_SLOTS) {
            // (CACHE_WARM_SLOTS: a new cell starts with its parent's light
            // slots, the lights that reach the larger cell around it, as
            // candidates for its own search and the pixels on it; a light
            // out of its sight is not found and fades; on the frames reset
            // bit 4 says, node.rs's cold_cells)
            if parent >= 0 && (query_constants.reset & 16u) != 0u {
                world_cache_light_slots[key] = world_cache_light_slots[parent];
            }
}
            if parent >= 0 {
                let parent_radiance = world_cache_radiance[parent];
                let parent_geometry = world_cache_geometry_data[parent];
                let cell_position = world_cache_geometry_data[key].world_position;
                let parent_distance = distance(parent_geometry.world_position, cell_position);
                // (a level's quantised coordinates hash alike at every level:
                // a parent stored more than a few of its cells away is some
                // other place's cell, not this one's)
                if parent_radiance.a >= WORLD_CACHE_WARM_START_MIN_SAMPLES && parent_distance < cell_size * 6.0 {
                    let support = parent_geometry.support_radius + parent_distance;
                    world_cache_radiance[key] = vec4(parent_radiance.rgb, WORLD_CACHE_WARM_START_MARK);
                    world_cache_geometry_data[key].support_radius = support;
@if(VISUALIZE_CACHE_AGE) {
                    world_cache_debug_samples = WORLD_CACHE_WARM_START_MARK;
}
@if(CACHE_MISS_CONTINUE) {
                    world_cache_query_samples = WORLD_CACHE_WARM_START_MARK;
                    world_cache_query_irradiance = parent_radiance.rgb;
}
                    return vec4(parent_radiance.rgb, support + distance(world_position_in, cell_position));
                }
            }
}
@if(CACHE_MISS_COARSER) {
            // (CACHE_MISS_COARSER: a cell made with no warm start answers
            // from a coarser level's cell, find_world_cache_coarser. With
            // CACHE_WARM_START the warm start's parent lookup was the first
            // level's: its cell, if it has a sample and is near, answers, and
            // the search goes on from the second level)
            let made_position = world_cache_geometry_data[key].world_position;
@if(CACHE_WARM_START) {
            if CACHE_MISS_COARSER_LEVELS >= 1u && world_cache_coarser_usable(parent, made_position, cell_size * 2.0) {
                return world_cache_coarser_answer(u32(parent), made_position, world_position_in);
            }
            let coarser = find_world_cache_coarser(world_position, made_position, cell_size, world_normal_quantized, 2u);
}
@if(!CACHE_WARM_START) {
            let coarser = find_world_cache_coarser(world_position, made_position, cell_size, world_normal_quantized, 1u);
}
            if coarser >= 0 {
                return world_cache_coarser_answer(u32(coarser), made_position, world_position_in);
            }
}
            return vec4(0.0);
        } else {
            // Collision - linear probe to next entry
            key = wrap_key(key + 1u);
        }
    }

@if(CACHE_MISS_COARSER) {
    // (CACHE_MISS_COARSER: the probes found no slot; a coarser level's cell
    // answers, find_world_cache_coarser)
    let coarser = find_world_cache_coarser(world_position, world_position_in, cell_size, world_normal_quantized, 1u);
    if coarser >= 0 {
        return world_cache_coarser_answer(u32(coarser), world_position_in, world_position_in);
    }
}
    return vec4(0.0);
}

// (CACHE_WARM_START) The cell one level of detail coarser than `cell_size`
// at a point, under the same quantised normal, -1 for none: read only, as
// find_world_cache_cell_once, the parent neither made nor kept alive.
@if(CACHE_WARM_START)
fn find_world_cache_parent(world_position: vec3<f32>, cell_size: f32, world_normal_quantized: vec3<u32>) -> i32 {
    let parent_position_quantized = bitcast<vec3<u32>>(quantize_position(world_position, cell_size * 2.0));
    var key = compute_key(parent_position_quantized, world_normal_quantized);
    let checksum = compute_checksum(parent_position_quantized, world_normal_quantized);
    for (var i = 0u; i < WORLD_CACHE_MAX_SEARCH_STEPS; i++) {
        let existing_checksum = atomicLoad(&world_cache_checksums[key]);
        if existing_checksum == checksum { return i32(key); }
        if existing_checksum == WORLD_CACHE_EMPTY_CELL { return -1; }
        key = wrap_key(key + 1u);
    }
    return -1;
}

// (CACHE_MISS_COARSER) A read that would be black (the probes found no slot;
// a cell just made that the warm start did not fill; a cell with no sample
// yet) answers instead from the same point's cell 1, 2, ... up to
// CACHE_MISS_COARSER_LEVELS levels of detail coarser under the same
// quantised normal (cell_size * 2^k), read only as find_world_cache_parent:
// the first found with at least one sample and within three of its own
// cells of the missed cell's point (`near`: the warm start's guard, six of
// the missed level's cells for the parent, scaled with the level), found by
// the same probe steps. Its value is only returned, never written into the
// missed cell (the warm start keeps its own rule, four samples, one level,
// the mark written); -1 for none.
@if(CACHE_MISS_COARSER)
fn find_world_cache_coarser(world_position: vec3<f32>, near: vec3<f32>, cell_size: f32, world_normal_quantized: vec3<u32>, first_level: u32) -> i32 {
    for (var level = first_level; level <= CACHE_MISS_COARSER_LEVELS; level++) {
        let coarser_size = cell_size * exp2(f32(level));
        let coarser_position_quantized = bitcast<vec3<u32>>(quantize_position(world_position, coarser_size));
        var key = compute_key(coarser_position_quantized, world_normal_quantized);
        let checksum = compute_checksum(coarser_position_quantized, world_normal_quantized);
        for (var i = 0u; i < WORLD_CACHE_MAX_SEARCH_STEPS; i++) {
            let existing_checksum = atomicLoad(&world_cache_checksums[key]);
            if existing_checksum == checksum {
                if world_cache_coarser_usable(i32(key), near, coarser_size) { return i32(key); }
                break;
            }
            if existing_checksum == WORLD_CACHE_EMPTY_CELL { break; }
            key = wrap_key(key + 1u);
        }
    }
    return -1;
}

// (CACHE_MISS_COARSER) Whether cell `cell` (-1 none), of size
// `coarser_size`, may answer for a missed read at `near`: a sample at least,
// and stored within three of its cells of the point.
@if(CACHE_MISS_COARSER)
fn world_cache_coarser_usable(cell: i32, near: vec3<f32>, coarser_size: f32) -> bool {
    if cell < 0 { return false; }
    return world_cache_radiance[cell].a >= 1.0
        && distance(world_cache_geometry_data[cell].world_position, near) < coarser_size * 3.0;
}

// (CACHE_MISS_COARSER) A missed read's answer from coarser cell `cell`: its
// irradiance, the support as the warm start's (the coarser cell's support,
// out to the missed cell's point `near`, out to the query's point). The
// query side channel takes the coarser cell's sample count and irradiance
// (with CACHE_MISS_CONTINUE such a read is no miss; its cell stays the
// missed one, or -1), VISUALIZE_CACHE_AGE's debug value -3.
@if(CACHE_MISS_COARSER)
fn world_cache_coarser_answer(cell: u32, near: vec3<f32>, world_position_in: vec3<f32>) -> vec4<f32> {
    let radiance = world_cache_radiance[cell];
    let geometry = world_cache_geometry_data[cell];
@if(VISUALIZE_CACHE_AGE) {
    world_cache_debug_samples = -3.0;
}
@if(CACHE_MISS_CONTINUE) {
    world_cache_query_samples = radiance.a;
    world_cache_query_irradiance = radiance.rgb;
}
    let support = geometry.support_radius + distance(geometry.world_position, near);
    return vec4(radiance.rgb, support + distance(world_position_in, near));
}

// The normal a ray hit's cache cell is keyed by: its smoothed vertex normal
// (upstream), or with CELL_KEY_PLANE its triangle's plane normal, turned to
// the hit's side. The camera's pixel looks its cell up by its G-buffer
// normal, bump-mapped by the raster material, which on c20's slab walls
// fell in another floor(2n) bucket than the slab's vertex normal for three
// pixels in four (no light candidates by place there); keyed by the plane
// on both sides (the pixel's from its depths, pixel_geometric_normal), a
// flat wall is one key.
fn cell_key_normal(vertex_normal: vec3<f32>, plane_normal: vec3<f32>) -> vec3<f32> {
@if(CELL_KEY_PLANE) {
    return select(-plane_normal, plane_normal, dot(plane_normal, vertex_normal) >= 0.0);
}
@if(!CELL_KEY_PLANE) {
    return vertex_normal;
}
}

// An empty light slot.
const WORLD_CACHE_NO_LIGHT: u32 = 0xFFFFFFFFu;

// A cell's light slot: the light's id in the low 16 bits (0xFFFF for none)
// and above, as an f16, how much it lights the cell (its shadow-tested
// irradiance there, exposed, smoothed over the updates that found it). The
// slots are drawn by it: drawn uniformly, a narrow corridor's dim recessed
// strip, beside the brighter fixtures down the hall, got its quarter of the
// cell's candidates whatever it lit, and got into the slots by luck.
fn world_cache_slot_light(slot: u32) -> u32 {
    return select(slot & 0xFFFFu, WORLD_CACHE_NO_LIGHT, (slot & 0xFFFFu) == 0xFFFFu);
}

fn world_cache_slot_weight(slot: u32) -> f32 {
    let weight = unpack2x16float(slot).y;
    return select(0.0, weight, (slot & 0xFFFFu) != 0xFFFFu && weight > 0.0 && weight < 65504.0);
}

fn world_cache_slot(light_id: u32, weight: f32) -> u32 {
    return (light_id & 0xFFFFu) | (pack2x16float(vec2(0.0, clamp(weight, 0.0, 60000.0))) & 0xFFFF0000u);
}

// Each slot's probability of being drawn: by its weight, with a quarter of
// the mean beside (each light in the cell drawn now and then: a weight is a
// noisy estimate), none for an empty slot.
fn world_cache_slot_probabilities(slots: vec4<u32>) -> vec4<f32> {
    let present = vec4<f32>((slots & vec4(0xFFFFu)) != vec4(0xFFFFu));
    let count = dot(present, vec4(1.0));
    if count == 0.0 { return vec4(0.0); }
    let weights = vec4(world_cache_slot_weight(slots.x), world_cache_slot_weight(slots.y), world_cache_slot_weight(slots.z), world_cache_slot_weight(slots.w));
    let total = dot(weights, present);
    let floor = select(1.0, 0.25 * total / count, total > 0.0);
    let p = (weights + floor) * present;
    return p / dot(p, vec4(1.0));
}

// The probability that a draw from the slots picks `light_id`.
fn world_cache_slot_light_probability(slots: vec4<u32>, probabilities: vec4<f32>, light_id: u32) -> f32 {
    return dot(probabilities, vec4<f32>((slots & vec4(0xFFFFu)) == vec4(light_id & 0xFFFFu)));
}

// A slot drawn by `probabilities`, `u` in [0, 1).
fn world_cache_draw_slot(probabilities: vec4<f32>, u: f32) -> u32 {
    let c = vec3(probabilities.x, probabilities.x + probabilities.y, probabilities.x + probabilities.y + probabilities.z);
    return u32(u >= c.x) + u32(u >= c.y) + u32(u >= c.z);
}

// Smoothing of a slot's weight by each estimate found, and its fading each
// update (a light no longer found, or no longer in sight, gives way).
const WORLD_CACHE_SLOT_SMOOTHING: f32 = 0.25;
const WORLD_CACHE_SLOT_FADE: f32 = 0.95;
// Candidates a cell's light search draws from its slots, beside the tiles'.
const WORLD_CACHE_SLOT_LIGHT_SAMPLE_COUNT: u32 = 16u;

// `slots` with a light found in sight, `weight` its estimate: its slot's
// weight smoothed toward it, or else the weakest slot taken if the light
// would outweigh it.
fn world_cache_slots_found(slots: vec4<u32>, light_id: u32, weight: f32) -> vec4<u32> {
    var s = slots;
    var weakest = 0u;
    var weakest_weight = 3.4e38;
    for (var j = 0u; j < 4u; j++) {
        if world_cache_slot_light(s[j]) == light_id {
            s[j] = world_cache_slot(light_id, mix(world_cache_slot_weight(s[j]), weight, WORLD_CACHE_SLOT_SMOOTHING));
            return s;
        }
        let w = select(world_cache_slot_weight(s[j]), -1.0, world_cache_slot_light(s[j]) == WORLD_CACHE_NO_LIGHT);
        if w < weakest_weight {
            weakest = j;
            weakest_weight = w;
        }
    }
    let entering = weight * WORLD_CACHE_SLOT_SMOOTHING;
    if entering > weakest_weight {
        s[weakest] = world_cache_slot(light_id, entering);
    }
    return s;
}

// The cell a point's query lands in (with the query's jitter and level of
// detail), -1 for none: read only, the cell neither made nor kept alive.
// A camera pixel's shading normal (normal mapped) keys another cell than the
// geometric normal the cells were made with (the GI rays' hits) where a
// component lies near a step of floor(2n), a wall's zero above all: such a
// pixel tries those components on either side of the step, each with a
// jitter of its own, before it gives up (in a10's Jefferies tubes half the
// screen found no cell, and so no light candidates by place).
fn find_world_cache_cell(world_position: vec3<f32>, world_normal: vec3<f32>, view_position: vec3<f32>, rng: ptr<function, u32>) -> i32 {
    let scaled = world_normal * 2.0;
    // (no -0: the key hashes the bits)
    let step = select(round(scaled), vec3(0.0), round(scaled) == vec3(0.0));
    let near_step = abs(scaled - step) < vec3(0.2);
    let quantized = quantize_normal(world_normal);
    var tries = array<vec3<f32>, 4>(select(quantized, step, near_step), quantized, select(quantized, step - 1.0, near_step), select(quantized, step, near_step));
    for (var attempt = 0u; attempt < 4u; attempt++) {
        let cell = find_world_cache_cell_once(world_position, world_normal, tries[attempt], view_position, rng);
        if cell >= 0 { return cell; }
    }
@if(CELL_LOOKUP_NEIGHBOURS) {
    // The lookup's residual (docs/boiling-plan.md): a pixel whose quantised
    // normal is one component off its cell's (a facet at a quantisation
    // step, the depth-derived normal's noise) found nothing above; the six
    // keys one component away are probed, on the pixels that miss only.
    for (var axis = 0u; axis < 3u; axis++) {
        var offset = vec3(0.0);
        offset[axis] = 1.0;
        let above = find_world_cache_cell_once(world_position, world_normal, quantized + offset, view_position, rng);
        if above >= 0 { return above; }
        let below = find_world_cache_cell_once(world_position, world_normal, quantized - offset, view_position, rng);
        if below >= 0 { return below; }
    }
}
    return -1;
}

fn find_world_cache_cell_once(world_position_in: vec3<f32>, world_normal: vec3<f32>, normal_quantized: vec3<f32>, view_position: vec3<f32>, rng: ptr<function, u32>) -> i32 {
    var world_position = world_position_in;
    var cell_size = get_cell_size(world_position, view_position, rng);
@if(!NO_JITTER_WORLD_CACHE) {
    let TBN = orthonormalize(world_normal);
    let offset = (rand_vec2f(rng) * 2.0 - 1.0) * cell_size * 0.5;
    world_position += offset.x * TBN[0] + offset.y * TBN[1];
    cell_size = get_cell_size(world_position, view_position, rng);
}
    let world_position_quantized = bitcast<vec3<u32>>(quantize_position(world_position, cell_size));
    let world_normal_quantized = bitcast<vec3<u32>>(normal_quantized);
    var key = compute_key(world_position_quantized, world_normal_quantized);
    let checksum = compute_checksum(world_position_quantized, world_normal_quantized);
    for (var i = 0u; i < WORLD_CACHE_MAX_SEARCH_STEPS; i++) {
        let existing_checksum = atomicLoad(&world_cache_checksums[key]);
        if existing_checksum == checksum { return i32(key); }
        if existing_checksum == WORLD_CACHE_EMPTY_CELL { return -1; }
        key = wrap_key(key + 1u);
    }
    return -1;
}

fn get_cell_size(world_position: vec3<f32>, view_position: vec3<f32>, rng: ptr<function, u32>) -> f32 {
    let camera_distance = distance(view_position, world_position) / WORLD_CACHE_POSITION_LOD_SCALE;
    let lod_f = log2(1.0 + camera_distance);
    let lod_fract = fract(lod_f);
    let lod = floor(lod_f) + select(0.0, 1.0, rand_f(rng) < lod_fract * lod_fract * lod_fract);
    return WORLD_CACHE_POSITION_BASE_CELL_SIZE * exp2(lod);
}

fn quantize_position(world_position: vec3<f32>, quantization_factor: f32) -> vec3<f32> {
    return floor(world_position / quantization_factor + 0.0001);
}

fn quantize_normal(world_normal: vec3<f32>) -> vec3<f32> {
    return floor(world_normal * 2.0 + 0.0001);
}

// TODO: Clustering
fn compute_key(world_position: vec3<u32>, world_normal: vec3<u32>) -> u32 {
    var key = pcg_hash(world_position.x);
    key = pcg_hash(key + world_position.y);
    key = pcg_hash(key + world_position.z);
    key = pcg_hash(key + world_normal.x);
    key = pcg_hash(key + world_normal.y);
    key = pcg_hash(key + world_normal.z);
    return wrap_key(key);
}

fn compute_checksum(world_position: vec3<u32>, world_normal: vec3<u32>) -> u32 {
    // Domain-separated PCG preserves all input bits. The former odd-polynomial
    // chain erased the sign bit of subsequent float coordinates/normals, so
    // opposite leaf hemispheres could alias when their table probes collided.
    var key = pcg_hash(world_position.x ^ 0x9E3779B9u);
    key = pcg_hash(key + world_position.y);
    key = pcg_hash(key + world_position.z);
    key = pcg_hash(key + world_normal.x);
    key = pcg_hash(key + world_normal.y);
    key = pcg_hash(key + world_normal.z);
    return max(key, 1u); // 0u is reserved for WORLD_CACHE_EMPTY_CELL
}

fn pcg_hash(input: u32) -> u32 {
    let state = input * 747796405u + 2891336453u;
    let word = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
    return (word >> 22u) ^ word;
}

fn wrap_key(key: u32) -> u32 {
    return key & (constants::WORLD_CACHE_SIZE - 1u);
}
