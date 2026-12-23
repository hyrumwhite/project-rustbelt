//! The game's decals, drawn here (ROADMAP: effects in the viewer, step 2).
//! With `game.bevy_bridge_viewer_decals`, the game draws no decals into its
//! overlay: each frame it shares those it would have drawn
//! ([`halo_bridge::Decal`]: quads, bitmap, blend, colour, intensity). Each
//! becomes a mesh of its own, kept from frame to frame by its datum index,
//! drawn unlit over the lit, traced picture (the transparent pass, before
//! DLSS, after the environment fog) with its framebuffer blend: bullet holes
//! and blood multiply the light on the surface as they would its colour;
//! burns' glows add radiance; each faded by the fog at its depth
//! ([`decal_fog`], `shaders/halo_decal.wesl`). Decals are not in the
//! ray-traced scene, so reflections don't show them.
//!
//! The level's own decals (permanent: c10's blood) the game makes as their
//! cluster comes into the potentially visible set and deletes as it leaves,
//! where its renderer stopped drawing the cluster's walls; this draws every
//! cluster, so they are kept, by their shape, until the structure BSP
//! changes, and one the game makes again takes the kept one's place.

use crate::bridge::{BridgeLevel, BridgeLink};
use bevy::{
    asset::{embedded_asset, RenderAssetUsages},
    mesh::{Indices, MeshVertexBufferLayoutRef, PrimitiveTopology},
    pbr::{MaterialPipeline, MaterialPipelineKey},
    platform::collections::HashMap,
    prelude::*,
    render::render_resource::{
        AsBindGroup, BlendComponent, BlendFactor, BlendOperation, BlendState, RenderPipelineDescriptor,
        ShaderType, SpecializedMeshPipelineError,
    },
    shader::ShaderRef,
};
use halo_bridge::{
    Decal, DECAL_BLEND_ADD, DECAL_BLEND_ALPHA, DECAL_BLEND_ALPHA_MULTIPLY_ADD, DECAL_BLEND_DOUBLE_MULTIPLY,
    DECAL_BLEND_MAX, DECAL_BLEND_MIN, DECAL_BLEND_MULTIPLY, DECAL_BLEND_REVERSE_SUBTRACT,
};
use halo_map::math::{halo_to_bevy, METERS_PER_WORLD_UNIT};

pub struct DecalsPlugin;

impl Plugin for DecalsPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "shaders/halo_decal.wesl");
        app.add_plugins(MaterialPlugin::<DecalMaterial>::default())
            .init_resource::<Decals>()
            .add_systems(Update, follow_decals);
    }
}

#[derive(ShaderType, Clone, Copy, Debug, Default, PartialEq)]
struct DecalParams {
    /// the decal's colour (display-encoded), its intensity
    color: Vec4,
    /// framebuffer blend function, what a displayed 1 is written as, 1 to cut away
    /// below half the bitmap's alpha
    mode: Vec4,
    /// x: 1 to fade by the environment fog at the decal's depth (see
    /// [`decal_fog`])
    fog: Vec4,
}

#[derive(Asset, AsBindGroup, TypePath, Debug, Clone)]
#[bind_group_data(DecalKey)]
#[data(0, DecalParams)]
pub struct DecalMaterial {
    /// (A `data` binding, as the transparent material's: a fading decal's
    /// params change every frame, and in b40's fights 330 decals a frame
    /// were each given a new buffer and bind group, 5.8 ms; the data
    /// binding is an upload.)
    params: DecalParams,
    #[texture(1)]
    #[sampler(2)]
    map: Handle<Image>,
    /// the game's environment fog ([`crate::fog::fog_layers`], shared): the
    /// decal fades by its own (see [`decal_fog`])
    #[storage(3, read_only)]
    fog: Handle<bevy::render::storage::ShaderBuffer>,
    blend: u8,
}

/// Whether decals fade by the environment fog at their own depth. The
/// user's report of 7 December 2026, "Decals are rendered before fog"
/// (c10_1796700066662.png, c10_1796700149797.png: c10's swamp, a blood
/// decal in the mist at its full strength): the environment fog is laid on
/// the picture before the transparent pass (src/fog.rs draw_fog_before,
/// since 24 November), and decals, drawn in that pass, multiplied and added
/// over the fogged picture. Now each fades toward its blend's neutral by
/// the fog's coverage at its depth, as the level's transparent surfaces and
/// the effects' sprites do (`shaders/halo_decal.wesl`); the water layer's
/// (layer 4, which the game draws after its fog) as before.
/// `HALO_RT_DECAL_FOG=0`: none, as before. Read once.
fn decal_fog() -> bool {
    static ON: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| decal_fog_from(std::env::var("HALO_RT_DECAL_FOG").ok().as_deref()));
    *ON
}

