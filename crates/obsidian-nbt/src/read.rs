use crate::{Compound, Error, Flavor, List, MAX_DEPTH, Result, Tag, tag_id};

/// A cursor over NBT bytes.
pub struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
    flavor: Flavor,
}

/// Reads one named root tag. Returns the root name and tag.
pub fn from_bytes(data: &[u8], flavor: Flavor) -> Result<(String, Tag)> {
    Reader::new(data, flavor).read_root()
}

/// Reads root tags back-to-back until the data runs out (sub-chunk block
/// palettes are stored like this).
pub fn from_bytes_multiple(data: &[u8], flavor: Flavor, count: usize) -> Result<(Vec<Tag>, usize)> {
    let mut r = Reader::new(data, flavor);
    let mut out = Vec::with_capacity(count.min(4096));
    for _ in 0..count {
        out.push(r.read_root()?.1);
    }
    Ok((out, r.position()))
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8], flavor: Flavor) -> Self {
        Self { data, pos: 0, flavor }
    }

    pub fn position(&self) -> usize {
        self.pos
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.pos.checked_add(n).ok_or(Error::Eof)?;
        let s = self.data.get(self.pos..end).ok_or(Error::Eof)?;
        self.pos = end;
        Ok(s)
    }

    fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        Ok(self.take(N)?.try_into().unwrap())
    }

    fn var_u32(&mut self) -> Result<u32> {
        let mut v: u32 = 0;
        for i in 0..5 {
            let b = self.u8()?;
            v |= u32::from(b & 0x7f) << (7 * i);
            if b & 0x80 == 0 {
                return Ok(v);
            }
        }
        Err(Error::VarIntTooLong)
    }

    fn var_u64(&mut self) -> Result<u64> {
        let mut v: u64 = 0;
        for i in 0..10 {
            let b = self.u8()?;
            v |= u64::from(b & 0x7f) << (7 * i);
            if b & 0x80 == 0 {
                return Ok(v);
            }
        }
        Err(Error::VarIntTooLong)
    }

    fn i16(&mut self) -> Result<i16> {
        Ok(i16::from_le_bytes(self.array()?))
    }

    fn i32(&mut self) -> Result<i32> {
        match self.flavor {
            Flavor::LittleEndian => Ok(i32::from_le_bytes(self.array()?)),
            Flavor::Network => {
                let v = self.var_u32()?;
                Ok(((v >> 1) as i32) ^ -((v & 1) as i32))
            }
        }
    }

    fn i64(&mut self) -> Result<i64> {
        match self.flavor {
            Flavor::LittleEndian => Ok(i64::from_le_bytes(self.array()?)),
            Flavor::Network => {
                let v = self.var_u64()?;
                Ok(((v >> 1) as i64) ^ -((v & 1) as i64))
            }
        }
    }

    /// A length prefix for arrays and lists, checked against the bytes left
    /// (each element takes at least `min_elem` bytes) so hostile input cannot
    /// make us allocate gigabytes.
    fn len(&mut self, min_elem: usize) -> Result<usize> {
        let n = i64::from(self.i32()?);
        if n < 0 || (n as usize).saturating_mul(min_elem) > self.remaining() {
            return Err(Error::BadLength(n));
        }
        Ok(n as usize)
    }

    fn string(&mut self) -> Result<String> {
        let n = match self.flavor {
            Flavor::LittleEndian => u16::from_le_bytes(self.array()?) as usize,
            Flavor::Network => self.var_u32()? as usize,
        };
        let bytes = self.take(n)?;
        // Bedrock writes modified UTF-8 in rare cases; accept lossless UTF-8 only.
        String::from_utf8(bytes.to_vec()).map_err(|_| Error::BadUtf8)
    }

    /// Reads a named root tag (type byte, name, payload).
    pub fn read_root(&mut self) -> Result<(String, Tag)> {
        let ty = self.u8()?;
        if ty != tag_id::COMPOUND && ty != tag_id::LIST {
            return Err(Error::BadRoot(ty));
        }
        let name = self.string()?;
        let tag = self.payload(ty, 0)?;
        Ok((name, tag))
    }

    fn payload(&mut self, ty: u8, depth: usize) -> Result<Tag> {
        if depth > MAX_DEPTH {
            return Err(Error::TooDeep);
        }
        use tag_id::*;
        Ok(match ty {
            BYTE => Tag::Byte(self.u8()? as i8),
            SHORT => Tag::Short(self.i16()?),
            INT => Tag::Int(self.i32()?),
            LONG => Tag::Long(self.i64()?),
            FLOAT => Tag::Float(f32::from_le_bytes(self.array()?)),
            DOUBLE => Tag::Double(f64::from_le_bytes(self.array()?)),
            BYTE_ARRAY => {
                let n = self.len(1)?;
                Tag::ByteArray(self.take(n)?.to_vec())
            }
            STRING => Tag::String(self.string()?),
            LIST => {
                let element_type = self.u8()?;
                let n = self.len(if element_type == END { 0 } else { 1 })?;
                if element_type == END && n > 0 {
                    return Err(Error::UnknownTag(END));
                }
                let mut items = Vec::with_capacity(n);
                for _ in 0..n {
                    items.push(self.payload(element_type, depth + 1)?);
                }
                Tag::List(List { element_type, items })
            }
            COMPOUND => {
                let mut c = Compound::new();
                loop {
                    let t = self.u8()?;
                    if t == END {
                        break;
                    }
                    let name = self.string()?;
                    let v = self.payload(t, depth + 1)?;
                    c.insert(name, v);
                }
                Tag::Compound(c)
            }
            INT_ARRAY => {
                let n = self.len(1)?;
                let mut v = Vec::with_capacity(n);
                for _ in 0..n {
                    v.push(self.i32()?);
                }
                Tag::IntArray(v)
            }
            LONG_ARRAY => {
                let n = self.len(1)?;
                let mut v = Vec::with_capacity(n);
                for _ in 0..n {
                    v.push(self.i64()?);
                }
                Tag::LongArray(v)
            }
            other => return Err(Error::UnknownTag(other)),
        })
    }
}
