//! Reader for Halo: Combat Evolved Xbox cache files (`maps/*.map`).
//!
//! An Xbox cache file is a 2 KiB header followed by a zlib stream. Once
//! inflated, the tag data is a memory image the game loads at
//! [`TAG_CACHE_BASE`]; each structure BSP is a separate image loaded at its own
//! base address when the game switches to it. Pointers inside tags are those
//! 32-bit Xbox addresses, so every read goes through a [`Ptr`] that knows
//! which image (a [`Space`]) it is in.
//!
//! Struct offsets come from [`layout`], which is generated from OpenCE's C
//! definitions by `tools/tag_layout`.

pub mod actions;
pub mod actor_attention;
pub mod actor_combat;
pub mod actor_destination;
pub mod actor_dispatch;
pub mod actor_emotions;
pub mod actor_general;
pub mod actor_input;
pub mod actor_looking;
pub mod actor_avoidance;
pub mod actor_moving;
pub mod actor_path;
pub mod actor_perception;
pub mod msvc_qsort;
pub mod data_array;
pub mod data_packets;
pub mod distributed_wire;
pub mod network_apply;
pub mod network_coop;
pub mod coop_enemies;
pub mod network_actors;
pub mod network_votekick;
pub mod network_voice;
pub mod network_damage;
pub mod network_host;
pub mod network_input;
pub mod network_messages;
pub mod props;
pub mod firing_positions;
pub mod path;
pub mod actor_situation;
pub mod actor_unit_control;
pub mod actor_transitions;
pub mod actor_types;
pub mod actor_upkeep;
pub mod ai_actor;
pub mod ai_update;
pub mod animation;
pub mod biped;
pub mod biped_moving;
pub mod biped_rest;
pub mod biped_update;
pub mod bitmap;
pub mod bsp;
pub mod collision;
pub mod combiner;
pub mod communication;
pub mod area_damage;
pub mod damage;
pub mod damage_update;
pub mod devices;
pub mod effects;
pub mod encounters;
pub mod pursuits;
pub mod sensing;
pub mod particles;
pub mod contrails;
pub mod conversations;
pub mod particle_systems;
pub mod player_effects;
pub mod game_tick;
pub mod step;
pub mod hs_runtime;
pub mod items;
pub mod markers;
pub mod object_exports;
pub mod object_functions;
pub mod objects_update;
pub mod weapons;
pub mod device_pose;
pub mod features;
mod cache;
pub mod layout;
pub mod light_gel;
pub mod math;
pub mod model;
pub mod objects;
pub mod physics;
pub mod pose;
pub mod projectile;
mod palette;
pub mod scenario;
pub mod shader;
pub mod sky;
pub mod unit_animation;
pub mod unit_ik;
pub mod unit_pose;
pub mod unit_update;
pub mod vehicle_choice;
pub mod vehicle_physics;
pub mod vehicle_pose;
pub mod vehicle_update;

pub use cache::{Block, CacheFile, Header, Ptr, Space, TagData, TagInstance, TagRef, TAG_CACHE_BASE};

use std::fmt;

/// A four-character code (`b"sbsp"`) as the game stores it: a big-endian
/// integer written little-endian.
pub const fn fourcc(code: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*code)
}

/// The printable form of a four-character code.
pub fn fourcc_str(code: u32) -> String {
    code.to_be_bytes()
        .iter()
        .map(|&b| if b.is_ascii_graphic() || b == b' ' { b as char } else { '?' })
        .collect()
}

pub mod groups {
    use super::fourcc;

    pub const SCENARIO: u32 = fourcc(b"scnr");
    pub const STRUCTURE_BSP: u32 = fourcc(b"sbsp");
    pub const BITMAP: u32 = fourcc(b"bitm");
    pub const COLLISION_MODEL: u32 = fourcc(b"coll");
    pub const FOG: u32 = fourcc(b"fog ");
    pub const POINT_PHYSICS: u32 = fourcc(b"pphy");
    pub const PHYSICS: u32 = fourcc(b"phys");
    pub const PROJECTILE: u32 = fourcc(b"proj");
    pub const BIPED: u32 = fourcc(b"bipd");
    pub const GLOBALS: u32 = fourcc(b"matg");
    pub const ANIMATION_GRAPH: u32 = fourcc(b"antr");
    pub const SHADER: u32 = fourcc(b"shdr");
    pub const SHADER_ENVIRONMENT: u32 = fourcc(b"senv");
    pub const SHADER_MODEL: u32 = fourcc(b"soso");
    pub const SKY: u32 = fourcc(b"sky ");
    pub const MODEL: u32 = fourcc(b"mode");
    pub const LIGHT: u32 = fourcc(b"ligh");
    /// The parent of every object group (`scen`, `vehi`, `weap`, ...).
    pub const OBJECT: u32 = fourcc(b"obje");
    pub const DAMAGE_EFFECT: u32 = fourcc(b"jpt!");
}

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    /// The file is not an Xbox cache file this reader understands.
    Format(String),
    /// A pointer, block or data field leaves its image.
    OutOfBounds { what: &'static str, address: u32, len: usize },
    /// A tag index that names no tag, or a tag of an unexpected group.
    BadTag(String),
    Unsupported(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "i/o error: {e}"),
            Error::Format(s) => write!(f, "not a valid cache file: {s}"),
            Error::OutOfBounds { what, address, len } => {
                write!(f, "{what} at {address:#010x} (+{len:#x}) is outside its tag data")
            }
            Error::BadTag(s) => write!(f, "bad tag: {s}"),
            Error::Unsupported(s) => write!(f, "unsupported: {s}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;
