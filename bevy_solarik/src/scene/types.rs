use bevy_asset::Handle;
use bevy_derive::{Deref, DerefMut};
use bevy_ecs::{component::Component, prelude::ReflectComponent, template::FromTemplate};
use bevy_mesh::Mesh;
use bevy_pbr::{MeshMaterial3d, StandardMaterial};
use bevy_reflect::{Reflect, prelude::ReflectDefault};
use bevy_render::sync_world::SyncToRenderWorld;
use bevy_transform::components::Transform;
use derive_more::derive::From;

/// A mesh component used for raytracing.
///
/// The mesh used in this component must have [`Mesh::enable_raytracing`] set to true,
/// use the following set of vertex attributes: `{POSITION, NORMAL, UV_0, TANGENT}`, use [`bevy_mesh::PrimitiveTopology::TriangleList`],
/// and use [`bevy_mesh::Indices::U32`].
///
/// Uses [`MeshMaterial3d<StandardMaterial>`] by default. A custom raster material
/// can supply [`super::collimated::RaytracingMaterial3d`] as its ray-material override.
#[derive(
    Component, FromTemplate, Clone, Debug, Default, Deref, DerefMut, Reflect, PartialEq, Eq, From,
)]
#[reflect(Component, Default, Clone, PartialEq)]
#[require(MeshMaterial3d<StandardMaterial>, Transform, SyncToRenderWorld)]
pub struct RaytracingMesh3d(pub Handle<Mesh>);

/// The ray scene instance mask of a [`RaytracingMesh3d`] (`0xFF` without
/// one). An entity with a mask stays in the ray scene while hidden: a body
/// the camera doesn't show that still shades the world (a first-person
/// player's). Its emission is no light source (rays that meet it still see
/// it glow).
///
/// Rays leaving a point near [`super::SolarikNearRays`]'s centre see only
/// instances with [`RaytracingMask::NEAR`] set: [`RaytracingMask::AWAY`]
/// (the player's body) is seen from everywhere else (and, with
/// `SolarikNearRays::by_surface`, from every surface but the first person's).
///
/// A mask's bits 0 to 2 are these; any of its bits 3 to 7 means "met by the
/// usual rays" and nothing more. The scene binder owns those bits of the
/// TLAS instance's mask: bit 7 for any of them, and bits 3 to 6 for the
/// instance's material (a pane, foliage), each where the usual rays meet it,
/// so that a probe ray meets one kind alone (`instance_ray_mask`,
/// `RAY_MASK_PANE_NEAR` and its kin in `raytracing_scene_bindings.wesl`).
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq, Reflect)]
#[reflect(Component, Clone, PartialEq)]
#[require(SyncToRenderWorld)]
pub struct RaytracingMask(pub u8);

impl RaytracingMask {
    /// Seen by rays leaving points near [`super::SolarikNearRays`]'s centre;
    /// alone (`RaytracingMask(NEAR)`), by those alone: a first-person
    /// weapon's panes, posed for the camera's view, which the camera's own
    /// rays meet and the world's shadow rays don't (`RAY_NO_CULL` leaves
    /// bit 0 out).
    pub const NEAR: u8 = 1 << 0;
    /// Seen by rays from everywhere else only.
    pub const AWAY: RaytracingMask = RaytracingMask(1 << 1);
    /// Met by no ray at all, and a light source still, where its emission
    /// is: an emitter the rays never see (a light card that lit a level's
    /// lightmaps, a lamp's volumetric cone), which as an alpha-masked
    /// surface (every ray passing through it) cost its any-hit test to every
    /// ray crossing it.
    pub const LIGHT_ONLY: RaytracingMask = RaytracingMask(0);
    /// Met by a reflection's first ray alone (`RAY_MASK_REFLECTED`, which
    /// every other ray's cull mask leaves out: the specular paths' and the
    /// panes' reflections leaving their surface, `specular_gi.wesl`), and no
    /// light source: an additive hologram the rays otherwise never meet
    /// (its light, if any, a [`RaytracingMask::LIGHT_ONLY`] copy's), seen
    /// in a mirror or a visor. Its material is marked
    /// ([`crate::material_marks::RayMaterialMarks::reflected_glow`]) so that
    /// the ray adds its emission and goes on through it.
    pub const REFLECTED: RaytracingMask = RaytracingMask(1 << 2);
}
