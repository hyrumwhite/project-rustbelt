import bevy_pbr::deferred::types::unpack_24bit_normal;
import bevy_pbr::render::rgb9e5::rgb9e5_to_vec3_;
import bevy_render::utils::octahedral_decode;
import bevy_render::view::View;
import bevy_render::view::depth_ndc_to_view_z;
import bevy_solarik::scene::raytracing_scene_bindings::ResolvedMaterial;
import bevy_solarik::scene::raytracing_scene_bindings::surface_ray_epsilon;



struct ResolvedGPixel {
    world_position: vec3<f32>,
    world_normal: vec3<f32>,
    material: ResolvedMaterial,
}

fn gpixel_resolve(gpixel: vec4<u32>, depth: f32, pixel_id: vec2<u32>, view_size: vec2<f32>, world_from_clip: mat4x4<f32>) -> ResolvedGPixel {
    let world_position = reconstruct_world_position(pixel_id, depth, view_size, world_from_clip);
    let world_normal = octahedral_decode(unpack_24bit_normal(gpixel.a));

    let base_rough = unpack4x8unorm(gpixel.r);
    let base_color = pow(base_rough.rgb, vec3(2.2));
    let perceptual_roughness = base_rough.a;
    let roughness = perceptual_roughness * perceptual_roughness;
    let props = unpack4x8unorm(gpixel.b);
    let reflectance = props.r;
    let metallic = props.g;
    let emissive = rgb9e5_to_vec3_(gpixel.g);
    let gaussian_weight = select(0.0, props.a, (gpixel.a & 0x08000000u) != 0u);
    let transmission=select(0.0,props.a,(gpixel.a&0x20000000u)!=0u);
    // Bevy's deferred packing keeps the clear coat in props.a (strength in
    // the low four bits, perceptual roughness up to 0.5 in the high four)
    // unless a Gaussian or transmission flag claims it.
    let coat_props = select(u32(round(props.a * 255.0)), 0u, (gpixel.a & 0x28000000u) != 0u);
    let clearcoat = f32(coat_props & 0x0fu) / 15.0;
    let clearcoat_perceptual_roughness = f32(coat_props >> 4u) / 30.0;
    let material = ResolvedMaterial(base_color, emissive, reflectance, perceptual_roughness, roughness, metallic, transmission, vec4(0.0), gaussian_weight, (gpixel.a & 0x10000000u) != 0u,
        clearcoat, clearcoat_perceptual_roughness, gpixel_pearl_coat(gpixel), gpixel_plain_coat(gpixel), vec4(0.0));

    return ResolvedGPixel(world_position, world_normal, material);
}

// The coat kind in the flags' two top bits: bit 30 alone a pearl coat, bit 31
// alone a plain coat, neither the ordinary thin film, both the ordinary thin
// film marked sharp, its lobe taking specular_gi's sharp rule (the Elites'
// armour in the viewer; lommel_math's sharp_coat_gbuffer). gpixel_resolve
// decodes pearl and plain exclusively, so a marked pixel is neither.
fn gpixel_sharp_coat(gpixel: vec4<u32>) -> bool {
    return (gpixel.a & 0xC0000000u) == 0xC0000000u;
}
// (bit 30 alone: a pearl coat, lommel_math's pearl_coat_gbuffer)
fn gpixel_pearl_coat(gpixel: vec4<u32>) -> bool {
    return (gpixel.a & 0xC0000000u) == 0x40000000u;
}
// (bit 31 alone: a plain coat, lommel_math's plain_coat_gbuffer)
fn gpixel_plain_coat(gpixel: vec4<u32>) -> bool {
    return (gpixel.a & 0xC0000000u) == 0x80000000u;
}

fn reconstruct_world_position(pixel_id: vec2<u32>, depth: f32, view_size: vec2<f32>, world_from_clip: mat4x4<f32>) -> vec3<f32> {
    let uv = (vec2<f32>(pixel_id) + 0.5) / view_size;
    let xy_ndc = (uv - vec2(0.5)) * vec2(2.0, -2.0);
    let world_pos = world_from_clip * vec4(xy_ndc, depth, 1.0);
    return world_pos.xyz / world_pos.w;
}

