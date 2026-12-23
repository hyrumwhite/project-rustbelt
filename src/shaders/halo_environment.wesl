// Halo's shader_environment diffuse layers as a StandardMaterial extension.
//
// The Xbox pixel shader (rasterizer_xbox_environment.c) combines, in 8-bit
// gamma space:
//   detail  = mix(secondary, primary, w)   w: secondary alpha (normal type)
//                                             or base alpha (blended types)
//   colour  = f(base, detail)               f: the detail map function
//   colour  = g(colour, micro detail)       g: the micro detail map function
// with each function one of 2*a*b, a*b or a + 2*b - 1. Textures are sampled
// as sRGB (linear), taken back to gamma for the combine, and the result
// returned to linear as the material's base colour. Lighting is Solari's.
//
// The bump map (a tangent-space normal map, decoded from the Xbox's vector
// palette) tiles at its own scale; its alpha is also what alpha-tested
// shaders cut away (the Xbox alpha-tests the bump map's pass, at 0x7F).
//
// Animated as the game animates them (rasterizer_xbox_environment.c's
// lightmap pass), each by the game's periodic functions (their tables:
// periodic_tables, a row a function) of the time: the textures' coordinates
// offset (shader_environment_texture_animation_evaluate); the
// self-illumination's primary and secondary colours between "off" and "on",
// and its plasma, the "off" colour with the "on" where the map's alpha is
// near the plasma function's value (the band, from the game's own combiner
// program). The material's emissive (a bake of the "on" colours) is scaled
// by the animated self-illumination over the baked, each saturated as the
// game's combiners saturate their sum, the ratio taken to linear light (the
// bake is the base map times the self-illumination in gamma space, an sRGB
// texture) unless flag 4096 is clear (HALO_RT_GLOW_RATIO_GAMMA=0, the old).
//
// The sheen (flag 256, crate::level::sheen): the game's reflection pass
// (_rasterizer_environment_reflection_draw) added to the camera's emissive,
// in its 8-bit gamma space: with f the square of the surface's normal
// against the camera's forward, the cube map c (along the view reflected
// about the bumped or the surface's normal) gives
//   mix(c^8, c, mix(parallel colour, perpendicular colour, f))
//     * mix(parallel brightness, perpendicular brightness, f)
//     * the specular mask the game's earlier passes left in alpha,
//     * mix(lightmap brightness scale, 1, L) under the lightmap (flag 8192)
// added (in gamma space, as the game adds it to its frame) over the
// surface's colour times its lightmap (or lit at 1 without flag 8192), the
// difference taken to linear light and into the emissive's units, times
// the gain.
//
// The gloss (flag 16384, crate::level::gloss): the same specular mask m,
// times the shader's weight and strength (gloss.x), saturated (and raised to
// gloss_tint.a) to g, moves the material toward a satin, tinted metal for
// the traced reflections and the lights' highlights:
//   roughness = min(r, mix(r, gloss.y, g))
//   metallic  = min(max(k, mix(k, gloss.z, g * s)), max(k, 1 - max(b) * (1 - k)))
//   base      = b * (1 - k) / (1 - metallic) * mix(1, tint, g * s * gloss.w)
// with r, k, b the material's own (the diffuse's brightness kept against
// the added metallic), s = 1 - (max(b) - min(b)) / max(b) how grey the base
// is (a coloured base takes the smoothness alone), the tint the specular
// perpendicular colour in linear light at a luminance of 1 (a filter: a
// white tint leaves the colour as it is, a grey base keeps its luminance).
// Where m is 0 nothing changes.

import bevy_pbr::render::{
    pbr_fragment::pbr_input_from_standard_material,
    pbr_functions::alpha_discard,
    mesh_view_bindings::view,
};
// the time (the prepass binds the globals at 1, which nothing of bevy_pbr's
// declares for it)
@if(PREPASS_PIPELINE)
import bevy_render::globals::Globals;
@if(!PREPASS_PIPELINE)
import bevy_pbr::render::mesh_view_bindings::globals;

