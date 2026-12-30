//! `textures/terrain_texture.json`: maps texture keys to image paths.
//!
//! An entry's `textures` is a path string, an object with `path`, or an array
//! of those (variants, indexed by the block's legacy data value).

use std::collections::HashMap;

use serde_json::Value;

#[derive(Debug, Default)]
pub struct TerrainTextures {
    pub entries: HashMap<String, Vec<String>>,
}

impl TerrainTextures {
    pub fn from_value(v: &Value) -> Self {
        let mut entries = HashMap::new();
        let Some(data) = v.get("texture_data").and_then(Value::as_object) else { return Self::default() };
        let path_of = |t: &Value| -> Option<String> {
            match t {
                Value::String(s) => Some(s.clone()),
                Value::Object(o) => o.get("path").and_then(Value::as_str).map(str::to_string),
                _ => None,
            }
        };
        for (key, def) in data {
            let paths: Vec<String> = match def.get("textures") {
                Some(Value::Array(a)) => a.iter().filter_map(path_of).collect(),
                Some(t) => path_of(t).into_iter().collect(),
                None => continue,
            };
            if !paths.is_empty() {
                entries.insert(key.clone(), paths);
            }
        }
        Self { entries }
    }

    /// Image path for a key and variant; falls back to variant 0.
    pub fn path(&self, key: &str, variant: usize) -> Option<&str> {
        let v = self.entries.get(key)?;
        v.get(variant).or_else(|| v.first()).map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variants() {
        let v = crate::json::parse(r#"{"texture_data":{
            "stone":{"textures":"textures/blocks/stone"},
            "log_side":{"textures":["textures/blocks/log_oak","textures/blocks/log_spruce"]},
            "water":{"textures":{"path":"textures/blocks/water_placeholder"}}}}"#).unwrap();
        let t = TerrainTextures::from_value(&v);
        assert_eq!(t.path("stone", 0), Some("textures/blocks/stone"));
        assert_eq!(t.path("log_side", 1), Some("textures/blocks/log_spruce"));
        assert_eq!(t.path("log_side", 9), Some("textures/blocks/log_oak"));
        assert_eq!(t.path("water", 0), Some("textures/blocks/water_placeholder"));
    }
}
