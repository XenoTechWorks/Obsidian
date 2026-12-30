//! Layered pack stacks.
//!
//! Bedrock ships its vanilla content as one baseline pack plus a delta pack
//! per release (`vanilla`, `vanilla_1.14`, ... `vanilla_1.26.71`), all with
//! the same manifest UUID and with the release in `header.version`. The game
//! applies the deltas up to its own version on top of the baseline. Obsidian
//! does the same, selecting packs by manifest data rather than folder names:
//!
//! * the group is the set of packs whose manifest name is the vanilla key
//!   (`resourcePack.vanilla.name`), falling back to the largest UUID group;
//! * packs newer than the game version are left out;
//! * the rest are ordered by version, baseline first.
//!
//! File lookups go top-down; JSON definition files are merged key by key,
//! later packs overriding earlier ones.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use obsidian_core::version::BedrockVersion;
use serde_json::{Map, Value};

use crate::pack::ResourcePack;
use crate::{Error, Result};

pub const VANILLA_RESOURCES: &str = "resourcePack.vanilla.name";
pub const VANILLA_BEHAVIORS: &str = "resourcePack.vanilla_server.name";

/// The vanilla group among `packs`: by manifest name, else the largest
/// group of packs sharing a UUID.
pub fn vanilla_group<'a>(packs: &'a [ResourcePack], name_key: &str) -> Option<Vec<&'a ResourcePack>> {
    let mut groups: HashMap<&str, Vec<&ResourcePack>> = HashMap::new();
    for p in packs {
        if let Some(m) = p.manifest() {
            groups.entry(m.uuid.as_str()).or_default().push(p);
        }
    }
    // Several groups could carry the name (a user copy of vanilla, say):
    // the real one is the one with the per-release deltas, i.e. the largest.
    let by_name = groups.values().filter(|g| g.iter().any(|p| p.manifest().is_some_and(|m| m.name == name_key))).max_by_key(|g| g.len()).cloned();
    by_name.or_else(|| groups.into_values().filter(|g| g.len() > 1).max_by_key(Vec::len))
}

pub struct PackStack {
    /// Bottom to top.
    packs: Vec<ResourcePack>,
}

impl PackStack {
    pub fn new(packs: Vec<ResourcePack>) -> Self {
        Self { packs }
    }

    /// The vanilla stack from a `resource_packs` / `behavior_packs` folder.
    pub fn vanilla(dir: &Path, name_key: &str, game: Option<BedrockVersion>) -> Result<Self> {
        let all = ResourcePack::open_all(dir);
        let group_roots: Vec<std::path::PathBuf> = vanilla_group(&all, name_key)
            .ok_or_else(|| Error::Format { path: dir.display().to_string(), reason: "no vanilla pack group found".into() })?
            .into_iter()
            .map(|p| p.root().to_path_buf())
            .collect();
        let game_triple = game.map(|v| [u32::from(v.major), u32::from(v.minor), u32::from(v.patch)]);
        // `<key>_base` packs (e.g. vanilla_base) sit under the group.
        let base_key = name_key.replace(".name", "_base.name");
        let mut base = Vec::new();
        let mut group = Vec::new();
        for p in all {
            let Some(m) = p.manifest() else { continue };
            if group_roots.iter().any(|r| r == p.root()) {
                if game_triple.is_none_or(|g| m.version <= g) {
                    group.push(p);
                }
            } else if m.name == base_key {
                base.push(p);
            }
        }
        group.sort_by_key(|p| p.manifest().map(|m| m.version));
        base.extend(group);
        tracing::info!(
            dir = %dir.display(),
            packs = base.len(),
            top = base.last().map(|p| p.root().display().to_string()).unwrap_or_default(),
            "built vanilla pack stack"
        );
        Ok(Self { packs: base })
    }

    /// Adds a pack on top (user resource packs, world packs).
    pub fn push(&mut self, pack: ResourcePack) {
        self.packs.push(pack);
    }

    pub fn packs(&self) -> &[ResourcePack] {
        &self.packs
    }

    /// The topmost copy of a file.
    pub fn read(&self, rel: &str) -> Result<Option<Vec<u8>>> {
        for p in self.packs.iter().rev() {
            if let Some(b) = p.read(rel)? {
                return Ok(Some(b));
            }
        }
        Ok(None)
    }

