use std::collections::BTreeMap;

use super::*;
use crate::coding::put_varint64;

fn batch(seq: u64, ops: &[(&[u8], Option<&[u8]>)]) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&seq.to_le_bytes());
    b.extend_from_slice(&(ops.len() as u32).to_le_bytes());
    for (k, v) in ops {
        b.push(if v.is_some() { TYPE_VALUE } else { TYPE_DELETION });
        put_varint64(&mut b, k.len() as u64);
        b.extend_from_slice(k);
        if let Some(v) = v {
            put_varint64(&mut b, v.len() as u64);
            b.extend_from_slice(v);
        }
    }
    b
}

#[test]
fn log_roundtrip_spanning_blocks() {
    let big = vec![7u8; 100_000];
    let small = b"hello".to_vec();
    let data = log::write_log(&[&small, &big, &small]);
    let mut r = LogReader::new(&data);
    assert_eq!(r.next_record().unwrap(), small);
    assert_eq!(r.next_record().unwrap(), big);
    assert_eq!(r.next_record().unwrap(), small);
    assert!(r.next_record().is_none());
    assert_eq!(r.dropped_bytes(), 0);
}

#[test]
fn log_skips_corruption() {
    let mut data = log::write_log(&[b"aaaa", b"bbbb"]);
    data[8] ^= 0xff; // corrupt first record's payload
    let mut r = LogReader::new(&data);
    assert_eq!(r.next_record().unwrap(), b"bbbb");
    assert!(r.dropped_bytes() > 0);
}

#[test]
fn write_batches_apply_in_order() {
    let mut mem = BTreeMap::new();
    apply_write_batch(&batch(1, &[(b"a", Some(b"1")), (b"b", Some(b"2"))]), &mut mem).unwrap();
    apply_write_batch(&batch(3, &[(b"a", None)]), &mut mem).unwrap();
    assert!(mem[&b"a".to_vec()].value.is_none());
    assert_eq!(mem[&b"b".to_vec()].value.as_deref(), Some(&b"2"[..]));
}

#[test]
fn opens_database_with_only_a_log() {
    let dir = std::env::temp_dir().join(format!("obsidian-leveldb-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // MANIFEST: comparator + log number 3.
    let mut edit = Vec::new();
    put_varint64(&mut edit, 1);
    put_varint64(&mut edit, 26);
    edit.extend_from_slice(b"leveldb.BytewiseComparator");
    put_varint64(&mut edit, 2);
    put_varint64(&mut edit, 3);
    std::fs::write(dir.join("MANIFEST-000002"), log::write_log(&[&edit])).unwrap();
    std::fs::write(dir.join("CURRENT"), "MANIFEST-000002\n").unwrap();
    let wal = log::write_log(&[&batch(1, &[(b"k1", Some(b"v1")), (b"k2", Some(b"v2"))]), &batch(3, &[(b"k2", None)])]);
    std::fs::write(dir.join("000003.log"), wal).unwrap();

    let db = Db::open(&dir).unwrap();
    assert_eq!(db.get(b"k1").unwrap().as_deref(), Some(&b"v1"[..]));
    assert_eq!(db.get(b"k2").unwrap(), None);
    assert_eq!(db.keys().unwrap(), vec![b"k1".to_vec()]);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Reads a world produced by the real Bedrock Dedicated Server. Point
/// `OBSIDIAN_TEST_WORLD` at a world folder (the one containing `db/`).
#[test]
fn reads_real_bedrock_world_if_available() {
    let Ok(world) = std::env::var("OBSIDIAN_TEST_WORLD") else { return };
    let db = Db::open(std::path::Path::new(&world).join("db")).unwrap();
    let mut n = 0usize;
    let mut bytes = 0usize;
    db.for_each(|_, v| {
        n += 1;
        bytes += v.len();
    })
    .unwrap();
    assert!(n > 0, "world has no keys");
    eprintln!("{n} live keys, {bytes} value bytes");
    for key in db.keys().unwrap().iter().take(50) {
        assert!(db.get(key).unwrap().is_some());
    }
}
