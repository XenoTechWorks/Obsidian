//! Resource pack file access.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::brarchive::Archive;
use crate::{Error, Result};

/// A resource pack directory (contains `manifest.json`).
pub struct ResourcePack {
    root: PathBuf,
    archives: Mutex<HashMap<String, Option<std::sync::Arc<Archive>>>>,
}

impl ResourcePack {
    pub fn open(root: impl AsRef<Path>) -> Result<Self> {
        let root = root.as_ref().to_path_buf();
        let manifest = root.join("manifest.json");
        if !manifest.is_file() {
            return Err(Error::Format { path: root.display().to_string(), reason: "no manifest.json; not a resource pack".into() });
        }
        Ok(Self { root, archives: Mutex::new(HashMap::new()) })
    }

    /// Finds a vanilla resource pack under common locations inside a
    /// Bedrock installation or a folder the user extracted it to:
    /// `<dir>`, `<dir>/resource_packs/vanilla`, `<dir>/data/resource_packs/vanilla`,
    /// `<dir>/assets/resource_packs/vanilla` (Android APK layout).
    pub fn find_vanilla(dir: impl AsRef<Path>) -> Option<PathBuf> {
        let dir = dir.as_ref();
        [
            dir.to_path_buf(),
            dir.join("resource_packs/vanilla"),
            dir.join("data/resource_packs/vanilla"),
            dir.join("assets/resource_packs/vanilla"),
            dir.join("Content/data/resource_packs/vanilla"),
        ]
        .into_iter()
        .find(|p| p.join("manifest.json").is_file())
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn archive(&self, dir: &str) -> Result<Option<std::sync::Arc<Archive>>> {
        let mut cache = self.archives.lock().unwrap();
        if let Some(a) = cache.get(dir) {
            return Ok(a.clone());
        }
        let path = self.root.join("__brarchive").join(format!("{dir}.brarchive"));
        let archive = match std::fs::read(&path) {
            Ok(bytes) => Some(std::sync::Arc::new(Archive::parse(bytes, &path.display().to_string())?)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(source) => return Err(Error::Io { path, source }),
        };
        cache.insert(dir.to_string(), archive.clone());
        Ok(archive)
    }

    /// Reads a pack-relative file (`/`-separated), loose or archived.
    /// `Ok(None)` if the pack does not have it.
    pub fn read(&self, rel: &str) -> Result<Option<Vec<u8>>> {
        if rel.split('/').any(|c| c == ".." || c.is_empty()) {
            return Err(Error::Format { path: rel.to_string(), reason: "invalid pack path".into() });
        }
        let loose = self.root.join(rel);
        match std::fs::read(&loose) {
            Ok(b) => return Ok(Some(b)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(source) => return Err(Error::Io { path: loose, source }),
        }
        let (dir, name) = rel.rsplit_once('/').unwrap_or(("", rel));
        if dir.is_empty() {
            return Ok(None);
        }
        Ok(self.archive(dir)?.and_then(|a| a.get(name).map(<[u8]>::to_vec)))
    }

    pub fn read_json(&self, rel: &str) -> Result<Option<serde_json::Value>> {
        let Some(bytes) = self.read(rel)? else { return Ok(None) };
        let text = String::from_utf8_lossy(&bytes);
        let text = text.trim_start_matches('\u{feff}');
        crate::json::parse(text)
            .map(Some)
            .map_err(|e| Error::Format { path: format!("{}/{rel}", self.root.display()), reason: e.to_string() })
    }
}
