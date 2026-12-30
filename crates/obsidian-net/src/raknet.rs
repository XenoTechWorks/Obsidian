//! RakNet, as used by Bedrock (protocol version 11).
//!
//! Offline messages carry a 16-byte magic. Once connected, everything
//! travels in datagrams (`0x80..=0x8f`) holding frames with a reliability
//! mode; the receiver acknowledges each datagram (`0xc0`). Frames larger
//! than the MTU are split and reassembled. This client sends every frame
//! reliable-ordered on channel 0, acknowledges what it receives, and
//! delivers ordered frames in order.
//!
//! Not implemented yet: resending datagrams the server NACKs or never
//! ACKs (fine on a LAN, not on a lossy link), congestion control.

use std::collections::{BTreeMap, HashMap};
use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

use crate::{Error, Result};

pub const MAGIC: [u8; 16] = [0x00, 0xff, 0xff, 0x00, 0xfe, 0xfe, 0xfe, 0xfe, 0xfd, 0xfd, 0xfd, 0xfd, 0x12, 0x34, 0x56, 0x78];
pub const PROTOCOL: u8 = 11;

const UNCONNECTED_PING: u8 = 0x01;
const UNCONNECTED_PONG: u8 = 0x1c;
const OPEN_REQUEST_1: u8 = 0x05;
const OPEN_REPLY_1: u8 = 0x06;
const OPEN_REQUEST_2: u8 = 0x07;
const OPEN_REPLY_2: u8 = 0x08;
const INCOMPATIBLE: u8 = 0x19;
const CONNECTED_PING: u8 = 0x00;
const CONNECTED_PONG: u8 = 0x03;
const CONNECTION_REQUEST: u8 = 0x09;
const CONNECTION_ACCEPTED: u8 = 0x10;
const NEW_INCOMING: u8 = 0x13;
const DISCONNECT: u8 = 0x15;
const ACK: u8 = 0xc0;
const NACK: u8 = 0xa0;

/// Reads big/little-endian fields from a packet.
pub struct Reader<'a> {
    d: &'a [u8],
    p: usize,
}

impl<'a> Reader<'a> {
    pub fn new(d: &'a [u8]) -> Self {
        Self { d, p: 0 }
    }

    pub fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let s = self.d.get(self.p..self.p + n).ok_or_else(|| Error::Malformed(format!("needed {n} bytes at {}", self.p)))?;
        self.p += n;
        Ok(s)
    }

    pub fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    pub fn u16_be(&mut self) -> Result<u16> {
        Ok(u16::from_be_bytes(self.take(2)?.try_into().unwrap()))
    }

    pub fn u16_le(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }

    pub fn u24_le(&mut self) -> Result<u32> {
        let b = self.take(3)?;
        Ok(u32::from(b[0]) | u32::from(b[1]) << 8 | u32::from(b[2]) << 16)
    }

    pub fn u32_be(&mut self) -> Result<u32> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }

    pub fn i32_be(&mut self) -> Result<i32> {
        Ok(i32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }

    pub fn i64_be(&mut self) -> Result<i64> {
        Ok(i64::from_be_bytes(self.take(8)?.try_into().unwrap()))
    }

    pub fn f32_le(&mut self) -> Result<f32> {
        Ok(f32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    pub fn magic(&mut self) -> Result<()> {
        if self.take(16)? != MAGIC {
            return Err(Error::Malformed("bad offline magic".into()));
        }
        Ok(())
    }

    pub fn address(&mut self) -> Result<()> {
        match self.u8()? {
            4 => self.take(6).map(|_| ()),
            6 => self.take(28).map(|_| ()),
            v => Err(Error::Malformed(format!("address version {v}"))),
        }
    }

    pub fn rest(&mut self) -> &'a [u8] {
        let r = &self.d[self.p..];
        self.p = self.d.len();
        r
    }

    pub fn remaining(&self) -> usize {
        self.d.len() - self.p
    }
}

fn put_u24(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes()[..3]);
}

pub fn put_address(out: &mut Vec<u8>, a: &SocketAddr) {
    match a {
        SocketAddr::V4(v4) => {
            out.push(4);
            out.extend(v4.ip().octets().iter().map(|b| !b));
            out.extend_from_slice(&v4.port().to_be_bytes());
        }
        SocketAddr::V6(v6) => {
            out.push(6);
            out.extend_from_slice(&23u16.to_le_bytes()); // AF_INET6
            out.extend_from_slice(&v6.port().to_be_bytes());
            out.extend_from_slice(&v6.flowinfo().to_be_bytes());
            out.extend_from_slice(&v6.ip().octets());
            out.extend_from_slice(&v6.scope_id().to_be_bytes());
        }
    }
}

fn now_ms(start: Instant) -> i64 {
    start.elapsed().as_millis() as i64
}

