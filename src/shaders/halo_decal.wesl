// A game decal (src/decals.rs), drawn over the lit, traced picture. The
// game draws its decals before its fog; here the environment fog is laid on
// the picture before the transparent pass (src/fog.rs draw_fog_before), so
// a decal fades toward its blend's neutral by the fog's coverage at its own
// depth (decal_fog; the user's report of 7 December 2026, HALO_RT_DECAL_FOG=0
// the old), as the level's transparent surfaces and the sprites do; the
// water layer's, which the game draws after its fog, does not. The colour each
// framebuffer blend function takes is the Xbox combiners'
// (rasterizer_xbox_decals.c), in the display's encoding, with t the bitmap's
// colour, c the decal's and i its intensity:
//   multiply         f = i (t + (1 - t)(1 - c)) + 1 - i         dst * f
//   double multiply  f = i (t + (0.5 - t)(1 - c)) + (1 - i) 0.5  dst * 2f
//   add, max, ...    e = i t c                                  dst + e, ...
//   alpha blend      t c over, by i times the bitmap's alpha
// Factors become linear ones (what multiplying the encoded colour does to
// the linear); added colours are written as they are, so they show as that
// colour (Bevy's materials apply the camera's exposure in their own shaders;
// these write past them). An alpha blend, which would need the light on it,
// multiplies toward its colour instead.

import bevy_pbr::render::forward_io::VertexOutput;
import bevy_pbr::render::mesh_view_bindings::view;

struct HaloDecal {
    // the decal's colour (display-encoded), its intensity
    color: vec4<f32>,
    // x: framebuffer blend function, y: what a displayed 1 is written as, z: 1 to
    // cut away below half the bitmap's alpha (the alpha-tested layer), w: 1
    // to show it in magenta (debugging)
    mode: vec4<f32>,
    // x: 1 to fade by the environment fog at its depth
    fog: vec4<f32>,
}

// the environment fog (halo_fog.wesl's first five; crate::fog::fog_layers),
// one buffer every material shares (src/fog.rs HaloFog::layers: the camera's
// planar density left out, found here from the view. Every copy of this
// struct the same: halo_transparent.wesl, halo_sprite.wesl, halo_decal.wesl;
// these shaders import no module of their own, so each holds a copy)
struct HaloFogLayers {
    atmospheric_color: vec4<f32>,
    atmospheric: vec4<f32>,
    plane: vec4<f32>,
    planar_color: vec4<f32>,
    planar: vec4<f32>,
}

@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> decal: HaloDecal;
@group(constants::MATERIAL_BIND_GROUP) @binding(1) var map: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(2) var map_sampler: sampler;
@group(constants::MATERIAL_BIND_GROUP) @binding(3) var<storage, read> fog_layers: HaloFogLayers;

// a 16-texel density texture's coordinate as the texel it falls on
fn fog_texel(u: f32) -> f32 {
    return saturate((u * 16.0 - 0.5) / 15.0);
}

// the environment fog's coverage at a view depth and a point (halo_fog.wesl,
// without the water's case; halo_transparent.wesl's and halo_sprite.wesl's)
fn fog_coverage(view_depth: f32, position: vec3<f32>) -> f32 {
    let height = dot(fog_layers.plane.xyz, position) - fog_layers.plane.w;
    let range = max(fog_layers.atmospheric.y - fog_layers.atmospheric.x, 1e-4);
    let atmospheric = fog_layers.atmospheric_color.a * fog_texel((view_depth - fog_layers.atmospheric.x) / range);
    let distance = smoothstep(0.0, 1.0, fog_texel(view_depth / max(fog_layers.planar.x, 1e-4)));
    let under = smoothstep(0.0, 1.0, fog_texel(-height / max(fog_layers.planar.y, 1e-4)));
    // (how far the camera is under the plane, from the view: the material's
    // fog leaves it out)
    let eye = saturate(-(dot(fog_layers.plane.xyz, view.world_position) - fog_layers.plane.w) / max(fog_layers.planar.y, 1e-4));
    let planar = fog_layers.planar_color.a * mix(distance * under, distance, eye);
    return 1.0 - (1.0 - atmospheric) * (1.0 - planar);
}

// the fog's coverage at the decal (0 for the water layer's, or with the
// switch off)
fn decal_fog(in: VertexOutput) -> f32 {
    if decal.fog.x < 0.5 || (fog_layers.atmospheric_color.a <= 0.0 && fog_layers.planar_color.a <= 0.0) {
        return 0.0;
    }
    let forward = -normalize(view.world_from_view[2].xyz);
    return fog_coverage(dot(in.world_position.xyz - view.world_position, forward), in.world_position.xyz);
}

fn srgb_encode(linear: vec3<f32>) -> vec3<f32> {
    let low = linear * 12.92;
    let high = 1.055 * pow(max(linear, vec3(0.0)), vec3(1.0 / 2.4)) - 0.055;
    return select(high, low, linear <= vec3(0.0031308));
}

fn srgb_decode(encoded: vec3<f32>) -> vec3<f32> {
    let low = encoded / 12.92;
    let high = pow((max(encoded, vec3(0.0)) + 0.055) / 1.055, vec3(2.4));
    return select(high, low, encoded <= vec3(0.04045));
}

// the camera's mip bias for the maps (an upscaler's below DLAA, as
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

@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    let sample = textureSampleBias(map, map_sampler, in.uv, mip_bias());
    if decal.mode.z > 0.5 && sample.a < 0.5 {
        discard;
    }
    let t = srgb_encode(sample.rgb);
    let c = decal.color.rgb;
    let i = decal.color.a;
    let scale = decal.mode.y;
    // (the fog's coverage: a factor faded toward 1, a contribution toward 0)
    let fogged = decal_fog(in);
    // (debugging: magenta, multiplied in or added, faded by the fog as the
    // decal is: where multiplied, what is left of the green is the fog's
    // coverage)
    if decal.mode.w > 0.5 {
        let mode = u32(decal.mode.x);
        if mode == 0u || mode == 1u || mode == 2u {
            return vec4(mix(vec3(1.0, 0.0, 1.0), vec3(1.0), fogged), 1.0);
        }
        return vec4(vec3(0.5 * scale, 0.0, 0.5 * scale) * (1.0 - fogged), 1.0);
    }
    switch u32(decal.mode.x) {
        // multiply, min (min's toward white)
        case 1u, 5u: {
            let f = i * (t + (1.0 - t) * (1.0 - c)) + 1.0 - i;
            if u32(decal.mode.x) == 5u {
                return vec4(srgb_decode(mix(f, vec3(1.0), fogged)) * scale, 1.0);
            }
            return vec4(mix(srgb_decode(f), vec3(1.0), fogged), 1.0);
        }
        // double multiply
        case 2u: {
            let f = i * (t + (0.5 - t) * (1.0 - c)) + (1.0 - i) * 0.5;
            return vec4(mix(srgb_decode(2.0 * f), vec3(1.0), fogged), 1.0);
        }
        // alpha blend (multiplying toward its colour)
        case 0u: {
            let f = mix(vec3(1.0), t * c, i * sample.a);
            return vec4(mix(srgb_decode(f), vec3(1.0), fogged), 1.0);
        }
        // alpha multiply add: premultiplied
        case 7u: {
            return vec4(srgb_decode(i * t * c) * scale, i * sample.a) * (1.0 - fogged);
        }
        // add, reverse subtract, max
        default: {
            return vec4(srgb_decode(i * t * c) * scale * (1.0 - fogged), 1.0);
        }
    }
}
