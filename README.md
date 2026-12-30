# Obsidian

An independent, open-source game engine that aims to be compatible with
**Minecraft: Bedrock Edition**, written from scratch in Rust with native
Vulkan rendering. Linux first.

Obsidian is not a launcher, emulator, compatibility layer or fork of any
other project, and contains no Mojang code or assets. Game assets are
imported at run time from a copy of Bedrock you own.

> **Early development.** Obsidian opens Bedrock worlds, renders them, lets
> you walk around and break or place blocks, and saves those changes back in
> a form Bedrock reads. Mobs saved in the world are drawn, standing still
> (there is no mob AI yet). It cannot join servers
> (Bedrock 1.26 servers use a WebRTC transport Obsidian does not implement).
> See [docs/status.md](docs/status.md) for exactly what works.

![Obsidian rendering its test terrain with generated placeholder textures](docs/screenshot.png)

*Screenshot uses Obsidian's generated placeholder textures; with a Bedrock
installation the real textures are used.*

## What works

* **Worlds:** reads Bedrock worlds (LevelDB, sub-chunk palettes, biomes) and
  **saves block changes** into them: sub-chunks are rewritten keeping
  Bedrock's own palette data, block entities of removed blocks are dropped,
  heightmaps updated, all as one atomic LevelDB write. BDS 1.26.71 loads
  worlds edited this way and keeps the changes. Obsidian refuses to write
  while Bedrock or a server has the world open.
* **Rendering** (Vulkan): HDR with 4x MSAA, a physically based sky with sun,
  moon, stars and clouds, day/night, sun and moon shadows, smooth lighting
  with ambient occlusion, depth-aware water with reflections, swaying
  foliage, ACES tonemapping. Built in, no shader packs needed; see
  [docs/rendering.md](docs/rendering.md).
* **Blocks:** textures, biome tints and state-driven models for most blocks,
  including doors, trapdoors, fence gates, stairs, slabs, fences, walls,
  panes, levers, cauldrons, anvils and more. Door/trapdoor/gate orientation
  is measured on the reference server.
* **Entities:** mobs stored in a world are drawn with the game's own
  entity definitions, render controllers, models, textures and materials,
  evaluated with a built-in Molang interpreter: variants, babies, dyed wool
  and climate variants come out as saved. They stand in their rest pose
  where they were saved; Obsidian does not simulate them yet.
* **Playing:** walking with collision, breaking/placing/picking blocks,
  hotbar and creative inventory, block sounds decoded from the game's FMOD
  banks.

Not yet: entity movement and animation, block entities (beds, signs, chests' models...),
survival rules, saving the player's position, multiplayer.

## Building

Requirements: Rust 1.85+, a Vulkan 1.3 driver (Mesa RADV/ANV, NVIDIA),
Wayland or X11. No system shader compiler is needed (shaders are compiled by
naga at build time).

```sh
cargo build --release
cargo test
```

## Running

```sh
# Engine test terrain (not Bedrock world generation)
cargo run --release

# Bedrock's default superflat layers
cargo run --release -- --flat

# Open a Bedrock world folder; block changes are saved into it
cargo run --release -- --world "/path/to/minecraftWorlds/<world>"

# ...or look without saving anything. Obsidian is young: back up worlds you
# care about before letting it write to them.
cargo run --release -- --world <dir> --read-only

# Pick a specific Bedrock installation to import assets from
cargo run --release -- --world <dir> --assets "/path/to/installation"

# What the asset importer finds (installations, packs, coverage)
cargo run --release -- assets --world <dir>

# Print a world's level.dat summary
cargo run --release -- info <world dir>
```

### Assets

Textures, biome colours and other game data are read at start-up from a
Bedrock installation you own, and never copied into the repository. Obsidian
looks for:

1. `--assets <dir>` or `$OBSIDIAN_BEDROCK_DIR`;
2. the Android version installed with
   [MCPELauncher](https://mcpelauncher.readthedocs.io/) (Flatpak or native),
   preferring the version Obsidian targets.

MCPELauncher is only used as a place to read files from; Obsidian does not
run or link anything from it. Without an installation, blocks are drawn with
generated missing-texture patterns (one colour per block type). `--pack
<dir>` adds your own resource packs on top. `--help` lists every option.

Controls: click to capture the mouse, Esc to release. F switches between
flying (WASD, Space/Shift up/down, Ctrl faster, wheel for speed) and walking
(WASD, Space jump, Ctrl sprint). Left click breaks a block, right click
places the selected one (1-9), middle click picks; E opens the inventory. In a world opened with
`--world`, changes are saved about once a second and when you quit (not
with `--read-only`, or when the world is open in Bedrock or a server). F2
takes a screenshot. `--benchmark <secs>` prints performance numbers;
`--mute` turns sound off. T moves time forward an hour.
Graphics options (`--msaa`, `--shadows`, `--time`...) are in
[docs/rendering.md](docs/rendering.md).

## Repository layout

| Path | Contents |
|---|---|
| `apps/obsidian` | the client |
| `crates/obsidian-core` | coordinates, dimensions, the targeted Bedrock version |
| `crates/obsidian-world` | block states, Bedrock-layout paletted chunk storage, block models and collision shapes |
| `crates/obsidian-nbt` | Bedrock NBT (little-endian and network) |
| `crates/obsidian-leveldb` | Mojang's LevelDB fork: reader, write-ahead-log writer, LevelDB-compatible locking |
| `crates/obsidian-level` | Bedrock world reader (blocks, biomes, actors) and block-change writer |
| `crates/obsidian-assets` | installation discovery, pack stacks, `.brarchive`, block textures, biome colours, entity definitions, geometry, Molang |
| `crates/obsidian-mesh` | sub-chunk meshing and lighting, entity model baking |
| `crates/obsidian-net` | RakNet client, first game packets, NetherNet detection |
| `crates/obsidian-render` | Vulkan renderer (ash) |
| `crates/obsidian-platform` | window and input (winit) |
| `docs/` | [architecture](docs/architecture.md), [status](docs/status.md), [roadmap](docs/roadmap.md), [research notes](docs/research/) |

## Compatibility testing

The official Bedrock Dedicated Server is the reference implementation. Keep
it, and any world it creates, **outside** this repository; see
[docs/research/reference-server.md](docs/research/reference-server.md).

## Legal

Obsidian is not affiliated with or endorsed by Mojang Studios or Microsoft.
"Minecraft" is a trademark of Mojang Synergies AB. Obsidian ships no Mojang
code, assets or data; do not contribute any.

## License

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or
[MIT](LICENSE-MIT) at your option. Contributions are accepted under the same
terms.
