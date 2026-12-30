//! Sky light and block light for one section, computed over a region that
//! reaches 16 blocks past it on every side (the farthest light travels).
//!
//! Like Bedrock, both lights have 16 levels. Sky light enters at 15 from the
//! top of the world and falls straight down without loss through blocks
//! that do not filter it; both lights spread sideways losing at least one
//! level per block. Opaque blocks stop light; leaves and water filter it.
//!
//! Emission levels are engine data (no pack lists them), so [`emission`] is
//! Obsidian's table. Not modelled yet: the day/night cycle (sky light is
//! always full daylight), and light changes after edits beyond one section
//! being re-meshed.

/// Region edge: the section plus 16 blocks on each side.
pub const R: usize = 48;
/// Offset of the section's minimum corner inside the region.
pub const O: i32 = 16;

#[inline]
pub fn idx(rx: usize, ry: usize, rz: usize) -> usize {
    (ry * R + rz) * R + rx
}

pub struct LightVolume {
    pub sky: Vec<u8>,
    pub block: Vec<u8>,
}

impl LightVolume {
    /// Light level at a region cell (the brighter of the two lights).
    #[inline]
    pub fn at(&self, i: usize) -> u8 {
        self.sky[i].max(self.block[i])
    }
}

/// Fills the volume. `opacity[i]` (0..=15) and `emit[i]` are per region cell;
/// `sky_in[x + z * R]` is the sky light entering the region's top.
pub fn compute(opacity: &[u8], emit: &[u8], sky_in: &[u8]) -> LightVolume {
    let n = R * R * R;
    let mut sky = vec![0u8; n];
    let mut block = vec![0u8; n];
    let mut queue: Vec<u32> = Vec::with_capacity(n / 4);

    for rz in 0..R {
        for rx in 0..R {
            let mut v = sky_in[rx + rz * R];
            for ry in (0..R).rev() {
                let i = idx(rx, ry, rz);
                let op = opacity[i];
                if op >= 15 {
                    v = 0;
                } else {
                    v = v.saturating_sub(op);
                }
                sky[i] = v;
                if v > 1 {
                    queue.push(i as u32);
                }
            }
        }
    }
    spread(&mut sky, opacity, &mut queue);

    for (i, &e) in emit.iter().enumerate() {
        if e > 0 {
            block[i] = e;
            queue.push(i as u32);
        }
    }
    spread(&mut block, opacity, &mut queue);
    LightVolume { sky, block }
}

fn spread(light: &mut [u8], opacity: &[u8], queue: &mut Vec<u32>) {
    let mut head = 0;
    while head < queue.len() {
        let i = queue[head] as usize;
        head += 1;
        let v = light[i];
        if v <= 1 {
            continue;
        }
        let (rx, rest) = (i % R, i / R);
        let (rz, ry) = (rest % R, rest / R);
        let mut visit = |j: usize| {
            let op = opacity[j];
            if op >= 15 {
                return;
            }
            let nv = v.saturating_sub(op.max(1));
            if nv > light[j] {
                light[j] = nv;
                queue.push(j as u32);
            }
        };
        if rx > 0 {
            visit(i - 1);
        }
        if rx + 1 < R {
            visit(i + 1);
        }
        if rz > 0 {
            visit(i - R);
        }
        if rz + 1 < R {
            visit(i + R);
        }
        if ry > 0 {
            visit(i - R * R);
        }
        if ry + 1 < R {
            visit(i + R * R);
        }
    }
    queue.clear();
}

/// Brightness for a light level. An approximation of Bedrock's curve:
/// full light is 1, darkness keeps a little ambient.
pub fn brightness(level: u8) -> f32 {
    let f = f32::from(level.min(15)) / 15.0;
    0.04 + 0.96 * f.powf(1.5)
}

/// Block light emitted by a block (by namespaced name and a few states).
pub fn emission(name: &str, lit: bool, candles: i32) -> u8 {
    let n = name.strip_prefix("minecraft:").unwrap_or(name);
    if let Some(level) = n.strip_prefix("light_block_") {
        return level.parse().unwrap_or(0);
    }
    match n {
        "glowstone" | "sea_lantern" | "shroomlight" | "lava" | "flowing_lava" | "fire" | "lit_pumpkin" | "beacon" | "conduit"
        | "end_portal" | "end_gateway" | "lit_redstone_lamp" | "ochre_froglight" | "verdant_froglight" | "pearlescent_froglight"
        | "lantern" | "copper_lantern" | "respawn_anchor" => 15,
        "torch" | "end_rod" | "cave_vines_body_with_berries" | "cave_vines_head_with_berries" | "copper_torch" | "underwater_torch" => 14,
        "lit_furnace" | "lit_blast_furnace" | "lit_smoker" => 13,
        "nether_portal" | "portal" => 11,
        "soul_torch" | "soul_lantern" | "soul_fire" | "crying_obsidian" => 10,
        "enchanting_table" | "ender_chest" | "glow_lichen" | "redstone_torch" => 7,
        "amethyst_cluster" => 5,
        "large_amethyst_bud" => 4,
        "magma" => 3,
        "medium_amethyst_bud" => 2,
        "small_amethyst_bud" | "brewing_stand" | "brown_mushroom" | "dragon_egg" | "end_portal_frame" | "sculk_sensor" => 1,
        "campfire" => {
            if lit {
                15
            } else {
                0
            }
        }
        "soul_campfire" => {
            if lit {
                10
            } else {
                0
            }
        }
        _ if n.ends_with("copper_bulb") && lit => {
            if n.contains("oxidized") {
                4
            } else if n.contains("weathered") {
                8
            } else if n.contains("exposed") {
                12
            } else {
                15
            }
        }
        _ if n.ends_with("candle") && lit => (3 * (candles.clamp(0, 3) + 1)) as u8,
        _ if n.ends_with("copper_lantern") => 15,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sky_light_falls_and_spreads_under_a_roof() {
        let n = R * R * R;
        let mut opacity = vec![0u8; n];
        // A 5x5 roof at ry = 30 around (24, 24).
        for x in 22..27 {
            for z in 22..27 {
                opacity[idx(x, 30, z)] = 15;
            }
        }
        let v = compute(&opacity, &vec![0; n], &vec![15; R * R]);
        assert_eq!(v.sky[idx(0, 0, 0)], 15, "open sky reaches the bottom");
        assert_eq!(v.sky[idx(24, 30, 24)], 0, "inside the roof");
        // Under the centre: two blocks in from the edge, plus around.
        assert_eq!(v.sky[idx(24, 29, 24)], 12);
        assert_eq!(v.sky[idx(22, 29, 24)], 14);
    }

    #[test]
    fn a_torch_lights_its_surroundings() {
        let n = R * R * R;
        let mut emit = vec![0u8; n];
        emit[idx(20, 20, 20)] = 14;
        let v = compute(&vec![0; n], &emit, &vec![0; R * R]);
        assert_eq!(v.block[idx(20, 20, 20)], 14);
        assert_eq!(v.block[idx(23, 20, 20)], 11);
        assert_eq!(v.block[idx(21, 21, 21)], 11);
        assert_eq!(v.sky[idx(20, 20, 20)], 0);
    }

    #[test]
    fn emission_table() {
        assert_eq!(emission("minecraft:torch", false, 0), 14);
        assert_eq!(emission("minecraft:stone", false, 0), 0);
        assert_eq!(emission("minecraft:red_candle", true, 2), 9);
        assert_eq!(emission("minecraft:waxed_oxidized_copper_bulb", true, 0), 4);
        assert_eq!(emission("minecraft:light_block_12", false, 0), 12);
    }
}
