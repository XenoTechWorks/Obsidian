//! Entities: actors saved in the world, drawn with the game's own client
//! entity definitions, render controllers, geometry, textures and materials.
//!
//! Each actor is resolved once when its chunk (and the neighbours that
//! light it) are loaded: the client entity's `initialize` and
//! `pre_animation` scripts run, then each render controller picks geometry,
//! textures, materials and visible bones with Molang queries answered from
//! the actor's saved data. Actors are drawn where they were saved, in the
//! pose their animations give at rest (Obsidian does not run mob AI).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use glam::{DVec3, Mat4, Vec3};
use obsidian_assets::TextureSet;
use obsidian_assets::entity::{EntityDefinitions, EntityMaterial, bone_matches};
use obsidian_assets::geometry::{Animation, Model, parse_animations, parse_geometry, resolve_inheritance};
use obsidian_assets::molang::{Env, Expr, Value};
use obsidian_assets::stack::PackStack;
use obsidian_level::Actor;
use obsidian_mesh::entity::{BonePose, bake};
use obsidian_mesh::light::{O, idx};
use obsidian_nbt::Tag;
use obsidian_render::{EntityDraw, EntityPass, MeshId, Renderer, entity_flags};

use crate::streaming::Streamer;

/// Behaviour-pack render scale: the entity's own `minecraft:scale` and its
/// component groups' (active groups are listed in the actor's
/// `definitions`).
#[derive(Default)]
struct BpScale {
    base: Option<f32>,
    groups: HashMap<String, f32>,
}

pub struct EntityAssets {
    defs: EntityDefinitions,
    models: HashMap<String, Model>,
    animations: HashMap<String, Animation>,
    bp: HashMap<String, BpScale>,
}

impl EntityAssets {
    pub fn load(rp: &PackStack, bp: Option<&PackStack>) -> anyhow::Result<Self> {
        let defs = EntityDefinitions::load(rp)?;
        let mut models = HashMap::new();
        for dir in ["models/entity", "models", "models/mobs"] {
            for f in rp.list(dir)?.iter().filter(|f| f.ends_with(".json")) {
                for v in rp.json_layers(&format!("{dir}/{f}"))? {
                    if let Ok(ms) = parse_geometry(&v) {
                        models.extend(ms.into_iter().map(|m| (m.identifier.to_ascii_lowercase(), m)));
                    }
                }
            }
        }
        resolve_inheritance(&mut models);
        let mut animations = HashMap::new();
        for f in rp.list("animations")? {
            for v in rp.json_layers(&format!("animations/{f}"))? {
                if let Ok(list) = parse_animations(&v) {
                    animations.extend(list.into_iter().map(|a| (a.name.to_ascii_lowercase(), a)));
                }
            }
        }
        let mut scales = HashMap::new();
        if let Some(bp) = bp {
            for f in bp.list("entities")? {
                let Some(v) = bp.read_json(&format!("entities/{f}"))? else { continue };
                let Some(e) = v.get("minecraft:entity") else { continue };
                let Some(id) = e.get("description").and_then(|d| d.get("identifier")).and_then(|i| i.as_str()) else { continue };
                let scale_of = |c: &serde_json::Value| c.get("minecraft:scale").and_then(|s| s.get("value")).and_then(|v| v.as_f64()).map(|v| v as f32);
                let mut s = BpScale { base: e.get("components").and_then(scale_of), groups: HashMap::new() };
                for (g, c) in e.get("component_groups").and_then(|g| g.as_object()).into_iter().flatten() {
                    if let Some(v) = scale_of(c) {
                        s.groups.insert(g.clone(), v);
                    }
                }
                scales.insert(id.to_string(), s);
            }
        }
        tracing::info!(entities = defs.entities.len(), controllers = defs.render_controllers.len(), models = models.len(), animations = animations.len(), "entity definitions loaded");
        Ok(EntityAssets { defs, models, animations, bp: scales })
    }
}

/// Bedrock's dye colours (sRGB), indexed like the actor `Color` field.
const DYES: [u32; 16] = [
    0xF9FFFE, 0xF9801D, 0xC74EBD, 0x3AB3DA, 0xFED83D, 0x80C71F, 0xF38BAA, 0x474F52, 0x9D9D97, 0x169C9C, 0x8932B8, 0x3C44AA, 0x835432, 0x5E7C16, 0xB02E26, 0x1D1D21,
];

fn dye_linear(i: i64) -> [f32; 3] {
    let c = DYES[i.clamp(0, 15) as usize];
    let f = |v: u32| {
        let s = (v & 0xff) as f32 / 255.0;
        if s <= 0.04045 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
    };
    [f(c >> 16), f(c >> 8), f(c)]
}

