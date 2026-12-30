//! Client entity definitions (`entity/*.json`), render controllers
//! (`render_controllers/*.json`) and entity materials
//! (`materials/entity.material`).
//!
//! A client entity names its geometry, textures and materials by short
//! keys; render controllers pick among them with Molang (see
//! [`crate::molang`]); materials decide cutout, blending, culling, colour
//! masks and emission. Animations are parsed by [`crate::geometry`].

use std::collections::HashMap;

use serde_json::Value;

use crate::molang::Expr;
use crate::stack::PackStack;

#[derive(Clone, Debug, Default)]
pub struct ClientEntity {
    pub identifier: String,
    /// Short name -> geometry identifier.
    pub geometry: HashMap<String, String>,
    /// Short name -> texture path without extension.
    pub textures: HashMap<String, String>,
    /// Short name -> material name.
    pub materials: HashMap<String, String>,
    /// Controller names, each with an optional condition.
    pub render_controllers: Vec<(String, Option<Expr>)>,
    pub initialize: Vec<Expr>,
    pub pre_animation: Vec<Expr>,
    pub scale: Option<Expr>,
    /// Short name -> animation or animation controller name.
    pub animations: HashMap<String, String>,
    /// Short names to play, each with an optional blend weight expression.
    pub animate: Vec<(String, Option<Expr>)>,
    /// `min_engine_version`, used to pick among several definitions.
    pub min_engine_version: Vec<u32>,
}

#[derive(Clone, Debug, Default)]
pub struct RenderController {
    /// Lower-case `array.name` -> elements, for geometries, textures and
    /// materials alike.
    pub arrays: HashMap<String, Vec<Expr>>,
    pub geometry: Option<Expr>,
    pub textures: Vec<Expr>,
    /// Bone name pattern (`*` wildcards) -> material expression.
    pub materials: Vec<(String, Expr)>,
    /// Bone name pattern -> visibility expression, later entries win.
    pub part_visibility: Vec<(String, Expr)>,
}

/// Resolved entity material: the defines and states that change how
/// Obsidian draws it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EntityMaterial {
    pub alpha_test: bool,
    pub blending: bool,
    pub cull: bool,
    pub color_mask: bool,
    pub multi_color_tint: bool,
    pub emissive: bool,
    /// Draw only where the base layer already is (`depthFunc: Equal`).
    pub depth_equal: bool,
    /// `entity_multitexture*`: several textures layered by alpha.
    pub multitexture: bool,
    pub defines: Vec<String>,
    pub states: Vec<String>,
}

fn s_map(v: Option<&Value>) -> HashMap<String, String> {
    v.and_then(Value::as_object)
        .map(|o| {
            o.iter()
                .filter_map(|(k, v)| Some((k.to_ascii_lowercase(), v.as_str()?.to_string())))
                .collect()
        })
        .unwrap_or_default()
}

fn exprs(v: Option<&Value>, what: &str, id: &str) -> Vec<Expr> {
    let mut out = Vec::new();
    let list: Vec<&Value> = match v {
        Some(Value::Array(a)) => a.iter().collect(),
        Some(other) => vec![other],
        None => Vec::new(),
    };
    for s in list {
        let text = match s {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            _ => continue,
        };
        match Expr::parse(&text) {
            Ok(e) => out.push(e),
            Err(e) => tracing::debug!("{id}: {what} {text:?}: {e}"),
        }
    }
    out
}

fn version(v: Option<&Value>) -> Vec<u32> {
    v.and_then(Value::as_str)
        .map(|s| s.split('.').filter_map(|p| p.parse().ok()).collect())
        .unwrap_or_default()
}

/// Parses one `entity/*.json` file.
pub fn parse_client_entity(v: &Value) -> Option<ClientEntity> {
    let d = v.get("minecraft:client_entity")?.get("description")?;
    let identifier = d.get("identifier")?.as_str()?.to_string();
    let mut e = ClientEntity {
        identifier: identifier.clone(),
        geometry: s_map(d.get("geometry")),
        textures: s_map(d.get("textures")),
        materials: s_map(d.get("materials")),
        animations: s_map(d.get("animations")),
        min_engine_version: version(d.get("min_engine_version")),
        ..Default::default()
    };
    for rc in d
        .get("render_controllers")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        match rc {
            Value::String(s) => e.render_controllers.push((s.to_ascii_lowercase(), None)),
            Value::Object(o) => {
                for (k, c) in o {
                    let cond = c.as_str().and_then(|s| Expr::parse(s).ok());
                    e.render_controllers.push((k.to_ascii_lowercase(), cond));
                }
            }
            _ => {}
        }
    }
    // Legacy files list animation controllers separately.
    for ac in d
        .get("animation_controllers")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        for (k, name) in ac.as_object().into_iter().flatten() {
            if let Some(n) = name.as_str() {
                e.animations.insert(k.to_ascii_lowercase(), n.to_string());
                e.animate.push((k.to_ascii_lowercase(), None));
            }
        }
    }
    if let Some(s) = d.get("scripts") {
        e.initialize = exprs(s.get("initialize"), "initialize", &identifier);
        e.pre_animation = exprs(s.get("pre_animation"), "pre_animation", &identifier);
        e.scale = exprs(s.get("scale"), "scale", &identifier).pop();
        e.animate.extend(named_list(s.get("animate")));
    }
    Some(e)
}