// The pixel's surface's geometric normal, from the depths round it: on each
// axis the neighbour nearer in depth (so a silhouette's far side is left
// out), the cross product of the two steps, turned to the shading normal's
// side. The world cache keys its cells by the geometric normal of the GI
// rays' hits (floor(2n)); a camera pixel keyed by its normal-mapped shading
// normal found another key wherever the map tilted a component past a
// step (in c20's halls, 73% of the pixels found no cell, so no light
// candidates by place).
fn pixel_geometric_normal(pixel_id: vec2<u32>, depth: f32, shading_normal: vec3<f32>, view_size: vec2<f32>, world_from_clip: mat4x4<f32>, depth_buffer: texture_depth_2d) -> vec3<f32> {
    let p = vec2<i32>(pixel_id);
    let limit = vec2<i32>(view_size) - 1;
    let centre = reconstruct_world_position(pixel_id, depth, view_size, world_from_clip);
    var axes: array<vec3<f32>, 2>;
    for (var axis = 0u; axis < 2u; axis++) {
        let step = select(vec2(0, 1), vec2(1, 0), axis == 0u);
        let plus = clamp(p + step, vec2(0), limit);
        let minus = clamp(p - step, vec2(0), limit);
        let depth_plus = textureLoad(depth_buffer, plus, 0);
        let depth_minus = textureLoad(depth_buffer, minus, 0);
        let use_plus = depth_minus == 0.0 || (depth_plus != 0.0 && abs(depth_plus - depth) <= abs(depth_minus - depth));
        let other = select(minus, plus, use_plus);
        let other_depth = select(depth_minus, depth_plus, use_plus);
        if other_depth == 0.0 || all(other == p) {
            return shading_normal;
        }
        let position = reconstruct_world_position(vec2<u32>(other), other_depth, view_size, world_from_clip);
        axes[axis] = select(centre - position, position - centre, use_plus);
    }
    let normal = cross(axes[0], axes[1]);
    let length_squared = dot(normal, normal);
    if length_squared <= 0.0 {
        return shading_normal;
    }
    let unit = normal / sqrt(length_squared);
    return select(-unit, unit, dot(unit, shading_normal) >= 0.0);
}

// Whether a pixel's ray origins keep to its normal's side
// (raytracing_scene_bindings' pull_toward_camera, `keep_side`): a thin
// surface (a leaf, diffuse transmission), or one seen from its back: its
// normal facing away from the camera by more than a normal map leans one,
// or clearly against the surface the depths round it make (a two-sided
// cut-out, a30's bushes and firs, whose normal is its front's). A normal
// facing away by a little and not against that surface is a normal map's
// tilt at a grazing look (a10's door faces, its tube's ribs), and its origin
// may move to the camera's side. (The depths' face alone kept the ribs'
// dashes, its neighbours being the floor at the seam; the lean alone left
// 2200 of a30's leaf pixels darker.)
fn pixel_keeps_side(pixel_id: vec2<u32>, depth: f32, position: vec3<f32>, normal: vec3<f32>, thin: bool,
    camera_position: vec3<f32>, view_size: vec2<f32>, world_from_clip: mat4x4<f32>, depth_buffer: texture_depth_2d) -> bool {
    if thin { return true; }
    let toward = normalize(camera_position - position);
    let lean = dot(normal, toward);
    if lean > 0.0 { return false; }
    // (a normal map leans a normal past the view by a little: a10's door
    // faces by a cosine of 0.15 at the most; more is a back)
    if lean <= -PIXEL_KEEPS_SIDE_LEAN { return true; }
    // (and against the surface: the depths' face, which at a seam can be
    // the other surface's, so only a clear opposition counts)
    let face = pixel_geometric_normal(pixel_id, depth, toward, view_size, world_from_clip, depth_buffer);
    return dot(face, normal) < -0.5;
}
const PIXEL_KEEPS_SIDE_LEAN: f32 = 0.25;

@if((RASTER_SUBPIXEL_BITS))
const RASTER_SUBPIXEL_STEP: f32 = 1.0 / f32(1u << constants::RASTER_SUBPIXEL_BITS);
// Vulkan's guaranteed minimum, used by tools without adapter specialization.
@if((!(RASTER_SUBPIXEL_BITS)))
const RASTER_SUBPIXEL_STEP: f32 = 1.0 / 16.0;