/// What a server says about itself in reply to a ping.
#[derive(Clone, Debug, PartialEq)]
pub struct Pong {
    pub server_guid: i64,
    /// The raw `MCPE;...` status string.
    pub status: String,
    pub edition: String,
    pub motd: String,
    pub protocol: Option<u32>,
    pub version: String,
    pub players: Option<u32>,
    pub max_players: Option<u32>,
    pub level_name: String,
    pub game_mode: String,
}

impl Pong {
    pub fn parse_status(server_guid: i64, status: &str) -> Self {
        let f: Vec<&str> = status.split(';').collect();
        let get = |i: usize| f.get(i).copied().unwrap_or("").to_string();
        Pong {
            server_guid,
            status: status.to_string(),
            edition: get(0),
            motd: get(1),
            protocol: f.get(2).and_then(|v| v.parse().ok()),
            version: get(3),
            players: f.get(4).and_then(|v| v.parse().ok()),
            max_players: f.get(5).and_then(|v| v.parse().ok()),
            level_name: get(7),
            game_mode: get(8),
        }
    }
}

fn resolve(addr: &str) -> Result<SocketAddr> {
    addr.to_socket_addrs()?.next().ok_or_else(|| Error::Malformed(format!("cannot resolve {addr}")))
}

fn bind_for(server: &SocketAddr) -> Result<UdpSocket> {
    let sock = UdpSocket::bind(if server.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" })?;
    sock.connect(server)?;
    Ok(sock)
}

/// Sends an unconnected ping and waits for the pong.
pub fn ping(addr: &str, timeout: Duration) -> Result<Pong> {
    let server = resolve(addr)?;
    let sock = bind_for(&server)?;
    let start = Instant::now();
    let guid: i64 = rand_guid();
    let mut buf = [0u8; 2048];
    while start.elapsed() < timeout {
        let mut p = vec![UNCONNECTED_PING];
        p.extend_from_slice(&now_ms(start).to_be_bytes());
        p.extend_from_slice(&MAGIC);
        p.extend_from_slice(&guid.to_be_bytes());
        sock.send(&p)?;
        sock.set_read_timeout(Some(Duration::from_millis(500)))?;
        let Ok(n) = sock.recv(&mut buf) else { continue };
        let mut r = Reader::new(&buf[..n]);
        if r.u8()? != UNCONNECTED_PONG {
            continue;
        }
        r.i64_be()?;
        let server_guid = r.i64_be()?;
        r.magic()?;
        let len = r.u16_be()? as usize;
        let status = String::from_utf8_lossy(r.take(len)?).into_owned();
        return Ok(Pong::parse_status(server_guid, &status));
    }
    Err(Error::Timeout("unconnected pong"))
}

fn rand_guid() -> i64 {
    // Not security relevant: a per-run identifier.
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64);
    (t ^ (u64::from(std::process::id()) << 32)).wrapping_mul(0x9e37_79b9_7f4a_7c15) as i64
}

struct Split {
    parts: Vec<Option<Vec<u8>>>,
    have: usize,
}

/// A connected RakNet session.
pub struct Connection {
    sock: UdpSocket,
    server: SocketAddr,
    guid: i64,
    pub mtu: u16,
    start: Instant,
    send_seq: u32,
    reliable_index: u32,
    order_index: u32,
    split_id: u16,
    pending_acks: Vec<u32>,
    splits: HashMap<u16, Split>,
    next_order: u32,
    ordered: BTreeMap<u32, Vec<u8>>,
    /// Frames ready for the caller, in order.
    inbox: std::collections::VecDeque<Vec<u8>>,
    pub server_guid: i64,
}

impl Connection {
    /// Runs the offline handshake and the connection request.
    pub fn connect(addr: &str, timeout: Duration) -> Result<Self> {
        let server = resolve(addr)?;
        let sock = bind_for(&server)?;
        let start = Instant::now();
        let guid = rand_guid();
        let mut buf = vec![0u8; 2048];

        // Open Connection Request 1: padded to probe the MTU, largest first.
        let mut reply1 = None;
        'mtu: for mtu in [1492u16, 1200, 576] {
            for _ in 0..4 {
                let mut p = vec![OPEN_REQUEST_1];
                p.extend_from_slice(&MAGIC);
                p.push(PROTOCOL);
                p.resize(mtu as usize - 28, 0);
                sock.send(&p)?;
                sock.set_read_timeout(Some(Duration::from_millis(500)))?;
                if let Ok(n) = sock.recv(&mut buf) {
                    match buf[0] {
                        OPEN_REPLY_1 => {
                            reply1 = Some(buf[..n].to_vec());
                            break 'mtu;
                        }
                        INCOMPATIBLE => {
                            let mut r = Reader::new(&buf[1..n]);
                            return Err(Error::Refused(format!("server wants RakNet protocol {}", r.u8()?)));
                        }
                        _ => {}
                    }
                }
                if start.elapsed() > timeout {
                    return Err(Error::Timeout("open connection reply 1"));
                }
            }
        }
        let reply1 = reply1.ok_or(Error::Timeout("open connection reply 1"))?;
        let mut r = Reader::new(&reply1[1..]);
        r.magic()?;
        let server_guid = r.i64_be()?;
        let security = r.u8()? != 0;
        let cookie = if security { Some(r.u32_be()?) } else { None };
        let mtu = r.u16_be()?.min(1492);

