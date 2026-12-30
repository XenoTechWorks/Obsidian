//! Asset import.
//!
//! Obsidian ships no Mojang assets. Everything here reads the game's own
//! files from an installation the user owns (the Android version installed
//! by MCPELauncher, an extracted package, or the Bedrock Dedicated Server,
//! which has definitions but no textures), at run time:
//!
//! * [`Installation`] finds installations and detects their version;
//! * [`PackStack`] layers the vanilla baseline pack with the per-release
//!   delta packs up to that version, plus any user packs;
//! * [`TextureSet`] resolves block textures, materials and tints;
//! * [`biome`] computes biome colours from colormaps and biome definitions;
//! * [`geometry`] parses entity/block geometry files and animations;
//! * [`entity`] reads client entity definitions, render controllers and
//!   entity materials, evaluated with [`molang`].
//!
//! Packs store files either loose or inside `__brarchive` containers (see
//! [`brarchive`]); [`ResourcePack`] hides the difference.

pub mod biome;
pub mod blocks_json;
pub mod brarchive;
pub mod entity;
pub mod geometry;
pub mod install;
pub mod json;
pub mod molang;
pub mod pack;
pub mod sound;
pub mod stack;
pub mod terrain;
pub mod texture;

pub use install::{InstallKind, Installation};
pub use pack::{Manifest, ResourcePack};
pub use stack::PackStack;
pub use texture::{BlockTextures, Face, Material, TextureArray, TextureSet, TintKind};

use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("I/O error on {path}: {source}")]
    Io { path: std::path::PathBuf, source: std::io::Error },
    #[error("{path}: {reason}")]
    Format { path: String, reason: String },
}

pub type Result<T> = std::result::Result<T, Error>;
