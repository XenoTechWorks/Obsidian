# Roadmap

Ordered by dependency. Each step ends with tests against the reference server
or real Bedrock data.

1. **Foundation** (this milestone): workspace, Vulkan renderer, input,
   camera, chunk storage, meshing, read-only world loading, asset import.
2. **Correct visuals for loaded worlds**
   * Data3D biomes -> biome tints.
   * Sky light and block light (propagation like Bedrock's), smooth lighting.
   * Shapes: slabs, stairs, fences, walls, panes, doors, torches, plants on
     the shape table; block-state-driven rotation (logs' `pillar_axis`).
   * Waterlogging (layer 1) and liquid levels/flow heights.
   * Animated textures (`flipbook_textures.json`).
   * Test with a real client resource pack.
3. **Networking, offline mode**
   * RakNet client (evaluate `tokio-raknet`, else own).
   * Game packet framing, compression negotiation, login with a self-signed
     chain, encryption handshake.
   * Protocol definitions generated from Mojang's bedrock-protocol-docs.
   * StartGame, block palette/runtime ids, LevelChunk + SubChunk decoding ->
     `ChunkMap`. Goal: join BDS (`online-mode=false`) and see its world.
4. **Player**: PlayerAuthInput, movement and collision matching Bedrock,
   server-authoritative corrections.
5. **World writing**: LevelDB writes and compaction (or a vetted crate),
   SubChunkPrefix encoding; singleplayer saving.
6. **Older worlds**: block-state upgrade schemas, legacy sub-chunk formats.
7. **Microsoft sign-in** for online servers.
8. Entities, block entities, inventory, UI, sound, and the rest of gameplay.