/// The switch's text: off for `0`, else on.
fn decal_fog_from(text: Option<&str>) -> bool {
    text.is_none_or(|text| text.trim() != "0")
}

/// The pipeline a decal needs: its blend.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct DecalKey {
    blend: u8,
}

impl bevy::render::render_resource::AsBindGroupShaderType<DecalParams> for DecalMaterial {
    fn as_bind_group_shader_type(&self, _images: &bevy::render::render_asset::RenderAssets<bevy::render::texture::GpuImage>) -> DecalParams {
        self.params
    }
}

impl From<&DecalMaterial> for DecalKey {
    fn from(material: &DecalMaterial) -> Self {
        DecalKey { blend: material.blend }
    }
}

impl Material for DecalMaterial {
    fn fragment_shader() -> ShaderRef {
        "embedded://halo_rt/shaders/halo_decal.wesl".into()
    }

    fn alpha_mode(&self) -> AlphaMode {
        AlphaMode::Blend
    }

    fn enable_prepass() -> bool {
        false
    }

    fn enable_shadows() -> bool {
        false
    }

    fn specialize(
        _pipeline: &MaterialPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        _layout: &MeshVertexBufferLayoutRef,
        key: MaterialPipelineKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        // (either side: the game's quads face either way)
        descriptor.primitive.cull_mode = None;
        // (the camera's mip bias: see crate::material::mip_bias)
        crate::material::push_mip_bias_defs(descriptor);
        // drawn on the surface, in front of it (the game's z bias)
        if let Some(depth) = descriptor.depth_stencil.as_mut() {
            depth.depth_write_enabled = Some(false);
            // (held to crate::material::depth_bias_clamp: the user's report
            // of 7 December 2026; HALO_RT_STRUCTURE_DEPTH_BIAS_CLAMP=0 the old)
            depth.bias = crate::material::decal_depth_bias();
            // (HALO_RT_DECAL_DEBUG=2: seen through everything)
            if std::env::var("HALO_RT_DECAL_DEBUG").is_ok_and(|v| v == "2") {
                depth.depth_compare = Some(bevy::render::render_resource::CompareFunction::Always);
            }
        }
        let component = |src_factor, dst_factor, operation| BlendComponent { src_factor, dst_factor, operation };
        let keep_alpha = component(BlendFactor::Zero, BlendFactor::One, BlendOperation::Add);
        let color = match key.bind_group_data.blend {
            // dst * f (an alpha blend multiplies toward its colour)
            DECAL_BLEND_MULTIPLY | DECAL_BLEND_DOUBLE_MULTIPLY | DECAL_BLEND_ALPHA => {
                component(BlendFactor::Dst, BlendFactor::Zero, BlendOperation::Add)
            }
            DECAL_BLEND_ADD => component(BlendFactor::One, BlendFactor::One, BlendOperation::Add),
            DECAL_BLEND_REVERSE_SUBTRACT => component(BlendFactor::One, BlendFactor::One, BlendOperation::ReverseSubtract),
            DECAL_BLEND_MIN => component(BlendFactor::One, BlendFactor::One, BlendOperation::Min),
            DECAL_BLEND_MAX => component(BlendFactor::One, BlendFactor::One, BlendOperation::Max),
            DECAL_BLEND_ALPHA_MULTIPLY_ADD => component(BlendFactor::One, BlendFactor::OneMinusSrcAlpha, BlendOperation::Add),
            _ => component(BlendFactor::Zero, BlendFactor::One, BlendOperation::Add),
        };
        if let Some(fragment) = descriptor.fragment.as_mut() {
            for target in fragment.targets.iter_mut().flatten() {
                target.blend = Some(BlendState { color, alpha: keep_alpha });
            }
        }
        Ok(())
    }
}

/// The decals made, by datum index, for the level shown.
#[derive(Resource, Default)]
struct Decals {
    scenario: String,
    /// The structure BSP the permanent decals are of.
    bsp: i32,
    tracked: HashMap<u32, Tracked>,
    /// Permanent decals the game no longer shares, by their shape.
    kept: HashMap<Shape, Tracked>,
    /// Counts the game's frames seen, for forgetting decals long unseen.
    frame: u64,
    last_frame_index: u32,
    /// How many the game shared last (for the log).
    shared: usize,
    radiance_scale: f32,
}

struct Tracked {
    entity: Entity,
    material: Handle<DecalMaterial>,
    /// What makes it the same decal: a datum index the game reuses for a
    /// new decal gets new geometry
    shape: Shape,
    params: DecalParams,
    last_seen: u64,
    shown: bool,
    /// The level's own (the game's permanent decal)
    permanent: bool,
}