/// Parses every render controller in one file.
pub fn parse_render_controllers(v: &Value) -> Vec<(String, RenderController)> {
    let mut out = Vec::new();
    let Some(rcs) = v.get("render_controllers").and_then(Value::as_object) else {
        return out;
    };
    for (name, c) in rcs {
        let mut rc = RenderController::default();
        for kind in ["geometries", "textures", "materials"] {
            for (an, list) in c
                .get("arrays")
                .and_then(|a| a.get(kind))
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
            {
                rc.arrays
                    .insert(an.to_ascii_lowercase(), exprs(Some(list), "array", name));
            }
        }
        rc.geometry = exprs(c.get("geometry"), "geometry", name).pop();
        rc.textures = exprs(c.get("textures"), "textures", name);
        let pairs = |key: &str| -> Vec<(String, Expr)> {
            let mut v = Vec::new();
            for m in c.get(key).and_then(Value::as_array).into_iter().flatten() {
                for (bone, x) in m.as_object().into_iter().flatten() {
                    let text = match x {
                        Value::String(s) => s.clone(),
                        Value::Bool(b) => (if *b { "1" } else { "0" }).to_string(),
                        other => other.to_string(),
                    };
                    if let Ok(e) = Expr::parse(&text) {
                        v.push((bone.to_ascii_lowercase(), e));
                    }
                }
            }
            v
        };
        rc.materials = pairs("materials");
        rc.part_visibility = pairs("part_visibility");
        out.push((name.to_ascii_lowercase(), rc));
    }
    out
}

/// An animation controller state machine.
#[derive(Clone, Debug, Default)]
pub struct AnimationController {
    pub initial_state: String,
    pub states: HashMap<String, ControllerState>,
}

#[derive(Clone, Debug, Default)]
pub struct ControllerState {
    /// Short animation names with optional blend weights.
    pub animations: Vec<(String, Option<Expr>)>,
    /// Target state and condition, checked in order.
    pub transitions: Vec<(String, Expr)>,
}

fn named_list(v: Option<&Value>) -> Vec<(String, Option<Expr>)> {
    let mut out = Vec::new();
    for a in v.and_then(Value::as_array).into_iter().flatten() {
        match a {
            Value::String(n) => out.push((n.to_ascii_lowercase(), None)),
            Value::Object(o) => {
                for (k, w) in o {
                    let text = match w {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    };
                    out.push((k.to_ascii_lowercase(), Expr::parse(&text).ok()));
                }
            }
            _ => {}
        }
    }
    out
}

/// Parses every controller in an `animation_controllers/*.json` file.
pub fn parse_animation_controllers(v: &Value) -> Vec<(String, AnimationController)> {
    let mut out = Vec::new();
    for (name, c) in v
        .get("animation_controllers")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        let mut ac = AnimationController {
            initial_state: c
                .get("initial_state")
                .and_then(Value::as_str)
                .unwrap_or("default")
                .to_string(),
            states: HashMap::new(),
        };
        for (sn, st) in c
            .get("states")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            let mut state = ControllerState {
                animations: named_list(st.get("animations")),
                transitions: Vec::new(),
            };
            for t in st
                .get("transitions")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                for (target, cond) in t.as_object().into_iter().flatten() {
                    if let Some(e) = cond.as_str().and_then(|c| Expr::parse(c).ok()) {
                        state.transitions.push((target.clone(), e));
                    }
                }
            }
            ac.states.insert(sn.clone(), state);
        }
        out.push((name.to_ascii_lowercase(), ac));
    }
    out
}

/// Matches a bone name against a render-controller pattern (`*` matches any
/// run of characters). Both lower-case.
pub fn bone_matches(pattern: &str, bone: &str) -> bool {
    fn go(p: &[u8], s: &[u8]) -> bool {
        match p.split_first() {
            None => s.is_empty(),
            Some((b'*', rest)) => (0..=s.len()).any(|i| go(rest, &s[i..])),
            Some((c, rest)) => s.first() == Some(c) && go(rest, &s[1..]),
        }
    }
    go(pattern.as_bytes(), bone.as_bytes())
}

/// Entity materials from `materials/entity.material`, with inheritance
/// (`name:parent`) and `+defines`/`-defines`/`+states`/`-states` applied.
#[derive(Default)]
pub struct EntityMaterials {
    raw: HashMap<String, (Option<String>, Value)>,
}

