//! The crypto library behind every TLS connection ElyraSQL makes or accepts.

use std::sync::{Arc, LazyLock};

use rustls::crypto::CryptoProvider;

/// *ring*, for the MySQL listener, replication, the cluster and `ai_embed()`.
///
/// Always passed explicitly: without it rustls looks for a process-wide default,
/// which nobody sets here, and which an application that embeds the engine may
/// have set to something else.
///
/// rustls deprecates *ring* because it has no post-quantum key exchange, not
/// because of a fault in it. The alternative, aws-lc-rs, is a second C library
/// to build for every target, so changing over is a decision of its own.
pub fn crypto_provider() -> Arc<CryptoProvider> {
    #[allow(deprecated)]
    static PROVIDER: LazyLock<Arc<CryptoProvider>> =
        LazyLock::new(|| Arc::new(rustls::crypto::ring::default_provider()));
    PROVIDER.clone()
}