@if(PREPASS_PIPELINE)
import bevy_pbr::{
    prepass::io::{VertexOutput, FragmentOutput},
    deferred::functions::deferred_output,
};
@else
import bevy_pbr::render::{
    forward_io::{VertexOutput, FragmentOutput},
    pbr_functions::{apply_pbr_lighting, main_pass_post_lighting_processing},
};

@if(PREPASS_PIPELINE)
@group(0) @binding(1) var<uniform> globals: Globals;

struct HaloEnvironment {
    // primary detail scale (xy), secondary detail scale (zw)
    detail_scales: vec4<f32>,
    // micro detail scale (xy), bump map scale (zw)
    micro_scale: vec4<f32>,
    // x: blend detail by base alpha, y: detail function, z: micro detail
    // function, w: flags (1 bump map, 2 alpha tested, 4 animated
    // self-illumination, 8 texture animation)
    modes: vec4<u32>,
    illumination_on: array<vec4<f32>, 3>,
    illumination_off: array<vec4<f32>, 3>,
    illumination_functions: vec4<u32>,
    illumination_periods: vec4<f32>,
    illumination_phases: vec4<f32>,
    texture_functions: vec4<u32>,
    // u and v's periods (xy) and scales (zw)
    texture_animation: vec4<f32>,
    // 64 samples, 0 to 0.1 from the plasma's value
    plasma_band: array<vec4<f32>, 16>,
    // the sheen (flag 256): the view-perpendicular colour and brightness,
    // the view-parallel's, and x the emissive's units, y the gain, z 1 for
    // the term alone in linear light (not over the surface's colour)
    sheen_perpendicular: vec4<f32>,
    sheen_parallel: vec4<f32>,
    sheen: vec4<f32>,
    // the gloss (flag 16384): x the mask's scale, y the full gloss's
    // perceptual roughness, z its metallic, w how far the tint filters its
    // base colour; the tint (rgb, linear, a luminance of 1) and a the power
    // the saturated mask is raised to; flag 32768 the gloss shown
    // (HALO_RT_GLOSS_VIEW=1)
    gloss: vec4<f32>,
    gloss_tint: vec4<f32>,
}

@group(constants::MATERIAL_BIND_GROUP) @binding(100) var<uniform> halo: HaloEnvironment;
@group(constants::MATERIAL_BIND_GROUP) @binding(101) var base_map: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(102) var base_sampler: sampler;
@group(constants::MATERIAL_BIND_GROUP) @binding(103) var primary_detail_map: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(104) var primary_detail_sampler: sampler;
@group(constants::MATERIAL_BIND_GROUP) @binding(105) var secondary_detail_map: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(106) var secondary_detail_sampler: sampler;
@group(constants::MATERIAL_BIND_GROUP) @binding(107) var micro_detail_map: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(108) var micro_detail_sampler: sampler;
@group(constants::MATERIAL_BIND_GROUP) @binding(109) var bump_map: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(110) var bump_sampler: sampler;
@group(constants::MATERIAL_BIND_GROUP) @binding(111) var self_illumination_map: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(112) var self_illumination_sampler: sampler;
@group(constants::MATERIAL_BIND_GROUP) @binding(113) var periodic_tables: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(114) var sheen_cube: texture_cube<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(115) var sheen_sampler: sampler;
@group(constants::MATERIAL_BIND_GROUP) @binding(116) var lightmap_page: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(117) var lightmap_sampler: sampler;

