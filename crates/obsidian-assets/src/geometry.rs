//! Bedrock geometry (`*.geo.json`) and animation (`*.animation.json`) files.
//!
//! Geometry comes in two shapes:
//!
//! * format 1.8.0 / 1.10.0: top-level keys `"geometry.<name>"` or
//!   `"geometry.<name>:geometry.<parent>"`, each with `texturewidth`,
//!   `textureheight` and `bones`;
//! * format 1.12.0 and later: `"minecraft:geometry": [ { "description":
//!   { "identifier", "texture_width", ... }, "bones": [...] } ]`.
//!
//! Bones hold cubes with box UVs (`"uv": [u, v]`) or per-face UVs. This module
//! parses and resolves inheritance; `obsidian_mesh::entity` turns models
//! into meshes.

use std::collections::HashMap;

use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub struct Model {
    pub identifier: String,
    /// Parent identifier for legacy `name:parent` models (already applied
    /// by [`resolve_inheritance`]).
    pub parent: Option<String>,
    pub texture_width: f32,
    pub texture_height: f32,
    pub bones: Vec<Bone>,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Bone {
    pub name: String,
    pub parent: Option<String>,
    pub pivot: [f32; 3],
    pub rotation: [f32; 3],
    pub mirror: bool,
    pub inflate: f32,
    pub cubes: Vec<Cube>,
    pub locators: HashMap<String, [f32; 3]>,
    /// Legacy `neverRender`: the bone is a helper and is not drawn.
    pub never_render: bool,
    /// Legacy `bind_pose_rotation`: rotates this bone's own cubes about its
    /// pivot (children keep their modelled positions).
    pub bind_pose_rotation: Option<[f32; 3]>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum CubeUv {
    /// Box UV: the classic unwrapped layout starting at (u, v).
    Box([f32; 2]),
    /// Per face (`north`, `east`, `south`, `west`, `up`, `down`): uv and size.
    PerFace(HashMap<String, ([f32; 2], [f32; 2])>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cube {
    pub origin: [f32; 3],
    pub size: [f32; 3],
    pub uv: CubeUv,
    pub inflate: f32,
    pub mirror: Option<bool>,
    pub pivot: Option<[f32; 3]>,
    pub rotation: Option<[f32; 3]>,
}

fn vec3(v: Option<&Value>) -> Option<[f32; 3]> {
    let a = v?.as_array()?;
    Some([a.first()?.as_f64()? as f32, a.get(1)?.as_f64()? as f32, a.get(2)?.as_f64()? as f32])
}

fn vec2(v: Option<&Value>) -> Option<[f32; 2]> {
    let a = v?.as_array()?;
    Some([a.first()?.as_f64()? as f32, a.get(1)?.as_f64()? as f32])
}

fn num(v: Option<&Value>) -> Option<f32> {
    v?.as_f64().map(|f| f as f32)
}

fn parse_cube(c: &Value) -> Result<Cube, String> {
    let origin = vec3(c.get("origin")).ok_or("cube without origin")?;
    let size = vec3(c.get("size")).ok_or("cube without size")?;
    let uv = match c.get("uv") {
        Some(Value::Object(faces)) => {
            let mut m = HashMap::new();
            for (face, f) in faces {
                let uv = vec2(f.get("uv")).unwrap_or([0.0, 0.0]);
                let sz = vec2(f.get("uv_size")).unwrap_or([0.0, 0.0]);
                m.insert(face.clone(), (uv, sz));
            }
            CubeUv::PerFace(m)
        }
        other => CubeUv::Box(vec2(other).unwrap_or([0.0, 0.0])),
    };
    Ok(Cube {
        origin,
        size,
        uv,
        inflate: num(c.get("inflate")).unwrap_or(0.0),
        mirror: c.get("mirror").and_then(Value::as_bool),
        pivot: vec3(c.get("pivot")),
        rotation: vec3(c.get("rotation")),
    })
}

fn parse_bones(v: Option<&Value>) -> Result<Vec<Bone>, String> {
    let Some(bones) = v.and_then(Value::as_array) else { return Ok(Vec::new()) };
    bones
        .iter()
        .map(|b| {
            let cubes = match b.get("cubes").and_then(Value::as_array) {
                Some(cs) => cs.iter().map(parse_cube).collect::<Result<Vec<_>, _>>()?,
                None => Vec::new(),
            };
            let mut locators = HashMap::new();
            if let Some(l) = b.get("locators").and_then(Value::as_object) {
                for (k, v) in l {
                    // A locator is [x, y, z] or { "offset": [x, y, z], ... }.
                    if let Some(p) = vec3(Some(v)).or_else(|| vec3(v.get("offset"))) {
                        locators.insert(k.clone(), p);
                    }
                }
            }
            Ok(Bone {
                name: b.get("name").and_then(Value::as_str).ok_or("bone without name")?.to_string(),
                parent: b.get("parent").and_then(Value::as_str).map(str::to_string),
                pivot: vec3(b.get("pivot")).unwrap_or([0.0; 3]),
                rotation: vec3(b.get("rotation")).unwrap_or([0.0; 3]),
                mirror: b.get("mirror").and_then(Value::as_bool).unwrap_or(false),
                inflate: num(b.get("inflate")).unwrap_or(0.0),
                cubes,
                locators,
                never_render: b.get("neverRender").and_then(Value::as_bool).unwrap_or(false),
                bind_pose_rotation: vec3(b.get("bind_pose_rotation")),
            })
        })
        .collect()
}

/// Parses every model in a geometry file.
pub fn parse_geometry(v: &Value) -> Result<Vec<Model>, String> {
    let mut out = Vec::new();
    if let Some(list) = v.get("minecraft:geometry").and_then(Value::as_array) {
        for g in list {
            let d = g.get("description").ok_or("geometry without description")?;
            out.push(Model {
                identifier: d.get("identifier").and_then(Value::as_str).ok_or("geometry without identifier")?.to_string(),
                parent: None,
                texture_width: num(d.get("texture_width")).unwrap_or(64.0),
                texture_height: num(d.get("texture_height")).unwrap_or(64.0),
                bones: parse_bones(g.get("bones"))?,
            });
        }
        return Ok(out);
    }
    let obj = v.as_object().ok_or("geometry file is not an object")?;
    for (key, g) in obj {
        if !key.starts_with("geometry.") {
            continue; // format_version, debug, ...
        }
        let (id, parent) = match key.split_once(':') {
            Some((a, b)) => (a.to_string(), Some(b.to_string())),
            None => (key.clone(), None),
        };
        out.push(Model {
            identifier: id,
            parent,
            texture_width: num(g.get("texturewidth")).unwrap_or(64.0),
            texture_height: num(g.get("textureheight")).unwrap_or(64.0),
            bones: parse_bones(g.get("bones"))?,
        });
    }
    Ok(out)
}

/// Applies legacy inheritance: a child starts from its parent's bones and
/// replaces bones of the same name. Returns identifiers whose parent is missing.
pub fn resolve_inheritance(models: &mut HashMap<String, Model>) -> Vec<String> {
    let mut missing = Vec::new();
    let ids: Vec<String> = models.keys().cloned().collect();
    for id in ids {
        let mut chain = Vec::new();
        let mut cur = models.get(&id).and_then(|m| m.parent.clone());
        while let Some(p) = cur {
            if chain.contains(&p) || chain.len() > 32 {
                break; // cycle
            }
            match models.get(&p) {
                Some(pm) => {
                    cur = pm.parent.clone();
                    chain.push(p);
                }
                None => {
                    missing.push(id.clone());
                    break;
                }
            }
        }
        let mut bones: Vec<Bone> = Vec::new();
        for p in chain.iter().rev() {
            for b in &models[p].bones {
                bones.retain(|x| x.name != b.name);
                bones.push(b.clone());
            }
        }
        let m = models.get_mut(&id).unwrap();
        if !chain.is_empty() {
            for b in m.bones.drain(..) {
                bones.retain(|x| x.name != b.name);
                bones.push(b);
            }
            m.bones = bones;
        }
    }
    missing
}

/// A Molang-capable value: a constant or an unevaluated expression.
#[derive(Clone, Debug, PartialEq)]
pub enum Molang {
    Number(f32),
    Expr(String),
}

fn molang(v: &Value) -> Option<Molang> {
    match v {
        Value::Number(n) => Some(Molang::Number(n.as_f64()? as f32)),
        Value::String(s) => Some(match s.trim().parse::<f32>() {
            Ok(f) => Molang::Number(f),
            Err(_) => Molang::Expr(s.clone()),
        }),
        _ => None,
    }
}

fn molang3(v: &Value) -> Option<[Molang; 3]> {
    match v {
        Value::Array(a) if a.len() == 3 => Some([molang(&a[0])?, molang(&a[1])?, molang(&a[2])?]),
        // A single value applies to all three axes.
        other => {
            let m = molang(other)?;
            Some([m.clone(), m.clone(), m])
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Keyframe {
    pub time: f32,
    /// Value arriving at the keyframe and leaving it (equal unless the
    /// file gives `pre` and `post`).
    pub pre: [Molang; 3],
    pub post: [Molang; 3],
    /// `linear` (default) or `catmullrom`.
    pub lerp_mode: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Channel {
    Constant([Molang; 3]),
    Keyframes(Vec<Keyframe>),
    /// Single-axis rotations applied in order: `[{"y": ..}, {"x": ..}]`.
    AxisSequence(Vec<(char, Molang)>),
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct BoneAnimation {
    pub rotation: Option<Channel>,
    pub position: Option<Channel>,
    pub scale: Option<Channel>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Animation {
    pub name: String,
    pub looping: bool,
    pub length: Option<f32>,
    pub bones: HashMap<String, BoneAnimation>,
}

fn channel(v: &Value) -> Result<Channel, String> {
    if let Some(a) = v.as_array()
        && a.iter().all(Value::is_object)
        && !a.is_empty()
    {
        let mut seq = Vec::new();
        for o in a {
            for (axis, val) in o.as_object().unwrap() {
                let c = match axis.as_str() {
                    "x" | "y" | "z" => axis.chars().next().unwrap(),
                    other => return Err(format!("rotation axis {other:?}")),
                };
                seq.push((c, molang(val).ok_or("bad axis value")?));
            }
        }
        return Ok(Channel::AxisSequence(seq));
    }
    if let Some(obj) = v.as_object()
        && !obj.contains_key("pre")
        && !obj.contains_key("post")
    {
        let mut keys = Vec::new();
        for (t, kv) in obj {
            let time: f32 = t.parse().map_err(|_| format!("keyframe time {t:?}"))?;
            let (pre, post, lerp) = match kv {
                Value::Object(o) => {
                    let post = o.get("post").or_else(|| o.get("pre")).and_then(molang3).ok_or("keyframe without value")?;
                    let pre = o.get("pre").and_then(molang3).unwrap_or_else(|| post.clone());
                    (pre, post, o.get("lerp_mode").and_then(Value::as_str).map(str::to_string))
                }
                other => {
                    let v = molang3(other).ok_or("bad keyframe value")?;
                    (v.clone(), v, None)
                }
            };
            keys.push(Keyframe { time, pre, post, lerp_mode: lerp });
        }
        keys.sort_by(|a, b| a.time.total_cmp(&b.time));
        return Ok(Channel::Keyframes(keys));
    }
    molang3(v).map(Channel::Constant).ok_or_else(|| "bad channel value".to_string())
}

/// Parses every animation in an animation file.
pub fn parse_animations(v: &Value) -> Result<Vec<Animation>, String> {
    let Some(anims) = v.get("animations").and_then(Value::as_object) else { return Ok(Vec::new()) };
    let mut out = Vec::new();
    for (name, a) in anims {
        let mut bones = HashMap::new();
        if let Some(bs) = a.get("bones").and_then(Value::as_object) {
            for (bone, ch) in bs {
                let get = |k: &str| ch.get(k).map(channel).transpose();
                bones.insert(bone.clone(), BoneAnimation { rotation: get("rotation")?, position: get("position")?, scale: get("scale")? });
            }
        }
        out.push(Animation {
            name: name.clone(),
            looping: matches!(a.get("loop"), Some(Value::Bool(true))) || a.get("loop").and_then(Value::as_str) == Some("hold_on_last_frame"),
            length: num(a.get("animation_length")),
            bones,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_geometry_formats_and_inheritance() {
        let new = crate::json::parse(
            r#"{"format_version":"1.12.0","minecraft:geometry":[{"description":{"identifier":"geometry.cow","texture_width":64,"texture_height":32},
            "bones":[{"name":"body","pivot":[0,19,2],"cubes":[{"origin":[-6,11,-5],"size":[12,18,10],"uv":[18,4]}]},
                     {"name":"head","parent":"body","cubes":[{"origin":[-4,16,-14],"size":[8,8,6],"uv":{"north":{"uv":[6,6],"uv_size":[8,8]}}}]}]}]}"#,
        )
        .unwrap();
        let m = parse_geometry(&new).unwrap();
        assert_eq!(m[0].identifier, "geometry.cow");
        assert_eq!(m[0].bones[1].parent.as_deref(), Some("body"));
        assert!(matches!(m[0].bones[1].cubes[0].uv, CubeUv::PerFace(_)));

        let old = crate::json::parse(
            r#"{"format_version":"1.8.0","geometry.base":{"texturewidth":64,"textureheight":64,"bones":[{"name":"a","cubes":[{"origin":[0,0,0],"size":[1,1,1],"uv":[0,0]}]},{"name":"b"}]},
            "geometry.child:geometry.base":{"bones":[{"name":"b","pivot":[1,2,3]}]}}"#,
        )
        .unwrap();
        let mut map: HashMap<String, Model> = parse_geometry(&old).unwrap().into_iter().map(|m| (m.identifier.clone(), m)).collect();
        assert!(resolve_inheritance(&mut map).is_empty());
        let child = &map["geometry.child"];
        assert_eq!(child.bones.len(), 2);
        assert_eq!(child.bones.iter().find(|b| b.name == "b").unwrap().pivot, [1.0, 2.0, 3.0]);
    }

    #[test]
    fn animations_with_molang_and_keyframes() {
        let v = crate::json::parse(
            r#"{"format_version":"1.8.0","animations":{"animation.cow.walk":{"loop":true,"bones":{
                "leg0":{"rotation":["math.cos(query.anim_time * 38.17) * 80.0",0,0]},
                "body":{"rotation":[{"y":"180.0 - this"},{"x":"query.body_x_rotation"}]},
                "head":{"position":{"0.0":[0,0,0],"0.5":{"pre":[0,1,0],"post":[0,2,0],"lerp_mode":"catmullrom"}}}}}}}"#,
        )
        .unwrap();
        let a = &parse_animations(&v).unwrap()[0];
        assert!(a.looping);
        let Some(Channel::Constant(r)) = &a.bones["leg0"].rotation else { panic!() };
        assert!(matches!(&r[0], Molang::Expr(e) if e.contains("query.anim_time")));
        assert_eq!(r[1], Molang::Number(0.0));
        let Some(Channel::Keyframes(k)) = &a.bones["head"].position else { panic!() };
        assert_eq!(k.len(), 2);
        assert_eq!(k[1].lerp_mode.as_deref(), Some("catmullrom"));
        let Some(Channel::AxisSequence(seq)) = &a.bones["body"].rotation else { panic!() };
        assert_eq!(seq.iter().map(|(c, _)| *c).collect::<String>(), "yx");
    }
}
