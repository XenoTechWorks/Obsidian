//! Block states and the registry that interns them.

use std::collections::HashMap;
use std::fmt;
use std::sync::RwLock;

use crate::shape::{self, Aabb, BlockShape};

/// A block-state property value. Bedrock stores states as NBT byte, int or
/// string tags; the distinction is kept because it is part of the identity.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum StateValue {
    Byte(u8),
    Int(i32),
    String(String),
}

impl fmt::Display for StateValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StateValue::Byte(v) => write!(f, "{v}b"),
            StateValue::Int(v) => write!(f, "{v}"),
            StateValue::String(v) => write!(f, "{v:?}"),
        }
    }
}

/// A full block state: identifier plus properties, kept sorted by property
/// name so equal states compare and hash equal whatever order they came in.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct BlockState {
    name: String,
    states: Vec<(String, StateValue)>,
}

impl BlockState {
    pub fn new(name: impl Into<String>, mut states: Vec<(String, StateValue)>) -> Self {
        states.sort_by(|a, b| a.0.cmp(&b.0));
        let mut name = name.into();
        if !name.contains(':') {
            name.insert_str(0, "minecraft:");
        }
        Self { name, states }
    }

    pub fn simple(name: &str) -> Self {
        Self::new(name, Vec::new())
    }

    /// Namespaced identifier, e.g. `minecraft:stone`.
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn states(&self) -> &[(String, StateValue)] {
        &self.states
    }

    pub fn state(&self, key: &str) -> Option<&StateValue> {
        self.states.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }
}

impl fmt::Display for BlockState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.name)?;
        if !self.states.is_empty() {
            f.write_str("[")?;
            for (i, (k, v)) in self.states.iter().enumerate() {
                if i > 0 {
                    f.write_str(",")?;
                }
                write!(f, "{k}={v}")?;
            }
            f.write_str("]")?;
        }
        Ok(())
    }
}

/// Engine-local handle to an interned block state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct BlockId(pub u32);

impl BlockId {
    /// `minecraft:air` is always id 0.
    pub const AIR: BlockId = BlockId(0);

    pub fn is_air(self) -> bool {
        self == Self::AIR
    }
}

#[derive(Debug)]
struct Entry {
    state: BlockState,
    shape: BlockShape,
    boxes: Vec<Aabb>,
}

/// Interns block states. Append-only: an id, once handed out, stays valid
/// for the registry's lifetime, so ids can be shared across threads freely.
#[derive(Debug)]
pub struct BlockRegistry {
    inner: RwLock<Inner>,
}

#[derive(Debug, Default)]
struct Inner {
    entries: Vec<Entry>,
    lookup: HashMap<BlockState, BlockId>,
}

impl Default for BlockRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl BlockRegistry {
    pub fn new() -> Self {
        let r = Self { inner: RwLock::new(Inner::default()) };
        let air = r.intern(BlockState::simple("minecraft:air"));
        debug_assert_eq!(air, BlockId::AIR);
        r
    }

    pub fn intern(&self, state: BlockState) -> BlockId {
        if let Some(&id) = self.inner.read().unwrap().lookup.get(&state) {
            return id;
        }
        let mut inner = self.inner.write().unwrap();
        if let Some(&id) = inner.lookup.get(&state) {
            return id;
        }
        let id = BlockId(u32::try_from(inner.entries.len()).expect("block registry overflow"));
        let (shape, boxes) = shape::model_of(&state);
        inner.lookup.insert(state.clone(), id);
        inner.entries.push(Entry { state, shape, boxes });
        id
    }

    /// Interns a state with no properties.
    pub fn intern_name(&self, name: &str) -> BlockId {
        self.intern(BlockState::simple(name))
    }

    pub fn state(&self, id: BlockId) -> Option<BlockState> {
        self.inner.read().unwrap().entries.get(id.0 as usize).map(|e| e.state.clone())
    }

    pub fn shape(&self, id: BlockId) -> BlockShape {
        self.inner.read().unwrap().entries.get(id.0 as usize).map_or(BlockShape::Unsupported, |e| e.shape)
    }

    /// Boxes of a [`BlockShape::Boxes`] block (empty for other shapes).
    pub fn boxes(&self, id: BlockId) -> Vec<Aabb> {
        self.inner.read().unwrap().entries.get(id.0 as usize).map(|e| e.boxes.clone()).unwrap_or_default()
    }

    pub fn len(&self) -> usize {
        self.inner.read().unwrap().entries.len()
    }

    pub fn is_empty(&self) -> bool {
        false
    }

    /// Calls `f` with the state of `id` without cloning it.
    pub fn with_state<R>(&self, id: BlockId, f: impl FnOnce(&BlockState) -> R) -> Option<R> {
        self.inner.read().unwrap().entries.get(id.0 as usize).map(|e| f(&e.state))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interning_is_order_independent() {
        let r = BlockRegistry::new();
        let a = r.intern(BlockState::new(
            "oak_log",
            vec![("pillar_axis".into(), StateValue::String("y".into())), ("a".into(), StateValue::Byte(1))],
        ));
        let b = r.intern(BlockState::new(
            "minecraft:oak_log",
            vec![("a".into(), StateValue::Byte(1)), ("pillar_axis".into(), StateValue::String("y".into()))],
        ));
        assert_eq!(a, b);
        assert_ne!(a, BlockId::AIR);
        assert_eq!(r.state(a).unwrap().to_string(), "minecraft:oak_log[a=1b,pillar_axis=\"y\"]");
    }
}
