use crate::{Error, Result};

pub fn get_varint32(input: &mut &[u8]) -> Result<u32> {
    let v = get_varint64(input)?;
    u32::try_from(v).map_err(|_| Error::Corrupt("varint32 overflow".into()))
}

pub fn get_varint64(input: &mut &[u8]) -> Result<u64> {
    let mut v: u64 = 0;
    for i in 0..10 {
        let (&b, rest) = input.split_first().ok_or_else(|| Error::Corrupt("truncated varint".into()))?;
        *input = rest;
        v |= u64::from(b & 0x7f) << (7 * i);
        if b & 0x80 == 0 {
            return Ok(v);
        }
    }
    Err(Error::Corrupt("varint too long".into()))
}

pub fn get_length_prefixed<'a>(input: &mut &'a [u8]) -> Result<&'a [u8]> {
    let n = get_varint32(input)? as usize;
    if input.len() < n {
        return Err(Error::Corrupt("length-prefixed slice runs past the end".into()));
    }
    let (s, rest) = input.split_at(n);
    *input = rest;
    Ok(s)
}

/// Splits an internal key into (user key, sequence, value type).
pub fn parse_internal_key(ikey: &[u8]) -> Result<(&[u8], u64, u8)> {
    if ikey.len() < 8 {
        return Err(Error::Corrupt("internal key shorter than 8 bytes".into()));
    }
    let (user, tag) = ikey.split_at(ikey.len() - 8);
    let tag = u64::from_le_bytes(tag.try_into().unwrap());
    Ok((user, tag >> 8, (tag & 0xff) as u8))
}


pub fn put_varint64(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push((v as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

pub fn put_length_prefixed(out: &mut Vec<u8>, s: &[u8]) {
    put_varint64(out, s.len() as u64);
    out.extend_from_slice(s);
}
