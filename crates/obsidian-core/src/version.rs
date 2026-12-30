//! The Bedrock release Obsidian is being developed against.
//!
//! These values say which release the code is written against, **not** that
//! Obsidian is compatible with it: what is actually implemented is listed in
//! `docs/status.md`. When a new Bedrock release comes out, these constants
//! move forward and anything version-dependent should branch on
//! [`BedrockVersion`] rather than being edited in place.

use std::fmt;

/// A Bedrock game version, e.g. `26.71`, stored as Mojang's four-part number
/// (`1.26.71.1` in the dedicated server's naming).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BedrockVersion {
    pub major: u16,
    pub minor: u16,
    pub patch: u16,
    pub revision: u16,
}

impl BedrockVersion {
    pub const fn new(major: u16, minor: u16, patch: u16, revision: u16) -> Self {
        Self { major, minor, patch, revision }
    }
}

impl fmt::Display for BedrockVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}.{}", self.major, self.minor, self.patch, self.revision)
    }
}

/// The Bedrock release this tree is developed and tested against
/// (Bedrock Dedicated Server 1.26.71.1, released 2026-12-15; shown in-game
/// as "26.71").
pub const TARGET_VERSION: BedrockVersion = BedrockVersion::new(1, 26, 71, 1);

/// Network protocol number of [`TARGET_VERSION`] (sent in RequestNetworkSettings / Login).
pub const TARGET_PROTOCOL: i32 = 2259;
