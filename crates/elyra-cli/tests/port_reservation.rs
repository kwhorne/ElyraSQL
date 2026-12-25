//! The ports the tests give their servers are apart across test processes.

mod ports;

use std::process::Command;

/// Set for the process a test starts of itself: the port the test holds.
const HELD_BY_PARENT: &str = "ELYRASQL_TEST_HELD_PORT";

/// Run `test` of this file in a process of its own, with `port` in
/// [`HELD_BY_PARENT`]; returns what it printed.
fn in_another_process(test: &str, port: u16) -> String {
    let out = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--ignored", "--nocapture"])
        .env(HELD_BY_PARENT, port.to_string())
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(out.status.success(), "{said}");
    said
}

/// No other test, in this process or another, gets a port a test has, also
/// while its server is down. Two got the same one: the first had killed a Raft
/// node to start it again, and the second's server answered in its place.
#[test]
fn a_port_is_reserved_while_its_server_is_down() {
    let port = ports::free_port();
    // Nothing listens on it, so it looks free.
    drop(std::net::TcpListener::bind(("127.0.0.1", port)).unwrap());
    assert!(ports::reserve(port).is_none());
    let said = in_another_process("child_cannot_reserve_the_parents_port", port);
    assert!(said.contains("1 passed"), "{said}");
}

/// A reservation ends with its process, however that ends.
#[test]
fn a_port_is_free_again_when_its_process_ends() {
    let said = in_another_process("child_reserves_a_port", 0);
    let port: u16 = said
        .split_once("reserved:")
        .and_then(|(_, rest)| rest.split_whitespace().next())
        .and_then(|port| port.parse().ok())
        .unwrap_or_else(|| panic!("no port in {said}"));
    // Another test may have been given it since; that it can be had at all is
    // what is asked.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while ports::reserve(port).is_none() {
        assert!(std::time::Instant::now() < deadline, "{port} is still held");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

#[test]
#[ignore = "run by a_port_is_reserved_while_its_server_is_down"]
fn child_cannot_reserve_the_parents_port() {
    let port = std::env::var(HELD_BY_PARENT).unwrap().parse().unwrap();
    assert!(ports::reserve(port).is_none(), "{port} was not reserved");
}

#[test]
#[ignore = "run by a_port_is_free_again_when_its_process_ends"]
fn child_reserves_a_port() {
    println!("reserved:{}", ports::free_port());
}
