# Rust libraries: evaluation

Versions are those resolved in December 2026.

## Chosen

| Crate | Version | Use | Notes |
|---|---|---|---|
| `ash` | 0.38 | Vulkan bindings | Thin, complete, no hidden state. Required by the brief. |
| `winit` | 0.30.13 | Window, input | Wayland + X11. 0.31 is in beta; move once stable (new `winit-core` split). |
| `raw-window-handle` | 0.6 | Surface creation | Surfaces are created directly (Wayland, Xlib, XCB) instead of via `ash-window`. |
| `gpu-allocator` | 0.28 | Vulkan memory | Sub-allocation; widely used. |
| `naga` | 28 | Build-time WGSL -> SPIR-V | Pure Rust, so building needs no system shader compiler. Push constants are called "immediates" in this version. |
| `glam` | 0.30 | Math | SIMD, `f64` vectors for world positions. |
| `tracing` + `tracing-subscriber` | 0.1 / 0.3 | Logging | Filter via `OBSIDIAN_LOG`. |
| `flate2` (miniz_oxide backend) | 1 | LevelDB zlib / raw deflate | Pure Rust backend. |
| `image` (png, tga only) | 0.25 | Texture import, screenshots | Bedrock packs contain both formats. |
| `serde_json` | 1 | Pack JSON | After stripping comments. |
| `crossbeam-channel` | 0.5 | Worker queues | |
| `thiserror` / `anyhow` | 2 / 1 | Errors | Libraries use `thiserror`, the app `anyhow`. |

## Written in-house (and why)

| Area | Alternatives looked at | Decision |
|---|---|---|
| NBT (LE + network) | `fastnbt`/`quartz_nbt` are Java (big-endian) oriented | Own crate `obsidian-nbt`: both Bedrock flavours, order-preserving compounds, hostile-input limits. Small. |
| LevelDB | `rusty-leveldb` (pure Rust, no Mojang compression types), `bedrock-leveldb` 0.2.1 (Bedrock-aware), `mojang-leveldb` (zlib) | Own read-only reader `obsidian-leveldb`: about 600 lines, full control over recovery behaviour, no C dependency. Revisit `bedrock-leveldb` when writing is needed (compaction is real work). |
| World decoding | `bedrock-world` 0.2.1 | Own `obsidian-level`, decoding straight into the engine's storage layout. |
| `.brarchive` | none known | Own reader (format documented in assets.md). |

## Candidates for later

| Crate | For | Status |
|---|---|---|
| `tokio-raknet` 0.2 | RakNet | Bedrock-oriented, has a BDS handshake example. Evaluate first. |
| `raknet-rust` 0.2 | RakNet | MCBE-rs organisation, edition 2024. |
| `rak-rs` 0.3 | RakNet | Netrex project, `mcpe` feature. |
| `rust-raknet` | RakNet | Targets 1.18; outdated. |
| `ruknet` | RakNet | No encryption, last release Feb 2025. |
| `bedrock-rs` | Protocol types | Git only, Apache-2.0. Useful as a cross-reference. |
| `p384`, `aes`, `ctr`, `sha2` (RustCrypto) | Login/encryption | Standard choices for ECDH P-384, AES-CTR, SHA-256. |
| `snap` | Snappy | Only if a server negotiates Snappy compression. |

## Sources

* [tokio-raknet](https://docs.rs/crate/tokio-raknet/latest), [raknet-rust](https://docs.rs/crate/raknet-rust/0.2.0/source/Cargo.toml),
  [rak-rs](https://docs.rs/crate/rak-rs/0.3.2/source/src/protocol/mod.rs), [rust-raknet](https://docs.rs/rust-raknet),
  [ruknet](https://lib.rs/crates/ruknet), [bedrock-rs](https://github.com/Lompandi/bedrock-rs)
* [bedrock-leveldb](https://docs.rs/crate/bedrock-leveldb/latest), [bedrock-world](https://docs.rs/crate/bedrock-world/0.2.1),
  [mojang-leveldb](https://lib.rs/crates/mojang-leveldb)
