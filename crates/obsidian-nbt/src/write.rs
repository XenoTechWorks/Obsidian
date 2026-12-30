use crate::{Error, Flavor, Result, Tag};

/// Serialises a named root tag.
pub fn to_bytes(name: &str, tag: &Tag, flavor: Flavor) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    write_root(&mut out, name, tag, flavor)?;
    Ok(out)
}

pub fn write_root(out: &mut Vec<u8>, name: &str, tag: &Tag, flavor: Flavor) -> Result<()> {
    let w = Writer { flavor };
    out.push(tag.id());
    w.string(out, name)?;
    w.payload(out, tag)
}

struct Writer {
    flavor: Flavor,
}

fn var_u32(out: &mut Vec<u8>, mut v: u32) {
    while v >= 0x80 {
        out.push((v as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn var_u64(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push((v as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

impl Writer {
    fn i32(&self, out: &mut Vec<u8>, v: i32) {
        match self.flavor {
            Flavor::LittleEndian => out.extend_from_slice(&v.to_le_bytes()),
            Flavor::Network => var_u32(out, ((v << 1) ^ (v >> 31)) as u32),
        }
    }

    fn i64(&self, out: &mut Vec<u8>, v: i64) {
        match self.flavor {
            Flavor::LittleEndian => out.extend_from_slice(&v.to_le_bytes()),
            Flavor::Network => var_u64(out, ((v << 1) ^ (v >> 63)) as u64),
        }
    }

    fn len(&self, out: &mut Vec<u8>, n: usize) -> Result<()> {
        let n = i32::try_from(n).map_err(|_| Error::BadLength(n as i64))?;
        self.i32(out, n);
        Ok(())
    }

    fn string(&self, out: &mut Vec<u8>, s: &str) -> Result<()> {
        match self.flavor {
            Flavor::LittleEndian => {
                let n = u16::try_from(s.len()).map_err(|_| Error::BadLength(s.len() as i64))?;
                out.extend_from_slice(&n.to_le_bytes());
            }
            Flavor::Network => {
                let n = u32::try_from(s.len()).map_err(|_| Error::BadLength(s.len() as i64))?;
                var_u32(out, n);
            }
        }
        out.extend_from_slice(s.as_bytes());
        Ok(())
    }

    fn payload(&self, out: &mut Vec<u8>, tag: &Tag) -> Result<()> {
        match tag {
            Tag::Byte(v) => out.push(*v as u8),
            Tag::Short(v) => out.extend_from_slice(&v.to_le_bytes()),
            Tag::Int(v) => self.i32(out, *v),
            Tag::Long(v) => self.i64(out, *v),
            Tag::Float(v) => out.extend_from_slice(&v.to_le_bytes()),
            Tag::Double(v) => out.extend_from_slice(&v.to_le_bytes()),
            Tag::ByteArray(v) => {
                self.len(out, v.len())?;
                out.extend_from_slice(v);
            }
            Tag::String(s) => self.string(out, s)?,
            Tag::List(list) => {
                out.push(list.element_type);
                self.len(out, list.items.len())?;
                for item in &list.items {
                    if item.id() != list.element_type {
                        return Err(Error::MixedList { expected: list.element_type, found: item.id() });
                    }
                    self.payload(out, item)?;
                }
            }
            Tag::Compound(c) => {
                for (k, v) in c.iter() {
                    out.push(v.id());
                    self.string(out, k)?;
                    self.payload(out, v)?;
                }
                out.push(0);
            }
            Tag::IntArray(v) => {
                self.len(out, v.len())?;
                for x in v {
                    self.i32(out, *x);
                }
            }
            Tag::LongArray(v) => {
                self.len(out, v.len())?;
                for x in v {
                    self.i64(out, *x);
                }
            }
        }
        Ok(())
    }
}
