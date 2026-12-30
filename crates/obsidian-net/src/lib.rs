//! Bedrock networking.
//!
//! **Bedrock 1.26 dedicated servers do not use RakNet.** BDS 1.26.71.1 runs
//! "NetherNet": HTTP signaling (SDP offer/answer) on TCP `server-port`, then
//! WebRTC data channels over UDP. That transport is not implemented, so
//! Obsidian cannot connect to the server version it targets yet.
//!
//! Implemented, for servers still on RakNet (older releases and third-party
//! servers): offline ping, the connection handshake, datagrams with
//! acknowledgements, ordering and split-packet reassembly, and the first
//! game-layer exchange (RequestNetworkSettings -> NetworkSettings). These are
//! covered by unit tests only; no RakNet server was available to test
//! against.
//!
//! Not implemented yet: retransmission of lost datagrams, the Login packet
//! (its JWT chain needs ES384 signing), encryption, compression after
//! negotiation, and every gameplay packet. Nothing here claims to join a
//! server.

pub mod game;
pub mod raknet;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("network I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("timed out waiting for {0}")]
    Timeout(&'static str),
    #[error("malformed packet: {0}")]
    Malformed(String),
    #[error("server refused: {0}")]
    Refused(String),
}

pub type Result<T> = std::result::Result<T, Error>;