impl EntityMaterials {
    pub fn parse(v: &Value) -> Self {
        let mut raw = HashMap::new();
        for (key, m) in v
            .get("materials")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            let (name, parent) = match key.split_once(':') {
                Some((n, p)) => (n.to_string(), Some(p.to_string())),
                None => (key.clone(), None),
            };
            raw.insert(name, (parent, m.clone()));
        }
        EntityMaterials { raw }
    }

    pub fn contains(&self, name: &str) -> bool {
        self.raw.contains_key(name)
    }

    pub fn resolve(&self, name: &str) -> Option<EntityMaterial> {
        let mut chain = Vec::new();
        let mut cur = Some(name.to_string());
        while let Some(n) = cur {
            if chain.len() > 32 {
                break;
            }
            let (parent, v) = self.raw.get(&n)?;
            chain.push(v);
            cur = parent.clone();
        }
        let mut defines: Vec<String> = Vec::new();
        let mut states: Vec<String> = Vec::new();
        let mut depth_func = None;
        let list = |v: &Value, k: &str| -> Vec<String> {
            v.get(k)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        };
        for v in chain.iter().rev() {
            for (key, set) in [("defines", &mut defines), ("states", &mut states)] {
                if v.get(key).is_some() {
                    *set = list(v, key);
                }
                set.extend(list(v, &format!("+{key}")));
                let minus = list(v, &format!("-{key}"));
                set.retain(|d| !minus.contains(d));
            }
            if let Some(f) = v.get("depthFunc").and_then(Value::as_str) {
                depth_func = Some(f.to_string());
            }
        }
        let has = |l: &[String], s: &str| l.iter().any(|d| d == s);
        let multitexture = chain_names(self, name)
            .iter()
            .any(|n| n.starts_with("entity_multitexture"));
        Some(EntityMaterial {
            alpha_test: has(&defines, "ALPHA_TEST"),
            blending: has(&states, "Blending"),
            cull: !has(&states, "DisableCulling"),
            color_mask: has(&defines, "USE_COLOR_MASK"),
            multi_color_tint: has(&defines, "MULTI_COLOR_TINT"),
            emissive: has(&defines, "USE_EMISSIVE"),
            depth_equal: depth_func.as_deref() == Some("Equal"),
            multitexture,
            defines,
            states,
        })
    }
}

fn chain_names(m: &EntityMaterials, name: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = Some(name.to_string());
    while let Some(n) = cur {
        if out.len() > 32 {
            break;
        }
        cur = m.raw.get(&n).and_then(|(p, _)| p.clone());
        out.push(n);
    }
    out
}

/// Everything entity rendering needs from a pack stack.
#[derive(Default)]
pub struct EntityDefinitions {
    /// Identifier (`minecraft:cow`) -> definition.
    pub entities: HashMap<String, ClientEntity>,
    pub render_controllers: HashMap<String, RenderController>,
    pub animation_controllers: HashMap<String, AnimationController>,
    pub materials: EntityMaterials,
}

impl EntityDefinitions {
    pub fn load(rp: &PackStack) -> crate::Result<Self> {
        let mut out = EntityDefinitions::default();
        // Packs add definitions on top of lower packs' files of the same
        // name, so every layer is read, bottom to top.
        for f in rp.list("entity")? {
            for v in rp.json_layers(&format!("entity/{f}"))? {
                let Some(e) = parse_client_entity(&v) else {
                    continue;
                };
                // Several files may define one identifier for different engine
                // versions; the newest wins.
                match out.entities.get(&e.identifier) {
                    Some(old) if old.min_engine_version > e.min_engine_version => {}
                    _ => {
                        out.entities.insert(e.identifier.clone(), e);
                    }
                }
            }
        }
        for f in rp.list("render_controllers")? {
            for v in rp.json_layers(&format!("render_controllers/{f}"))? {
                out.render_controllers.extend(parse_render_controllers(&v));
            }
        }
        for f in rp.list("animation_controllers")? {
            for v in rp.json_layers(&format!("animation_controllers/{f}"))? {
                out.animation_controllers
                    .extend(parse_animation_controllers(&v));
            }
        }
        if let Some(v) = rp.read_json("materials/entity.material")? {
            out.materials = EntityMaterials::parse(&v);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bone_patterns() {
        assert!(bone_matches("*", "head"));
        assert!(bone_matches("leg*", "leg0"));
        assert!(!bone_matches("leg*", "body"));
        assert!(bone_matches("*arm*", "rightarm2"));
    }

    #[test]
    fn materials_inherit_defines_and_states() {
        let v = serde_json::json!({"materials": {
            "entity_static": {"defines": ["A"]},
            "entity:entity_static": {"+defines": ["USE_OVERLAY"]},
            "entity_nocull:entity": {"+states": ["DisableCulling"]},
            "entity_alphatest:entity_nocull": {"+defines": ["ALPHA_TEST"]},
            "entity_change_color:entity_nocull": {"+defines": ["USE_COLOR_MASK"], "-defines": ["A"]},
            "sheep:entity_change_color": {}
        }});
        let m = EntityMaterials::parse(&v);
        let a = m.resolve("entity_alphatest").unwrap();
        assert!(a.alpha_test && !a.cull && !a.blending);
        let s = m.resolve("sheep").unwrap();
        assert!(s.color_mask && !s.alpha_test && !s.defines.contains(&"A".to_string()));
        assert!(m.resolve("entity").unwrap().cull);
        assert!(m.resolve("missing").is_none());
    }
}
