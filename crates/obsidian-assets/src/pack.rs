//! A single pack folder: manifest, loose files and `.brarchive` containers.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde_json::Value;

use crate::brarchive::Archive;
use crate::{Error, Result};

/// The parts of `manifest.json` the importer uses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manifest {
    pub uuid: String,
    /// Usually a localisation key such as `resourcePack.vanilla.name`.
    pub name: String,
    pub version: [u32; 3],
    pub min_engine_version: Option<[u32; 3]>,
    /// Module types: `resources`, `data`, `script`, ...
    pub modules: Vec<String>,
}

impl Manifest {
    pub fn parse(v: &Value) -> Option<Self> {
        let h = v.get("header")?;
        let triple = |v: Option<&Value>| -> Option<[u32; 3]> {
            let a = v?.as_array()?;
            Some([a.first()?.as_u64()? as u32, a.get(1)?.as_u64()? as u32, a.get(2)?.as_u64()? as u32])
        };
        Some(Self {
            uuid: h.get("uuid")?.as_str()?.to_ascii_lowercase(),
            name: h.get("name").and_then(Value::as_str).unwrap_or_default().to_string(),
            version: triple(h.get("version")).unwrap_or([0, 0, 0]),
            min_engine_version: triple(h.get("min_engine_version")),
            modules: v
                .get("modules")
                .and_then(Value::as_array)
                .map(|m| m.iter().filter_map(|m| m.get("type")?.as_str().map(str::to_string)).collect())
                .unwrap_or_default(),
        })
    }
}

/// A pack directory (contains `manifest.json`).
pub struct ResourcePack {
    root: PathBuf,
    manifest: Option<Manifest>,
    archives: Mutex<HashMap<String, Option<Arc<Archive>>>>,
}

impl ResourcePack {
    pub fn open(root: impl AsRef<Path>) -> Result<Self> {
        let root = root.as_ref().to_path_buf();
        let manifest_path = root.join("manifest.json");
        let bytes = std::fs::read(&manifest_path).map_err(|source| Error::Io { path: manifest_path.clone(), source })?;
        let manifest = crate::json::parse(String::from_utf8_lossy(&bytes).trim_start_matches('\u{feff}')).ok().and_then(|v| Manifest::parse(&v));
        if manifest.is_none() {
            tracing::warn!(pack = %root.display(), "manifest.json has no usable header");
        }
        Ok(Self { root, manifest, archives: Mutex::new(HashMap::new()) })
    }

    /// Opens every pack directly inside `dir` (a `resource_packs` or
    /// `behavior_packs` folder). Folders without a manifest are skipped.
    pub fn open_all(dir: &Path) -> Vec<ResourcePack> {
        let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
        let mut packs: Vec<ResourcePack> = entries
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.join("manifest.json").is_file())
            .filter_map(|p| ResourcePack::open(&p).map_err(|e| tracing::warn!("{e}")).ok())
            .collect();
        packs.sort_by(|a, b| a.root.cmp(&b.root));
        packs
    }

    /// Finds a vanilla resource pack folder under `dir`: the pack itself, or
    /// `resource_packs/vanilla` inside an installation layout.
    pub fn find_vanilla(dir: impl AsRef<Path>) -> Option<PathBuf> {
        let dir = dir.as_ref();
        [
            dir.to_path_buf(),
            dir.join("resource_packs/vanilla"),
            dir.join("data/resource_packs/vanilla"),
            dir.join("assets/resource_packs/vanilla"),
            dir.join("assets/assets/resource_packs/vanilla"),
            dir.join("Content/data/resource_packs/vanilla"),
        ]
        .into_iter()
        .find(|p| p.join("manifest.json").is_file())
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn manifest(&self) -> Option<&Manifest> {
        self.manifest.as_ref()
    }

    fn archive(&self, dir: &str) -> Result<Option<Arc<Archive>>> {
        let mut cache = self.archives.lock().unwrap();
        if let Some(a) = cache.get(dir) {
            return Ok(a.clone());
        }
        let path = self.root.join("__brarchive").join(format!("{dir}.brarchive"));
        let archive = match std::fs::read(&path) {
            Ok(bytes) => Some(Arc::new(Archive::parse(bytes, &path.display().to_string())?)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(source) => return Err(Error::Io { path, source }),
        };
        cache.insert(dir.to_string(), archive.clone());
        Ok(archive)
    }

    fn check(rel: &str) -> Result<()> {
        if rel.split('/').any(|c| c == ".." || c.is_empty()) {
            return Err(Error::Format { path: rel.to_string(), reason: "invalid pack path".into() });
        }
        Ok(())
    }

    /// Reads a pack-relative file (`/`-separated), loose or archived.
    /// `Ok(None)` if the pack does not have it.
    pub fn read(&self, rel: &str) -> Result<Option<Vec<u8>>> {
        Self::check(rel)?;
        let loose = self.root.join(rel);
        match std::fs::read(&loose) {
            Ok(b) => return Ok(Some(b)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            // Reading a directory, for example: treat as absent.
            Err(e) if loose.is_dir() => {
                let _ = e;
                return Ok(None);
            }
            Err(source) => return Err(Error::Io { path: loose, source }),
        }
        let (dir, name) = rel.rsplit_once('/').unwrap_or(("", rel));
        if dir.is_empty() {
            return Ok(None);
        }
        Ok(self.archive(dir)?.and_then(|a| a.get(name).map(<[u8]>::to_vec)))
    }

    /// Names of the files directly in a pack directory, loose or archived.
    pub fn list(&self, dir: &str) -> Result<BTreeSet<String>> {
        Self::check(dir)?;
        let mut out = BTreeSet::new();
        if let Ok(entries) = std::fs::read_dir(self.root.join(dir)) {
            for e in entries.flatten() {
                if e.path().is_file()
                    && let Some(n) = e.file_name().to_str()
                {
                    out.insert(n.to_string());
                }
            }
        }
        if let Some(a) = self.archive(dir)? {
            out.extend(a.names().map(str::to_string));
        }
        Ok(out)
    }

    pub fn read_json(&self, rel: &str) -> Result<Option<Value>> {
        let Some(bytes) = self.read(rel)? else { return Ok(None) };
        let text = String::from_utf8_lossy(&bytes);
        let text = text.trim_start_matches('\u{feff}');
        crate::json::parse(text)
            .map(Some)
            .map_err(|e| Error::Format { path: format!("{}/{rel}", self.root.display()), reason: e.to_string() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_fields() {
        let v = crate::json::parse(
            r#"{"format_version":2,"header":{"name":"resourcePack.vanilla.name","uuid":"0575C61F-a5da-4b7f-9961-ffda2908861e",
            "version":[1,21,50],"min_engine_version":[1,21,50]},"modules":[{"type":"resources","uuid":"x","version":[0,0,1]}]}"#,
        )
        .unwrap();
        let m = Manifest::parse(&v).unwrap();
        assert_eq!(m.uuid, "0575c61f-a5da-4b7f-9961-ffda2908861e");
        assert_eq!(m.version, [1, 21, 50]);
        assert_eq!(m.min_engine_version, Some([1, 21, 50]));
        assert_eq!(m.modules, ["resources"]);
    }
}
