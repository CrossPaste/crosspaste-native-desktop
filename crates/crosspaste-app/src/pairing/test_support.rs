//! Builders shared by the pairing service tests and the route tests.

use std::sync::Arc;

use crosspaste_core::app_info::AppInfo;
use crosspaste_crypto::SecureKeyPair;
use crosspaste_crypto::pairing::Spake2PakeProvider;

use super::acceptance_window::{PairingAcceptanceWindow, WindowOpenSource};
use super::protocol_service::{PairingProtocolV3Service, PairingV3Timings};
use super::rate_limiter::{DEFAULT_MAX_GLOBAL, DEFAULT_WINDOW_MILLIS, PairingRateLimiter};
use super::receipt_cache::PairingReceiptCache;
use super::session_store::PairingSessionStore;
use super::{MAX_ACCEPTOR_PROOF_FAILURES, system_clock};
use crate::net::client_api::pairing_v3::PairingV3Transport;
use crate::secure::{MemorySecureIo, SecureStore};

pub struct Options {
    pub timings: PairingV3Timings,
    pub max_proof_failures: u32,
    pub max_attempts_per_key: usize,
    pub v3_enabled: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            timings: PairingV3Timings::default(),
            max_proof_failures: MAX_ACCEPTOR_PROOF_FAILURES,
            max_attempts_per_key: 10,
            v3_enabled: true,
        }
    }
}

/// One endpoint with an open acceptance window.
pub fn service(
    app_instance_id: &str,
    options: Options,
    transport: Arc<dyn PairingV3Transport>,
) -> (
    Arc<PairingProtocolV3Service>,
    Arc<MemorySecureIo>,
    Arc<SecureKeyPair>,
) {
    let clock = system_clock();
    let secure_io = Arc::new(MemorySecureIo::default());
    let key_pair = Arc::new(SecureKeyPair::generate());
    let window = Arc::new(PairingAcceptanceWindow::new(
        options.max_proof_failures,
        clock.clone(),
    ));
    window.open(WindowOpenSource::Local, 60_000);
    let enabled = options.v3_enabled;
    let service = Arc::new(PairingProtocolV3Service::new(
        AppInfo {
            app_instance_id: app_instance_id.into(),
            app_version: "1.0.0".into(),
            app_revision: "Unknown".into(),
            user_name: format!("{app_instance_id} user"),
            pairing_version: Some(3),
        },
        transport,
        Arc::new(Spake2PakeProvider::new()),
        Arc::new(PairingReceiptCache::with_defaults(clock.clone())),
        Arc::new(PairingRateLimiter::new(
            options.max_attempts_per_key,
            DEFAULT_MAX_GLOBAL,
            DEFAULT_WINDOW_MILLIS,
            clock.clone(),
        )),
        Arc::new(SecureStore::new(key_pair.clone(), secure_io.clone())),
        Arc::new(PairingSessionStore::with_defaults(clock.clone())),
        window,
        Arc::new(move || enabled),
        options.timings,
        clock,
    ));
    (service, secure_io, key_pair)
}
