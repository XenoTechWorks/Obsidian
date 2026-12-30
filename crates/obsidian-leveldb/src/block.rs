//! Table blocks: prefix-compressed sorted entries followed by a restart array.

use crate::coding::get_varint32;
use crate::{Error, Result};

pub struct Block {
    data: Vec<u8>,
    restarts_offset: usize,
}

impl Block {
    pub fn new(data: Vec<u8>) -> Result<Self> {
        if data.len() < 4 {
            return Err(Error::Corrupt("block too short".into()));
        }
        let n = u32::from_le_bytes(data[data.len() - 4..].try_into().unwrap()) as usize;
        let restarts_size = n
            .checked_mul(4)
            .and_then(|s| s.checked_add(4))
            .filter(|&s| s <= data.len())
            .ok_or_else(|| Error::Corrupt("bad restart count".into()))?;
        let restarts_offset = data.len() - restarts_size;
        Ok(Self { data, restarts_offset })
    }

    /// Calls `f(key, value)` for each entry in order.
    pub fn for_each(&self, mut f: impl FnMut(&[u8], &[u8]) -> Result<bool>) -> Result<()> {
        let mut key: Vec<u8> = Vec::new();
        let mut input = &self.data[..self.restarts_offset];
        while !input.is_empty() {
            let shared = get_varint32(&mut input)? as usize;
            let non_shared = get_varint32(&mut input)? as usize;
            let value_len = get_varint32(&mut input)? as usize;
            if shared > key.len() || input.len() < non_shared + value_len {
                return Err(Error::Corrupt("bad block entry".into()));
            }
            key.truncate(shared);
            key.extend_from_slice(&input[..non_shared]);
            let value = &input[non_shared..non_shared + value_len];
            input = &input[non_shared + value_len..];
            if !f(&key, value)? {
                break;
            }
        }
        Ok(())
    }
}
