// Dynamic exposure (src/dynamic_exposure.rs): the picture's brightness
// metered and the picture scaled, in linear light, after the upscaler and
// before the tone mapping. Three passes over one set of bindings: `meter`
// fills a histogram of log2 luminance from a grid of samples, `adapt` finds
// the exposure it asks for and eases the state to it, `expose` scales the
// picture in place.
//
// `adapt` is mirrored by `target_stops` and `metered` in the Rust, which its
// tests check; keep the two the same.

struct Settings {
    // how much of the way to the neutral level the picture is taken, 0 to 1
    strength: f32,
    // the metered level (log2 of linear light) left as it is
    neutral: f32,
    // the most stops it brightens and darkens by
    brighten_limit: f32,
    darken_limit: f32,
    // the share of the way to the target taken this frame, each way
    brighten_step: f32,
    darken_step: f32,
    // 1: at the target at once (a camera cut, just switched on)
    snap: f32,
    unused: f32,
}

struct State {
    // the exposure in force, in stops
    stops: f32,
    // the last metered level, and the stops it asked for
    metered: f32,
    wanted: f32,
    // the share of the samples that were metered (not black)
    lit: f32,
}

@group(0) @binding(0) var picture: texture_storage_2d<rgba16float, read_write>;
@group(0) @binding(1) var<uniform> settings: Settings;
@group(0) @binding(2) var<storage, read_write> state: State;
@group(0) @binding(3) var<storage, read_write> histogram: array<atomic<u32>, 128>;

// the grid of samples, over the picture whatever its size
const GRID: vec2<u32> = vec2(256u, 144u);
const BINS: u32 = 128u;
// the histogram's range, log2 of linear light: under it a pixel is black
// (space, a fade) and isn't metered, over it it counts as the top
const LOWEST: f32 = -12.0;
const HIGHEST: f32 = 4.0;
// the darkest and brightest shares left out: shadow corners, lamps, flashes
const TRIM_LOW: f32 = 0.1;
const TRIM_HIGH: f32 = 0.9;
// under this share of lit samples the picture is as good as black: left alone
const LEAST_LIT: f32 = 0.02;
const LARGEST: f32 = 65000.0;

@compute @workgroup_size(8, 8, 1)
fn meter(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = vec2<f32>(textureDimensions(picture));
    let at = (vec2<f32>(id.xy) + 0.5) / vec2<f32>(GRID);
    let color = textureLoad(picture, vec2<i32>(at * size)).rgb;
    let light = dot(color, vec3(0.2126, 0.7152, 0.0722));
    // (written so that a pixel that is no number isn't metered either)
    if !(light > exp2(LOWEST)) {
        return;
    }
    let level = clamp((log2(light) - LOWEST) / (HIGHEST - LOWEST), 0.0, 1.0);
    let bin = min(u32(level * f32(BINS)), BINS - 1u);
    // the middle of the picture counts the most, its corners about a sixth
    let from_middle = at * 2.0 - 1.0;
    let weight = u32(round(64.0 * exp(-0.9 * dot(from_middle, from_middle))));
    atomicAdd(&histogram[bin], weight);
}

@compute @workgroup_size(1, 1, 1)
fn adapt() {
    var counts: array<f32, 128>;
    var total = 0.0;
    for (var i = 0u; i < BINS; i++) {
        counts[i] = f32(atomicExchange(&histogram[i], 0u));
        total += counts[i];
    }
    // (the weights' mean over the grid is about 0.588 of 64)
    let lit = total / (f32(GRID.x * GRID.y) * 64.0 * 0.588);
    var wanted = 0.0;
    var metered = state.metered;
    if lit >= LEAST_LIT {
        let low = total * TRIM_LOW;
        let high = total * TRIM_HIGH;
        var before = 0.0;
        var sum = 0.0;
        var kept = 0.0;
        for (var i = 0u; i < BINS; i++) {
            let after = before + counts[i];
            let share = max(min(after, high) - max(before, low), 0.0);
            sum += share * (f32(i) + 0.5);
            kept += share;
            before = after;
        }
        metered = LOWEST + sum / max(kept, 1.0) / f32(BINS) * (HIGHEST - LOWEST);
        wanted = clamp(settings.strength * (settings.neutral - metered), -settings.darken_limit, settings.brighten_limit);
    }
    let step = select(settings.darken_step, settings.brighten_step, wanted > state.stops);
    state.stops = select(mix(state.stops, wanted, step), wanted, settings.snap > 0.5);
    state.metered = metered;
    state.wanted = wanted;
    state.lit = lit;
}

@compute @workgroup_size(8, 8, 1)
fn expose(@builtin(global_invocation_id) id: vec3<u32>) {
    if any(id.xy >= textureDimensions(picture)) {
        return;
    }
    let pixel = vec2<i32>(id.xy);
    let color = textureLoad(picture, pixel);
    textureStore(picture, pixel, vec4(min(color.rgb * exp2(state.stops), vec3(LARGEST)), color.a));
}
