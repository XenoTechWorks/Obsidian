# Obsidian

An independent, open-source game engine that aims to be compatible with
**Minecraft: Bedrock Edition**, written from scratch in Rust with native
Vulkan rendering. Linux first.

Obsidian is not a launcher, emulator, compatibility layer or fork of any
other project, and contains no Mojang code or assets. Game assets are
imported at run time from a copy of Bedrock you own.

> **Early development.** Obsidian can open Bedrock worlds read-only, render
> them with lighting and block models, and let you walk around and break or
> place blocks in memory. It cannot join servers yet (Bedrock 1.26 servers
> use a WebRTC transport Obsidian does not implement). See
> [docs/status.md](docs/status.md) for exactly what works.

![](docs/screenshot.png)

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

# Open a Bedrock world folder read-only (close it in the game/server first)
cargo run --release -- --world "/path/to/minecraftWorlds/<world>"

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
places the selected one (1-9), middle click picks; E opens the inventory; edits are not saved. F2
takes a screenshot. `--benchmark <secs>` prints performance numbers;
`--mute` turns sound off. T moves time forward an hour.
Graphics options (`--msaa`, `--shadows`, `--time`...) are in
[docs/rendering.md](docs/rendering.md).

## Repository layout

| Path | Contents |
|---|---|
| `apps/obsidian` | the client |
| `crates/obsidian-core` | coordinates, dimensions, the targeted Bedrock version |
| `crates/obsidian-world` | block states, Bedrock-layout paletted chunk storage |
| `crates/obsidian-nbt` | Bedrock NBT (little-endian and network) |
| `crates/obsidian-leveldb` | read-only reader for Mojang's LevelDB fork |
| `crates/obsidian-level` | Bedrock world reader |
| `crates/obsidian-assets` | installation discovery, pack stacks, `.brarchive`, block textures, biome colours, entity geometry |
| `crates/obsidian-mesh` | sub-chunk meshing and lighting |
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
