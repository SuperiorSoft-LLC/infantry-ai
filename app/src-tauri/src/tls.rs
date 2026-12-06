// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
//! PQ-TLS-1: the ONE place the app picks its rustls crypto provider. Two consumers:
//! - the daemon socket (`wss`), opened by tauri-plugin-websocket: its builder installs `ring` as the process default when
//!   none is installed, so [`install`] runs first, at the top of `run()`;
//! - the ureq agents (`daemon_http.rs`, `remote_reach.rs`): ureq 2 hard-codes `ring` in its default config, so they are
//!   built with [`agent_builder`].
//!
//! With the `pq-tls` feature (on by default) the provider is aws-lc-rs with `prefer-post-quantum`: the key exchange offers
//! and prefers the hybrid **X25519MLKEM768** (the bearer and everything on the daemon link cannot be recorded now and
//! decrypted later), and still offers classic X25519 / P-256 / P-384, so a daemon on a classic-only TLS stack connects as
//! before. Without it the provider is `ring`, classic groups only (the off switch).

use rustls::crypto::CryptoProvider;
use rustls::ClientConfig;
use std::sync::{Arc, OnceLock};

/// The crypto provider of every rustls config in the app.
pub fn provider() -> Arc<CryptoProvider> {
    static P: OnceLock<Arc<CryptoProvider>> = OnceLock::new();
    P.get_or_init(|| {
        #[cfg(feature = "pq-tls")]
        let p = rustls::crypto::aws_lc_rs::default_provider();
        #[cfg(not(feature = "pq-tls"))]
        let p = rustls::crypto::ring::default_provider();
        Arc::new(p)
    })
    .clone()
}

/// Makes [`provider`] the process default (for the websocket plugin and any `ClientConfig::builder()`). Idempotent; a
/// default someone installed earlier is kept.
pub fn install() {
    let _ = (*provider()).clone().install_default();
}

/// The client config for daemon URLs: the bundled webpki roots (as ureq's own default), TLS 1.2 and 1.3.
pub fn web_client_config() -> Arc<ClientConfig> {
    static C: OnceLock<Arc<ClientConfig>> = OnceLock::new();
    C.get_or_init(|| {
        let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
        let cfg = ClientConfig::builder_with_provider(provider())
            .with_protocol_versions(&[&rustls::version::TLS12, &rustls::version::TLS13])
            .expect("both providers support TLS 1.2 and 1.3")
            .with_root_certificates(roots)
            .with_no_client_auth();
        Arc::new(cfg)
    })
    .clone()
}

/// A ureq agent builder on [`web_client_config`].
pub fn agent_builder() -> ureq::AgentBuilder {
    ureq::AgentBuilder::new().tls_config(web_client_config())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_process_default_and_the_ureq_config_prefer_the_hybrid_group() {
        install();
        let default = CryptoProvider::get_default().expect("installed");
        let first = |p: &CryptoProvider| p.kx_groups[0].name();
        let want = if cfg!(feature = "pq-tls") { rustls::NamedGroup::X25519MLKEM768 } else { rustls::NamedGroup::X25519 };
        assert_eq!(first(default), want);
        assert_eq!(first(web_client_config().crypto_provider()), want);
        assert!(default.kx_groups.iter().any(|g| g.name() == rustls::NamedGroup::X25519), "classic X25519 still offered");
    }
}
