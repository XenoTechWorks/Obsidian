# Architecture

## Crates

```
apps/obsidian            client binary: window loop, camera, chunk streaming
  |
  +-- obsidian-render    Vulkan renderer (ash): swapchain, pipelines, meshes, textures
  +-- obsidian-platform  winit window + input state
  +-- obsidian-mesh      CPU meshing of sub-chunks -> 16-byte vertices
  +-- obsidian-assets    resource packs, .brarchive, blocks.json, textures
  +-- obsidian-level     Bedrock world reader: level.dat, chunk keys, sub-chunks
  |     +-- obsidian-leveldb   Mojang LevelDB reader + log writer
  |     +-- obsidian-nbt       Bedrock NBT (LE + network)
  +-- obsidian-world     world model: block states, paletted storage, columns
  +-- obsidian-core      coordinates, dimensions, version target
  +-- obsidian-log       tracing setup
```

Lower crates know nothing of higher ones. Nothing below `obsidian-render`
touches Vulkan, and nothing below `obsidian-platform` touches windowing, so
world, format and meshing code is unit-tested without a GPU. The planned
network stack (`obsidian-raknet`, `obsidian-protocol`) sits beside
`obsidian-level` as a second chunk source.

## Principles

* **Bedrock-native data layouts.** Sub-chunk storage uses Bedrock's palette
  bit widths, word packing and `x, z, y` order, so disk and network data load
  without reshaping. Coordinates, yaw/pitch and dimension extents follow
  Bedrock conventions.
* **Versioned edges.** Version-specific knowledge (protocol number, record
  formats) sits at the boundary that parses it; the engine's model is version
  independent. `obsidian_core::version` names the release the tree targets.
* **No pretending.** Unimplemented geometry is not drawn as full cubes
  (`BlockShape::Unsupported`), missing textures look missing, and
  `docs/status.md` lists exactly what works.
* **No Mojang content in the tree.** Assets come from the user's
  installation at run time; tests that need real data read it from paths in
  environment variables and skip otherwise.

## Threads and data flow

```
main thread                               chunk workers (N)
-----------                               -----------------
winit events -> Input
camera update
Streamer::update
  queue Load(pos) ----------------------> generate / read LevelDB -> ChunkColumn
  <-------------------------------------- Loaded
  ChunkMap::insert (Arc<ChunkColumn>)
  when all 8 neighbours are resolved:
  queue Mesh(pos, 3x3 Arcs) ------------> mesh_section per sub-chunk
  <-------------------------------------- Meshed(Vec<SectionMesh>)
  Renderer::upload_mesh (staging -> GPU)
frustum cull, sort
Renderer::render
```

Columns are shared as `Arc<ChunkColumn>`; editing uses copy-on-write
(`Arc::make_mut`), so workers can mesh snapshots while the main thread edits.
`BlockRegistry` (append-only interner) and `TextureSet` (lazy texture
resolution) are shared behind `Arc` with internal locks.

## Renderer

* Vulkan 1.3 core: dynamic rendering, synchronization2; no render passes.
* Two frames in flight; per-swapchain-image "render finished" semaphores.
* Section meshes live in one device-local buffer each (vertices then
  indices). Uploads are recorded into the next frame's command buffer and
  staging buffers are retired once that frame's fence signals; replaced
  meshes are retired the same way.
* Vertices are 16 bytes: position in 1/16 block relative to the section,
  texture layer, uv, baked shade (face direction x ambient occlusion), flags,
  RGBA tint. The section origin relative to the camera is a push constant,
  so precision does not degrade far from the world origin.
* Reverse-Z infinite projection (`D32_SFLOAT`, clear 0, `GREATER_OR_EQUAL`).
* Opaque pass (alpha-tested, front to back), then translucent pass (blended,
  no depth writes, back to front by section).
* One `R8G8B8A8_SRGB` 2D array texture, mipmapped with blits; nearest
  filtering within a mip.
* Shaders are WGSL compiled to SPIR-V by naga in `build.rs`.
* `--capture` saves a frame by copying the swapchain image to a host buffer.

## Testing

`cargo test` runs everywhere. Tests against real Bedrock data run when these
are set:

| Variable | Points at |
|---|---|
| `OBSIDIAN_TEST_WORLD` | a world folder written by Bedrock (BDS output works) |
| `OBSIDIAN_TEST_BDS` | an unpacked Bedrock Dedicated Server |