/// Answers Molang queries from an actor's saved data.
fn query(a: &Actor, name: &str, args: &[Value]) -> Option<Value> {
    let num = |k: &str| Value::Num(a.nbt.get_i64(k).unwrap_or(0) as f32);
    Some(match name {
        "variant" => num("Variant"),
        "mark_variant" => num("MarkVariant"),
        "skin_id" => num("SkinID"),
        "color" => num("Color"),
        "color2" => num("Color2"),
        "trade_tier" => num("TradeTier"),
        "is_baby" => num("IsBaby"),
        "is_tamed" => num("IsTamed"),
        "is_sheared" => num("Sheared"),
        "is_saddled" => num("Saddled"),
        "is_chested" => num("Chested"),
        "is_sitting" => num("Sitting"),
        "is_on_ground" => num("OnGround"),
        "is_illager_captain" => num("IsIllagerCaptain"),
        "is_orphaned" => num("IsOrphaned"),
        "is_alive" => Value::Num(1.0),
        "property" | "has_property" => {
            let key = match args.first() {
                Some(Value::Str(s)) => s.as_str(),
                _ => return Some(Value::Num(0.0)),
            };
            let v = a.nbt.get_compound("properties").and_then(|p| p.get(key));
            if name == "has_property" {
                return Some(Value::Num(if v.is_some() { 1.0 } else { 0.0 }));
            }
            match v {
                Some(Tag::String(s)) => Value::Str(s.clone()),
                Some(Tag::Float(f)) => Value::Num(*f),
                Some(t) => Value::Num(t.as_i64().unwrap_or(0) as f32),
                None => Value::Num(0.0),
            }
        }
        // Actors are drawn as saved: standing still, not attacking, looking
        // straight ahead.
        "modified_move_speed" | "walk_distance" | "modified_distance_moved" | "ground_speed" | "vertical_speed" | "target_x_rotation" | "target_y_rotation" | "is_moving"
        | "is_delayed_attacking" | "is_charging" | "is_casting" | "is_using_item" | "is_swimming" | "is_jumping" | "is_sprinting" | "is_sneaking" | "is_riding"
        | "has_rider" | "is_in_water" | "is_in_water_or_rain" | "is_eating" | "is_roaring" | "is_stunned" | "swell_amount" | "swelling_dir" | "hurt_time"
        | "is_emoting" | "is_gliding" | "is_sleeping" | "is_dancing" | "attack_time" | "time_stamp" | "head_x_rotation" | "head_y_rotation" | "body_y_rotation"
        | "is_avoiding_mobs" | "is_grazing" | "is_interested" | "is_shaking" | "is_shaking_wetness" | "is_scared" | "is_roaring_or_charging" => Value::Num(0.0),
        // Animations start at rest.
        "life_time" | "anim_time" => Value::Num(0.0),
        _ => return None,
    })
}

/// Pose at rest: the animations a client entity plays (through its
/// animation controllers' states for the actor's data), sampled at time 0.
/// Bedrock resets bones to the geometry's bind pose and applies animations
/// additively; `this` is the channel's value before the animation.
fn rest_pose(assets: &EntityAssets, e: &obsidian_assets::entity::ClientEntity, model_bones: &HashMap<String, Vec3>, env: &mut Env<'_>) -> HashMap<String, BonePose> {
    let mut pose: HashMap<String, BonePose> = HashMap::new();
    let list = e.animate.clone();
    play(assets, e, &list, model_bones, env, &mut pose, 0);
    pose
}

