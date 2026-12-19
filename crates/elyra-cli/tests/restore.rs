//! `elyrasql restore` puts a backup in place without writing to the backup,
//! and without touching a database a server is running on.
//!
//! It used to open the backup where it was to check it -- a write, so a
//! read-only backup could not be restored -- and to copy it straight over the
//! target with `--force`, truncating the file of a server running on it.

mod ports;

use ports::free_port;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

use mysql_async::prelude::*;

const BIN: &str = env!("CARGO_BIN_EXE_elyrasql");

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("elyrasql-restore-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn run(args: &[&str], paths: &[(&str, &Path)]) -> Output {
    let mut cmd = Command::new(BIN);
    cmd.args(args).env("RUST_LOG", "error");
    for (flag, path) in paths {
        cmd.arg(flag).arg(path);
    }
    cmd.output().expect("run elyrasql")
}

/// A backup file of an empty database.
fn backup(dir: &Path) -> PathBuf {
    let out = dir.join("backup.edb");
    let done = run(
        &["backup"],
        &[("--data", &dir.join("source.edb")), ("--out", &out)],
    );
    assert!(done.status.success(), "{done:?}");
    out
}

#[cfg(unix)]
#[test]
fn a_read_only_backup_is_restored_and_left_as_it_was() {
    use std::os::unix::fs::PermissionsExt;
    let dir = scratch("read-only");
    let input = backup(&dir);
    std::fs::set_permissions(&input, std::fs::Permissions::from_mode(0o444)).unwrap();
    let before = std::fs::read(&input).unwrap();
    let data = dir.join("restored.edb");
    let done = run(&["restore"], &[("--input", &input), ("--data", &data)]);
    assert!(done.status.success(), "{done:?}");
    assert_eq!(
        std::fs::read(&input).unwrap(),
        before,
        "the backup was written to"
    );
    // The restored file is a database that opens for writing.
    let again = run(
        &["backup"],
        &[("--data", &data), ("--out", &dir.join("again.edb"))],
    );
    assert!(again.status.success(), "{again:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_database_a_server_is_running_on_is_not_overwritten() {
    let dir = scratch("in-use");
    let input = backup(&dir);
    let data = dir.join("live.edb");
    let port = free_port();
    let mut server = Command::new(BIN)
        .args(["serve", "--data"])
        .arg(&data)
        .args(["--listen", &format!("127.0.0.1:{port}")])
        .env("RUST_LOG", "error")
        .spawn()
        .expect("spawn elyrasql");
    let opts = mysql_async::OptsBuilder::default()
        .ip_or_hostname("127.0.0.1")
        .tcp_port(port)
        .user(Some("root"))
        .prefer_socket(false);
    let mut conn = None;
    for _ in 0..200 {
        if let Ok(c) = mysql_async::Conn::new(opts.clone()).await {
            conn = Some(c);
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let mut c = conn.expect("the server never accepted a connection");
    c.query_drop("CREATE TABLE t (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO t VALUES (1)").await.unwrap();

    let done = run(
        &["restore", "--force"],
        &[("--input", &input), ("--data", &data)],
    );
    let stderr = String::from_utf8_lossy(&done.stderr).into_owned();
    let n: Option<i64> = c.query_first("SELECT COUNT(*) FROM t").await.unwrap();
    drop(c);
    let _ = server.kill();
    let _ = server.wait();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!done.status.success(), "restored over a running server");
    assert!(stderr.contains("in use"), "{stderr}");
    assert_eq!(n, Some(1));
}
