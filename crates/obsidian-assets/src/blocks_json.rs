//! `blocks.json`: maps block short names to texture keys per face.
//!
//! Keys are short names without namespace and, for blocks flattened since
//! 1.13, often the *legacy* name (`grass` for `minecraft:grass_block`, `log`
//! for all four original logs, picked by variant index).

use std::collections::HashMap;

use serde_json::Value;

/// Texture keys (into `terrain_texture.json`) for each face.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FaceKeys {
    pub up: String,
    pub down: String,
    pub north: String,
    pub south: String,
    pub east: String,
    pub west: String,
}

#[derive(Debug, Default)]
pub struct BlocksJson {
    pub blocks: HashMap<String, FaceKeys>,
}

impl BlocksJson {
    pub fn from_value(v: &Value) -> Self {
        v.as_object().map(Self::from_map).unwrap_or_default()
    }

    /// From the merged top-level object.
    pub fn from_map(obj: &serde_json::Map<String, Value>) -> Self {
        let mut blocks = HashMap::new();
        for (name, def) in obj {
            let Some(tex) = def.get("textures") else { continue };
            let keys = match tex {
                Value::String(s) => FaceKeys {
                    up: s.clone(),
                    down: s.clone(),
                    north: s.clone(),
                    south: s.clone(),
                    east: s.clone(),
                    west: s.clone(),
                },
                Value::Object(o) => {
                    let get = |k: &str| o.get(k).and_then(Value::as_str).map(str::to_string);
                    let side = get("side");
                    let pick = |k: &str| get(k).or_else(|| side.clone()).unwrap_or_default();
                    FaceKeys { up: pick("up"), down: pick("down"), north: pick("north"), south: pick("south"), east: pick("east"), west: pick("west") }
                }
                _ => continue,
            };
            let name = name.strip_prefix("minecraft:").unwrap_or(name);
            blocks.insert(name.to_string(), keys);
        }
        Self { blocks }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn faces() {
        let v = crate::json::parse(r#"{"format_version":[1,1,0],"air":{},"stone":{"textures":"stone"},
            "grass":{"textures":{"up":"grass_top","down":"grass_bottom","side":"grass_side"}}}"#).unwrap();
        let b = BlocksJson::from_value(&v);
        assert_eq!(b.blocks["stone"].west, "stone");
        assert_eq!(b.blocks["grass"].up, "grass_top");
        assert_eq!(b.blocks["grass"].north, "grass_side");
        assert!(!b.blocks.contains_key("air"));
    }
}