/// A decal's bitmap, blend, quad count and first vertex (1024ths of a
/// world unit).
type Shape = (u32, u8, u8, u32, [i32; 3]);

/// A decal unseen for this many of the game's frames (out of view, or gone)
/// is let go of; one seen again is made again.
const FORGET_AFTER_FRAMES: u64 = 600;

impl Tracked {
    fn shape(decal: &Decal, vertices: &[halo_bridge::DecalVertex]) -> Shape {
        let first = vertices.first().map_or([0; 3], |v| v.position.map(|x| (x * 1024.0) as i32));
        (decal.map, decal.bitmap_index, decal.blend_function, decal.quad_count, first)
    }
}

fn decal_params(decal: &Decal, radiance_scale: f32) -> DecalParams {
    let [r, g, b, _] = decal.color;
    DecalParams {
        color: Vec4::new(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, decal.intensity as f32 / 255.0),
        mode: Vec4::new(
            decal.blend_function as f32,
            radiance_scale,
            if decal.layer == 3 { 1.0 } else { 0.0 },
            // (HALO_RT_DECAL_DEBUG: each decal in magenta, to find them,
            // faded by the fog as the decal is)
            if std::env::var_os("HALO_RT_DECAL_DEBUG").is_some() { 1.0 } else { 0.0 },
        ),
        // (the water layer's drawn after the game's fog)
        fog: Vec4::new(if decal_fog() && decal.layer != 4 { 1.0 } else { 0.0 }, 0.0, 0.0, 0.0),
    }
}

/// A decal's quads as a mesh, in this world's terms.
fn decal_mesh(vertices: &[halo_bridge::DecalVertex]) -> Mesh {
    let positions: Vec<[f32; 3]> = vertices.iter().map(|v| halo_to_bevy(v.position, METERS_PER_WORLD_UNIT)).collect();
    let uvs: Vec<[f32; 2]> =
        vertices.iter().map(|v| [v.texcoord[0] as f32 / 32768.0, v.texcoord[1] as f32 / 32768.0]).collect();
    let indices: Vec<u32> = (0..vertices.len() as u32 / 4)
        .flat_map(|quad| {
            let first = quad * 4;
            [first, first + 1, first + 2, first, first + 2, first + 3]
        })
        .collect();
    Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD)
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uvs)
        .with_inserted_indices(Indices::U32(indices))
}

