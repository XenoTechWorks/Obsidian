//! Biome colours, computed from the game's own data.
//!
//! For each biome:
//!
//! * climate (`temperature`, `downfall`) comes from the behaviour pack's
//!   `biomes/<name>.biome.json` (`minecraft:climate`);
//! * grass, foliage, birch and evergreen colours are looked up in the
//!   colormaps (`textures/colormap/*.png`) at
//!   `x = (1 - t) * 255, y = (1 - d * t) * 255` with both clamped to 0..1;
//! * the resource pack's `biomes/<name>.client_biome.json` can override
//!   them (`minecraft:grass_appearance` / `minecraft:foliage_appearance`,
//!   a colour or a named colormap) and sets water colour and opacity
//!   (`minecraft:water_appearance`), with defaults from `biomes_client.json`.
//!
//! Not modelled yet: Bedrock's temperature drop with altitude and the
//! smoothing of colours across neighbouring biomes.

use std::collections::HashMap;

use serde_json::Value;

use crate::stack::PackStack;
use crate::terrain::parse_color;
use crate::texture::{TextureSet, TintKind};
use crate::Result;

static BIOME_IDS: &str = include_str!("../data/biome_ids.txt");

/// Bedrock biome id -> identifier (without namespace).
pub fn biome_ids() -> Vec<(u32, &'static str)> {
    BIOME_IDS
        .lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .filter_map(|l| {
            let (id, name) = l.split_once(' ')?;
            Some((id.parse().ok()?, name.trim()))
        })
        .collect()
}

/// `plains`, used where a chunk has no biome data.
pub const DEFAULT_BIOME: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BiomeColors {
    pub grass: [u8; 3],
    pub foliage: [u8; 3],
    pub birch: [u8; 3],
    pub evergreen: [u8; 3],
    pub dry_foliage: [u8; 3],
    pub water: [u8; 3],
    /// Water surface opacity, 0..1.
    pub water_alpha: f32,
}

/// Fallbacks when no installation is available: Bedrock's plains values.
const PLAINS: BiomeColors = BiomeColors {
    grass: [0x91, 0xbd, 0x59],
    foliage: [0x77, 0xab, 0x2f],
    birch: [0x80, 0xa7, 0x55],
    evergreen: [0x61, 0x99, 0x61],
    dry_foliage: [0xa3, 0x87, 0x5f],
    water: [0x44, 0xaf, 0xf5],
    water_alpha: 0.65,
};

pub struct BiomeTable {
    by_id: HashMap<u32, BiomeColors>,
    names: HashMap<u32, &'static str>,
    default: BiomeColors,
}

struct Colormap(image::RgbaImage);

impl Colormap {
    fn sample(&self, temperature: f32, downfall: f32) -> [u8; 3] {
        let t = temperature.clamp(0.0, 1.0);
        let d = downfall.clamp(0.0, 1.0) * t;
        let (w, h) = (self.0.width(), self.0.height());
        let x = (((1.0 - t) * (w - 1) as f32).round() as u32).min(w - 1);
        let y = (((1.0 - d) * (h - 1) as f32).round() as u32).min(h - 1);
        let p = self.0.get_pixel(x, y).0;
        [p[0], p[1], p[2]]
    }
}

impl BiomeTable {
    /// Built-in plains colours for every biome (no installation).
    pub fn fallback() -> Self {
        Self { by_id: HashMap::new(), names: biome_ids().into_iter().collect(), default: PLAINS }
    }

