# Bedrock assets: research notes

Obsidian never bundles Mojang assets. The engine imports them at run time
from a resource pack the user supplies from their own installation.

Status: pack access, `.brarchive` containers, `blocks.json`,
`terrain_texture.json` and block texture loading are implemented
(`obsidian-assets`). Models, entity textures, sounds, UI, fonts and
languages are not.

## Where the packs are

| Installation | Vanilla resource pack |
|---|---|
| Bedrock Dedicated Server (Linux) | `resource_packs/vanilla`: definitions only, **no textures** |
| Windows (GDK, 2023+) | `<install>\Content\data\resource_packs\vanilla` (XboxGames folder) *(verify)* |
| Android APK | `assets/resource_packs/vanilla` inside the APK *(verify)* |
| Mojang `bedrock-samples` (GitHub) | `resource_pack/`, the vanilla pack Mojang publishes for creators |

`ResourcePack::find_vanilla(dir)` accepts the pack folder itself or any of the
install layouts above.

## What the dedicated server ships (1.26.71.1)

* `resource_packs/`: `vanilla`, versioned `vanilla_1.14` ... (layered
  compatibility packs), `chemistry*`, `editor`. **Zero PNG/TGA files.**
* `resource_packs/vanilla/blocks.json` (45 KB, ~380 blocks) plus `texts/`.
* `behavior_packs/`: vanilla behaviour data (entities, items, recipes, loot
  tables, biomes, structures) inside `.brarchive` containers.
* `definitions/`: attachables, feature rules, features, persona, spawn groups.

So the server is a source of block, item and behaviour definitions but not of
any art.

## `.brarchive` (implemented)

New container format used throughout current packs. Reverse-engineered from
the server's files:

```
magic:   u64 LE = 0x267052a0_b125277d
count:   u32 LE
version: u32 LE = 1
entries: count * 256 bytes
         { name_len: u8, name: [u8; 247] (zero padded), offset: u32 LE, size: u32 LE }
data:    file bodies; offsets are relative to the end of the entry table
```

`<pack>/__brarchive/<dir>.brarchive` holds the files that would sit directly
in `<pack>/<dir>/` (nested directories are mirrored, e.g.
`__brarchive/texts/zh_TW/font.brarchive`). The server has 679 archives.
`ResourcePack::read("texts/languages.json")` checks the loose file first,
then the archive.

## JSON dialect

Vanilla JSON contains `//` comments (e.g. on `stone_stairs` in
`blocks.json`) and sometimes trailing commas; `obsidian_assets::json` strips
both before parsing.

## Block textures

1. `blocks.json`: short block name -> texture key per face (`"textures":
   "stone"` for all faces, or an object with `up`, `down`, `side`, `north`,
   ...). Also `carried_textures`, `sound`, `isotropic`, `brightness_gamma`.
2. `textures/terrain_texture.json`: `texture_data.<key>.textures` is a path,
   an object `{ "path": ..., "overlay_color"/"tint_color": ... }`, or an
   **array of variants** indexed by the block's legacy data value.
3. The path has no extension: try `.png`, then `.tga`.
4. Animated textures (water, lava, fire...) are vertical strips; the frame
   layout and timing live in `textures/flipbook_textures.json` (not used yet;
   frame 0 is shown).

### Legacy names

The server's `blocks.json` keys flattened blocks by their **pre-flattening
names**: `grass` (for `minecraft:grass_block`), `log`/`log2`, `leaves`,
`planks`, `wool`, `red_flower`, `tallgrass`, `stone` (with granite, diorite
and andesite as variants 1-6). Newer blocks such as `deepslate` are missing
from the server's copy entirely; client packs are expected to be more
complete *(verify with a client pack)*. `obsidian-assets` looks up the modern
short name first, then a legacy alias with a variant index (logs, leaves,
planks, wool, stone variants, flowers, sand).

### Tinting

Grass tops, grass plants, leaves, vines and water are greyscale and tinted
by biome colour. Biomes are not loaded yet, so Obsidian uses Bedrock's plains
colours (grass `#91BD59`, foliage `#77AB2F`, water `#44AFF5`) everywhere.

## Placeholder rendering

Without a pack, or for a face whose texture cannot be resolved, Obsidian
generates a checkerboard with a dark border in a hue derived from the block
name, so blocks stay distinguishable and nothing pretends to be the real art.

## Next steps

* Test against a real client pack (Android or Windows install).
* `flipbook_textures.json` animation.
* Block models: vanilla geometry is engine code, so Obsidian keeps its own
  shape table (`obsidian_world::shape`); custom blocks from add-ons describe
  geometry in packs (`minecraft:geometry` components, `.geo.json`).
* Pack stacking (vanilla + versioned packs + world packs) in manifest order.