fn play(assets: &EntityAssets, e: &obsidian_assets::entity::ClientEntity, list: &[(String, Option<Expr>)], bind: &HashMap<String, Vec3>, env: &mut Env<'_>, pose: &mut HashMap<String, BonePose>, depth: usize) {
    use obsidian_assets::geometry::{Channel, Molang};
    if depth > 8 {
        return;
    }
    for (short, weight) in list {
        if let Some(w) = weight
            && w.eval(env).num() <= 0.0
        {
            continue;
        }
        let Some(full) = e.animations.get(short).map(|f| f.to_ascii_lowercase()) else { continue };
        if let Some(c) = assets.defs.animation_controllers.get(&full) {
            // Follow transitions from the initial state until none applies.
            let mut state = c.initial_state.clone();
            for _ in 0..8 {
                let Some(st) = c.states.get(&state) else { break };
                match st.transitions.iter().find(|(_, cond)| cond.eval(env).truthy()) {
                    Some((target, _)) if *target != state => state = target.clone(),
                    _ => break,
                }
            }
            if let Some(st) = c.states.get(&state) {
                let anims = st.animations.clone();
                play(assets, e, &anims, bind, env, pose, depth + 1);
            }
            continue;
        }
        let Some(anim) = assets.animations.get(&full) else { continue };
        for (bone, ba) in &anim.bones {
            let key = bone.to_ascii_lowercase();
            let rest = bind.get(&key).copied().unwrap_or(Vec3::ZERO);
            let p = pose.entry(key).or_default();
            // Value at time 0, axis by axis, with `this` set to the current value.
            let at0 = |c: &Channel, current: Vec3, env: &mut Env<'_>| -> Option<Vec3> {
                let v = match c {
                    Channel::Constant(v) => v.clone(),
                    Channel::Keyframes(k) => k.first()?.post.clone(),
                    Channel::AxisSequence(_) => return None,
                };
                let mut out = Vec3::ZERO;
                for i in 0..3 {
                    env.this = current[i];
                    out[i] = match &v[i] {
                        Molang::Number(n) => *n,
                        Molang::Expr(s) => Expr::parse(s).map(|x| x.eval(env).num()).unwrap_or(0.0),
                    };
                }
                env.this = 0.0;
                Some(out)
            };
            if let Some(r) = ba.rotation.as_ref().and_then(|c| at0(c, rest + p.rotation, env)) {
                p.rotation += r;
            }
            if let Some(t) = ba.position.as_ref().and_then(|c| at0(c, p.position, env)) {
                p.position += t;
            }
            if let Some(s) = ba.scale.as_ref().and_then(|c| at0(c, p.scale, env)) {
                p.scale *= s;
            }
        }
    }
}

struct Part {
    mesh: MeshId,
    layer: usize,
    tint: [f32; 3],
    flags: u32,
    pass: EntityPass,
}

struct Instance {
    pos: DVec3,
    yaw: f32,
    scale: f32,
    light: [f32; 2],
    parts: Vec<Part>,
}

/// Entity textures packed one per layer, each at its layer's top-left.
#[derive(Default)]
struct Atlas {
    images: Vec<image::RgbaImage>,
    by_key: HashMap<Vec<String>, usize>,
    dirty: bool,
}

impl Atlas {
    fn size(&self) -> u32 {
        self.images.iter().map(|i| i.width().max(i.height())).max().unwrap_or(16).next_power_of_two().max(16)
    }

    fn uv_scale(&self, layer: usize) -> [f32; 2] {
        let s = self.size() as f32;
        let i = &self.images[layer];
        [i.width() as f32 / s, i.height() as f32 / s]
    }

    /// The layer for these textures layered bottom to top.
    fn layer(&mut self, textures: &TextureSet, paths: &[String]) -> Option<usize> {
        if let Some(&l) = self.by_key.get(paths) {
            return Some(l);
        }
        let mut out: Option<image::RgbaImage> = None;
        for p in paths {
            let Some(img) = textures.read_image(p) else {
                tracing::warn!(path = p, "entity texture not found");
                continue;
            };
            out = Some(match out {
                None => img,
                Some(mut base) => {
                    // Upper layers are scaled to the base's size and drawn over it.
                    let top = if img.dimensions() == base.dimensions() { img } else { image::imageops::resize(&img, base.width(), base.height(), image::imageops::FilterType::Nearest) };
                    for (b, t) in base.pixels_mut().zip(top.pixels()) {
                        let a = f32::from(t[3]) / 255.0;
                        for c in 0..3 {
                            b[c] = (f32::from(b[c]) * (1.0 - a) + f32::from(t[c]) * a).round() as u8;
                        }
                    }
                    base
                }
            });
        }
        let img = out?;
        self.images.push(img);
        let l = self.images.len() - 1;
        self.by_key.insert(paths.to_vec(), l);
        self.dirty = true;
        Some(l)
    }

    fn bytes(&self) -> Vec<u8> {
        let s = self.size() as usize;
        let mut out = vec![0u8; s * s * 4 * self.images.len().max(1)];
        for (l, img) in self.images.iter().enumerate() {
            let base = l * s * s * 4;
            for y in 0..img.height() as usize {
                let row = &img.as_raw()[y * img.width() as usize * 4..(y + 1) * img.width() as usize * 4];
                out[base + y * s * 4..base + y * s * 4 + row.len()].copy_from_slice(row);
            }
        }
        out
    }
}

pub struct Entities {
    assets: Option<Arc<EntityAssets>>,
    textures: Arc<TextureSet>,
    instances: HashMap<[u8; 8], Instance>,
    atlas: Atlas,
    next_mesh: u64,
    reported: HashSet<String>,
}

