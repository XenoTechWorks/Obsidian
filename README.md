# Obsidian

An independent, open-source game engine that aims to be compatible with
**Minecraft: Bedrock Edition**, written from scratch in Rust with native
Vulkan rendering. Linux first.

Obsidian is not a launcher, emulator, compatibility layer or fork of any
other project, and contains no Mojang code or assets. Game assets are
imported at run time from a copy of Bedrock you own.

> **Early development.** Obsidian can open Bedrock worlds read-only and fly
> around them; it cannot join servers or play yet. See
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

# Use textures from your own Bedrock installation's vanilla resource pack
cargo run --release -- --world <dir> --assets "/path/to/resource_packs/vanilla"

# Print a world's level.dat summary
cargo run --release -- info <world dir>
```

Without `--assets`, blocks are drawn with generated missing-texture patterns
(one colour per block type). `--help` lists every option.

Controls: click to capture the mouse, Esc to release; WASD to move,
Space/Shift for up/down, Ctrl for speed, mouse wheel to change speed, F2 for
a screenshot.

## Repository layout

| Path | Contents |
|---|---|
| `apps/obsidian` | the client |
| `crates/obsidian-core` | coordinates, dimensions, the targeted Bedrock version |
| `crates/obsidian-world` | block states, Bedrock-layout paletted chunk storage |
| `crates/obsidian-nbt` | Bedrock NBT (little-endian and network) |
| `crates/obsidian-leveldb` | read-only reader for Mojang's LevelDB fork |
| `crates/obsidian-level` | Bedrock world reader |
| `crates/obsidian-assets` | resource packs, `.brarchive`, block textures |
| `crates/obsidian-mesh` | sub-chunk meshing |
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
