# Status

What works today, and what does not. Nothing outside the "implemented"
column should be described as compatible.

Target release: Bedrock **26.71** (BDS 1.26.71.1, protocol 2259).

| Area | Implemented | Not yet |
|---|---|---|
| Window and input | winit (Wayland, X11), keyboard, mouse look with pointer lock, resize | gamepad, touch, text input, key rebinding |
| Rendering | see [rendering.md](rendering.md): HDR + 4x MSAA with alpha-to-coverage, anisotropic filtering, physically based sky (Rayleigh/Mie/ozone) with sun, moon, stars, procedural clouds, day/night cycle, sun/moon shadow maps with PCF, separate sky/block light with AO, aerial-perspective fog, water with depth absorption, waves, fresnel sky reflections and glints, swaying foliage, ACES tonemapping; biome tints blended over 5x5 | bloom, volumetric light, screen-space reflections, rain/snow, animated textures, entities, particles |
| World model | block-state registry, Bedrock-layout paletted storage (all widths), multi-layer sub-chunks, per-sub-chunk biomes, columns, chunk map | block entities, ticking |
| Entities | actors read from `actorprefix` records through per-chunk `digp` digests; drawn with the game's client entity definitions, render controllers (geometry/texture/material arrays, part visibility, per-bone materials), entity materials (alpha test, blending, culling, colour masks for dyed wool, emission, multi-texture layering), Bedrock geometry (box and per-face UVs, bone hierarchy, pivots, cube rotations, inflate, mirror, `bind_pose_rotation`), behaviour-pack scale and component groups, and a Molang interpreter (queries answered from the actor's saved data: variants, babies, tamed, sheared, colours, properties...); rest pose from animations and animation controllers evaluated at time 0 (additive, `this`); lit by the light at the entity, cast shadows | moving or animating (no mob AI or simulation), saving entities, pre-1.18.30 `Entity` records, items/armour/held items, dropped items, block entities (chests, signs, beds...), name tags; llama and polar bear bodies render upright (their pose comes from something Obsidian does not model yet); `MULTI_COLOR_TINT` (tropical fish), enchantment glint, hurt flash |
| Block geometry | cubes, crosses, liquids, and state-driven box models: slabs, stairs (with corners), fences (joining fence gates), walls, panes/bars, doors (both halves, hinges, open), trapdoors, fence gates (open, in walls), levers, cauldrons (with water level), anvils, end rods (any facing), lightning rods, chorus plants, composters, end portal frames, dragon eggs, glow lichen / sculk veins / resin clumps, carpets, snow layers, buttons, ladders, vines, torches, lanterns, candles, chests, chains, flat plants, rails, hoppers, cactus, farmland/paths and more; per-box texture slots and packed-texture UVs. Door, trapdoor, fence gate and anvil orientation measured on BDS 1.26.71 (see below) | block entities (beds, signs, banners, heads, chests' real model, decorated pots, bells' body), redstone dust, tripwire, bamboo, campfires, lecterns, grindstones, brewing stands, pointed dripstone, coral fans, big dripleaf, azalea, sea pickles, turtle/sniffer eggs, cocoa, stems: listed as `Unsupported` in `obsidian_world::shape`, not drawn and not solid; the lever handle is drawn upright in steps, not tilted |
| World files | Mojang LevelDB (log, MANIFEST, tables, zlib/raw deflate), `level.dat`, chunk discovery, SubChunkPrefix formats 1/8/9, `Data3D` biomes; **saving block changes**: atomic WriteBatch appends to the live log under LevelDB's fcntl `LOCK`, sub-chunks re-encoded as format 9 keeping the original palette NBT, block entities of removed blocks dropped, Data3D heightmaps updated, legacy checksums removed | LevelDB compaction (Bedrock compacts the log on its next open), saving the player, entities and new chunks, waterlogging (layer 1 is cleared at edited blocks), legacy formats (pre-1.2.13), `Data2D` biomes, block-state upgrades for old worlds |
| Assets | installation discovery (MCPELauncher, `$OBSIDIAN_BEDROCK_DIR`, `--assets`), version detection, versioned pack stacks + user packs, `.brarchive`, block textures/variants/overlays, materials from alpha, biome colours, entity geometry and animation parsing | rendering entities, sounds (`.fsb` not decoded), particles, UI, languages, flipbook animation, PBR texture sets, world packs |
| World generation | Bedrock default superflat layers; engine test terrain (not vanilla) | vanilla world generation |
| Networking | RakNet client (ping, handshake, ACKs, ordering, splits) and RequestNetworkSettings/NetworkSettings, unit-tested only; detection of 1.26 NetherNet servers | **NetherNet/WebRTC, which BDS 1.26 requires**; login, encryption, compression, all gameplay packets |
| HUD and inventory | crosshair; 9-slot hotbar with selection and isometric block icons from each block's textures and model; inventory screen (E) listing every drawable block the pack defines, paged, click to fill the selected slot (drawn as plain shapes, scaled like Bedrock's GUI) | Bedrock's UI textures and layout (JSON UI), text, creative categories and search, items (non-blocks), survival inventory, health/hunger/XP, menus |
| Sound | block break/place sounds: Bedrock's sound tables (`blocks.json` groups, `sounds.json`, `sound_definitions.json`) with variants, volume and pitch ranges; FSB5 banks with FMOD ADPCM decoded (checked frame by frame against each frame's stored history); software mixer on the default output device | positional audio, footsteps, music, ambience, entity sounds, Vorbis/PCM FSB banks and `.ogg` files, volume settings |
| Gameplay | free-fly camera; walking with gravity, jumping, sprinting, step-up and collision (`shape::collision_of`: model boxes; torches, buttons, levers, plates, rails passable; 1.5-block fences, walls, closed gates); breaking, placing and picking blocks, saved into the world (`--read-only` to opt out) | survival rules, survival inventory, entities, player position saving, everything else |