/// Entity mesh ids live above section mesh ids (which use the low 64 bits
/// with the top bit clear).
const MESH_BASE: u64 = 1 << 63;

impl Entities {
    pub fn new(assets: Option<Arc<EntityAssets>>, textures: Arc<TextureSet>) -> Self {
        Entities { assets, textures, instances: HashMap::new(), atlas: Atlas::default(), next_mesh: 0, reported: HashSet::new() }
    }

    pub fn count(&self) -> usize {
        self.instances.values().filter(|i| !i.parts.is_empty()).count()
    }

    fn report(&mut self, key: String, msg: impl FnOnce() -> String) {
        if self.reported.insert(key) {
            tracing::warn!("{}", msg());
        }
    }

    /// Creates instances for newly loaded actors and drops unloaded ones.
    pub fn sync(&mut self, streamer: &Streamer, renderer: &mut Renderer) {
        let Some(assets) = self.assets.clone() else { return };
        let mut live = HashSet::new();
        for (chunk, actors) in &streamer.actors {
            for a in actors {
                live.insert(a.key);
                if self.instances.contains_key(&a.key) {
                    continue;
                }
                let Some(hood) = streamer.neighborhood(*chunk) else { continue };
                // Light at the middle of the actor's lowest block.
                let feet = DVec3::from(a.pos) + DVec3::new(0.0, 0.5, 0.0);
                let section = (feet.y.floor() as i32).div_euclid(16) as i8;
                let lv = obsidian_mesh::section_light(&hood, section, streamer.registry(), &self.textures);
                let (lx, ly, lz) = ((feet.x.floor() as i32).rem_euclid(16), (feet.y.floor() as i32).rem_euclid(16), (feet.z.floor() as i32).rem_euclid(16));
                let i = idx((lx + O) as usize, (ly + O) as usize, (lz + O) as usize);
                let light = [f32::from(lv.sky[i]) / 15.0, f32::from(lv.block[i]) / 15.0];
                let inst = self.build(&assets, a, light, renderer);
                self.instances.insert(a.key, inst);
            }
        }
        let gone: Vec<[u8; 8]> = self.instances.keys().filter(|k| !live.contains(*k)).copied().collect();
        for k in gone {
            if let Some(inst) = self.instances.remove(&k) {
                for p in inst.parts {
                    renderer.remove_mesh(p.mesh);
                }
            }
        }
        if self.atlas.dirty {
            self.atlas.dirty = false;
            if let Err(e) = renderer.set_entity_textures(self.atlas.size(), self.atlas.images.len(), self.atlas.bytes()) {
                tracing::error!("entity texture upload failed: {e}");
            }
        }
    }