        // Open Connection Request 2.
        let mut p = vec![OPEN_REQUEST_2];
        p.extend_from_slice(&MAGIC);
        if let Some(c) = cookie {
            p.extend_from_slice(&c.to_be_bytes());
            p.push(0); // no client challenge
        }
        put_address(&mut p, &server);
        p.extend_from_slice(&mtu.to_be_bytes());
        p.extend_from_slice(&guid.to_be_bytes());
        let deadline = start + timeout;
        loop {
            sock.send(&p)?;
            if let Ok(n) = sock.recv(&mut buf)
                && n > 0
                && buf[0] == OPEN_REPLY_2
            {
                break;
            }
            if Instant::now() > deadline {
                return Err(Error::Timeout("open connection reply 2"));
            }
        }

        let mut c = Connection {
            sock,
            server,
            guid,
            mtu,
            start,
            send_seq: 0,
            reliable_index: 0,
            order_index: 0,
            split_id: 0,
            pending_acks: Vec::new(),
            splits: HashMap::new(),
            next_order: 0,
            ordered: BTreeMap::new(),
            inbox: Default::default(),
            server_guid,
        };

        let mut req = vec![CONNECTION_REQUEST];
        req.extend_from_slice(&guid.to_be_bytes());
        req.extend_from_slice(&now_ms(start).to_be_bytes());
        req.push(0); // no security
        c.send(&req)?;
        loop {
            let frame = c.recv_internal(deadline.saturating_duration_since(Instant::now()))?;
            if frame.first() == Some(&CONNECTION_ACCEPTED) {
                let mut r = Reader::new(&frame[1..]);
                r.address()?;
                let _system_index = r.u16_be()?;
                // Internal addresses (10 or 20, depending on the peer), then two times.
                while r.remaining() > 16 {
                    r.address()?;
                }
                let request_time = r.i64_be()?;
                let _ = r.i64_be()?;
                let mut ni = vec![NEW_INCOMING];
                put_address(&mut ni, &c.server);
                let zero: SocketAddr = "0.0.0.0:0".parse().unwrap();
                for _ in 0..20 {
                    put_address(&mut ni, &zero);
                }
                ni.extend_from_slice(&request_time.to_be_bytes());
                ni.extend_from_slice(&now_ms(c.start).to_be_bytes());
                c.send(&ni)?;
                return Ok(c);
            }
        }
    }

    pub fn client_guid(&self) -> i64 {
        self.guid
    }

    /// Sends one message reliable-ordered, splitting it if needed.
    pub fn send(&mut self, body: &[u8]) -> Result<()> {
        // Datagram header 4 + frame header up to 20 + IP/UDP 28.
        let max = self.mtu as usize - 60;
        let order = self.order_index;
        self.order_index += 1;
        if body.len() <= max {
            self.send_frame(body, order, None)
        } else {
            let id = self.split_id;
            self.split_id = self.split_id.wrapping_add(1);
            let chunks: Vec<&[u8]> = body.chunks(max - 10).collect();
            for (i, part) in chunks.iter().enumerate() {
                self.send_frame(part, order, Some((chunks.len() as u32, id, i as u32)))?;
            }
            Ok(())
        }
    }

    fn send_frame(&mut self, body: &[u8], order: u32, split: Option<(u32, u16, u32)>) -> Result<()> {
        let mut d = vec![0x84];
        put_u24(&mut d, self.send_seq);
        self.send_seq += 1;
        d.push((3 << 5) | if split.is_some() { 0x10 } else { 0 }); // reliable ordered
        d.extend_from_slice(&((body.len() * 8) as u16).to_be_bytes());
        put_u24(&mut d, self.reliable_index);
        self.reliable_index += 1;
        put_u24(&mut d, order);
        d.push(0); // channel
        if let Some((count, id, index)) = split {
            d.extend_from_slice(&count.to_be_bytes());
            d.extend_from_slice(&id.to_be_bytes());
            d.extend_from_slice(&index.to_be_bytes());
        }
        d.extend_from_slice(body);
        self.sock.send(&d)?;
        Ok(())
    }

    fn flush_acks(&mut self) -> Result<()> {
        if self.pending_acks.is_empty() {
            return Ok(());
        }
        let mut a = vec![ACK];
        a.extend_from_slice(&(self.pending_acks.len() as u16).to_be_bytes());
        for s in self.pending_acks.drain(..) {
            a.push(1);
            put_u24(&mut a, s);
        }
        self.sock.send(&a)?;
        Ok(())
    }

    /// Next application message (RakNet-internal messages are handled here).
    pub fn recv(&mut self, timeout: Duration) -> Result<Vec<u8>> {
        let deadline = Instant::now() + timeout;
        loop {
            let frame = self.recv_internal(deadline.saturating_duration_since(Instant::now()))?;
            match frame.first() {
                Some(&CONNECTED_PING) => {
                    let mut r = Reader::new(&frame[1..]);
                    let t = r.i64_be()?;
                    let mut pong = vec![CONNECTED_PONG];
                    pong.extend_from_slice(&t.to_be_bytes());
                    pong.extend_from_slice(&now_ms(self.start).to_be_bytes());
                    self.send(&pong)?;
                }
                Some(&DISCONNECT) => return Err(Error::Refused("server closed the connection".into())),
                Some(&CONNECTED_PONG) => {}
                _ => return Ok(frame),
            }
        }
    }

    fn recv_internal(&mut self, timeout: Duration) -> Result<Vec<u8>> {
        let deadline = Instant::now() + timeout;
        let mut buf = vec![0u8; 2048];
        loop {
            if let Some(f) = self.inbox.pop_front() {
                return Ok(f);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(Error::Timeout("server message"));
            }
            self.sock.set_read_timeout(Some(left.min(Duration::from_millis(250))))?;
            let n = match self.sock.recv(&mut buf) {
                Ok(n) => n,
                Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => continue,
                Err(e) => return Err(e.into()),
            };
            let d = &buf[..n];
            if d[0] & 0x80 == 0 || d[0] & (ACK | NACK) == ACK || d[0] & 0xf0 == NACK {
                continue; // offline message, ACK or NACK
            }
            let mut r = Reader::new(&d[1..]);
            let seq = r.u24_le()?;
            self.pending_acks.push(seq);
            while r.remaining() > 0 {
                self.read_frame(&mut r)?;
            }
            self.flush_acks()?;
        }
    }

    fn read_frame(&mut self, r: &mut Reader<'_>) -> Result<()> {
        let flags = r.u8()?;
        let reliability = flags >> 5;
        let len = (r.u16_be()? as usize).div_ceil(8);
        if matches!(reliability, 2 | 3 | 4 | 6 | 7) {
            r.u24_le()?;
        }
        if matches!(reliability, 1 | 4) {
            r.u24_le()?;
        }
        let order = if matches!(reliability, 1 | 3 | 4 | 7) {
            let i = r.u24_le()?;
            r.u8()?;
            Some(i)
        } else {
            None
        };
        let split = if flags & 0x10 != 0 { Some((r.u32_be()?, r.u16_be()?, r.u32_be()?)) } else { None };
        let body = r.take(len)?.to_vec();
        let whole = match split {
            None => Some(body),
            Some((count, id, index)) => {
                if count == 0 || count > 4096 || index >= count {
                    return Err(Error::Malformed(format!("split {index}/{count}")));
                }
                let s = self.splits.entry(id).or_insert_with(|| Split { parts: vec![None; count as usize], have: 0 });
                if s.parts[index as usize].is_none() {
                    s.parts[index as usize] = Some(body);
                    s.have += 1;
                }
                if s.have == s.parts.len() {
                    let s = self.splits.remove(&id).unwrap();
                    Some(s.parts.into_iter().flatten().flatten().collect())
                } else {
                    None
                }
            }
        };
        let Some(whole) = whole else { return Ok(()) };
        match (reliability, order) {
            (3 | 7, Some(i)) => {
                if i >= self.next_order {
                    self.ordered.insert(i, whole);
                }
                while let Some(f) = self.ordered.remove(&self.next_order) {
                    self.inbox.push_back(f);
                    self.next_order += 1;
                }
            }
            _ => self.inbox.push_back(whole),
        }
        Ok(())
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        let _ = self.send(&[DISCONNECT]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_encoded_like_raknet() {
        let mut v = Vec::new();
        put_address(&mut v, &"127.0.0.1:19132".parse().unwrap());
        assert_eq!(v, [4, !127, !0, !0, !1, 0x4a, 0xbc]);
    }

    #[test]
    fn status_string() {
        let p = Pong::parse_status(1, "MCPE;Dedicated Server;2259;1.26.71;0;10;123;Bedrock level;Survival;1;19132;19133;0;");
        assert_eq!(p.protocol, Some(2259));
        assert_eq!(p.version, "1.26.71");
        assert_eq!(p.max_players, Some(10));
        assert_eq!(p.level_name, "Bedrock level");
    }
}
