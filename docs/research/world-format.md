# Bedrock world format: research notes

Status: **reading implemented** for current worlds (`obsidian-leveldb`,
`obsidian-level`); verified against a world produced by Bedrock Dedicated
Server 1.26.71.1. Writing is not implemented.

## Folder layout

```
<world>/
  level.dat        8-byte header + little-endian NBT
  level.dat_old    previous copy
  levelname.txt
  db/              LevelDB database (Mojang fork)
```

## level.dat

`storage_version: i32 LE`, `length: i32 LE`, then a little-endian NBT
compound. Observed in the BDS test world:

| Field | Value |
|---|---|
| storage version | 10 |
| `lastOpenedWithVersion` | `[1, 26, 71, 1, 0]` |
| `Generator` | 1 (infinite) |
| `SpawnX/Y/Z` | `0, 32767, 0`: Y 32767 means "not chosen yet" |

## LevelDB (Mojang fork)

Same on-disk format as Google LevelDB, plus compression types:

| Type | Meaning | Used by Bedrock |
|---|---|---|
| 0 | none | yes (small blocks) |
| 1 | Snappy | no |
| 2 | zlib | older versions |
| 4 | raw deflate | **current** |

What `obsidian-leveldb` implements: `CURRENT` -> MANIFEST replay (version
edits: comparator check, log number, new/deleted files per level), write-ahead
log replay (32 KiB blocks, FULL/FIRST/MIDDLE/LAST records, CRC32C masked
checksums, truncated tails dropped like LevelDB does), and sorted tables
(footer, index block, prefix-compressed data blocks, block CRCs, zlib and raw
deflate). Lookups follow LevelDB's order: memtable, level 0 newest first,
then one file per deeper level.

The fresh BDS world had all its chunks still in the write-ahead log
(`000006.log`, 574 KB) plus one small table, so both paths are exercised.

The reader never writes and does not take the `LOCK` file: worlds must not be
open in a game or server at the same time.

## Keys

Chunk records:

```
x: i32 LE | z: i32 LE | [dimension: i32 LE, omitted for Overworld] | tag: u8 | [sub-chunk y: i8, SubChunkPrefix only]
```

so lengths are 9/10 (Overworld) or 13/14 (other dimensions).

Tags (from community docs, cross-checked with the test world):

| Tag | Name | Seen in BDS 26.71 world |
|---|---|---|
| 0x2b `+` | Data3D: heightmap + 3D biomes | yes |
| 0x2c `,` | Version (chunk format version byte) | yes |
| 0x2d | Data2D (pre-1.18 biomes) | |
| 0x2f `/` | SubChunkPrefix | yes |
| 0x30 | LegacyTerrain (pre-1.0) | |
| 0x31 `1` | BlockEntity (concatenated NBT) | yes |
| 0x32 | Entity (legacy; now actor storage) | |
| 0x33 | PendingTicks | |
| 0x36 `6` | FinalizedState | yes |
| 0x3f `?` | GenerationSeed | yes |
| 0x40 `@` | BlendingBiomeHeight | yes |
| 0x41 `A` | BlendingData | yes |
| 0x76 `v` | legacy Version (pre-1.16.100) | |

Named records seen: `AutonomousEntities`, `LevelChunkMetaDataDictionary`,
`WorldClocks`, `schedulerWT`, `tickingarea_<uuid>`, `poi.<dim>.regions.<x>.<z>`,
`digp<x><z>[dim]` (actor digest: list of actor ids in a chunk) and
`actorprefix<id>` (one actor's NBT). Other tags seen: 0x61, 0x64, 0x72, 0x73,
0x77 *(not yet identified; investigate)*.

## SubChunkPrefix

```
format 1:  version=1, storage
format 8:  version=8, storage_count: u8, storage * count
format 9:  version=9, storage_count: u8, y_index: i8, storage * count
formats 0, 2-7: legacy block-id + data-nibble layouts (pre-1.2.13)
```

Storage:

```
header: u8 = bits_per_block << 1 | runtime_flag (always 0 on disk)
words:  u32 LE * ceil(4096 / floor(32 / bits))       (none when bits = 0)
palette_len: i32 LE
palette: palette_len * little-endian NBT { name: String, states: Compound, version: Int }
```

* Valid widths: 1, 2, 3, 4, 5, 6, 8, 16 (and 0 = single value). Indices
  never span words, so 3/5/6-bit storages waste the top bits of each word
  (word counts 410, 683, 820).
* Block order inside a sub-chunk: `index = x << 8 | z << 4 | y`.
* Layer 0 is the block; layer 1, when present, is the liquid of waterlogged
  blocks.
* Observed in the test world: format 9, one or two layers, mostly 4-bit
  storages, palettes of `minecraft:` states with integer `version`
  (e.g. 18168865).

Implemented: formats 1/8/9. Not implemented: legacy formats, block state
upgrading (old worlds store old names/states and need Bedrock's upgrade
schemas applied), and biomes.

## Data3D (implemented, `obsidian_level::decode_data3d`)

512 bytes of heightmap (256 x i16 LE), then one paletted biome storage per
sub-chunk from the dimension's lowest:

* header `bits << 1 | 1` (the low bit is set: entries are ids, not NBT);
* `bits = 0`: a single `i32` id follows, **no** palette length (BDS writes
  `01 <id>` for uniform sections);
* otherwise the packed words, `i32` palette length, `i32` ids;
* `0xff`: same storage as the one below.

Numeric ids: see [assets.md](assets.md#biomes).

## Test data

Generate a fresh world with the reference server (see
[reference-server.md](reference-server.md)), then:

```
OBSIDIAN_TEST_WORLD="<world dir>" cargo test -p obsidian-leveldb -p obsidian-level
cargo run -p obsidian -- info "<world dir>"
cargo run -p obsidian -- --world "<world dir>"
```

## Sources

* [Bedrock Edition level format (wiki.vg mirror)](https://wikivg.booky.dev/Bedrock_Edition_level_format)
* [Lodestone: Data3D format](https://team-lodestone.github.io/Documentation/Bedrock/LevelDB_Output_Array_Formats/Data3D_Format)
* [rbedrock reference manual](https://ftp.fau.de/cran/web/packages/rbedrock/refman/rbedrock.html)
* [Mojang/leveldb](https://github.com/Mojang/leveldb) (the fork's source)
* [midnightfreddie/goleveldb](https://pkg.go.dev/github.com/midnightfreddie/goleveldb) (compression type mapping)
* `bedrock-leveldb` / `bedrock-world` crate sources on docs.rs