// How far a ray leaving this pixel's surface starts off it
// (surface_ray_epsilon): the raster's snapping counted as ReSTIR DI counts
// it, none for the surfaces whose depth is an analytic intersection's, the
// finite canopy's and the Gaussians' (`gbuffer_a`'s flags 0x28000000).
// (SOLARIK_SHADER_DEFS=RAY_OFFSET_FIXED the old millimetre)
fn pixel_ray_offset(gbuffer_a: u32, pixel_id: vec2u, depth: f32, position: vec3f, normal: vec3f,
    camera_position: vec3f, view_size: vec2f, world_from_clip: mat4x4f) -> f32 {
    var raster_error = 0.0;
    if (gbuffer_a & 0x28000000u) == 0u {
        raster_error = raster_reconstruction_error(pixel_id, depth, normal, view_size, world_from_clip, RASTER_SUBPIXEL_STEP);
    }
    return surface_ray_epsilon(position, camera_position, raster_error);
}

// Rasterized vertices have quantized framebuffer XY. Interpolating their depth
// and unprojecting the exact pixel centre can therefore fall below the surface.
// Propagate one subpixel step through the homogeneous quotient, onto the normal.
// A full step covers truncation as well as nearest rounding. The caller omits
// this term for analytic primary intersections, whose depth is not interpolated.
fn raster_reconstruction_error(pixel_id: vec2u, depth: f32, normal: vec3f,
    view_size: vec2f, world_from_clip: mat4x4f, subpixel_step: f32) -> f32 {
    let ndc = ((vec2f(pixel_id) + 0.5) / view_size - 0.5) * vec2f(2.0, -2.0);
    let h = world_from_clip * vec4f(ndc, depth, 1.0);
    let position = h.xyz / h.w;
    let dx = (world_from_clip[0].xyz - position * world_from_clip[0].w) / h.w;
    let dy = (world_from_clip[1].xyz - position * world_from_clip[1].w) / h.w;
    return 2.0 * subpixel_step * (abs(dot(normal, dx)) / view_size.x
        + abs(dot(normal, dy)) / view_size.y);
}

// Reject if tangent plane differs more than 0.3% or angle between normals more than 90 degrees
fn pixel_dissimilar(depth: f32, world_position: vec3<f32>, other_world_position: vec3<f32>, normal: vec3<f32>, other_normal: vec3<f32>, view: View) -> bool {
    // https://developer.download.nvidia.com/video/gputechconf/gtc/2020/presentations/s22699-fast-denoising-with-self-stabilizing-recurrent-blurs.pdf#page=45
    let tangent_plane_distance = abs(dot(normal, other_world_position - world_position));
    let view_z = -depth_ndc_to_view_z(depth, view.clip_from_view, view.view_from_clip);

    return tangent_plane_distance / view_z > 0.003 || dot(normal, other_normal) < 0.0;
}

// A previous frame's pixel unlike this one's (see `pixel_dissimilar`), in the
// world or else in each frame's view: a surface carried with the camera (the
// first-person arms and weapon) keeps its place in the view while the world
// moves past, so walking failed every pixel of it by the world's measure, and
// they shaded from fresh samples alone, sparse and jumping, while anything
// still kept its history.
fn temporal_pixel_dissimilar(depth: f32, world_position: vec3<f32>, previous_world_position: vec3<f32>, normal: vec3<f32>, previous_normal: vec3<f32>, view: View, previous_view_from_world: mat4x4<f32>) -> bool {
    if !pixel_dissimilar(depth, world_position, previous_world_position, normal, previous_normal, view) { return false; }
    let view_position = (view.view_from_world * vec4(world_position, 1.0)).xyz;
    let previous_view_position = (previous_view_from_world * vec4(previous_world_position, 1.0)).xyz;
    let view_normal = (view.view_from_world * vec4(normal, 0.0)).xyz;
    let previous_view_normal = (previous_view_from_world * vec4(previous_normal, 0.0)).xyz;
    let tangent_plane_distance = abs(dot(view_normal, previous_view_position - view_position));
    return tangent_plane_distance / max(-view_position.z, 1e-4) > 0.003 || dot(view_normal, previous_view_normal) < 0.0;
}

fn permute_pixel(pixel_id: vec2<u32>, frame_index: u32, view_size: vec2<f32>) -> vec2<u32> {
    let r = frame_index;
    let offset = vec2(r & 3u, (r >> 2u) & 3u);
    var shifted_pixel_id = pixel_id + offset;
    shifted_pixel_id ^= vec2(3u);
    shifted_pixel_id -= offset;
    return min(shifted_pixel_id, vec2<u32>(view_size - 1.0));
}
