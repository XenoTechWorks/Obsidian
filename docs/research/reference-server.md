# Using Bedrock Dedicated Server as the reference

The official Linux dedicated server is the compatibility oracle: worlds it
writes are test fixtures for the world reader, and later it is the server
the network client is tested against.

**Never commit the server, its packs, or worlds it generates.** Keep them in
a folder outside the repository (development uses `../Obsidian-reference/`).

## Setup

```sh
mkdir -p ../Obsidian-reference/bds-1.26.71.1
cd ../Obsidian-reference/bds-1.26.71.1
unzip ~/Downloads/bedrock-server-1.26.71.1.zip
LD_LIBRARY_PATH=. ./bedrock_server
```

Type `stop` at its console to shut it down cleanly (worlds are flushed on stop).

## Generating a test world without a client

The server only generates terrain around players, so a fresh world has no
chunks. A ticking area forces generation:

```sh
(sleep 12; echo "tickingarea add 0 0 0 127 0 127 obsidiantest"; sleep 150; echo stop) \
  | LD_LIBRARY_PATH=. ./bedrock_server
```

The ticking area persists in the world, so later runs keep generating it.
With 1.26.71.1, a few minutes produced 24 finalised columns
(around 214 sub-chunks and 194 distinct block states).

## Settings for client testing (later)

* `online-mode=false`: accept unauthenticated (self-signed) logins.
* `allow-list=false` or add the test player name.
* `content-log-file-enabled=true` to capture pack/content errors.
* `packetlimitconfig.json` rate-limits clients; keep the defaults so
  Obsidian is tested against what real servers enforce.

## What it contains

See [assets.md](assets.md): block and behaviour definitions in
`.brarchive` containers, no textures.
