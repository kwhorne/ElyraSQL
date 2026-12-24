//! Ports for the servers the tests start.
//!
//! A port the OS hands out for `127.0.0.1:0` is free only until its listener
//! is dropped. Until the server binds it, any outgoing connection -- a test's
//! client, a Raft RPC -- can be given it as its own ephemeral port, and the
//! server then fails to start with "Address already in use". These ports come
//! from below the ephemeral range (Linux starts it at 32768, macOS at 49152),
//! where no outgoing connection is given one.
//!
//! The tests run in several processes at once, and a server that is down for a
//! while -- killed, to be started again on its port -- leaves the port free to
//! look at. Another test then chose it, and the first one's clients talked to
//! the other's server ("no such table"). So a test process reserves the ports
//! it is given, by holding a UDP socket on the same number for as long as it
//! lives. UDP and TCP ports are apart, so the server can bind the TCP one; and
//! the OS lets go of the socket however the process ends.

use std::hash::{BuildHasher, Hasher};
use std::net::{TcpListener, UdpSocket};
use std::sync::Mutex;

const LOWEST: u16 = 20_000;
const BELOW: u16 = 32_768;

/// The reservations of this process, held until it exits.
static HELD: Mutex<Vec<UdpSocket>> = Mutex::new(Vec::new());

/// Reserve `port` against every other test process, and this one: `None` if
/// one has it already.
pub fn reserve(port: u16) -> Option<UdpSocket> {
    UdpSocket::bind(("127.0.0.1", port)).ok()
}

pub fn free_port() -> u16 {
    for _ in 0..10_000 {
        // Each `RandomState` is keyed differently: a random pick per call,
        // and a different sequence in every test process.
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u32(std::process::id());
        let port = LOWEST + (h.finish() % u64::from(BELOW - LOWEST)) as u16;
        // Reserved first: looking at a port another test has would hold it for
        // a moment, in which that test's server could not bind it.
        let Some(reservation) = reserve(port) else {
            continue;
        };
        if TcpListener::bind(("127.0.0.1", port)).is_ok() {
            HELD.lock().unwrap().push(reservation);
            return port;
        }
    }
    panic!("no free port between {LOWEST} and {BELOW}");
}