// the camera's mip bias for the maps below (an upscaler's below DLAA, as
// bevy_pbr's own maps take it: crate::material::mip_bias): none with
// HALO_MIP_BIAS_OFF (HALO_RT_MIP_BIAS=0, the old), HALO_MIP_BIAS_CENTI
// hundredths of a level added (HALO_RT_MIP_BIAS=<n>)
@if(HALO_MIP_BIAS_CENTI) const MIP_BIAS_OFFSET: f32 = f32(constants::HALO_MIP_BIAS_CENTI) / 100.0;
@if(!HALO_MIP_BIAS_CENTI) const MIP_BIAS_OFFSET: f32 = 0.0;
@if(HALO_MIP_BIAS_OFF) const MIP_BIAS_CAMERA: f32 = 0.0;
@if(!HALO_MIP_BIAS_OFF) const MIP_BIAS_CAMERA: f32 = 1.0;
fn mip_bias() -> f32 {
    return view.mip_bias * MIP_BIAS_CAMERA + MIP_BIAS_OFFSET;
}

// periodic_functions.c's periodic_function_evaluate: the function's table at
// time * 25.6, between its samples (the slides wrapping round)
fn periodic(function: u32, time: f32) -> f32 {
    if function == 0u || function >= 12u {
        return 1.0;
    }
    let t = time * 25.6;
    let fraction = t - trunc(t);
    let index = i32(round(t - fraction)) & 1023;
    let first = textureLoad(periodic_tables, vec2<i32>(index, i32(function)), 0).r;
    var second = textureLoad(periodic_tables, vec2<i32>((index + 1) & 1023, i32(function)), 0).r;
    // (the slides: 6 and 7)
    if function == 6u || function == 7u {
        if first > 0.75 && second < 0.25 {
            second += 1.0;
        }
        let result = (1.0 - fraction) * first + second * fraction;
        return select(result, result - 1.0, result > 1.0);
    }
    return (1.0 - fraction) * first + second * fraction;
}

// the plasma's band at a distance from its value (wrapping round 0 and 1)
fn plasma_band(alpha: f32, value: f32) -> f32 {
    let difference = abs(alpha - value);
    let distance = min(difference, 1.0 - difference);
    let position = distance / 0.1 * 63.0;
    if position >= 63.0 {
        return 0.0;
    }
    let index = u32(position);
    let low = halo.plasma_band[index / 4u][index % 4u];
    let high = halo.plasma_band[(index + 1u) / 4u][(index + 1u) % 4u];
    return mix(low, high, position - f32(index));
}

fn to_gamma(c: vec3<f32>) -> vec3<f32> {
    return pow(max(c, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.2));
}

fn to_linear(c: vec3<f32>) -> vec3<f32> {
    return pow(max(c, vec3<f32>(0.0)), vec3<f32>(2.2));
}

// the reflection pass's term in the game's gamma space (see the top): `n`
// the normal the cube map is looked up about, `nv` the view term's cosine
fn sheen_term(n: vec3<f32>, v: vec3<f32>, nv: f32) -> vec3<f32> {
    let f = saturate(nv) * saturate(nv);
    // the view reflected, in the game's axes (Bevy's (x, y, z) is its
    // (x, -z, y)), as halo_transparent.wesl's cube maps
    let r = reflect(-v, n);
    let cube = to_gamma(textureSample(sheen_cube, sheen_sampler, vec3<f32>(r.x, -r.z, r.y)).rgb);
    let c2 = cube * cube;
    let c4 = c2 * c2;
    let c8 = c4 * c4;
    let tint = mix(halo.sheen_parallel.rgb, halo.sheen_perpendicular.rgb, f);
    let brightness = mix(halo.sheen_parallel.a, halo.sheen_perpendicular.a, f);
    return saturate(mix(c8, cube, tint)) * brightness;
}

// _detail_map_function_*: double biased multiply, multiply, double biased add
fn detail_combine(a: vec3<f32>, b: vec3<f32>, function: u32) -> vec3<f32> {
    switch function {
        case 1u: { return a * b; }
        case 2u: { return a + 2.0 * b - 1.0; }
        default: { return 2.0 * a * b; }
    }
}

