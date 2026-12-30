//! `textures/terrain_texture.json`: maps texture keys to image paths.
//!
//! An entry's `textures` is a path string, an object with `path` (plus
//! optional `overlay_color` / `tint_color`), an object with weighted
//! `variations`, or an array of any of those indexed by the block's legacy
//! data value.

use std::collections::HashMap;

use serde_json::{Map, Value};

#[derive(Clone, Debug, PartialEq)]
pub struct TextureRef {
    pub path: String,
    /// The texture's alpha marks an overlay to be tinted (grass sides);
    /// the colour is the default used where no biome applies.
    pub overlay_color: Option<[u8; 3]>,
    pub tint_color: Option<[u8; 3]>,
}

#[derive(Debug, Default)]
pub struct TerrainTextures {
    pub entries: HashMap<String, Vec<TextureRef>>,
}

pub fn parse_color(s: &str) -> Option<[u8; 3]> {
    let h = s.strip_prefix('#')?;
    let v = u32::from_str_radix(h, 16).ok()?;
    match h.len() {
        6 => Some([(v >> 16) as u8, (v >> 8) as u8, v as u8]),
        8 => Some([(v >> 16) as u8, (v >> 8) as u8, v as u8]), // AARRGGBB
        _ => None,
    }
}

fn texture_ref(t: &Value) -> Option<TextureRef> {
    match t {
        Value::String(s) => Some(TextureRef { path: s.clone(), overlay_color: None, tint_color: None }),
        Value::Object(o) => {
            if let Some(v) = o.get("variations").and_then(Value::as_array) {
                // Weighted random variants: the first is the canonical one.
                return v.first().and_then(texture_ref);
            }
            let color = |k: &str| o.get(k).and_then(Value::as_str).and_then(parse_color);
            Some(TextureRef { path: o.get("path")?.as_str()?.to_string(), overlay_color: color("overlay_color"), tint_color: color("tint_color") })
        }
        _ => None,
    }
}

impl TerrainTextures {
    /// From the merged `texture_data` object.
    pub fn from_map(data: &Map<String, Value>) -> Self {
        let mut entries = HashMap::new();
        for (key, def) in data {
            let refs: Vec<TextureRef> = match def.get("textures") {
                Some(Value::Array(a)) => a.iter().filter_map(texture_ref).collect(),
                Some(t) => texture_ref(t).into_iter().collect(),
                None => continue,
            };
            if !refs.is_empty() {
                entries.insert(key.clone(), refs);
            }
        }
        Self { entries }
    }

    pub fn from_value(v: &Value) -> Self {
        v.get("texture_data").and_then(Value::as_object).map(Self::from_map).unwrap_or_default()
    }

    /// Texture for a key and variant; falls back to variant 0.
    pub fn get(&self, key: &str, variant: usize) -> Option<&TextureRef> {
        let v = self.entries.get(key)?;
        v.get(variant).or_else(|| v.first())
    }

    pub fn path(&self, key: &str, variant: usize) -> Option<&str> {
        self.get(key, variant).map(|t| t.path.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variants_overlays_and_variations() {
        let v = crate::json::parse(r##"{"texture_data":{
            "stone":{"textures":"textures/blocks/stone"},
            "log_side":{"textures":["textures/blocks/log_oak","textures/blocks/log_spruce"]},
            "grass_side":{"textures":[{"path":"textures/blocks/grass_side","overlay_color":"#df6827"}]},
            "dirt":{"textures":{"variations":[{"path":"textures/blocks/dirt","weight":3},{"path":"textures/blocks/dirt2"}]}}}}"##).unwrap();
        let t = TerrainTextures::from_value(&v);
        assert_eq!(t.path("stone", 0), Some("textures/blocks/stone"));
        assert_eq!(t.path("log_side", 1), Some("textures/blocks/log_spruce"));
        assert_eq!(t.path("log_side", 9), Some("textures/blocks/log_oak"));
        assert_eq!(t.get("grass_side", 0).unwrap().overlay_color, Some([0xdf, 0x68, 0x27]));
        assert_eq!(t.path("dirt", 0), Some("textures/blocks/dirt"));
    }
}
