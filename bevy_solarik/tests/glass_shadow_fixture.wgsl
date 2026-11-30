// Synthetic scene I/O for the renderer-owned query boundary.
fn scene_hit_is_miss(ray: Ray) -> bool { return ray.kind == 0u; }
fn scene_hit_material(ray: Ray) -> RawMaterial { return materials[material_ids[ray.instance_custom_data]]; }
fn scene_hit_alpha(ray: Ray, uv: vec2f) -> f32 { return resolve_material_alpha(scene_hit_material(ray), uv); }
fn scene_requires_ordered_transport() -> bool { return (sky_light.material_transport_flags & (MATERIAL_FLAG_ALPHA_BLEND | MATERIAL_FLAG_DIFFUSE_BLEND)) != 0u; }
struct RawMaterial { flags: u32 }
struct ResolvedMaterial { base_color: vec3f, reflectance: f32 }
struct ResolvedRayHitFull { world_position: vec3f, geometric_world_normal: vec3f, material: ResolvedMaterial, uv: vec2f }
struct Ray { kind: u32, instance_custom_data: u32, t: f32 }
struct SkyLight { material_transport_flags: u32 }
var<private> sky_light: SkyLight;
var<private> work: vec3<u32>;
const MATERIAL_FLAG_ALPHA_BLEND: u32 = 1u;
const MATERIAL_FLAG_DIFFUSE_BLEND: u32 = 2u;
const RAY_QUERY_INTERSECTION_NONE: u32 = 0u;
const RAY_T_MIN: f32 = 0.001;
const RAY_FLAG_TERMINATE_ON_FIRST_HIT: u32 = 1u;
var<private> materials: array<RawMaterial, 1>;
var<private> material_ids: array<u32, 1>;
@group(0) @binding(0) var<storage> config: array<vec4f>;
@group(0) @binding(1) var<storage, read_write> output: array<vec4f>;
fn trace_glass_ray(origin: vec3f, direction: vec3f, lo: f32, hi: f32) -> Ray {
    work.x += 1u;
    let t = ceil(lo);
    if t > config[1].y || t > hi { return Ray(0u,0u,hi); }
    return Ray(1u,0u,t);
}
fn trace_ray(origin: vec3f, direction: vec3f, lo: f32, hi: f32, flags: u32) -> Ray {
    work.y += 1u;
    let solid = config[2].z == 1.0 || config[0].a >= 0.5;
    let hit = config[1].y >= 1.0 && hi >= 1.0 && solid;
    return Ray(u32(hit),0u,1.0);
}
fn resolve_ray_hit_full(ray: Ray) -> ResolvedRayHitFull {
    work.z += 1u;
    return ResolvedRayHitFull(vec3(0.0,0.0,ray.t), vec3(0.0,0.0,1.0),
        ResolvedMaterial(config[0].rgb,config[1].x),vec2(0.0));
}
fn resolve_material_alpha(material: RawMaterial, uv: vec2f) -> f32 { return config[0].a; }
// The synthetic panes walked in order, front to back, as the production
// single traversal must agree with, through its per-pane energy.
struct TransmissionRay { energy: vec4f, distance: f32 }
// (production's trace_shadow_transport_from calls this; every ray here starts at RAY_T_MIN)
fn trace_transmission_ray_from(origin: vec3f, direction: vec3f, ray_t_min: f32, ray_t_max: f32, include_coverage: bool, closest: bool) -> TransmissionRay {
    return trace_transmission_ray(origin, direction, ray_t_max, include_coverage, closest);
}
fn trace_transmission_ray(origin: vec3f, direction: vec3f, ray_t_max: f32, include_coverage: bool, closest: bool) -> TransmissionRay {
    var energy = vec4(1.0);
    var lo = RAY_T_MIN;
    loop {
        if ray_t_max < lo { return TransmissionRay(energy, max(ray_t_max, 0.0)); }
        let ray = trace_glass_ray(origin, direction, lo, ray_t_max);
        if scene_hit_is_miss(ray) { return TransmissionRay(energy, ray_t_max); }
        let flags = scene_hit_material(ray).flags;
        if (flags & (MATERIAL_FLAG_ALPHA_BLEND | MATERIAL_FLAG_DIFFUSE_BLEND)) == 0u { return TransmissionRay(vec4(0.0), ray.t); }
        let hit = resolve_ray_hit_full(ray);
        let alpha = clamp(scene_hit_alpha(ray, hit.uv), 0.0, 1.0);
        energy *= shadow_pane_energy((flags & MATERIAL_FLAG_ALPHA_BLEND) != 0u, -direction,
            hit.geometric_world_normal, hit.material.base_color, alpha, hit.material.reflectance, include_coverage);
        if all(energy.rgb <= vec3(0.0)) { return TransmissionRay(vec4(0.0), ray.t); }
        lo = ray.t + RAY_T_MIN;
    }
    return TransmissionRay(vec4(0.0), 0.0);
}
@compute @workgroup_size(1)
fn probe() {
    materials[0].flags = select(MATERIAL_FLAG_ALPHA_BLEND,MATERIAL_FLAG_DIFFUSE_BLEND,config[1].w>0.0);
    if config[2].x>0.0 { materials[0].flags=0u; }
    if config[2].z>0.0 { materials[0].flags=0u; }
    sky_light.material_transport_flags = materials[0].flags;
    let cosine=config[2].y;
    let direction=vec3(sqrt(1.0-cosine*cosine),0.0,cosine);
    output[0]=trace_shadow_transmission_impl(vec3(0.0),direction,config[1].z,
        config[1].w<2.0 && config[2].w==0.0);
    output[1]=vec4(vec3<f32>(work),0.0);
}