@fragment
fn fragment(
    in: VertexOutput,
    @builtin(front_facing) is_front: bool,
) -> FragmentOutput {
    var pbr_input = pbr_input_from_standard_material(in, is_front);

    let time = globals.time;
    // (the maps' mip bias: see mip_bias)
    let bias = mip_bias();
    var uv = in.uv;
    if (halo.modes.w & 8u) != 0u {
        uv += vec2<f32>(
            periodic(halo.texture_functions.x, time / halo.texture_animation.x) * halo.texture_animation.z,
            periodic(halo.texture_functions.y, time / halo.texture_animation.y) * halo.texture_animation.w,
        );
    }
    if (halo.modes.w & 4u) != 0u {
        let map = textureSampleBias(self_illumination_map, self_illumination_sampler, uv, bias);
        let periods = halo.illumination_periods;
        let phases = halo.illumination_phases;
        let primary_value = periodic(halo.illumination_functions.x, (time + phases.x) / periods.x);
        let secondary_value = periodic(halo.illumination_functions.y, (time + phases.y) / periods.y);
        let plasma_value = periodic(halo.illumination_functions.z, (time + phases.z) / periods.z);
        let on = halo.illumination_on;
        let off = halo.illumination_off;
        let primary = mix(off[0].rgb, on[0].rgb, primary_value);
        let secondary = mix(off[1].rgb, on[1].rgb, secondary_value);
        let plasma = off[2].rgb + on[2].rgb * plasma_band(map.a, plasma_value);
        var animated = map.r * primary + map.g * secondary + map.b * plasma;
        var baked = map.r * on[0].rgb + map.g * on[1].rgb + map.b * on[2].rgb;
        var ratio: vec3<f32>;
        if (halo.modes.w & 4096u) != 0u {
            // (saturated as the game's combiners and the bake; the bake's
            // gamma-space product in linear light)
            animated = saturate(animated);
            baked = min(baked, vec3<f32>(1.0));
            let gamma_ratio = select(animated / max(baked, vec3<f32>(1e-4)), vec3<f32>(0.0), baked < vec3<f32>(1e-4));
            ratio = pow(gamma_ratio, vec3<f32>(2.2));
        } else {
            ratio = select(animated / max(baked, vec3<f32>(1e-4)), vec3<f32>(0.0), baked < vec3<f32>(1e-4));
        }
        pbr_input.material.emissive = vec4<f32>(pbr_input.material.emissive.rgb * min(ratio, vec3<f32>(16.0)), pbr_input.material.emissive.a);
    }
    let base = textureSampleBias(base_map, base_sampler, uv, bias);
    let primary = textureSampleBias(primary_detail_map, primary_detail_sampler, uv * halo.detail_scales.xy, bias);
    let secondary = textureSampleBias(secondary_detail_map, secondary_detail_sampler, uv * halo.detail_scales.zw, bias);
    let micro = textureSampleBias(micro_detail_map, micro_detail_sampler, uv * halo.micro_scale.xy, bias);

    var colour: vec3<f32>;
    if (halo.modes.w & 16u) != 0u {
        // a model's detail map, pulled toward neutral where the
        // multipurpose map (here, linear) doesn't ask for it
        // (rasterizer_xbox_models.c's set_environment_shader_pixel_shader)
        let channels = array<f32, 4>(secondary.r, secondary.g, secondary.b, secondary.a);
        var mask = 1.0;
        if halo.modes.x != 0u {
            let channel = channels[(halo.modes.x - 1u) / 2u];
            mask = select(channel, 1.0 - channel, (halo.modes.x & 1u) == 1u);
        }
        let neutral = select(0.5, 1.0, halo.modes.y == 1u);
        // (its gain in micro_scale.x, which a model's detail doesn't use:
        // its departure from neutral strengthened)
        let detail = mix(vec3<f32>(neutral), to_gamma(primary.rgb), mask * halo.micro_scale.x);
        colour = saturate(detail_combine(to_gamma(base.rgb), detail, halo.modes.y));
    } else {
        let w = select(secondary.a, base.a, halo.modes.x != 0u);
        let detail = mix(to_gamma(secondary.rgb), to_gamma(primary.rgb), w);
        colour = saturate(detail_combine(to_gamma(base.rgb), detail, halo.modes.y));
        colour = saturate(detail_combine(colour, to_gamma(micro.rgb), halo.modes.z));
    }
    pbr_input.material.base_color = vec4<f32>(to_linear(colour), pbr_input.material.base_color.a);

    let bump = textureSampleBias(bump_map, bump_sampler, uv * halo.micro_scale.zw, bias);
    if (halo.modes.w & 2u) != 0u {
        pbr_input.material.base_color.a = bump.a;
    }
@if(VERTEX_TANGENTS) {
    if (halo.modes.w & 1u) != 0u {
        let n = normalize(in.world_normal);
        let t = normalize(in.world_tangent.xyz - n * dot(in.world_tangent.xyz, n));
        let b = cross(n, t) * in.world_tangent.w;
        let local = bump.rgb * 2.0 - 1.0;
        var normal = normalize(t * local.x + b * local.y + n * local.z);
        if !is_front {
            normal = -normal;
        }
        pbr_input.N = normal;
    }
}

    // the specular mask the game's passes leave in the frame's alpha: the
    // base map's times the detail maps' (normal type), the detail maps'
    // mixed by the base's (blended), the base map's (blended base
    // specular), each times the micro detail's (for the sheen and the gloss)
    var specular_mask: f32;
    switch halo.modes.x {
        case 1u: { specular_mask = mix(secondary.a, primary.a, base.a); }
        case 2u: { specular_mask = base.a; }
        default: { specular_mask = base.a * ((1.0 - secondary.a) * secondary.a + secondary.a * primary.a); }
    }
    specular_mask *= micro.a;

    // the gloss (see the top): toward a satin, tinted metal where the mask is
    if (halo.modes.w & 16384u) != 0u {
        var m = specular_mask;
        // (and the bump map's colour where it is the mask)
        if (halo.modes.w & 2048u) != 0u {
            m *= dot(bump.rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
        }
        let g = pow(saturate(m * halo.gloss.x), halo.gloss_tint.a);
        let roughness = pbr_input.material.perceptual_roughness;
        let metallic = pbr_input.material.metallic;
        // the metal and the tint only on a greyish base (a coloured metal's
        // reflection, taken from the diffuse layer per channel, greyed and
        // dimmed a10's yellow console keys), and no more metallic than
        // leaves the diffuse's colour reachable; a saturated base turns a
        // smoother dielectric alone
        let base_colour = pbr_input.material.base_color.rgb;
        let brightest = max(max(base_colour.r, base_colour.g), base_colour.b);
        let darkest = min(min(base_colour.r, base_colour.g), base_colour.b);
        let grey = 1.0 - (brightest - darkest) / max(brightest, 1e-4);
        let reachable = max(metallic, 1.0 - brightest * (1.0 - metallic));
        let glossy_metallic = min(max(metallic, mix(metallic, halo.gloss.z, g * grey)), reachable);
        let kept = base_colour * ((1.0 - metallic) / max(1.0 - glossy_metallic, 1e-3));
        pbr_input.material.perceptual_roughness = min(roughness, mix(roughness, halo.gloss.y, g));
        pbr_input.material.metallic = glossy_metallic;
        pbr_input.material.base_color = vec4<f32>(min(kept * mix(vec3<f32>(1.0), halo.gloss_tint.rgb, g * grey * halo.gloss.w), vec3<f32>(1.0)), pbr_input.material.base_color.a);
        // (HALO_RT_GLOSS_VIEW=1: g as the emissive, the rest black)
        if (halo.modes.w & 32768u) != 0u {
            pbr_input.material.base_color = vec4<f32>(vec3<f32>(0.0), pbr_input.material.base_color.a);
            pbr_input.material.metallic = 0.0;
            pbr_input.material.perceptual_roughness = 1.0;
            // (a threshold under 1, sheen.y: white where g reaches it, a
            // tenth of g elsewhere)
            let shown = select(g, select(g * 0.1, 1.0, g >= halo.sheen.y), halo.sheen.y < 1.0);
            pbr_input.material.emissive = vec4<f32>(vec3<f32>(shown * halo.sheen.x), pbr_input.material.emissive.a);
        }
    }

    pbr_input.material.base_color = alpha_discard(
        pbr_input.material.flags,
        pbr_input.material.alpha_cutoff,
        pbr_input.material.base_color
    );

    var out: FragmentOutput;
@if(PREPASS_PIPELINE) {
    if (halo.modes.w & 256u) != 0u {
        var surface = normalize(in.world_normal);
        if !is_front {
            surface = -surface;
        }
        // (pbr_input.N: the bump map's normal, where there is one)
        let bumped = pbr_input.N;
        let v = pbr_input.V;
        let n = select(surface, bumped, (halo.modes.w & 512u) != 0u);
        var nv: f32;
        if (halo.modes.w & 1024u) != 0u {
            // against the camera's forward, as the game's constant C0 (the
            // view space's +z is the camera's back)
            nv = dot(n, view.world_from_view[2].xyz);
        } else {
            nv = dot(select(bumped, surface, (halo.modes.w & 2048u) != 0u), v);
        }
        // the specular mask (above; the bump map's colour where it is the
        // mask multiplies the term below)
        var mask = specular_mask;
        // the lightmap (flag 8192, crate::level::sheen_lightmap): the game's
        // reflection_lightmap_mask pass, the mask times mix(scale, 1, L)
        // where the scale (sheen.w) is under 1, and the frame the sheen is
        // added to, the colour times the lightmap; else the colour lit at 1
        var over = colour;
@if(VERTEX_UVS_B) {
        if (halo.modes.w & 8192u) != 0u {
            let lightmap = textureSample(lightmap_page, lightmap_sampler, in.uv_b).rgb;
            if halo.sheen.w < 1.0 {
                let l = saturate(dot(lightmap, vec3<f32>(0.502, 0.690, 0.314)));
                mask *= mix(halo.sheen.w, 1.0, l);
            }
            over = saturate(colour * lightmap);
        }
}
        var term = sheen_term(n, v, nv) * mask;
        if (halo.modes.w & 2048u) != 0u {
            term *= bump.rgb;
        }
        // in linear light: what it adds in the game's gamma space over that
        // frame (saturating at white), or (sheen.z, HALO_RT_SHEEN_LINEAR=1)
        // the term alone
        var emitted: vec3<f32>;
        if halo.sheen.z > 0.5 {
            emitted = to_linear(term);
        } else {
            emitted = to_linear(min(over + term, vec3<f32>(1.0))) - to_linear(over);
        }
        emitted *= halo.sheen.x * halo.sheen.y;
        pbr_input.material.emissive = vec4<f32>(pbr_input.material.emissive.rgb + emitted, pbr_input.material.emissive.a);
    }
    out = deferred_output(in, pbr_input);
    // a pearl coat (PEARL_COAT): Solarik's G-buffer flag for its second
    // thin film (lommel_math.wesl's pearl_coat_gbuffer)
    if (halo.modes.w & 32u) != 0u {
        out.deferred.a |= 0x40000000u;
    }
    // a plain coat (PLAIN_COAT): lommel_math.wesl's plain_coat_gbuffer
    if (halo.modes.w & 64u) != 0u {
        out.deferred.a |= 0x80000000u;
    }
    // a thin-film coat's lobe sharp (SHARP_COAT, the Elites' armour): both
    // bits, lommel_math.wesl's sharp_coat_gbuffer
    if (halo.modes.w & 128u) != 0u {
        out.deferred.a |= 0xC0000000u;
    }
} @else {
    out.color = apply_pbr_lighting(pbr_input);
    out.color = main_pass_post_lighting_processing(pbr_input, out.color);
}
    return out;
}
