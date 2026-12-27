//! `ai_embed()` against an `https://` address gets as far as a TLS handshake.
//!
//! ureq is built without a crypto provider of its own, and panics on the first
//! `https://` request if none is given to it. Nothing else notices: it compiles,
//! and every `http://` test passes. The server here reads the first bytes and
//! hangs up, which is enough to see that a handshake was begun.
//!
//! The provider's address is an environment variable of the whole process, so
//! this file holds exactly one test.

use std::io::Read;
use std::net::TcpListener;

use elyra_core::Privilege;
use elyra_engine::Engine;

#[tokio::test]
async fn an_https_endpoint_is_sent_a_tls_handshake() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("https://{}/v1/embeddings", listener.local_addr().unwrap());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut head = [0u8; 6];
        stream.read_exact(&mut head).unwrap();
        tx.send(head).unwrap();
    });
    // SAFETY: before any embedding call in this process.
    unsafe { std::env::set_var("ELYRASQL_AI_EMBED_URL", &url) };

    let engine = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let session = engine.session();
    let error = match engine
        .execute("SELECT ai_embed('x')", Privilege::Admin, &session)
        .await
    {
        Ok(_) => panic!("the server hung up, so there is no answer"),
        Err(e) => e.to_string(),
    };

    // A TLS record of type handshake (22), holding a ClientHello (1).
    let head = rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .unwrap_or_else(|_| panic!("no handshake was begun: {error}"));
    assert_eq!((head[0], head[5]), (22, 1), "{head:?}");
    // A failed request, not a panic in the task that made it.
    assert!(error.contains("ai_embed request failed"), "{error}");
}
