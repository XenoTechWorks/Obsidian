# Bedrock assets: research notes

Obsidian never bundles Mojang assets. The engine imports them at run time
from an installation the user owns, and keeps nothing it reads.

Status (`obsidian-assets`):

| Data | State |
|---|---|
| Installation discovery, version detection | implemented |
| Pack stacks (vanilla + per-release deltas + user packs) | implemented |
| Block textures, variants, overlays, materials | implemented, all 1,353 textured `blocks.json` entries of 1.26.71 resolve |
| Biome colours (grass, foliage, birch, evergreen, water) | implemented, per block from `Data3D` |
| Entity geometry (`.geo.json`) and animations | parsed (244 models, 542 animations, 0 failures); not rendered |
| Sounds, particles, UI | located and counted only; nothing consumes them yet (`.fsb` audio is not decoded) |
| Behaviour packs | read for biome climate; blocks/items/entities not used yet |

Run `obsidian assets [--world <dir>]` to see what the importer finds on your
machine: installations, the pack stack, texture coverage, the world's block
names without textures or geometry, biome colours, and model counts.

## Where installations are

| Installation | Data folder |
|---|---|
| Android version via MCPELauncher (Flatpak) | `~/.var/app/io.mrarm.mcpelauncher/data/mcpelauncher/versions/<version>/assets/assets/` |
| MCPELauncher (native) | `~/.local/share/mcpelauncher/versions/<version>/assets/assets/` |
| Extracted APK | `assets/` |
| Windows (GDK) | `<install>\Content\data\` *(verify)* |
| Bedrock Dedicated Server | the server folder: definitions only, **no textures** |

Each data folder holds `resource_packs/` and `behavior_packs/`.
`Installation::discover()` lists MCPELauncher versions (and
`$OBSIDIAN_BEDROCK_DIR`, which wins), reads the version from the folder name,
or failing that from the highest manifest version in the vanilla group, and
`Installation::select` takes the one matching Obsidian's target, else the
newest. MCPELauncher is only a place to read files from: nothing of it runs.

## Pack stacks

The vanilla content is one baseline pack plus a delta pack per release, all
sharing one manifest UUID (`0575c61f-...` for resources, `fe9f8597-...` for
behaviours in 1.26.71):

```
vanilla_base      0.0.1   (separate UUID, name resourcePack.vanilla_base.name)
vanilla           0.0.1   baseline
vanilla_1.14      1.14.0
...
vanilla_1.26.71   1.26.71 header.version == min_engine_version == release
```

`PackStack::vanilla` finds the group by manifest name
(`resourcePack.vanilla.name`, `resourcePack.vanilla_server.name`), falling
back to the largest UUID group; drops packs newer than the game version;
sorts by version; and puts `*_base` packs underneath. Folder names are never
parsed. User packs (`--pack <dir>`) go on top.

Lookups go top-down. Definition files are merged:

* `blocks.json`: **field by field per entry**. Deltas patch single fields,
  e.g. `vanilla_1.26.60` has `"dispenser": {"sound": "dispenser"}`; replacing
  whole entries would lose the dispenser's textures.
* `terrain_texture.json` `texture_data`: entry by entry.
* biomes: one file per biome (`biomes/<name>.client_biome.json`), so the
  topmost copy wins.

In 1.26.71 the merged stack has 1,383 `blocks.json` keys; 1,353 have
textures. The rest are `format_version`, air, the invisible `light_block_*`
blocks and a few sound-only entries for blocks that are not released.

## `.brarchive`

Container format used throughout current packs:

```
magic:   u64 LE = 0x267052a0_b125277d
count:   u32 LE
version: u32 LE = 1
entries: count * 256 bytes
         { name_len: u8, name: [u8; 247] (zero padded), offset: u32 LE, size: u32 LE }
data:    file bodies; offsets are relative to the end of the entry table
```

`<pack>/__brarchive/<dir>.brarchive` holds the files that would sit directly
in `<pack>/<dir>/`; nested directories are mirrored
(`__brarchive/textures/blocks/deepslate.brarchive`).
`ResourcePack::read` checks the loose file, then the archive; `list(dir)`
unions both.

## JSON dialect

Vanilla JSON contains `//` comments and trailing commas;
`obsidian_assets::json` strips both (string-aware) before parsing.

