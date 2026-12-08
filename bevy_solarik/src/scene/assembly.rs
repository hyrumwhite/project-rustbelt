//! Ray geometry shares immutable source parts with one extracted scene root.
use alloc::sync::Arc;
use bevy_asset::Handle;
use bevy_ecs::{
    component::Component,
    lifecycle::RemovedComponents,
    query::{With, Without},
    system::{Commands, Query},
};
use bevy_math::Affine3A;
use bevy_mesh::Mesh;
use bevy_pbr::{PreviousGlobalTransform, StandardMaterial};
use bevy_render::{
    Extract,
    sync_world::{RenderEntity, SyncToRenderWorld},
};
use bevy_transform::components::{GlobalTransform, Transform};

#[derive(Clone)]
pub struct RaytracingAssemblyPart {
    pub mesh: Handle<Mesh>,
    pub material: Handle<StandardMaterial>,
    pub transform: Affine3A,
}
#[derive(Component, Clone)]
#[require(Transform, SyncToRenderWorld)]
pub struct RaytracingAssembly3d(pub Arc<[RaytracingAssemblyPart]>);
impl RaytracingAssembly3d {
    pub fn new(parts: impl Into<Arc<[RaytracingAssemblyPart]>>) -> Self {
        let parts = parts.into();
        assert!(
            parts.len() < u32::MAX as usize,
            "ray assembly part identity overflow"
        );
        Self(parts)
    }
}
pub(super) fn previous_transforms(
    mut commands: Commands,
    new: Query<
        (bevy_ecs::entity::Entity, &GlobalTransform),
        (With<RaytracingAssembly3d>, Without<PreviousGlobalTransform>),
    >,
    mut existing: Query<
        (&GlobalTransform, &mut PreviousGlobalTransform),
        With<RaytracingAssembly3d>,
    >,
) {
    for (entity, transform) in &new {
        commands
            .entity(entity)
            .try_insert(PreviousGlobalTransform(transform.affine()));
    }
    for (transform, mut previous) in &mut existing {
        if previous.0 != transform.affine() {
            previous.0 = transform.affine();
        }
    }
}
/// A ray instance's last step (its translation from the frame before to the
/// frame it last moved in, metres), held for [`RAY_STEP_HOLD`] frames after
/// it stops: what a moving pane's grime reads its cells by
/// (`primary_glass.wesl`, `grime_irradiance`), carried to the GPU in the
/// unused bottom row of the instance's previous-frame transform. A drawn
/// frame that repeats the last game frame (the bridged game sharing fewer
/// frames than the viewer draws) gives every object a step of nothing, and
/// c10's lift floor switched between its moving and its standing cells every
/// other frame, the whole floor flashing (7 December 2026). Not a rotation's:
/// a turning pane's hold is no step.
#[derive(Component, Clone, Copy, Default, PartialEq, Debug)]
pub struct RayHeldStep {
    pub step: bevy_math::Vec3,
    pub age: u8,
}

/// Frames a [`RayHeldStep`] outlives the instance's last move.
pub const RAY_STEP_HOLD: u8 = 3;

/// Updates each moving ray instance's [`RayHeldStep`] (after transforms have
/// propagated, against the previous frame's transform).
pub(super) fn held_steps(
    mut commands: Commands,
    mut instances: Query<
        (
            bevy_ecs::entity::Entity,
            &GlobalTransform,
            &PreviousGlobalTransform,
            Option<&mut RayHeldStep>,
        ),
        bevy_ecs::query::Or<(With<super::RaytracingMesh3d>, With<RaytracingAssembly3d>)>,
    >,
) {
    for (entity, transform, previous, held) in &mut instances {
        let moving = transform.affine() != previous.0;
        let step = transform.translation() - bevy_math::Vec3::from(previous.0.translation);
        match held {
            None => {
                if moving && step != bevy_math::Vec3::ZERO {
                    commands.entity(entity).try_insert(RayHeldStep { step, age: 0 });
                }
            }
            Some(mut held) => {
                let next = if moving && step != bevy_math::Vec3::ZERO {
                    RayHeldStep { step, age: 0 }
                } else if held.age < RAY_STEP_HOLD && held.step != bevy_math::Vec3::ZERO {
                    RayHeldStep { step: held.step, age: held.age + 1 }
                } else {
                    RayHeldStep::default()
                };
                if *held != next {
                    *held = next;
                }
            }
        }
    }
}

pub(super) fn extract(
    roots: Extract<
        Query<(
            RenderEntity,
            &RaytracingAssembly3d,
            &GlobalTransform,
            Option<&PreviousGlobalTransform>,
            Option<&RayHeldStep>,
        )>,
    >,
    mut removed: Extract<RemovedComponents<RaytracingAssembly3d>>,
    mapping: Extract<Query<RenderEntity>>,
    mut commands: Commands,
    existing: Query<(
        &RaytracingAssembly3d,
        &GlobalTransform,
        Option<&PreviousGlobalTransform>,
        Option<&RayHeldStep>,
    )>,
) {
    for entity in removed.read() {
        if let Ok(render) = mapping.get(entity) {
            commands.entity(render).remove::<RaytracingAssembly3d>();
        }
    }
    for (entity, assembly, transform, previous, held) in &roots {
        if existing
            .get(entity)
            .is_ok_and(|(old, old_transform, old_previous, old_held)| {
                Arc::ptr_eq(&old.0, &assembly.0)
                    && old_transform.affine() == transform.affine()
                    && old_previous.map(|p| p.0) == previous.map(|p| p.0)
                    && old_held == held
            })
        {
            continue;
        }
        let mut root = commands.entity(entity);
        root.insert((assembly.clone(), *transform));
        match held {
            Some(held) => root.insert(*held),
            None => root.remove::<RayHeldStep>(),
        };
        if let Some(previous) = previous {
            root.insert(previous.clone());
        } else {
            root.remove::<PreviousGlobalTransform>();
        }
    }
}
