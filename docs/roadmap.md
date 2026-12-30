# Roadmap

Ordered by dependency. Each step ends with tests against the reference server
or real Bedrock data.

1. **Foundation** (this milestone): workspace, Vulkan renderer, input,
   camera, chunk storage, meshing, read-only world loading, asset import.
2. **Correct visuals for loaded worlds**
   * Day/night sky light scaling; light updates beyond re-meshing.
   * Remaining shapes: doors, trapdoors, fence gates, beds, signs, heads, ...
   * Waterlogging (layer 1) and liquid levels/flow heights.
   * Animated textures (`flipbook_textures.json`).
   * Side-by-side comparison with the client.
3. **Networking, offline mode**
   * NetherNet: the 1.26 transport (HTTP/SDP signaling + WebRTC data
     channels). Capture the client <-> BDS handshake first.
   * RakNet client: done for older/third-party servers (untested live).
   * Game packet framing, compression negotiation, login with a self-signed
     chain, encryption handshake.
   * Protocol definitions generated from Mojang's bedrock-protocol-docs.
   * StartGame, block palette/runtime ids, LevelChunk + SubChunk decoding ->
     `ChunkMap`. Goal: join BDS (`online-mode=false`) and see its world.
4. **Player**: PlayerAuthInput, movement and collision matching Bedrock,
   server-authoritative corrections.
5. **World writing**: block changes are saved (log appends, SubChunkPrefix
   encoding). Still to do: the player, entities, new chunks, compaction.
6. **Older worlds**: block-state upgrade schemas, legacy sub-chunk formats.
7. **Microsoft sign-in** for online servers.
8. Entities (drawn from saved data; simulation, animation and saving to
   do), block entities, inventory, UI, sound, and the rest of gameplay.