## Verified against real Bedrock data

* A world generated by BDS 1.26.71.1: all 24 saved columns load (214
  sub-chunks, 194 block states, biomes from `Data3D`) and render with the
  textures of the 1.26.71.1 Android client (via MCPELauncher). Every block
  name in it resolves to a real texture; one name (`decorated_pot`, a block
  entity) has geometry Obsidian does not implement yet and is not drawn
  (`obsidian assets --world` lists them).
* All 1,353 textured `blocks.json` entries of the 1.26.71 client stack
  resolve; spot checks of materials and tints are in
  `crates/obsidian-assets/tests/installation.rs`.
* Door, trapdoor, fence gate and anvil shapes: BDS 1.26.71.1 placed each
  state with `/setblock`, armor stands dropped onto each edge of the cell
  showed where the collision box is; the results are the expectations in
  `shape::tests::doors_and_trapdoors_match_the_reference_server`. Bedrock
  keeps a door's direction and open state in the lower half and its hinge in
  the upper half; Obsidian reads both halves.
* Saving: a copy of the BDS world edited by Obsidian (blocks above and
  below ground, a door, a new sub-chunk, a removed decorated pot) was opened
  by BDS 1.26.71.1: `/testforblock` found every changed block, and after
  BDS saved and compacted the world Obsidian read the same states back.
  Heightmaps computed by Obsidian's rule match all 6,144 columns BDS wrote
  (`obsidian-level` tests).
* Biome ids: 53 of 53 overworld biomes located by BDS match
  (`crates/obsidian-assets/tests/biome_ids.rs`).
* Every entity geometry (244 models) and animation file (552 animations) in
  the client stack parses; 4,419 of 4,431 vanilla Molang expressions parse
  (the rest use `->` on attachables).
* Entities: 30 mob types summoned on BDS 1.26.71.1 and saved are all found
  (`obsidian-level` actor test) and drawn; checked visually side by side.
  Variants, baby scale, wool colour and climate variants follow the saved
  data.

Performance (`--benchmark 12 --no-vsync --size 1920x1080`, RX 9060 XT,
4 mesh threads, view distance 8, 4x MSAA, 4096² shadows): about 490 fps
average, 354 fps 1% low, 2.1 ms median frame, 2.6 ms p99; 1.6 ms per
section meshed on a worker; 78 MiB resident.

Not done: a pixel comparison with the real client. Visual checks so far are
screenshots of the same world compared by eye; lighting, biome blending and
non-cube shapes are known differences.
