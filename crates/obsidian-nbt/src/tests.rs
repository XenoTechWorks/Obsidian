use super::*;

fn sample() -> Tag {
    let mut states = Compound::new();
    states.insert("pillar_axis", Tag::String("y".into()));
    let mut c = Compound::new();
    c.insert("name", Tag::String("minecraft:oak_log".into()));
    c.insert("states", Tag::Compound(states));
    c.insert("version", Tag::Int(18_168_865));
    c.insert("big", Tag::Long(-1_234_567_890_123));
    c.insert("f", Tag::Float(1.5));
    c.insert("bytes", Tag::ByteArray(vec![1, 2, 3]));
    c.insert("ints", Tag::IntArray(vec![-1, 0, 300]));
    c.insert("longs", Tag::LongArray(vec![i64::MIN, i64::MAX]));
    c.insert("empty", Tag::List(List { element_type: tag_id::END, items: vec![] }));
    c.insert("list", Tag::List(List { element_type: tag_id::SHORT, items: vec![Tag::Short(7), Tag::Short(-7)] }));
    Tag::Compound(c)
}

#[test]
fn roundtrip_both_flavors() {
    for flavor in [Flavor::LittleEndian, Flavor::Network] {
        let bytes = to_bytes("", &sample(), flavor).unwrap();
        let (name, tag) = from_bytes(&bytes, flavor).unwrap();
        assert_eq!(name, "");
        assert_eq!(tag, sample());
    }
}

#[test]
fn little_endian_layout() {
    let mut c = Compound::new();
    c.insert("a", Tag::Int(1));
    let bytes = to_bytes("", &Tag::Compound(c), Flavor::LittleEndian).unwrap();
    assert_eq!(bytes, [10, 0, 0, 3, 1, 0, b'a', 1, 0, 0, 0, 0]);
}

#[test]
fn network_layout() {
    let mut c = Compound::new();
    c.insert("a", Tag::Int(-1));
    let bytes = to_bytes("", &Tag::Compound(c), Flavor::Network).unwrap();
    // zig-zag(-1) = 1; string lengths are varuint.
    assert_eq!(bytes, [10, 0, 3, 1, b'a', 1, 0]);
}

#[test]
fn rejects_hostile_lengths() {
    // Compound with a byte array claiming 2^31-1 elements.
    let bytes = [10, 0, 0, 7, 1, 0, b'x', 0xff, 0xff, 0xff, 0x7f];
    assert_eq!(from_bytes(&bytes, Flavor::LittleEndian), Err(Error::BadLength(i32::MAX as i64)));
}

#[test]
fn rejects_deep_nesting() {
    let mut bytes = vec![9, 0, 0];
    for _ in 0..600 {
        bytes.extend_from_slice(&[9, 1, 0, 0, 0]);
    }
    assert_eq!(from_bytes(&bytes, Flavor::LittleEndian), Err(Error::TooDeep));
}

#[test]
fn multiple_roots() {
    let one = to_bytes("", &sample(), Flavor::LittleEndian).unwrap();
    let mut two = one.clone();
    two.extend_from_slice(&one);
    let (tags, used) = from_bytes_multiple(&two, Flavor::LittleEndian, 2).unwrap();
    assert_eq!(tags.len(), 2);
    assert_eq!(used, two.len());
}
