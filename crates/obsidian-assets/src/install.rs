//! Finding a Bedrock installation to import from.
//!
//! Nothing here hardcodes a game version or a pack folder name for a
//! specific release: installations are found by layout, their version is
//! read from the folder name (MCPELauncher keeps one folder per version) or
//! from pack manifests, and the pack stack is built from manifest UUID
//! groups (see [`crate::stack`]).

use std::path::{Path, PathBuf};

use obsidian_core::version::BedrockVersion;

use crate::stack::PackStack;
use crate::{Error, Result};

/// Environment variable naming an installation to use.
pub const DIR_ENV: &str = "OBSIDIAN_BEDROCK_DIR";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallKind {
    /// Android version installed by MCPELauncher.
    McpeLauncher,
    /// Bedrock Dedicated Server: definitions only, no textures.
    DedicatedServer,
    /// Any other folder with the same layout.
    Directory,
}

#[derive(Clone, Debug)]
pub struct Installation {
    /// Folder containing `resource_packs/` and `behavior_packs/`.
    pub root: PathBuf,
    pub version: Option<BedrockVersion>,
    pub kind: InstallKind,
}

fn parse_version(s: &str) -> Option<BedrockVersion> {
    let parts: Vec<u16> = s.split('.').map(|p| p.parse().ok()).collect::<Option<_>>()?;
    match parts[..] {
        [a, b, c] => Some(BedrockVersion::new(a, b, c, 0)),
        [a, b, c, d] => Some(BedrockVersion::new(a, b, c, d)),
        _ => None,
    }
}

impl Installation {
    /// Opens an installation from a folder: the data folder itself, an
    /// MCPELauncher version folder, an extracted APK, or a dedicated server.
    pub fn open(dir: impl AsRef<Path>) -> Result<Self> {
        let dir = dir.as_ref();
        let root = [dir.to_path_buf(), dir.join("assets/assets"), dir.join("assets"), dir.join("data"), dir.join("Content/data")]
            .into_iter()
            .find(|p| p.join("resource_packs").is_dir())
            .ok_or_else(|| Error::Format { path: dir.display().to_string(), reason: "no resource_packs folder found; not a Bedrock installation".into() })?;
        let kind = if dir.join("bedrock_server").is_file() || root.join("bedrock_server").is_file() {
            InstallKind::DedicatedServer
        } else if root.components().any(|c| c.as_os_str() == "mcpelauncher") {
            InstallKind::McpeLauncher
        } else {
            InstallKind::Directory
        };
        // MCPELauncher: .../versions/<version>/assets/assets
        let from_folder = root.ancestors().find_map(|a| {
            let parent = a.parent()?;
            (parent.file_name()? == "versions").then(|| parse_version(a.file_name()?.to_str()?)).flatten()
        });
        let version = from_folder.or_else(|| Self::version_from_packs(&root));
        Ok(Self { root, version, kind })
    }

    /// Highest version among the vanilla resource pack group's manifests.
    fn version_from_packs(root: &Path) -> Option<BedrockVersion> {
        let packs = crate::pack::ResourcePack::open_all(&root.join("resource_packs"));
        let group = crate::stack::vanilla_group(&packs, crate::stack::VANILLA_RESOURCES)?;
        group.iter().filter_map(|p| p.manifest()).map(|m| m.version).max().map(|[a, b, c]| BedrockVersion::new(a as u16, b as u16, c as u16, 0))
    }

    /// Installations found on this machine, newest first: `$OBSIDIAN_BEDROCK_DIR`,
    /// then MCPELauncher (Flatpak and native) version folders.
    pub fn discover() -> Vec<Installation> {
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Some(dir) = std::env::var_os(DIR_ENV) {
            candidates.push(dir.into());
        }
        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
            let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".local/share"));
            for versions in [home.join(".var/app/io.mrarm.mcpelauncher/data/mcpelauncher/versions"), data.join("mcpelauncher/versions")] {
                if let Ok(entries) = std::fs::read_dir(&versions) {
                    candidates.extend(entries.flatten().map(|e| e.path()));
                }
            }
        }
        let mut found: Vec<Installation> = candidates.into_iter().filter_map(|c| Self::open(&c).ok()).collect();
        // Keep the explicit one first; sort the rest newest first.
        let explicit = usize::from(std::env::var_os(DIR_ENV).is_some() && !found.is_empty());
        found[explicit..].sort_by_key(|i| std::cmp::Reverse(i.version));
        found
    }

    /// Picks the installation matching `target` exactly, else the newest.
    pub fn select(found: &[Installation], target: BedrockVersion) -> Option<&Installation> {
        if std::env::var_os(DIR_ENV).is_some() {
            return found.first();
        }
        found.iter().find(|i| i.version == Some(target)).or_else(|| found.first())
    }

    /// The vanilla resource pack stack for this installation's version, with
    /// `extra` packs (user resource packs) layered on top in order.
    pub fn resource_stack(&self, extra: &[PathBuf]) -> Result<PackStack> {
        let mut stack = PackStack::vanilla(&self.root.join("resource_packs"), crate::stack::VANILLA_RESOURCES, self.version)?;
        for dir in extra {
            stack.push(crate::pack::ResourcePack::open(dir)?);
        }
        Ok(stack)
    }

    /// The vanilla behaviour pack stack (biomes, blocks, entities, items).
    pub fn behavior_stack(&self) -> Result<PackStack> {
        PackStack::vanilla(&self.root.join("behavior_packs"), crate::stack::VANILLA_BEHAVIORS, self.version)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert_eq!(parse_version("1.26.71.1"), Some(BedrockVersion::new(1, 26, 71, 1)));
        assert_eq!(parse_version("1.21.114"), Some(BedrockVersion::new(1, 21, 114, 0)));
        assert_eq!(parse_version("beta"), None);
    }
}
