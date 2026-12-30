//! Choosing an installation and loading its assets, plus `obsidian assets`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use obsidian_assets::sound::SoundTable;
use obsidian_assets::biome::BiomeTable;
use obsidian_assets::geometry::{parse_animations, parse_geometry, resolve_inheritance};
use obsidian_assets::{Installation, TextureSet};
use obsidian_core::version::TARGET_VERSION;

pub struct Loaded {
    pub textures: Arc<TextureSet>,
    pub biomes: Arc<BiomeTable>,
    pub sounds: Arc<SoundTable>,
    /// Entity definitions, models and animations (none without an installation).
    pub entities: Option<Arc<crate::entities::EntityAssets>>,
}

/// `explicit`: `--assets`; `None` means discover. `packs`: user resource
/// packs layered on top of vanilla.
pub fn find(explicit: Option<&Path>) -> Result<Option<Installation>> {
    if let Some(dir) = explicit {
        return Ok(Some(Installation::open(dir).with_context(|| format!("opening {}", dir.display()))?));
    }
    let found = Installation::discover();
    for i in &found {
        tracing::debug!(root = %i.root.display(), version = ?i.version, kind = ?i.kind, "found installation");
    }
    Ok(Installation::select(&found, TARGET_VERSION).cloned())
}

pub fn load(explicit: Option<&Path>, disabled: bool, packs: &[PathBuf]) -> Result<Loaded> {
    let install = if disabled { None } else { find(explicit)? };
    let Some(install) = install else {
        if !disabled {
            tracing::warn!(
                "no Bedrock installation found (looked for MCPELauncher versions and ${}); blocks use generated missing-texture patterns. Pass --assets <DIR>.",
                obsidian_assets::install::DIR_ENV
            );
        }
        return Ok(Loaded { textures: Arc::new(TextureSet::placeholders()), biomes: Arc::new(BiomeTable::fallback()), sounds: Arc::new(SoundTable::empty()), entities: None });
    };
    match install.version {
        Some(v) if v != TARGET_VERSION => tracing::warn!(installation = %v, target = %TARGET_VERSION, "installation version differs from Obsidian's target; assets are read as that version"),
        None => tracing::warn!("could not detect the installation's version; using every pack in the vanilla group"),
        _ => {}
    }
    tracing::info!(root = %install.root.display(), version = ?install.version.map(|v| v.to_string()), kind = ?install.kind, "importing assets");
    let textures = TextureSet::from_stack(install.resource_stack(packs)?)?;
    let biomes = match install.behavior_stack() {
        Ok(bp) => BiomeTable::load(&install.resource_stack(packs)?, &bp, &textures)?,
        Err(e) => {
            tracing::warn!("no behaviour packs ({e}); biome colours use plains defaults");
            BiomeTable::fallback()
        }
    };
    let sounds = match SoundTable::from_stack(install.resource_stack(packs)?) {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!("sound tables not loaded ({e}); playing no sounds");
            SoundTable::empty()
        }
    };
    let entities = match crate::entities::EntityAssets::load(&install.resource_stack(packs)?, install.behavior_stack().ok().as_ref()) {
        Ok(e) => Some(Arc::new(e)),
        Err(e) => {
            tracing::warn!("entity definitions not loaded ({e:#}); entities are not drawn");
            None
        }
    };
    Ok(Loaded { textures: Arc::new(textures), biomes: Arc::new(biomes), sounds: Arc::new(sounds), entities })
}

