//! Asset import.
//!
//! Obsidian ships no Mojang assets. Everything here reads files from a
//! resource pack the user points at: the `vanilla` pack of their own Bedrock
//! installation, or of the Bedrock Dedicated Server (which has block
//! definitions but no textures).
//!
//! Packs store files either loose or inside `__brarchive` containers (see
//! [`brarchive`]); [`ResourcePack`] hides the difference.

pub mod blocks_json;
pub mod brarchive;
pub mod json;
pub mod pack;
pub mod terrain;
pub mod texture;

pub use pack::ResourcePack;
pub use texture::{BlockTextures, Face, TextureArray, TextureSet};

use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("I/O error on {path}: {source}")]
    Io { path: std::path::PathBuf, source: std::io::Error },
    #[error("{path}: {reason}")]
    Format { path: String, reason: String },
}

pub type Result<T> = std::result::Result<T, Error>;