    fn build(&mut self, assets: &EntityAssets, a: &Actor, light: [f32; 2], renderer: &mut Renderer) -> Instance {
        let mut inst = Instance { pos: DVec3::from(a.pos), yaw: a.rotation[0], scale: 1.0, light, parts: Vec::new() };
        let Some(e) = assets.defs.entities.get(&a.identifier) else {
            self.report(a.identifier.clone(), || format!("{}: no client entity definition; not drawn", a.identifier));
            return inst;
        };
        let q = |name: &str, args: &[Value]| query(a, name, args);
        let seed = u64::from_le_bytes(a.key);
        let mut env = Env::new(&q, seed);
        for s in e.initialize.iter().chain(&e.pre_animation) {
            s.eval(&mut env);
            env.temps.clear();
        }
        let mut scale = e.scale.as_ref().map_or(1.0, |s| s.eval(&mut env).num());
        if let Some(bp) = assets.bp.get(&a.identifier) {
            let mut s = bp.base.unwrap_or(1.0);
            if let Some(Tag::List(defs)) = a.nbt.get("definitions") {
                for d in &defs.items {
                    if let Some(g) = d.as_str().and_then(|d| d.strip_prefix('+'))
                        && let Some(v) = bp.groups.get(g)
                    {
                        s = *v;
                    }
                }
            }
            scale *= s;
        }
        inst.scale = scale;
        let tint = dye_linear(a.nbt.get_i64("Color").unwrap_or(0));

        for (rc_name, cond) in &e.render_controllers {
            if let Some(c) = cond
                && !c.eval(&mut env).truthy()
            {
                continue;
            }
            let Some(rc) = assets.defs.render_controllers.get(rc_name) else {
                self.report(rc_name.clone(), || format!("{}: render controller {rc_name} not found", a.identifier));
                continue;
            };
            env.arrays = rc.arrays.clone();
            let short = |v: Value, prefix: &str| match v {
                Value::Str(s) => s.strip_prefix(prefix).map(str::to_string),
                Value::Num(_) => None,
            };
            let Some(geo_key) = rc.geometry.as_ref().and_then(|g| short(g.eval(&mut env), "geometry.")) else { continue };
            let Some(model) = e.geometry.get(&geo_key).and_then(|id| assets.models.get(&id.to_ascii_lowercase())) else {
                let id = e.geometry.get(&geo_key).cloned().unwrap_or(geo_key.clone());
                self.report(format!("geo:{id}"), || format!("{}: geometry {id} not found", a.identifier));
                continue;
            };
            let bind: HashMap<String, Vec3> = model.bones.iter().map(|b| (b.name.to_ascii_lowercase(), Vec3::from(b.rotation))).collect();
            let pose = rest_pose(assets, e, &bind, &mut env);
            let textures: Vec<String> = rc.textures.iter().filter_map(|t| short(t.eval(&mut env), "texture.")).filter_map(|k| e.textures.get(&k).cloned()).collect();
            if textures.is_empty() {
                continue;
            }
            // Bone -> (visible, material name); later entries win.
            let mut groups: HashMap<String, Vec<String>> = HashMap::new();
            for b in &model.bones {
                let name = b.name.to_ascii_lowercase();
                let mut visible = true;
                for (pat, x) in &rc.part_visibility {
                    if bone_matches(pat, &name) {
                        visible = x.eval(&mut env).truthy();
                    }
                }
                if !visible {
                    continue;
                }
                let mut material = None;
                for (pat, x) in &rc.materials {
                    if bone_matches(pat, &name) {
                        material = short(x.eval(&mut env), "material.").and_then(|k| e.materials.get(&k).cloned());
                    }
                }
                if let Some(m) = material {
                    groups.entry(m).or_default().push(name);
                }
            }
            for (mat_name, bones) in groups {
                let Some(mat) = assets.defs.materials.resolve(&mat_name) else {
                    self.report(format!("mat:{mat_name}"), || format!("{}: material {mat_name} not found", a.identifier));
                    continue;
                };
                let paths: Vec<String> = if mat.multitexture { textures.clone() } else { textures[..1].to_vec() };
                let Some(layer) = self.atlas.layer(&self.textures, &paths) else { continue };
                let mesh = bake(model, &pose, &|b| bones.iter().any(|x| x == b));
                if mesh.indices.is_empty() {
                    continue;
                }
                let id = MESH_BASE | self.next_mesh;
                self.next_mesh += 1;
                if let Err(err) = renderer.upload_entity_mesh(id, &mesh.vertices, &mesh.indices) {
                    tracing::error!("entity mesh upload failed: {err}");
                    continue;
                }
                inst.parts.push(Part { mesh: id, layer, tint, flags: flags_of(&mat), pass: pass_of(&mat) });
            }
        }
        if !env.unknown.is_empty() {
            let list: Vec<String> = env.unknown.iter().cloned().collect();
            self.report(format!("q:{}", a.identifier), || format!("{}: unsupported Molang queries read as 0: {}", a.identifier, list.join(", ")));
        }
        inst
    }

    /// Draws for this frame, camera-relative, within `max_distance` blocks.
    pub fn draws(&self, camera: DVec3, max_distance: f64) -> Vec<EntityDraw> {
        let mut out = Vec::new();
        for inst in self.instances.values() {
            let rel = inst.pos - camera;
            if rel.length() > max_distance {
                continue;
            }
            let model = Mat4::from_translation(rel.as_vec3()) * Mat4::from_rotation_y((-inst.yaw).to_radians()) * Mat4::from_scale(Vec3::splat(inst.scale));
            for p in &inst.parts {
                out.push(EntityDraw { mesh: p.mesh, model, layer: p.layer as u32, uv_scale: self.atlas.uv_scale(p.layer), tint: p.tint, light: inst.light, flags: p.flags, pass: p.pass });
            }
        }
        out
    }
}

fn flags_of(m: &EntityMaterial) -> u32 {
    let mut f = 0;
    if m.alpha_test {
        f |= entity_flags::ALPHA_TEST;
    }
    if m.color_mask {
        f |= entity_flags::COLOR_MASK;
    }
    if m.emissive {
        f |= entity_flags::EMISSIVE;
    }
    f
}

fn pass_of(m: &EntityMaterial) -> EntityPass {
    if m.blending || m.depth_equal {
        EntityPass::Blended
    } else if m.cull {
        EntityPass::Culled
    } else {
        EntityPass::TwoSided
    }
}
