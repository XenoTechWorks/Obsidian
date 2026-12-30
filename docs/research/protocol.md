# Bedrock network protocol: research notes

Status: `obsidian-net` implements RakNet and the first game exchange, but
**BDS 1.26 does not speak RakNet** (see the next section), so Obsidian cannot
yet connect to the server version it targets. Items marked *(verify)*
come from community sources or memory and must be checked against
Mojang's published protocol docs and packet captures against the reference
server before code relies on them.

## Target

| | |
|---|---|
| Release | Bedrock 26.71 (BDS `1.26.71.1`, 2026-12-15) |
| Protocol number | **2259** (26.70 and 26.71 share it) |
| Next preview | 27.0.20, protocol 2269 |

Sources: [minecraft.wiki: Protocol version](https://minecraft.wiki/w/Protocol_version),
[Bedrock Edition 26.71](https://minecraft.wiki/w/Bedrock_Edition_26.71).

### Primary reference

Mojang publishes machine-readable protocol documentation per release:
[github.com/Mojang/bedrock-protocol-docs](https://github.com/Mojang/bedrock-protocol-docs)
(tags look like `v1.26.70`; the in-game number is `26.70`). It should be the
source of truth for packet IDs and field layouts, ideally consumed by a code
generator so a protocol bump is a data update rather than hand edits.

## Transport in 1.26: NetherNet (verified against BDS 1.26.71.1)

The 1.26 dedicated server no longer listens for RakNet on UDP `server-port`:

* **TCP `server-port`**: an HTTP server for signaling (`HttpServer:
  dispatching {method} {path}` in the server log; `GET /` gives 404). The
  binary's strings show SDP (`application/sdp`, `ice-ufrag`) and an
  identity assertion carried in the SDP (`a=identity`, an envelope with an
  `assertion` field): a WHIP-like offer/answer exchange.
* **UDP `server-udp-ports`** (default: `server-port`): WebRTC (ICE, DTLS,
  SCTP data channels) carrying the game packets. The server's own
  documentation (`bedrock_server_how_to.html`, "Network Configuration")
  describes this split.
* **UDP 7551**: LAN discovery.

`obsidian connect <host:port>` detects this (it gets an HTTP reply on TCP)
and says so instead of attempting RakNet. Next steps: find the signaling
path and request format (packet capture between the MCPELauncher client and
BDS), then choose between a WebRTC stack (`webrtc-rs`, or `str0m`) and an
own ICE/DTLS/SCTP implementation. The game-packet layer below (batches,
NetworkSettings, Login) is expected to ride on the data channel *(verify)*.

The RakNet description below still applies to older releases and to
third-party servers.

## Layers

```
UDP (default port 19132, IPv6 19133)
  RakNet: connection, reliability, ordering, fragmentation, ACK/NACK
    0xFE game packet batch
      [encryption: after handshake]
        [compression: after NetworkSettings]
          varuint length + packet (varuint header: id | sender/target sub-client bits)
```

### RakNet

* Unconnected ping/pong (`0x01`/`0x1c`) carries the MOTD string
  (`MCPE;name;protocol;version;players;max;guid;level;gamemode;...`).
* Open connection request/reply 1 and 2 negotiate MTU (padding probes) and
  the RakNet protocol version (Bedrock uses **11** *(verify)*).
* Frame sets (`0x80`-`0x8d`) carry frames with reliability types, reliable
  and ordered indices, and split (fragment) headers. ACK `0xc0`, NACK `0xa0`
  with range records.
* Connected handshake: Connection Request -> Connection Request Accepted ->
  New Incoming Connection; connected ping/pong keep-alive; Disconnect `0x15`.

### Game packet framing

1. Client sends **RequestNetworkSettings** with the protocol number,
   uncompressed.
2. Server answers **NetworkSettings**: compression threshold and algorithm.
   Since ~1.20.60, every compressed batch starts with an algorithm byte
   (`0x00` raw deflate, `0x01` Snappy, `0xff` none) *(verify)*.
3. Client sends **Login**: protocol number plus a connection request holding
   an identity token chain and client-data JWT.
4. Server sends **ServerToClientHandshake** (a JWT carrying its ECDH public
   key and a salt); both sides derive the key; encryption starts.
5. Client sends **ClientToServerHandshake**; server continues with PlayStatus,
   resource pack negotiation, StartGame, item and block registries, chunks.

### Encryption *(verify all)*

* ECDH over secp384r1 between the client's login key and the server key.
* Key = SHA-256(salt || shared secret).
* AES-256 in CTR mode (a GCM key stream without the tag), IV = first 12 key
  bytes followed by `00 00 00 02`.
* Each encrypted batch ends with 8 bytes of SHA-256(counter u64 LE || payload
  || key), counter per direction.

### Authentication (changed in 2025-2026)

Online servers verify the player's Microsoft/Xbox identity. Community client
implementations report that 1.26.x servers expect, in addition to the
classic certificate chain, a **multiplayer token** from Minecraft services in
the login envelope's `Token` field and the matching PlayFab ID in client data,
with the dedicated server validating it like an OIDC token (RS256, `kid`
lookup, `aud`, `exp`). Sources (community code, not Mojang docs):
[helix-bedrock PR #15](https://github.com/helix-bedrock/protocol/pull/15),
[MinterMC PR #6](https://github.com/Valcyle/MinterMC/pull/6),
[BeLink](https://github.com/FlowerDevelops/BeLink).

Plan: implement **offline mode first** (self-signed chain, accepted by BDS
with `online-mode=false`), which is enough for compatibility testing against
the reference server. Microsoft sign-in (device-code flow -> Xbox Live ->
XSTS -> Minecraft services) comes later and must never store credentials in
plain text.

## Packets needed for "join and see the world"

IDs below are from memory *(verify against bedrock-protocol-docs v1.26.70)*.

| Packet | ID | Direction |
|---|---|---|
| Login | 0x01 | C->S |
| PlayStatus | 0x02 | S->C |
| ServerToClientHandshake | 0x03 | S->C |
| ClientToServerHandshake | 0x04 | C->S |
| Disconnect | 0x05 | both |
| ResourcePacksInfo | 0x06 | S->C |
| ResourcePackStack | 0x07 | S->C |
| ResourcePackClientResponse | 0x08 | C->S |
| StartGame | 0x0b | S->C |
| MovePlayer | 0x13 | both |
| LevelChunk | 0x3a | S->C |
| RequestChunkRadius | 0x45 | C->S |
| ChunkRadiusUpdated | 0x46 | S->C |
| SetLocalPlayerAsInitialized | 0x71 | C->S |
| NetworkChunkPublisherUpdate | 0x79 | S->C |
| NetworkSettings | 0x8f | S->C |
| PlayerAuthInput | 0x90 | C->S |
| SubChunk | 0xae | S->C |
| SubChunkRequest | 0xaf | C->S |
| RequestNetworkSettings | 0xc1 | C->S |

## Chunks over the network

* **LevelChunk** carries a column position, dimension, a sub-chunk count
  (or a negative value meaning "request sub-chunks separately", which BDS
  uses), a blob-cache flag and a payload.
* Network sub-chunks use the same paletted layout as disk with the
  storage header's low bit set: palette entries are zig-zag varint **runtime
  ids** instead of NBT. Obsidian's `PalettedStorage` already matches the word
  layout, so only the palette decoding differs.
* 3D biomes follow as paletted storages of biome ids (a `0xff` header means
  "same as below") *(verify count: one per sub-chunk)*.
* Block entities follow as network-flavour NBT (`obsidian-nbt` implements it).

### Block runtime ids

StartGame says whether block network ids are hashes. With hashes, a state's
id is the 32-bit FNV-1a of its canonical NBT (`name`, then `states` with keys
sorted) *(verify exact serialisation)*. Otherwise ids are indices into the
palette sorted by a 64-bit FNV-1 hash of the block name. Obsidian's
`BlockState` already keeps states sorted by key, which is the canonical order.

## Testing approach

* Run BDS from `Obsidian-reference/` (never committed), `online-mode=false`
  for local tests.
* Capture: log every packet Obsidian sends/receives with IDs and sizes;
  compare against a capture of the real client where available.
* Unit-test each packet codec with round trips and with byte dumps taken
  from the reference server.

## Rust libraries considered

See [rust-libraries.md](rust-libraries.md). Short version: RakNet crates
exist (`tokio-raknet`, `raknet-rust`, `rak-rs`) but none is clearly
maintained for current Bedrock, and the protocol layer (`bedrock-rs`) is git
only. The plan is to evaluate `tokio-raknet` against BDS first and write our
own RakNet if it does not hold up.