## Block textures

1. `blocks.json`: short block name -> texture key per face (`"textures":
   "stone"`, or `up`/`down`/`side`/`north`/...).
2. `textures/terrain_texture.json`: `texture_data.<key>.textures` is a path,
   `{ "path", "overlay_color" | "tint_color" }`, `{ "variations": [...] }`
   (weighted random; Obsidian shows the first), or an array of those indexed
   by legacy data value.
3. Paths have no extension: `.png` then `.tga` (both occur; TGA types 2 and
   10).
4. Animated textures are vertical strips; frame 0 is shown
   (`flipbook_textures.json` not used yet).

### Names the packs do not cover

The merged stack uses modern names for almost everything. A short alias
table in `texture.rs` covers what remains, checked only after an exact
lookup fails (so a future pack that adds the modern key wins automatically):
`grass_block` -> `grass`, `iron_chain` -> `chain` (renamed in 1.21.110), and
pre-flattening families (`log`/`log2`, `leaves`/`leaves2`, `planks`, `wool`,
`stone` variants, `red_flower`) for older installations.

### Materials

A cube's material comes from its texture's alpha: no clear pixels = opaque
(occludes neighbours), clear pixels = alpha-tested cutout (leaves, glass),
more than a few partially transparent pixels = blended (ice, stained glass).
Textures with `overlay_color` are exempt: their alpha is a mask, not
transparency.

Fully transparent pixels of non-overlay textures get the colour of their
opaque neighbours at import (alpha unchanged), so mip levels do not fade
toward whatever RGB the file stored under alpha 0.

### Tinting

Which blocks take a biome colour is engine behaviour (no pack file says so),
so `texture.rs` keeps that list: grass block (top fully; sides through the
overlay mask, where alpha 255 = tinted grass and alpha 0 = dirt), grass
plants, water, leaves (birch and spruce use their own colormaps), vines.

## Biomes

* `Data3D` (LevelDB tag 43): 512-byte heightmap, then one biome storage per
  sub-chunk from the bottom: header `bits << 1 | 1`, words, `i32` palette
  length, `i32` ids; `bits = 0` stores a single id without a length;
  `0xff` repeats the storage below.
* Numeric ids are engine data, not in any pack. Obsidian's table
  (`crates/obsidian-assets/data/biome_ids.txt`, names and numbers only) is
  checked by `tests/biome_ids.rs` against a world written by BDS: all 53
  overworld biomes its `/locate biome` found are stored under the expected
  id. Nether, End and no-longer-generated legacy ids are not verified.
* Colours: climate from the behaviour pack (`minecraft:climate`
  temperature/downfall), colormap lookup at `x = (1 - t) * 255`,
  `y = (1 - d * t) * 255`, then overrides from
  `minecraft:grass_appearance` / `minecraft:foliage_appearance` (a colour or
  a named colormap such as `swamp_grass`) and `minecraft:water_appearance`.
  Not modelled: temperature falling with height, colour blending across
  biome borders.

## Entities

`.geo.json` comes in two shapes: `"geometry.<name>[:geometry.<parent>]"`
keys (1.8/1.10) and `"minecraft:geometry": [{ "description": {...},
"bones": [...] }]` (1.12+). Cubes use box UVs or per-face UVs. Animations
have constant or keyframed channels (`pre`/`post`, `lerp_mode`), Molang
strings, and in a few files (squid) a list of single-axis rotations.
Everything parses; Molang is stored, not evaluated.

## Placeholder rendering

Without an installation, or for a face whose texture cannot be resolved,
Obsidian generates a checkerboard in a hue derived from the block name and
logs the block name, so gaps are visible rather than hidden.

## Next steps

* `flipbook_textures.json` animation; random variations by position.
* Block geometry beyond cubes, crosses and liquids (engine code in Bedrock;
  add-on blocks bring `.geo.json`).
* World and server packs on the stack; `texture_set.json` (PBR) is ignored.
* Biome blending and height-adjusted temperature.
