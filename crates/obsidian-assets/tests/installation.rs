//! Tests against a real Bedrock installation. Set `OBSIDIAN_TEST_INSTALL` to
//! an installation folder (for MCPELauncher:
//! `~/.var/app/io.mrarm.mcpelauncher/data/mcpelauncher/versions/<version>`).
//! Skipped when unset. Nothing from the installation is written anywhere.

use std::collections::HashMap;

use obsidian_assets::biome::{BiomeTable, biome_ids};
use obsidian_assets::geometry::{parse_animations, parse_geometry, resolve_inheritance};
use obsidian_assets::{Face, Installation, Material, TextureSet};

fn install() -> Option<Installation> {
    let dir = std::env::var("OBSIDIAN_TEST_INSTALL").ok()?;
    Some(Installation::open(dir).expect("open installation"))
}

#[test]
fn block_textures_resolve() {
    let Some(inst) = install() else { return };
    eprintln!("installation {:?} version {:?}", inst.kind, inst.version);
    assert!(inst.version.is_some(), "version not detected");
    let set = TextureSet::from_stack(inst.resource_stack(&[]).unwrap()).unwrap();
    assert!(set.has_pack_textures());
    let names = set.defined_blocks();
    assert!(names.len() > 1000, "only {} blocks defined", names.len());
    for n in &names {
        set.block(&format!("minecraft:{n}"));
    }
    let unresolved = set.unresolved();
    let stats = set.stats();
    eprintln!("{} blocks, {} faces textured, {} placeholder faces; unresolved: {unresolved:?}", names.len(), stats.textured_faces, stats.placeholder_faces);

    // Spot checks of mapping and materials against the game's data.
    let grass = set.block("minecraft:grass_block");
    assert!(!grass.placeholder && grass.tinted(Face::Up) && grass.overlay(Face::North));
    assert_eq!(grass.material, Material::Opaque);
    assert_eq!(set.block("minecraft:stone").material, Material::Opaque);
    assert_eq!(set.block("minecraft:oak_leaves").material, Material::Cutout);
    assert_eq!(set.block("minecraft:glass").material, Material::Cutout);
    assert_eq!(set.block("minecraft:white_stained_glass").material, Material::Blend);
    assert_eq!(set.block("minecraft:short_grass").material, Material::Cutout);
    let log = set.block("minecraft:oak_log");
    assert_ne!(log.layer(Face::Up), log.layer(Face::North), "log top and side differ");
    // Unresolved names should be rare; print them so gaps are visible.
    assert!(unresolved.len() * 20 < names.len(), "{} of {} blocks unresolved", unresolved.len(), names.len());
}

#[test]
fn biomes_are_defined() {
    let Some(inst) = install() else { return };
    let behaviors = inst.behavior_stack().unwrap();
    let defined = behaviors.list("biomes").unwrap();
    let missing: Vec<&str> = biome_ids().into_iter().map(|(_, n)| n).filter(|n| !defined.contains(&format!("{n}.biome.json"))).collect();
    assert!(missing.is_empty(), "biome ids without definitions: {missing:?}");
    let extra: Vec<&String> = defined.iter().filter(|f| !biome_ids().iter().any(|(_, n)| format!("{n}.biome.json") == **f)).collect();
    eprintln!("definitions without a known id: {extra:?}");

    let resources = inst.resource_stack(&[]).unwrap();
    let set = TextureSet::from_stack(inst.resource_stack(&[]).unwrap()).unwrap();
    let table = BiomeTable::load(&resources, &behaviors, &set).unwrap();
    let plains = table.colors(Some(1));
    let swamp = table.colors(Some(6));
    let mesa = table.colors(Some(37));
    eprintln!("plains {plains:?}\nswamp {swamp:?}\nmesa {mesa:?}");
    assert_eq!(mesa.grass, [0x90, 0x81, 0x4d], "client biome colour override");
    assert_ne!(plains.grass, swamp.grass);
}

#[test]
fn every_geometry_and_animation_parses() {
    let Some(inst) = install() else { return };
    let stack = inst.resource_stack(&[]).unwrap();
    let mut models = HashMap::new();
    let mut failures = Vec::new();
    let mut files = 0;
    for dir in ["models/entity", "models", "models/mobs"] {
        for f in stack.list(dir).unwrap() {
            if !f.ends_with(".json") {
                continue;
            }
            files += 1;
            let path = format!("{dir}/{f}");
            match stack.read_json(&path).map(|v| v.map(|v| parse_geometry(&v))) {
                Ok(Some(Ok(ms))) => models.extend(ms.into_iter().map(|m| (m.identifier.clone(), m))),
                Ok(Some(Err(e))) => failures.push(format!("{path}: {e}")),
                Ok(None) => {}
                Err(e) => failures.push(format!("{path}: {e}")),
            }
        }
    }
    let orphans = resolve_inheritance(&mut models);
    let mut anims = 0;
    for f in stack.list("animations").unwrap() {
        let path = format!("animations/{f}");
        match stack.read_json(&path).map(|v| v.map(|v| parse_animations(&v))) {
            Ok(Some(Ok(a))) => anims += a.len(),
            Ok(Some(Err(e))) => failures.push(format!("{path}: {e}")),
            Ok(None) => {}
            Err(e) => failures.push(format!("{path}: {e}")),
        }
    }
    eprintln!("{files} geometry files -> {} models ({} with missing parents), {anims} animations", models.len(), orphans.len());
    assert!(failures.is_empty(), "{} failures:\n{}", failures.len(), failures.join("\n"));
    assert!(models.len() > 100 && anims > 100);
}