    pub fn read_json(&self, rel: &str) -> Result<Option<Value>> {
        for p in self.packs.iter().rev() {
            if let Some(v) = p.read_json(rel)? {
                return Ok(Some(v));
            }
        }
        Ok(None)
    }

    /// Every copy of a JSON file, bottom to top.
    pub fn json_layers(&self, rel: &str) -> Result<Vec<Value>> {
        let mut out = Vec::new();
        for p in &self.packs {
            if let Some(v) = p.read_json(rel)? {
                out.push(v);
            }
        }
        Ok(out)
    }

    /// Merges an object across layers: the file's top level, or the object
    /// under `field`. Later layers replace earlier entries key by key.
    pub fn merged_object(&self, rel: &str, field: Option<&str>) -> Result<Map<String, Value>> {
        self.merge(rel, field, false)
    }

    /// Like [`Self::merged_object`], but entries that are objects are merged
    /// field by field: delta packs patch single fields of an entry
    /// (`vanilla_1.26.60` sets only `"dispenser": {"sound": ...}`, keeping
    /// the textures from `vanilla`).
    pub fn merged_entries(&self, rel: &str, field: Option<&str>) -> Result<Map<String, Value>> {
        self.merge(rel, field, true)
    }

    fn merge(&self, rel: &str, field: Option<&str>, deep: bool) -> Result<Map<String, Value>> {
        let mut out = Map::new();
        for layer in self.json_layers(rel)? {
            let obj = match field {
                Some(f) => layer.get(f).and_then(Value::as_object).cloned(),
                None => layer.as_object().cloned(),
            };
            let Some(obj) = obj else { continue };
            for (k, v) in obj {
                match (deep, out.get_mut(&k), v) {
                    (true, Some(Value::Object(old)), Value::Object(new)) => old.extend(new),
                    (_, _, v) => {
                        out.insert(k, v);
                    }
                }
            }
        }
        Ok(out)
    }

    /// File names directly in `dir` across the stack.
    pub fn list(&self, dir: &str) -> Result<BTreeSet<String>> {
        let mut out = BTreeSet::new();
        for p in &self.packs {
            out.extend(p.list(dir)?);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pack(dir: &Path, name: &str, uuid: &str, version: [u32; 3], blocks: &str) {
        let d = dir.join(name);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(
            d.join("manifest.json"),
            format!(r#"{{"header":{{"name":"{VANILLA_RESOURCES}","uuid":"{uuid}","version":[{},{},{}]}}}}"#, version[0], version[1], version[2]),
        )
        .unwrap();
        std::fs::write(d.join("blocks.json"), blocks).unwrap();
    }

    #[test]
    fn deltas_apply_in_version_order_up_to_the_game_version() {
        let dir = std::env::temp_dir().join(format!("obsidian-stack-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        pack(&dir, "vanilla", "u", [0, 0, 1], r#"{"stone":{"textures":"old"},"dirt":{"textures":"dirt"}}"#);
        pack(&dir, "vanilla_1.21.10", "u", [1, 21, 10], r#"{"stone":{"textures":"new"},"dirt":{"sound":"gravel"}}"#);
        pack(&dir, "vanilla_1.30.0", "u", [1, 30, 0], r#"{"stone":{"textures":"future"}}"#);
        pack(&dir, "unrelated", "other", [9, 9, 9], r#"{"stone":{"textures":"nope"}}"#);
        let stack = PackStack::vanilla(&dir, VANILLA_RESOURCES, Some(BedrockVersion::new(1, 26, 71, 1))).unwrap();
        assert_eq!(stack.packs().len(), 2);
        let merged = stack.merged_object("blocks.json", None).unwrap();
        assert_eq!(merged["stone"]["textures"], "new");
        assert_eq!(merged["dirt"].get("textures"), None, "shallow merge replaces entries");
        let entries = stack.merged_entries("blocks.json", None).unwrap();
        assert_eq!(entries["dirt"]["textures"], "dirt");
        assert_eq!(entries["dirt"]["sound"], "gravel");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