/// `obsidian assets [--assets DIR] [--world DIR]`: what the importer finds.
pub fn report(mut args: impl Iterator<Item = String>) -> Result<()> {
    let mut explicit: Option<PathBuf> = None;
    let mut world: Option<PathBuf> = None;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--assets" => explicit = Some(args.next().context("--assets needs a value")?.into()),
            "--world" => world = Some(args.next().context("--world needs a value")?.into()),
            other => anyhow::bail!("unknown option {other}"),
        }
    }
    println!("Discovered installations:");
    for i in Installation::discover() {
        println!("  {:<8} {:?}  {}", i.version.map(|v| v.to_string()).unwrap_or("?".into()), i.kind, i.root.display());
    }
    let Some(install) = find(explicit.as_deref())? else {
        println!("No installation selected.");
        return Ok(());
    };
    println!("\nSelected: {} ({:?}, version {})", install.root.display(), install.kind, install.version.map(|v| v.to_string()).unwrap_or("unknown".into()));
    let rp = install.resource_stack(&[])?;
    println!("\nResource pack stack ({} packs, bottom to top):", rp.packs().len());
    for p in rp.packs() {
        let m = p.manifest().unwrap();
        println!("  {:>10}  {}", format!("{}.{}.{}", m.version[0], m.version[1], m.version[2]), p.root().file_name().unwrap().to_string_lossy());
    }
    let textures = TextureSet::from_stack(install.resource_stack(&[])?)?;
    let names = textures.defined_blocks();
    for n in &names {
        textures.block(&format!("minecraft:{n}"));
    }
    let s = textures.stats();
    println!("\nBlock textures: {} blocks in blocks.json, {} faces resolved, {} placeholders, {} texture layers", names.len(), s.textured_faces, s.placeholder_faces, textures.generation().1);
    for u in textures.unresolved() {
        println!("  unresolved: {u}");
    }

    if let Some(world) = world {
        let w = obsidian_level::World::open(&world)?;
        let registry = obsidian_world::BlockRegistry::new();
        let mut columns = 0;
        for pos in w.chunk_positions(obsidian_core::Dimension::Overworld)? {
            if w.load_column(pos, obsidian_core::Dimension::Overworld, &registry)?.is_some() {
                columns += 1;
            }
        }
        let mut states = std::collections::BTreeSet::new();
        for i in 1..registry.len() as u32 {
            if let Some(n) = registry.with_state(obsidian_world::BlockId(i), |s| s.name().to_string()) {
                states.insert(n);
            }
        }
        let missing: Vec<&String> = states.iter().filter(|n| textures.block(n).placeholder).collect();
        let unsupported: Vec<&String> = states.iter().filter(|n| obsidian_world::shape::shape_of(&obsidian_world::BlockState::simple(n)) == obsidian_world::BlockShape::Unsupported).collect();
        println!("\nWorld {}: {columns} columns, {} block states, {} block names", world.display(), registry.len() - 1, states.len());
        println!("  names without textures: {missing:?}");
        println!("  names with unimplemented geometry (not drawn): {unsupported:?}");
    }

    if let Ok(bp) = install.behavior_stack() {
        let biomes = BiomeTable::load(&rp, &bp, &textures)?;
        let defined = bp.list("biomes")?;
        println!("\nBiomes: {} behaviour-pack definitions, {} with a known numeric id", defined.len(), obsidian_assets::biome::biome_ids().len());
        for (id, name) in [(1, "plains"), (6, "swampland"), (21, "jungle"), (37, "mesa"), (192, "cherry_grove")] {
            let c = biomes.colors(Some(id));
            println!("  {name:<13} grass #{:02x}{:02x}{:02x} foliage #{:02x}{:02x}{:02x} water #{:02x}{:02x}{:02x} alpha {:.2}", c.grass[0], c.grass[1], c.grass[2], c.foliage[0], c.foliage[1], c.foliage[2], c.water[0], c.water[1], c.water[2], c.water_alpha);
        }
    }

    let mut models = std::collections::HashMap::new();
    let mut failures = 0;
    for dir in ["models/entity", "models", "models/mobs"] {
        for f in rp.list(dir)?.iter().filter(|f| f.ends_with(".json")) {
            match rp.read_json(&format!("{dir}/{f}"))?.map(|v| parse_geometry(&v)) {
                Some(Ok(ms)) => models.extend(ms.into_iter().map(|m| (m.identifier.clone(), m))),
                Some(Err(_)) => failures += 1,
                None => {}
            }
        }
    }
    resolve_inheritance(&mut models);
    let mut anims = 0;
    for f in rp.list("animations")? {
        match rp.read_json(&format!("animations/{f}"))?.map(|v| parse_animations(&v)) {
            Some(Ok(a)) => anims += a.len(),
            Some(Err(_)) => failures += 1,
            None => {}
        }
    }
    let count = |dir: &str| rp.list(dir).map(|s| s.len()).unwrap_or(0);
    println!("\nEntity data (parsed, not rendered yet): {} geometry models, {anims} animations, {failures} files failed", models.len());
    println!("Catalogued, no consumer yet: {} sound files (FMOD .fsb, not decoded), {} particle definitions, {} UI files", count("sounds") + count("sounds/music/game"), count("particles"), count("ui"));
    Ok(())
}
