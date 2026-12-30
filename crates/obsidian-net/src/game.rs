//! Bedrock game packets on top of RakNet.
//!
//! Every game message is RakNet payload `0xfe` followed by a batch: a
//! sequence of `varuint32 length, packet`. A packet starts with a varuint32
//! header (`id | sender_subclient << 10 | target_subclient << 12`). Until
//! NetworkSettings arrives the batch is uncompressed; afterwards each batch
//! is prefixed by a compression byte (not implemented here yet).

use crate::raknet::{Connection, Reader};
use crate::{Error, Result};

pub const GAME_PACKET: u8 = 0xfe;
pub const REQUEST_NETWORK_SETTINGS: u32 = 193;
pub const NETWORK_SETTINGS: u32 = 143;
pub const PLAY_STATUS: u32 = 2;
pub const DISCONNECT: u32 = 5;

pub fn put_varuint(out: &mut Vec<u8>, mut v: u32) {
    loop {
        let b = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(b);
            return;
        }
        out.push(b | 0x80);
    }
}

pub fn read_varuint(r: &mut Reader<'_>) -> Result<u32> {
    let mut v = 0u32;
    for shift in (0..35).step_by(7) {
        let b = r.u8()?;
        v |= u32::from(b & 0x7f) << shift;
        if b & 0x80 == 0 {
            return Ok(v);
        }
    }
    Err(Error::Malformed("varint too long".into()))
}

/// Wraps packets (header + payload each) into one uncompressed batch.
pub fn batch(packets: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut out = vec![GAME_PACKET];
    for (id, payload) in packets {
        let mut p = Vec::new();
        put_varuint(&mut p, *id);
        p.extend_from_slice(payload);
        put_varuint(&mut out, p.len() as u32);
        out.extend_from_slice(&p);
    }
    out
}

/// Splits an uncompressed batch into (packet id, payload).
pub fn unbatch(msg: &[u8]) -> Result<Vec<(u32, Vec<u8>)>> {
    let mut r = Reader::new(msg);
    if r.u8()? != GAME_PACKET {
        return Err(Error::Malformed("not a game packet".into()));
    }
    let mut out = Vec::new();
    while r.remaining() > 0 {
        let len = read_varuint(&mut r)? as usize;
        let body = r.take(len)?;
        let mut pr = Reader::new(body);
        let header = read_varuint(&mut pr)?;
        out.push((header & 0x3ff, pr.rest().to_vec()));
    }
    Ok(out)
}

#[derive(Clone, Debug, PartialEq)]
pub struct NetworkSettings {
    pub compression_threshold: u16,
    /// 0 = zlib (raw deflate), 1 = snappy, 0xffff = none.
    pub compression_algorithm: u16,
    pub client_throttle: bool,
    pub throttle_threshold: u8,
    pub throttle_scalar: f32,
}

impl NetworkSettings {
    pub fn parse(payload: &[u8]) -> Result<Self> {
        let mut r = Reader::new(payload);
        Ok(Self {
            compression_threshold: r.u16_le()?,
            compression_algorithm: r.u16_le()?,
            client_throttle: r.u8()? != 0,
            throttle_threshold: r.u8()?,
            throttle_scalar: r.f32_le()?,
        })
    }
}

/// First game exchange: announce our protocol, receive the server's
/// compression settings. A server on another protocol answers with
/// PlayStatus (login failed) instead.
pub fn request_network_settings(conn: &mut Connection, protocol: u32) -> Result<NetworkSettings> {
    conn.send(&batch(&[(REQUEST_NETWORK_SETTINGS, protocol.to_be_bytes().to_vec())]))?;
    loop {
        let msg = conn.recv(std::time::Duration::from_secs(5))?;
        if msg.first() != Some(&GAME_PACKET) {
            continue;
        }
        for (id, payload) in unbatch(&msg)? {
            match id {
                NETWORK_SETTINGS => return NetworkSettings::parse(&payload),
                PLAY_STATUS => {
                    let status = payload.get(..4).map_or(0, |b| i32::from_be_bytes(b.try_into().unwrap()));
                    let why = match status {
                        1 => "client outdated",
                        2 => "server outdated",
                        _ => "login failed",
                    };
                    return Err(Error::Refused(format!("PlayStatus {status} ({why})")));
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batches_round_trip() {
        let b = batch(&[(REQUEST_NETWORK_SETTINGS, 2259u32.to_be_bytes().to_vec())]);
        // 0xfe, length 6, header 193 as varint (0xc1 0x01), protocol BE.
        assert_eq!(b, [0xfe, 6, 0xc1, 0x01, 0, 0, 0x08, 0xd3]);
        assert_eq!(unbatch(&b).unwrap(), vec![(193, vec![0, 0, 0x08, 0xd3])]);
    }

    #[test]
    fn network_settings() {
        let s = NetworkSettings::parse(&[1, 0, 0, 0, 0, 0, 0, 0, 0, 0]).unwrap();
        assert_eq!(s.compression_threshold, 1);
        assert_eq!(s.compression_algorithm, 0);
    }
}