    pub fn load(resources: &PackStack, behaviors: &PackStack, textures: &TextureSet) -> Result<Self> {
        let colormap = |name: &str| textures.read_image(&format!("textures/colormap/{name}")).map(Colormap);
        let grass_map = colormap("grass");
        let foliage_map = colormap("foliage");
        let birch_map = colormap("birch");
        let evergreen_map = colormap("evergreen");
        let dry_map = colormap("dry_foliage");
        if grass_map.is_none() || foliage_map.is_none() {
            tracing::warn!("colormaps not found in the resource packs; biome colours use plains defaults");
        }
        let mut named_maps: HashMap<String, Option<Colormap>> = HashMap::new();

        // biomes_client.json: legacy per-biome water settings and defaults.
        let legacy = resources.merged_object("biomes_client.json", Some("biomes"))?;
        let legacy_water = |name: &str| -> (Option<[u8; 3]>, Option<f32>) {
            let entry = legacy.get(&format!("minecraft:{name}")).or_else(|| legacy.get(name));
            let default = legacy.get("default");
            let pick = |k: &str| entry.and_then(|e| e.get(k)).or_else(|| default.and_then(|e| e.get(k)));
            (pick("water_surface_color").and_then(Value::as_str).and_then(parse_color), pick("water_surface_transparency").and_then(Value::as_f64).map(|v| v as f32))
        };

        let names: HashMap<u32, &'static str> = biome_ids().into_iter().collect();
        let defined = behaviors.list("biomes")?;
        let mut by_id = HashMap::new();
        let mut missing = Vec::new();
        for (&id, &name) in &names {
            let file = format!("{name}.biome.json");
            if !defined.contains(&file) {
                missing.push(name);
            }
            let climate = behaviors
                .read_json(&format!("biomes/{file}"))?
                .and_then(|v| v.pointer("/minecraft:biome/components/minecraft:climate").cloned());
            let temperature = climate.as_ref().and_then(|c| c.get("temperature")).and_then(Value::as_f64).unwrap_or(0.8) as f32;
            let downfall = climate.as_ref().and_then(|c| c.get("downfall")).and_then(Value::as_f64).unwrap_or(0.4) as f32;
            let sample = |m: &Option<Colormap>, fallback: [u8; 3]| m.as_ref().map_or(fallback, |m| m.sample(temperature, downfall));
            let mut c = BiomeColors {
                grass: sample(&grass_map, PLAINS.grass),
                foliage: sample(&foliage_map, PLAINS.foliage),
                birch: sample(&birch_map, PLAINS.birch),
                evergreen: sample(&evergreen_map, PLAINS.evergreen),
                dry_foliage: sample(&dry_map, PLAINS.dry_foliage),
                water: PLAINS.water,
                water_alpha: PLAINS.water_alpha,
            };
            let (lw, la) = legacy_water(name);
            c.water = lw.unwrap_or(c.water);
            c.water_alpha = la.unwrap_or(c.water_alpha);

            if let Some(client) = resources.read_json(&format!("biomes/{name}.client_biome.json"))? {
                let comps = client.pointer("/minecraft:client_biome/components");
                let mut appearance = |key: &str, slot: &mut [u8; 3]| {
                    let Some(color) = comps.and_then(|c| c.get(key)).and_then(|a| a.get("color")) else { return };
                    if let Some(rgb) = color.as_str().and_then(parse_color) {
                        *slot = rgb;
                    } else if let Some(map) = color.get("color_map").and_then(Value::as_str) {
                        let m = named_maps.entry(map.to_string()).or_insert_with(|| colormap(map));
                        if let Some(m) = m {
                            *slot = m.sample(temperature, downfall);
                        }
                    }
                };
                appearance("minecraft:grass_appearance", &mut c.grass);
                appearance("minecraft:foliage_appearance", &mut c.foliage);
                if let Some(rgb) = comps.and_then(|c| c.get("minecraft:dry_foliage_color")).and_then(|a| a.get("color")).and_then(Value::as_str).and_then(parse_color) {
                    c.dry_foliage = rgb;
                }
                if let Some(w) = comps.and_then(|c| c.get("minecraft:water_appearance")) {
                    if let Some(rgb) = w.get("surface_color").and_then(Value::as_str).and_then(parse_color) {
                        c.water = rgb;
                    }
                    if let Some(a) = w.get("surface_opacity").and_then(Value::as_f64) {
                        c.water_alpha = a as f32;
                    }
                }
            }
            by_id.insert(id, c);
        }
        if !missing.is_empty() {
            tracing::warn!(?missing, "biome ids with no behaviour-pack definition in this installation");
        }
        tracing::info!(biomes = by_id.len(), "computed biome colours");
        let default = by_id.get(&DEFAULT_BIOME).copied().unwrap_or(PLAINS);
        Ok(Self { by_id, names, default })
    }

    pub fn colors(&self, id: Option<u32>) -> &BiomeColors {
        id.and_then(|id| self.by_id.get(&id)).unwrap_or(&self.default)
    }

    pub fn name(&self, id: u32) -> Option<&'static str> {
        self.names.get(&id).copied()
    }

    /// RGBA tint for a block face.
    pub fn tint(&self, id: Option<u32>, kind: TintKind) -> [u8; 4] {
        let c = self.colors(id);
        let rgb = match kind {
            TintKind::None => return [255; 4],
            TintKind::Grass => c.grass,
            TintKind::Foliage => c.foliage,
            TintKind::Birch => c.birch,
            TintKind::Evergreen => c.evergreen,
            TintKind::DryFoliage => c.dry_foliage,
            TintKind::Water => return [c.water[0], c.water[1], c.water[2], (c.water_alpha * 255.0) as u8],
        };
        [rgb[0], rgb[1], rgb[2], 255]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_table_is_well_formed() {
        let ids = biome_ids();
        assert_eq!(ids.len(), 87);
        let mut seen = std::collections::HashSet::new();
        for (id, name) in &ids {
            assert!(seen.insert(*id), "duplicate id {id}");
            assert!(!name.contains(' '));
        }
        assert!(ids.contains(&(4, "forest")) && ids.contains(&(0, "ocean")));
    }

    #[test]
    fn colormap_lookup_matches_bedrock_formula() {
        // 256x256 map whose pixel encodes its own coordinates.
        let img = image::RgbaImage::from_fn(256, 256, |x, y| image::Rgba([x as u8, y as u8, 0, 255]));
        let m = Colormap(img);
        // plains: t = 0.8, d = 0.4 -> x = 51, y = (1 - 0.32) * 255 = 173.4
        assert_eq!(m.sample(0.8, 0.4), [51, 173, 0]);
        // Clamped.
        assert_eq!(m.sample(2.0, 2.0), [0, 0, 0]);
    }
}