/// The latest frame's decals: new ones made, those still drawn shown (their
/// intensity and colour as they fade), the rest hidden, and in time let go.
#[allow(clippy::too_many_arguments)]
fn follow_decals(
    mut commands: Commands,
    link: Res<BridgeLink>,
    mut decals: ResMut<Decals>,
    mut level: Option<ResMut<BridgeLevel>>,
    mut images: ResMut<Assets<Image>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<DecalMaterial>>,
) {
    let Some(snapshot) = link.latest.as_ref() else { return };
    if snapshot.frame_index == decals.last_frame_index {
        return;
    }
    decals.last_frame_index = snapshot.frame_index;
    // a new level: none of the old decals
    if snapshot.scenario_name != decals.scenario {
        for (_, tracked) in decals.tracked.drain() {
            commands.entity(tracked.entity).despawn();
        }
        for (_, kept) in decals.kept.drain() {
            commands.entity(kept.entity).despawn();
        }
        decals.scenario = snapshot.scenario_name.clone();
    }
    // another structure BSP: none of the old one's kept decals
    if snapshot.structure_bsp_index != decals.bsp {
        for (_, kept) in decals.kept.drain() {
            commands.entity(kept.entity).despawn();
        }
        decals.tracked.retain(|_, tracked| {
            if tracked.permanent {
                commands.entity(tracked.entity).despawn();
            }
            !tracked.permanent
        });
        decals.bsp = snapshot.structure_bsp_index;
    }
    decals.frame += 1;
    let frame = decals.frame;
    // (how many the game shares, in the log as that changes)
    if snapshot.decals.len() != decals.shared {
        decals.shared = snapshot.decals.len();
        info!(
            "the game's decals: {} ({} vertices) at tick {}, the camera at {:?}",
            snapshot.decals.len(),
            snapshot.decal_vertices.len(),
            snapshot.game_tick,
            snapshot.camera.map(|c| halo_to_bevy(c.position, METERS_PER_WORLD_UNIT))
        );
    }
    // (a colour written as it is shows as it is: Bevy's own materials apply
    // the camera's exposure in their shaders, and these write past them)
    let radiance_scale = 1.0;
    let rescale = (radiance_scale - decals.radiance_scale).abs() > radiance_scale * 1e-3;
    decals.radiance_scale = radiance_scale;

    for decal in &snapshot.decals {
        let first = decal.first_vertex as usize;
        let Some(vertices) = snapshot.decal_vertices.get(first..first + decal.quad_count as usize * 4) else { continue };
        let shape = Tracked::shape(decal, vertices);
        let params = decal_params(decal, radiance_scale);
        if let Some(tracked) = decals.tracked.get_mut(&decal.decal_index).filter(|t| t.shape == shape) {
            tracked.last_seen = frame;
            if !tracked.shown {
                commands.entity(tracked.entity).insert(Visibility::Inherited);
                tracked.shown = true;
            }
            if tracked.params != params {
                if let Some(mut material) = materials.get_mut(&tracked.material) {
                    material.params = params;
                }
                tracked.params = params;
            }
            continue;
        }
        if let Some(old) = decals.tracked.remove(&decal.decal_index) {
            // (a kept decal's datum index made another decal)
            if old.permanent {
                decals.kept.insert(old.shape, old);
            } else {
                commands.entity(old.entity).despawn();
            }
        }
        // (a kept decal the game makes again)
        let permanent = decal.color[3] != 0;
        if permanent && let Some(mut kept) = decals.kept.remove(&shape) {
            kept.last_seen = frame;
            if !kept.shown {
                commands.entity(kept.entity).insert(Visibility::Inherited);
                kept.shown = true;
            }
            if kept.params != params {
                if let Some(mut material) = materials.get_mut(&kept.material) {
                    material.params = params;
                }
                kept.params = params;
            }
            decals.tracked.insert(decal.decal_index, kept);
            continue;
        }
        // its bitmap, from the level's map (display-encoded)
        let Some(level) = level.as_deref_mut() else { continue };
        let builder = &mut level.builder;
        let Some(map) = builder.textures.get(&builder.cache, decal.map, decal.bitmap_index as usize, true, &mut images)
        else {
            continue;
        };
        // (HALO_RT_DECAL_LOG: each decal made, and where, in the log)
        if std::env::var_os("HALO_RT_DECAL_LOG").is_some() {
            let name = builder.cache.tag(decal.map).map(|t| t.name.as_str()).unwrap_or("?");
            let at = halo_to_bevy(vertices[0].position, METERS_PER_WORLD_UNIT);
            info!(
                "decal {:#010x}: {name}[{}] blend {} layer {} colour {:?} intensity {} quads {} at {at:?}",
                decal.decal_index, decal.bitmap_index, decal.blend_function, decal.layer, decal.color, decal.intensity, decal.quad_count
            );
        }
        let material = materials.add(DecalMaterial { params, map, fog: crate::fog::fog_layers(), blend: decal.blend_function });
        let entity = commands
            .spawn((
                Name::new("Game decal"),
                Mesh3d(meshes.add(decal_mesh(vertices))),
                MeshMaterial3d(material.clone()),
                // (its vertices are where they are in the world)
                Transform::IDENTITY,
            ))
            .id();
        decals.tracked.insert(decal.decal_index, Tracked { entity, material, shape, params, last_seen: frame, shown: true, permanent });
    }

    let Decals { tracked, kept, .. } = &mut *decals;
    tracked.retain(|&tracked_index, tracked| {
        // (the level's own, no longer shared: kept as it is)
        if tracked.permanent && tracked.last_seen != frame {
            if std::env::var_os("HALO_RT_DECAL_LOG").is_some() {
                info!("decal {:#010x} kept at tick {}", tracked_index, snapshot.game_tick);
            }
            let shape = tracked.shape;
            kept.insert(shape, Tracked { material: tracked.material.clone(), ..*tracked });
            return false;
        }
        if frame - tracked.last_seen > FORGET_AFTER_FRAMES {
            commands.entity(tracked.entity).despawn();
            return false;
        }
        if tracked.last_seen != frame && tracked.shown {
            if std::env::var_os("HALO_RT_DECAL_LOG").is_some() {
                info!("decal {:#010x} not shared at tick {}", tracked_index, snapshot.game_tick);
            }
            commands.entity(tracked.entity).insert(Visibility::Hidden);
            tracked.shown = false;
        }
        true
    });
    if rescale {
        for tracked in decals.tracked.values_mut() {
            tracked.params.mode.y = radiance_scale;
            if let Some(mut material) = materials.get_mut(&tracked.material) {
                material.params.mode.y = radiance_scale;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decal_fog_switch() {
        assert!(decal_fog_from(None));
        assert!(decal_fog_from(Some("1")));
        assert!(!decal_fog_from(Some("0")));
        assert!(!decal_fog_from(Some(" 0 ")));
    }
}
