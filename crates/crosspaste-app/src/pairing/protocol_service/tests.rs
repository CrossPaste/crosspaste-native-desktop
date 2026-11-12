use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Instant;

use crosspaste_core::net::fail::FailResponse;

use crosspaste_crypto::SecureKeyPair;
use crosspaste_crypto::pairing::PairingV3InitiatorEngine;

use super::*;
use crate::net::client_api::pairing_v3::BoxFuture;
use crate::pairing::acceptance_window::WindowOpenSource;
use crate::pairing::error_mapping::to_standard_error_code;
use crate::pairing::rate_limiter::{DEFAULT_MAX_GLOBAL, DEFAULT_WINDOW_MILLIS};
use crate::pairing::session::PairingSessionUiState;
use crate::pairing::{MAX_ACCEPTOR_PROOF_FAILURES, system_clock};
use crate::secure::{MemorySecureIo, SecureIo};

const ACCEPTOR_ID: &str = "acceptor-app";
const INITIATOR_ID: &str = "initiator-app";

struct Harness {
    service: Arc<PairingProtocolV3Service>,
    secure_io: Arc<MemorySecureIo>,
}

struct Options {
    timings: PairingV3Timings,
    max_proof_failures: u32,
    max_attempts_per_key: usize,
    v3_enabled: bool,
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

fn harness(options: Options) -> Harness {
    let (service, secure_io, _) = service(ACCEPTOR_ID, options, Arc::new(PeerTransport::default()));
    Harness { service, secure_io }
}

/// One endpoint with an open acceptance window.
fn service(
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

fn initiator() -> (PairingV3InitiatorEngine, Arc<SecureKeyPair>) {
    let keys = Arc::new(SecureKeyPair::generate());
    let engine = PairingV3InitiatorEngine::new(
        INITIATOR_ID.into(),
        keys.clone(),
        Arc::new(Spake2PakeProvider::new()),
    );
    (engine, keys)
}

impl Harness {
    async fn intent(&self, intent: &PairingIntentV3) -> Result<PairingOfferV3, PairingV3ErrorCode> {
        self.service
            .handle_intent(intent, INITIATOR_ID, Some("10.0.0.2"))
            .await
    }

    async fn proof(
        &self,
        proof: &PairingProofV3,
    ) -> Result<PairingProofResponseV3, PairingV3ErrorCode> {
        self.service
            .handle_proof(proof, INITIATOR_ID, Some("10.0.0.2"))
            .await
    }

    async fn commit(
        &self,
        commit: &PairingCommitV3,
    ) -> Result<PairingCommitAckV3, PairingV3ErrorCode> {
        self.service.handle_commit(commit, INITIATOR_ID).await
    }

    fn session(&self, offer: &PairingOfferV3) -> PairingSession {
        self.service
            .session_store()
            .get(&hex(&offer.session_id))
            .unwrap()
    }

    /// The PIN the acceptor displays for the offer's session.
    fn pin(&self, offer: &PairingOfferV3) -> String {
        self.session(offer).pin.unwrap().to_string()
    }

    /// An engine whose intent was answered with an accepted offer.
    async fn offered(&self) -> (PairingV3InitiatorEngine, Arc<SecureKeyPair>, PairingOfferV3) {
        let (mut engine, keys) = initiator();
        let intent = engine.create_intent(ACCEPTOR_ID, "Phone").unwrap();
        let offer = self.intent(&intent).await.unwrap();
        engine.accept_offer(offer.clone()).unwrap();
        (engine, keys, offer)
    }

    async fn wait_for(&self, offer: &PairingOfferV3, done: impl Fn(&PairingSession) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done(&self.session(offer)) {
            assert!(
                Instant::now() < deadline,
                "timed out: {:?}",
                self.session(offer)
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

async fn complete(
    h: &Harness,
    engine: &mut PairingV3InitiatorEngine,
    pin: &str,
) -> PairingCommitAckV3 {
    let proof = engine.build_proof(pin).unwrap();
    let response = h.proof(&proof).await.unwrap();
    assert!(engine.verify_proof_response(&response).unwrap());
    let ack = h.commit(&engine.build_commit().unwrap()).await.unwrap();
    assert!(engine.verify_commit_ack(&ack).unwrap());
    ack
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pairs_with_the_initiator_engine_and_trusts_its_key() {
    let h = harness(Options::default());
    let (mut engine, keys, offer) = h.offered().await;
    assert_eq!(h.session(&offer).state, PinAvailable);

    let pin = h.pin(&offer);
    complete(&h, &mut engine, &pin).await;

    assert_eq!(h.session(&offer).state, Trusted);
    assert_eq!(
        h.secure_io.serialized_public_key(INITIATOR_ID).unwrap(),
        Some(keys.crypt_public_key_bytes())
    );
    assert_eq!(
        engine.acceptor_crypt_public_key().unwrap(),
        h.service
            .secure_store
            .secure_key_pair()
            .crypt_public_key_bytes()
    );
}

#[tokio::test]
async fn intent_refusals() {
    let h = harness(Options::default());
    let (mut engine, _) = initiator();
    let intent = engine.create_intent(ACCEPTOR_ID, "Phone").unwrap();

    assert_eq!(
        h.service.handle_intent(&intent, "someone-else", None).await,
        Err(PairingIdentityInvalid)
    );
    let mut tampered = intent.clone();
    tampered.initiator_display_name.push('!');
    assert_eq!(h.intent(&tampered).await, Err(PairingIdentityInvalid));
    let mut wrong_target = intent.clone();
    wrong_target.target_app_instance_id = "other".into();
    assert_eq!(h.intent(&wrong_target).await, Err(PairingIdentityInvalid));
    let mut suites = intent.clone();
    suites.supported_ciphersuites = vec!["OTHER".into()];
    assert_eq!(h.intent(&suites).await, Err(PairingCiphersuiteUnsupported));
    let mut version = intent.clone();
    version.protocol_version = 2;
    assert_eq!(h.intent(&version).await, Err(PairingVersionUnsupported));

    h.service.acceptance_window().close();
    assert_eq!(h.intent(&intent).await, Err(PairingDisabled));

    let disabled = harness(Options {
        v3_enabled: false,
        ..Options::default()
    });
    assert_eq!(
        disabled.intent(&intent).await,
        Err(PairingVersionUnsupported)
    );
}

#[tokio::test]
async fn intent_retry_returns_the_same_offer() {
    let h = harness(Options::default());
    let (mut engine, _) = initiator();
    let intent = engine.create_intent(ACCEPTOR_ID, "Phone").unwrap();
    let first = h.intent(&intent).await.unwrap();
    let second = h.intent(&intent).await.unwrap();
    assert_eq!(first, second);
    assert_eq!(h.service.session_store().active_sessions().len(), 1);
}

#[tokio::test]
async fn fresh_intent_from_the_same_peer_replaces_the_stale_session() {
    let h = harness(Options::default());
    let keys = Arc::new(SecureKeyPair::generate());
    let provider = Arc::new(Spake2PakeProvider::new());
    let mut first =
        PairingV3InitiatorEngine::new(INITIATOR_ID.into(), keys.clone(), provider.clone());
    let mut second = PairingV3InitiatorEngine::new(INITIATOR_ID.into(), keys, provider);
    let old = h
        .intent(&first.create_intent(ACCEPTOR_ID, "Phone").unwrap())
        .await
        .unwrap();
    let new = h
        .intent(&second.create_intent(ACCEPTOR_ID, "Phone").unwrap())
        .await
        .unwrap();
    assert_ne!(old.session_id, new.session_id);
    assert_eq!(h.session(&old).state, Cancelled);
    assert_eq!(h.session(&new).state, PinAvailable);
}

#[tokio::test]
async fn rate_limited_per_peer() {
    let h = harness(Options {
        max_attempts_per_key: 1,
        ..Options::default()
    });
    let (mut engine, _) = initiator();
    h.intent(&engine.create_intent(ACCEPTOR_ID, "Phone").unwrap())
        .await
        .unwrap();
    let (mut other, _) = initiator();
    assert_eq!(
        h.intent(&other.create_intent(ACCEPTOR_ID, "Phone").unwrap())
            .await,
        Err(PairingRateLimited),
        "same app instance id and address"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wrong_pin_rotates_the_generation_and_the_new_pin_pairs() {
    let h = harness(Options::default());
    let (mut engine, _, offer) = h.offered().await;
    let pin = h.pin(&offer);
    let wrong = if pin == "000000" { "000001" } else { "000000" };

    let proof = engine.build_proof(wrong).unwrap();
    assert_eq!(h.proof(&proof).await, Err(PairingProofInvalid));

    // The failure nudges the rotation task: generation 2 appears without waiting for expiry.
    h.wait_for(&offer, |s| s.token_generation == 2 && s.pin.is_some())
        .await;
    let resent = engine.intent().unwrap().clone();
    let rotated = h.intent(&resent).await.unwrap();
    assert_eq!(rotated.session_id, offer.session_id);
    assert_eq!(rotated.token_generation, 2);
    engine.accept_offer(rotated.clone()).unwrap();
    complete(&h, &mut engine, &h.pin(&rotated)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn proof_for_a_dead_generation_is_refused() {
    let h = harness(Options::default());
    let (mut engine, _, offer) = h.offered().await;
    let wrong = if h.pin(&offer) == "000000" {
        "000001"
    } else {
        "000000"
    };
    assert_eq!(
        h.proof(&engine.build_proof(wrong).unwrap()).await,
        Err(PairingProofInvalid)
    );
    // Generation 1 died with the failure: no second guess against it is evaluated.
    engine.accept_offer(offer.clone()).unwrap();
    let retry = engine.build_proof("111111").unwrap();
    assert_eq!(h.proof(&retry).await, Err(PairingPinExpired));
}

#[tokio::test]
async fn failure_budget_locks_the_window() {
    let h = harness(Options {
        max_proof_failures: 1,
        ..Options::default()
    });
    let (mut engine, _, offer) = h.offered().await;
    let wrong = if h.pin(&offer) == "000000" {
        "000001"
    } else {
        "000000"
    };
    assert_eq!(
        h.proof(&engine.build_proof(wrong).unwrap()).await,
        Err(PairingProofInvalid)
    );
    assert!(h.service.acceptance_window().is_locked());

    let (mut next, _) = initiator();
    assert_eq!(
        h.intent(&next.create_intent(ACCEPTOR_ID, "Phone").unwrap())
            .await,
        Err(PairingDisabled)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn byte_identical_commit_retry_gets_the_same_receipt() {
    let h = harness(Options::default());
    let (mut engine, _, offer) = h.offered().await;
    let proof = engine.build_proof(&h.pin(&offer)).unwrap();
    let response = h.proof(&proof).await.unwrap();
    assert!(engine.verify_proof_response(&response).unwrap());
    let commit = engine.build_commit().unwrap();

    let first = h.commit(&commit).await.unwrap();
    let retry = h.commit(&commit).await.unwrap();
    assert_eq!(first, retry);
    assert_eq!(
        h.service.handle_commit(&commit, "someone-else").await,
        Err(PairingSessionNotFound)
    );
    let mut forged = commit.clone();
    forged.commit_mac[0] ^= 1;
    assert_eq!(h.commit(&forged).await, Err(PairingSessionConsumed));
    assert!(engine.verify_commit_ack(&retry).unwrap());
}

/// A proof built with the right PIN, then tampered: every security check must reject it
/// through the failure funnel (generation dies and rotates), like a wrong PIN.
async fn tampered_proof_is_rejected(tamper: impl FnOnce(&mut PairingProofV3)) {
    let h = harness(Options::default());
    let (mut engine, _, offer) = h.offered().await;
    let mut proof = engine.build_proof(&h.pin(&offer)).unwrap();
    tamper(&mut proof);
    assert_eq!(h.proof(&proof).await, Err(PairingProofInvalid));
    h.wait_for(&offer, |s| s.token_generation == 2 && s.pin.is_some())
        .await;
    assert_eq!(h.session(&offer).state, PinAvailable);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn proof_with_a_foreign_transcript_hash_is_rejected() {
    tampered_proof_is_rejected(|p| p.transcript_hash[0] ^= 1).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn proof_with_a_tampered_key_confirmation_is_rejected() {
    tampered_proof_is_rejected(|p| p.initiator_key_confirmation[0] ^= 1).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn proof_signed_by_a_foreign_identity_is_rejected() {
    tampered_proof_is_rejected(|p| {
        p.initiator_identity_signature = sign_data(
            &SecureKeyPair::generate().sign.secret,
            &identity_signature_payload(PakeRole::Initiator, &p.transcript_hash),
        );
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn proof_with_an_off_curve_share_is_rejected() {
    tampered_proof_is_rejected(|p| p.initiator_pake_share[1..].fill(0xFF)).await;
}

#[tokio::test]
async fn compressed_proof_share_is_rejected_at_the_wire_boundary() {
    let h = harness(Options {
        max_proof_failures: 1,
        ..Options::default()
    });
    let (mut engine, _, offer) = h.offered().await;
    let mut proof = engine.build_proof(&h.pin(&offer)).unwrap();
    proof.initiator_pake_share[0] = 0x02;
    proof.initiator_pake_share.truncate(33);
    assert_eq!(h.proof(&proof).await, Err(PairingProofInvalid));
    // Refused by shape before any budget is spent.
    let session = h.session(&offer);
    assert_eq!((session.state, session.token_generation), (PinAvailable, 1));
    assert!(!h.service.acceptance_window().is_locked());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn commit_replay_after_the_session_is_pruned_resolves_from_the_receipt_cache() {
    let h = harness(Options::default());
    let (mut engine, _, offer) = h.offered().await;
    let proof = engine.build_proof(&h.pin(&offer)).unwrap();
    assert!(
        engine
            .verify_proof_response(&h.proof(&proof).await.unwrap())
            .unwrap()
    );
    let commit = engine.build_commit().unwrap();
    let ack = h.commit(&commit).await.unwrap();
    assert!(h.service.dismiss_session(&hex(&offer.session_id)));
    assert!(
        h.service
            .session_store()
            .get(&hex(&offer.session_id))
            .is_none()
    );

    assert_eq!(h.commit(&commit).await, Ok(ack));
    assert_eq!(
        h.service.handle_commit(&commit, "someone-else").await,
        Err(PairingSessionNotFound)
    );
    let mut forged = commit.clone();
    forged.commit_mac[0] ^= 1;
    assert_eq!(h.commit(&forged).await, Err(PairingSessionConsumed));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dropping_the_service_stops_its_background_tasks() {
    let h = harness(Options::default());
    let (_, _, offer) = h.offered().await;
    let weak = Arc::downgrade(&h.service);
    let store = h.service.session_store().clone();
    drop(h);
    // Nothing but the caller kept the service alive: no task holds it while waiting.
    assert!(weak.upgrade().is_none());
    assert!(store.get(&hex(&offer.session_id)).is_some());
}

#[tokio::test]
async fn peer_cancel_and_local_reject() {
    let h = harness(Options::default());
    let (engine, _, offer) = h.offered().await;
    let cancel = engine.build_cancel().unwrap();
    // Another peer cannot cancel it.
    h.service
        .handle_cancel(&cancel, "someone-else")
        .await
        .unwrap();
    assert_eq!(h.session(&offer).state, PinAvailable);
    h.service
        .handle_cancel(&cancel, INITIATOR_ID)
        .await
        .unwrap();
    assert_eq!(h.session(&offer).state, Cancelled);

    let (_, _, offer) = h.offered().await;
    assert!(h.service.reject_session(&hex(&offer.session_id)).await);
    assert_eq!(h.session(&offer).state, Rejected);
    assert!(!h.service.reject_session(&hex(&offer.session_id)).await);
    assert!(h.service.dismiss_session(&hex(&offer.session_id)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn expired_pin_rotates_and_expired_session_ends() {
    let h = harness(Options {
        timings: PairingV3Timings {
            pin_lifetime_millis: 100,
            generation_grace_millis: 50,
            session_ttl_millis: 600,
        },
        ..Options::default()
    });
    let (_, _, offer) = h.offered().await;
    h.wait_for(&offer, |s| s.token_generation >= 2).await;
    h.wait_for(&offer, |s| s.state == Expired).await;
    assert!(h.session(&offer).pin.is_none());
}

// Initiator role, against an acceptor service in the same process

/// Routes the initiator's calls into the acceptor service as the HTTP routes do, with switches
/// to lose or alter traffic. Without a peer every call is refused.
#[derive(Default)]
struct PeerTransport {
    peer: OnceLock<Arc<PairingProtocolV3Service>>,
    unreachable: AtomicBool,
    /// The proof reaches the acceptor, but its response is lost.
    drop_proof_response: AtomicBool,
    /// How many upcoming commits fail in transport before reaching the acceptor.
    failing_commits: AtomicU32,
    commits_sent: AtomicU32,
    tamper_offer: Mutex<Option<fn(&mut PairingOfferV3)>>,
    tamper_ack: AtomicBool,
}

impl PeerTransport {
    fn peer(&self) -> ClientApiResult<&Arc<PairingProtocolV3Service>> {
        match self.peer.get() {
            Some(peer) if !self.unreachable.load(Ordering::SeqCst) => Ok(peer),
            _ => Err(ClientApiError::ConnectionRefused),
        }
    }
}

/// What the route answers for a refused step.
fn wire<T>(result: Result<T, PairingV3ErrorCode>) -> ClientApiResult<T> {
    result.map_err(|code| {
        let standard = to_standard_error_code(code);
        ClientApiError::Failure(FailResponse {
            error_code: standard.code(),
            message: standard.name().into(),
        })
    })
}

impl PairingV3Transport for PeerTransport {
    fn send_intent<'a>(
        &'a self,
        intent: &'a PairingIntentV3,
        _to: &'a HostAndPort,
    ) -> BoxFuture<'a, ClientApiResult<PairingOfferV3>> {
        Box::pin(async move {
            let mut offer = wire(
                self.peer()?
                    .handle_intent(intent, INITIATOR_ID, Some("10.0.0.2"))
                    .await,
            )?;
            if let Some(tamper) = *lock(&self.tamper_offer) {
                tamper(&mut offer);
            }
            Ok(offer)
        })
    }

    fn send_proof<'a>(
        &'a self,
        proof: &'a PairingProofV3,
        _to: &'a HostAndPort,
    ) -> BoxFuture<'a, ClientApiResult<PairingProofResponseV3>> {
        Box::pin(async move {
            let response = wire(
                self.peer()?
                    .handle_proof(proof, INITIATOR_ID, Some("10.0.0.2"))
                    .await,
            );
            if self.drop_proof_response.load(Ordering::SeqCst) {
                return Err(ClientApiError::UnknownError);
            }
            response
        })
    }

    fn send_commit<'a>(
        &'a self,
        commit: &'a PairingCommitV3,
        _to: &'a HostAndPort,
    ) -> BoxFuture<'a, ClientApiResult<PairingCommitAckV3>> {
        Box::pin(async move {
            self.commits_sent.fetch_add(1, Ordering::SeqCst);
            let failing = self.failing_commits.load(Ordering::SeqCst);
            if failing > 0 {
                self.failing_commits.store(failing - 1, Ordering::SeqCst);
                return Err(ClientApiError::RequestTimeout);
            }
            let mut ack = wire(self.peer()?.handle_commit(commit, INITIATOR_ID).await)?;
            if self.tamper_ack.load(Ordering::SeqCst) {
                ack.receipt_mac[0] ^= 1;
            }
            Ok(ack)
        })
    }

    fn send_cancel<'a>(
        &'a self,
        cancel: &'a PairingCancelV3,
        _to: &'a HostAndPort,
    ) -> BoxFuture<'a, ClientApiResult<()>> {
        Box::pin(async move { wire(self.peer()?.handle_cancel(cancel, INITIATOR_ID).await) })
    }
}

/// An initiator service wired to an acceptor service.
struct Pair {
    acceptor: Harness,
    acceptor_keys: Arc<SecureKeyPair>,
    initiator: Arc<PairingProtocolV3Service>,
    initiator_io: Arc<MemorySecureIo>,
    initiator_keys: Arc<SecureKeyPair>,
    transport: Arc<PeerTransport>,
    to: HostAndPort,
}

fn pair(acceptor_options: Options) -> Pair {
    let (acceptor, secure_io, acceptor_keys) = service(
        ACCEPTOR_ID,
        acceptor_options,
        Arc::new(PeerTransport::default()),
    );
    let transport = Arc::new(PeerTransport::default());
    let _ = transport.peer.set(acceptor.clone());
    let (initiator, initiator_io, initiator_keys) =
        service(INITIATOR_ID, Options::default(), transport.clone());
    Pair {
        acceptor: Harness {
            service: acceptor,
            secure_io,
        },
        acceptor_keys,
        initiator,
        initiator_io,
        initiator_keys,
        transport,
        to: HostAndPort::new("10.0.0.1", 13129),
    }
}

impl Pair {
    async fn start(&self) -> PairingV3StartResult {
        self.initiator
            .start_pairing(ACCEPTOR_ID, "Acceptor", &self.to)
            .await
    }

    /// Starts a session and returns its id and token generation.
    async fn started(&self) -> (String, i64) {
        match self.start().await {
            PairingV3StartResult::Started {
                session_id,
                token_generation,
                ..
            } => (session_id, token_generation),
            other => panic!("not started: {other:?}"),
        }
    }

    async fn submit(&self, session_id: &str, pin: &str) -> PairingV3PinResult {
        self.initiator.submit_pin(session_id, pin, &self.to).await
    }

    /// The acceptor's active card for the initiator, else its latest one.
    fn acceptor_card(&self) -> Option<PairingSessionUiState> {
        let store = self.acceptor.service.session_store();
        let cards: Vec<_> = store
            .subscribe_ui_sessions()
            .borrow()
            .iter()
            .filter(|card| card.peer_app_instance_id == INITIATOR_ID)
            .cloned()
            .collect();
        cards
            .iter()
            .find(|card| !card.state.is_terminal())
            .or(cards.last())
            .cloned()
    }

    fn displayed_pin(&self) -> String {
        let card = self.acceptor_card().expect("no acceptor card");
        card.pin.expect("the acceptor card shows no PIN")
    }

    fn initiator_state(&self, session_id: &str) -> PairingSessionState {
        self.initiator
            .session_store()
            .get(session_id)
            .unwrap()
            .state
    }

    async fn wait_for_acceptor(&self, done: impl Fn(&PairingSessionUiState) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !self.acceptor_card().is_some_and(|card| done(&card)) {
            assert!(
                Instant::now() < deadline,
                "timed out: {:?}",
                self.acceptor_card()
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

fn paired() -> PairingV3PinResult {
    PairingV3PinResult::Paired {
        peer_app_instance_id: ACCEPTOR_ID.into(),
    }
}

#[tokio::test]
async fn initiator_pairs_and_both_sides_trust_the_other_key() {
    let p = pair(Options::default());
    let (session_id, _) = p.started().await;
    assert_eq!(p.submit(&session_id, &p.displayed_pin()).await, paired());

    assert_eq!(
        p.acceptor
            .secure_io
            .serialized_public_key(INITIATOR_ID)
            .unwrap(),
        Some(p.initiator_keys.crypt_public_key_bytes())
    );
    assert_eq!(
        p.initiator_io.serialized_public_key(ACCEPTOR_ID).unwrap(),
        Some(p.acceptor_keys.crypt_public_key_bytes())
    );
    let card = p.acceptor_card().unwrap();
    assert_eq!((card.state, card.pin), (Trusted, None));
    assert_eq!(p.initiator_state(&session_id), Trusted);
}

#[tokio::test]
async fn initiator_futures_are_send() {
    let p = pair(Options::default());
    let initiator = p.initiator.clone();
    let to = p.to.clone();
    let started = tokio::spawn(async move { initiator.start_pairing(ACCEPTOR_ID, "A", &to).await });
    let PairingV3StartResult::Started { session_id, .. } = started.await.unwrap() else {
        panic!("not started");
    };
    let (initiator, to, pin) = (p.initiator.clone(), p.to.clone(), p.displayed_pin());
    let result = tokio::spawn(async move { initiator.submit_pin(&session_id, &pin, &to).await });
    assert_eq!(result.await.unwrap(), paired());
}

#[tokio::test]
async fn wrong_pin_invalidates_the_generation_and_a_refresh_recovers() {
    let p = pair(Options::default());
    let (session_id, generation) = p.started().await;
    let pin = p.displayed_pin();
    let wrong = format!("{}{}", &pin[..5], (pin.as_bytes()[5] - b'0' + 1) % 10);

    assert_eq!(
        p.submit(&session_id, &wrong).await,
        PairingV3PinResult::Refused(PairingProofInvalid)
    );
    p.wait_for_acceptor(|card| {
        card.state == PinAvailable && card.token_generation > generation && card.pin.is_some()
    })
    .await;

    let refreshed = p.initiator.refresh_offer(&session_id, &p.to).await;
    let PairingV3RefreshResult::Refreshed {
        token_generation, ..
    } = refreshed
    else {
        panic!("not refreshed: {refreshed:?}");
    };
    assert!(token_generation > generation);
    assert_eq!(p.submit(&session_id, &p.displayed_pin()).await, paired());
}

#[tokio::test]
async fn lost_proof_response_is_recovered_by_restarting_the_session() {
    let p = pair(Options::default());
    let (first, _) = p.started().await;
    let pin = p.displayed_pin();
    p.transport
        .drop_proof_response
        .store(true, Ordering::SeqCst);
    assert_eq!(
        p.submit(&first, &pin).await,
        PairingV3PinResult::NetworkError {
            failure: ClientApiError::UnknownError,
            commit_pending: false,
        }
    );
    p.transport
        .drop_proof_response
        .store(false, Ordering::SeqCst);
    // The acceptor verified the proof and left the PIN step behind.
    assert_eq!(p.acceptor_card().unwrap().state, PeerConfirmed);

    // Refreshing replays the same session, so no further proof can succeed on it.
    p.initiator.refresh_offer(&first, &p.to).await;
    assert!(matches!(
        p.submit(&first, &pin).await,
        PairingV3PinResult::Refused(_)
    ));

    assert!(p.initiator.cancel_session(&first, Some(&p.to)).await);
    let (second, _) = p.started().await;
    assert_ne!(first, second);
    assert_eq!(p.submit(&second, &p.displayed_pin()).await, paired());
    assert!(
        p.acceptor
            .secure_io
            .exist_crypt_public_key(INITIATOR_ID)
            .unwrap()
    );
}

#[tokio::test]
async fn stale_generation_is_refused_and_a_refresh_adopts_the_current_one() {
    let p = pair(Options {
        timings: PairingV3Timings {
            pin_lifetime_millis: 300,
            generation_grace_millis: 200,
            ..PairingV3Timings::default()
        },
        ..Options::default()
    });
    let (session_id, generation) = p.started().await;
    let first_pin = p.displayed_pin();
    p.wait_for_acceptor(|card| card.token_generation > generation && card.pin.is_some())
        .await;

    assert_eq!(
        p.submit(&session_id, &first_pin).await,
        PairingV3PinResult::Refused(PairingPinExpired)
    );
    let refreshed = p.initiator.refresh_offer(&session_id, &p.to).await;
    assert!(
        matches!(refreshed, PairingV3RefreshResult::Refreshed { token_generation, .. } if token_generation > generation),
        "{refreshed:?}"
    );
}

#[tokio::test]
async fn cancel_propagates_to_the_acceptor() {
    let p = pair(Options::default());
    let (session_id, _) = p.started().await;
    assert!(p.initiator.cancel_session(&session_id, Some(&p.to)).await);
    assert_eq!(p.initiator_state(&session_id), Cancelled);
    assert_eq!(p.acceptor_card().unwrap().state, Cancelled);
    assert!(!p.initiator.cancel_session(&session_id, Some(&p.to)).await);
}

#[tokio::test]
async fn interrupted_commit_is_finished_by_retry_commit() {
    let p = pair(Options::default());
    let (session_id, _) = p.started().await;
    let pin = p.displayed_pin();
    p.transport.failing_commits.store(3, Ordering::SeqCst);

    assert_eq!(
        p.submit(&session_id, &pin).await,
        PairingV3PinResult::NetworkError {
            failure: ClientApiError::RequestTimeout,
            commit_pending: true,
        }
    );
    assert_eq!(p.transport.commits_sent.load(Ordering::SeqCst), 3);
    assert_eq!(p.initiator_state(&session_id), Committing);

    assert_eq!(p.initiator.retry_commit(&session_id, &p.to).await, paired());
    assert_eq!(p.acceptor_card().unwrap().state, Trusted);
}

#[tokio::test]
async fn transient_commit_failure_is_retried_within_one_submit() {
    let p = pair(Options::default());
    let (session_id, _) = p.started().await;
    p.transport.failing_commits.store(2, Ordering::SeqCst);
    assert_eq!(p.submit(&session_id, &p.displayed_pin()).await, paired());
    assert_eq!(p.transport.commits_sent.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn start_refusals() {
    let p = pair(Options::default());
    let refused = |code| PairingV3StartResult::Refused(code);
    assert_eq!(
        p.initiator.start_pairing(INITIATOR_ID, "Self", &p.to).await,
        refused(PairingIdentityInvalid)
    );
    assert_eq!(
        p.initiator.start_pairing("", "Nobody", &p.to).await,
        refused(PairingIdentityInvalid)
    );

    p.transport.unreachable.store(true, Ordering::SeqCst);
    assert_eq!(
        p.start().await,
        PairingV3StartResult::NetworkError(ClientApiError::ConnectionRefused)
    );
    p.transport.unreachable.store(false, Ordering::SeqCst);

    p.acceptor.service.acceptance_window().close();
    assert_eq!(p.start().await, refused(PairingDisabled));

    let (disabled, _, _) = service(
        INITIATOR_ID,
        Options {
            v3_enabled: false,
            ..Options::default()
        },
        p.transport.clone(),
    );
    assert_eq!(
        disabled.start_pairing(ACCEPTOR_ID, "A", &p.to).await,
        refused(PairingVersionUnsupported)
    );
    assert!(p.initiator.session_store().is_empty());
}

#[tokio::test]
async fn tampered_offers_are_refused() {
    type Tamper = fn(&mut PairingOfferV3);
    let cases: [(Tamper, PairingV3ErrorCode); 4] = [
        (|o| o.signature[10] ^= 1, PairingIdentityInvalid),
        (|o| o.request_hash[0] ^= 1, PairingTranscriptMismatch),
        (
            |o| o.acceptor_app_instance_id = "someone-else".into(),
            PairingTranscriptMismatch,
        ),
        (
            |o| o.selected_ciphersuite = "other-suite".into(),
            PairingCiphersuiteUnsupported,
        ),
    ];
    for (tamper, code) in cases {
        let p = pair(Options::default());
        *lock(&p.transport.tamper_offer) = Some(tamper);
        assert_eq!(p.start().await, PairingV3StartResult::Refused(code));
        assert!(p.initiator.session_store().is_empty());
    }
}

#[tokio::test]
async fn malformed_pin_is_refused_without_spending_the_generation() {
    let p = pair(Options::default());
    let (session_id, generation) = p.started().await;
    for pin in ["12345", "1234567", "12345a", "١٢٣٤٥٦"] {
        assert_eq!(
            p.submit(&session_id, pin).await,
            PairingV3PinResult::Refused(PairingProofInvalid)
        );
    }
    let card = p.acceptor_card().unwrap();
    assert_eq!(
        (card.state, card.token_generation),
        (PinAvailable, generation)
    );
    assert_eq!(p.submit(&session_id, &p.displayed_pin()).await, paired());
}

#[tokio::test]
async fn forged_receipt_fails_the_session_without_trusting_the_peer() {
    let p = pair(Options::default());
    let (session_id, _) = p.started().await;
    p.transport.tamper_ack.store(true, Ordering::SeqCst);
    assert_eq!(
        p.submit(&session_id, &p.displayed_pin()).await,
        PairingV3PinResult::Refused(PairingProofInvalid)
    );
    assert_eq!(p.initiator_state(&session_id), Failed);
    assert!(!p.initiator_io.exist_crypt_public_key(ACCEPTOR_ID).unwrap());
    assert_eq!(
        p.initiator.retry_commit(&session_id, &p.to).await,
        PairingV3PinResult::Refused(PairingInvalidState)
    );
}

#[tokio::test]
async fn refresh_after_the_acceptor_dropped_the_session_fails_it_locally() {
    let p = pair(Options::default());
    let (session_id, _) = p.started().await;
    let acceptor_session = p.acceptor_card().unwrap().session_id;
    assert!(p.acceptor.service.reject_session(&acceptor_session).await);

    // The rejected intent is consumed: resending it is refused, and the local session ends.
    assert_eq!(
        p.initiator.refresh_offer(&session_id, &p.to).await,
        PairingV3RefreshResult::Refused(PairingSessionConsumed)
    );
    assert_eq!(p.initiator_state(&session_id), Failed);
    assert_eq!(
        p.initiator.refresh_offer(&session_id, &p.to).await,
        PairingV3RefreshResult::Refused(PairingSessionNotFound)
    );
}
