// The sky, for DLSS-RR's transparency overlay (src/sky_overlay.rs): where
// nothing in the level is behind the pixel (the depth prepass's and the main
// pass's depth both clear: the skybox, the sky model's layers and whatever
// transparent surface the game draws over them), the picture as it is, at an
// alpha of 1; elsewhere nothing. RR upscales the overlay without denoising
// it: the sky is drawn by the rasterizer, without noise, and as noisy light
// RR smoothed a starfield away.
//
// The overlay stops SKY_OVERLAY_INSET pixels short of anything else (src/
// sky_overlay.rs, HALO_RT_SKY_OVERLAY_INSET): its alpha is all or nothing at
// the render resolution, on this frame's jittered depth, and RR lays it over
// its output without its history, so along every silhouette against the sky
// it undid RR's antialiasing, another edge each frame. The sky left out is in
// RR's picture too, a pixel or two of it denoised.

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;

@group(0) @binding(0) var colour: texture_2d<f32>;
@group(0) @binding(1) var depth: texture_depth_2d;
// the main pass's: the glass's sky masks are in it (src/material.rs)
@group(0) @binding(2) var scene_depth: texture_depth_2d;

@if(SKY_OVERLAY_INSET) const INSET: i32 = i32(constants::SKY_OVERLAY_INSET);

fn is_sky(pixel: vec2<i32>) -> bool {
    return textureLoad(depth, pixel, 0) <= 0.0 && textureLoad(scene_depth, pixel, 0) <= 0.0;
}

@fragment
fn fragment(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(in.position.xy);
    if !is_sky(pixel) {
        return vec4(0.0);
    }
    @if(SKY_OVERLAY_INSET) {
        // (the view's own corner of the textures, the overlay's size: past it
        // below DLAA is no part of the picture)
        let last = vec2<i32>(round(in.position.xy / in.uv)) - 1;
        for (var y = -INSET; y <= INSET; y++) {
            for (var x = -INSET; x <= INSET; x++) {
                if !is_sky(clamp(pixel + vec2(x, y), vec2(0), last)) {
                    return vec4(0.0);
                }
            }
        }
    }
    return vec4(textureLoad(colour, pixel, 0).rgb, 1.0);
}
