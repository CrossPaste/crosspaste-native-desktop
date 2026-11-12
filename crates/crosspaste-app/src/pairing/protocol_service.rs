//! Port of Kotlin `PairingProtocolV3Service` (acceptor role; the initiator role follows) and
//! `PairingV3ServerResult`, which becomes `Result<T, PairingV3ErrorCode>`: `Err` carries the
//! wire error code exactly as the peer must see it.
//!
//! Every proof-stage rejection (wrong PIN, transcript, confirmation, or identity mismatch, and a
//! malformed share) collapses to `PairingProofInvalid` and spends the same budgets.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use crosspaste_core::app_info::AppInfo;
use crosspaste_core::dto::pairing_v3::{
    PairingCancelV3, PairingCommitAckV3, PairingCommitV3, PairingIntentV3, PairingOfferV3,
    PairingProofResponseV3, PairingProofV3, PairingV3ErrorCode,
};
use crosspaste_crypto::key_pair::decode_public_key;
use crosspaste_crypto::pairing::key_schedule::{
    acceptor_confirmation, commit_mac, constant_time_equals, derive_session_keys,
    identity_signature_payload, initiator_confirmation, receipt_mac,
};
use crosspaste_crypto::pairing::pin_generator::derive_pin;
use crosspaste_crypto::pairing::transcript_codec::{
    encode_intent_signature_payload, encode_offer_signature_payload, encode_pin_context,
    intent_hash, offer_hash, transcript_hash,
};
use crosspaste_crypto::pairing::{
    NONCE_SIZE, PAKE_SHARE_SIZE, PAKE_SHARE_UNCOMPRESSED_PREFIX, PIN_SECRET_SIZE, PROTOCOL_VERSION,
    PairingTranscript, PakeContext, PakeError, PakeRole, REQUEST_ID_SIZE, SESSION_ID_SIZE,
    Spake2PakeProvider, Spake2Session, key_fingerprint,
};
use crosspaste_crypto::random_bytes;
use crosspaste_crypto::signature::{sign_data, verify_data};
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use zeroize::Zeroizing;

use super::acceptance_window::{PairingAcceptanceWindow, ProofAttempt};
use super::rate_limiter::{PairingAttemptSource, PairingRateLimiter};
use super::receipt_cache::{Lookup, PairingReceiptCache, Record};
use super::session::PairingSession;
use super::session_state::PairingSessionState::{self, *};
use super::session_store::{
    NewGeneration, PairingBeginProofResult, PairingCompleteProofResult, PairingRotateResult,
    PairingSessionCreateResult, PairingSessionStore, PairingSessionTransitionResult,
};
use super::{
    Clock, DEFAULT_GENERATION_GRACE_MILLIS, DEFAULT_PIN_LIFETIME_MILLIS,
    DEFAULT_SESSION_TTL_MILLIS, lock,
};
use crate::secure::SecureStore;

use PairingV3ErrorCode::*;

/// Frozen as empty until the first capability negotiation ships.
const NEGOTIATED_CAPABILITIES: [String; 0] = [];
const MAX_SESSION_ID_COLLISION_RETRIES: u32 = 3;
const MAINTENANCE_INTERVAL: Duration = Duration::from_secs(1);
const TERMINAL_RETENTION_MILLIS: i64 = 5 * 60 * 1000;
const HASH_SIZE: usize = 32;
const MAC_SIZE: usize = 32;
const MAX_KEY_SIZE: usize = 256;
const MAX_SIGNATURE_SIZE: usize = 256;
/// Lengths in UTF-16 code units, as Kotlin's `String.length`.
const MAX_DISPLAY_NAME_LENGTH: usize = 128;
const MAX_APP_INSTANCE_ID_LENGTH: usize = 64;
const MAX_CIPHERSUITES: usize = 8;
const MAX_CIPHERSUITE_LENGTH: usize = 64;

/// Kotlin's `pinLifetime`, `generationGrace`, and `sessionTtl` constructor defaults.
#[derive(Debug, Clone, Copy)]
pub struct PairingV3Timings {
    pub pin_lifetime_millis: i64,
    pub generation_grace_millis: i64,
    pub session_ttl_millis: i64,
}

impl Default for PairingV3Timings {
    fn default() -> Self {
        Self {
            pin_lifetime_millis: DEFAULT_PIN_LIFETIME_MILLIS,
            generation_grace_millis: DEFAULT_GENERATION_GRACE_MILLIS,
            session_ttl_millis: DEFAULT_SESSION_TTL_MILLIS,
        }
    }
}

struct AcceptorRuntime {
    /// The exact signed offer of the current generation, replayed on intent retries. The lock
    /// also serializes generation publication (store rotation and offer replacement) against
    /// offer reads, so a retry never sees an offer older than the stored generation.
    current_offer: tokio::sync::Mutex<PairingOfferV3>,
    /// Wakes the rotation task early, e.g. when a failed proof killed the generation.
    rotation_nudge: Notify,
    rotation_task: Mutex<Option<JoinHandle<()>>>,
}

/// One prepared PIN generation (Kotlin `GenerationMaterial`); dropping it destroys it.
struct GenerationMaterial {
    pin: Zeroizing<String>,
    pake_session: Arc<Spake2Session>,
    local_pake_share: Vec<u8>,
    offer: PairingOfferV3,
    offer_hash: Vec<u8>,
    pin_expires_at: i64,
}

impl GenerationMaterial {
    fn into_new_generation(self) -> (NewGeneration, PairingOfferV3) {
        (
            NewGeneration {
                pin: self.pin,
                pin_expires_at: self.pin_expires_at,
                pake_session: self.pake_session,
                local_pake_share: self.local_pake_share,
                offer_hash: self.offer_hash,
            },
            self.offer,
        )
    }
}

pub struct PairingProtocolV3Service {
    app_info: AppInfo,
    pake_provider: Arc<Spake2PakeProvider>,
    receipt_cache: Arc<PairingReceiptCache>,
    rate_limiter: Arc<PairingRateLimiter>,
    secure_store: Arc<SecureStore>,
    session_store: Arc<PairingSessionStore>,
    acceptance_window: Arc<PairingAcceptanceWindow>,
    is_pairing_v3_enabled: Arc<dyn Fn() -> bool + Send + Sync>,
    timings: PairingV3Timings,
    now_epoch_millis: Clock,
    acceptor_runtimes: Mutex<HashMap<String, Arc<AcceptorRuntime>>>,
    maintenance_task: Mutex<Option<JoinHandle<()>>>,
}

impl PairingProtocolV3Service {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        app_info: AppInfo,
        pake_provider: Arc<Spake2PakeProvider>,
        receipt_cache: Arc<PairingReceiptCache>,
        rate_limiter: Arc<PairingRateLimiter>,
        secure_store: Arc<SecureStore>,
        session_store: Arc<PairingSessionStore>,
        acceptance_window: Arc<PairingAcceptanceWindow>,
        is_pairing_v3_enabled: Arc<dyn Fn() -> bool + Send + Sync>,
        timings: PairingV3Timings,
        now_epoch_millis: Clock,
    ) -> Self {
        Self {
            app_info,
            pake_provider,
            receipt_cache,
            rate_limiter,
            secure_store,
            session_store,
            acceptance_window,
            is_pairing_v3_enabled,
            timings,
            now_epoch_millis,
            acceptor_runtimes: Mutex::default(),
            maintenance_task: Mutex::default(),
        }
    }

    pub fn acceptance_window(&self) -> &Arc<PairingAcceptanceWindow> {
        &self.acceptance_window
    }

    pub fn session_store(&self) -> &Arc<PairingSessionStore> {
        &self.session_store
    }

    /// Downgrade guard: legacy trust is refused while either v3 role is active for the peer.
    pub fn has_active_session(&self, app_instance_id: &str) -> bool {
        self.session_store
            .active_sessions()
            .iter()
            .any(|session| session.peer_app_instance_id == app_instance_id)
    }

    // Acceptor role

    pub async fn handle_intent(
        self: &Arc<Self>,
        intent: &PairingIntentV3,
        caller_app_instance_id: &str,
        remote_address: Option<&str>,
    ) -> Result<PairingOfferV3, PairingV3ErrorCode> {
        if !(self.is_pairing_v3_enabled)() || intent.protocol_version != PROTOCOL_VERSION {
            return Err(PairingVersionUnsupported);
        }
        if !self.acceptance_window.is_open() {
            return Err(PairingDisabled);
        }
        self.validate_intent_shape(intent, caller_app_instance_id)?;
        if !intent
            .supported_ciphersuites
            .iter()
            .any(|suite| suite == self.pake_provider.ciphersuite())
        {
            return Err(PairingCiphersuiteUnsupported);
        }
        let initiator_sign_key = decode_public_key(&intent.initiator_sign_public_key)
            .map_err(|_| PairingIdentityInvalid)?;
        decode_public_key(&intent.initiator_crypt_public_key)
            .map_err(|_| PairingIdentityInvalid)?;
        if !verify_data(
            &initiator_sign_key,
            &intent.signature,
            &encode_intent_signature_payload(intent),
        ) {
            return Err(PairingIdentityInvalid);
        }
        let fingerprint = key_fingerprint::of(&intent.initiator_sign_public_key);
        let intent_hash = intent_hash(intent);
        if let Some(duplicate) = self.session_store.find_active_acceptor_session_for_intent(
            &fingerprint,
            &hex(&intent.request_id),
            &intent_hash,
        ) && let Some(runtime) = self.runtime(&duplicate.session_id)
        {
            return Ok(runtime.current_offer.lock().await.clone());
        }
        let source = PairingAttemptSource {
            peer_key_fingerprint: Some(fingerprint.clone()),
            peer_app_instance_id: Some(intent.initiator_app_instance_id.clone()),
            remote_address: remote_address.map(Into::into),
        };
        if !self.rate_limiter.try_acquire(&source) {
            return Err(PairingRateLimited);
        }
        self.create_acceptor_session(intent, &intent_hash, fingerprint)
            .await
    }

    async fn create_acceptor_session(
        self: &Arc<Self>,
        intent: &PairingIntentV3,
        intent_hash: &[u8; 32],
        fingerprint: String,
    ) -> Result<PairingOfferV3, PairingV3ErrorCode> {
        let mut replaced_peer_session = false;
        let mut session_id_collisions = 0;
        loop {
            let session_id_bytes = random_bytes(SESSION_ID_SIZE);
            let session_id = hex(&session_id_bytes);
            let acceptor_nonce = random_bytes(NONCE_SIZE);
            let material = self
                .prepare_generation(
                    &session_id_bytes,
                    1,
                    &intent.initiator_app_instance_id,
                    &intent.initiator_sign_public_key,
                    &intent.initiator_crypt_public_key,
                    intent_hash,
                    &acceptor_nonce,
                )
                .map_err(|_| PairingInvalidState)?;
            let now = (self.now_epoch_millis)();
            let session = PairingSession {
                session_id: session_id.clone(),
                session_id_bytes,
                role: PakeRole::Acceptor,
                request_id: hex(&intent.request_id),
                peer_app_instance_id: intent.initiator_app_instance_id.clone(),
                peer_display_name: intent.initiator_display_name.clone(),
                peer_sign_public_key: intent.initiator_sign_public_key.clone(),
                peer_crypt_public_key: intent.initiator_crypt_public_key.clone(),
                peer_key_fingerprint: fingerprint.clone(),
                local_nonce: acceptor_nonce,
                peer_nonce: intent.initiator_nonce.clone(),
                selected_ciphersuite: self.pake_provider.ciphersuite().to_owned(),
                negotiated_capabilities: NEGOTIATED_CAPABILITIES.to_vec(),
                intent_hash: Some(intent_hash.to_vec()),
                offer_hash: Some(material.offer_hash.clone()),
                local_pake_share: Some(material.local_pake_share.clone()),
                peer_pake_share: None,
                token_generation: 1,
                pin: Some(material.pin.clone()),
                pin_expires_at: material.pin_expires_at,
                generation_frozen_until: 0,
                proof_attempts: 0,
                pake_session: Some(material.pake_session.clone()),
                session_keys: None,
                transcript_hash: None,
                state: PinAvailable,
                created_at: now,
                expires_at: now + self.timings.session_ttl_millis,
            };
            match self.session_store.create(session) {
                PairingSessionCreateResult::Created(_) => {
                    let offer = material.offer.clone();
                    self.start_acceptor_runtime(&session_id, material.offer);
                    self.ensure_maintenance();
                    tracing::info!(
                        "pairing v3 session created session={} peerKey={}",
                        short_id(&session_id),
                        key_fingerprint::display(&fingerprint)
                    );
                    return Ok(offer);
                }
                PairingSessionCreateResult::Duplicate(existing) => {
                    return match self.runtime(&existing.session_id) {
                        Some(runtime) => Ok(runtime.current_offer.lock().await.clone()),
                        None => Err(PairingInvalidState),
                    };
                }
                PairingSessionCreateResult::PeerAlreadyActive(existing) => {
                    if replaced_peer_session {
                        return Err(PairingInvalidState);
                    }
                    // A fresh intent signed by the same key means the peer restarted its
                    // attempt: the old session can never complete, so it is replaced.
                    tracing::info!(
                        "pairing v3 replacing stale session={}",
                        short_id(&existing.session_id)
                    );
                    self.session_store.cancel(&existing.session_id).await;
                    self.cleanup_runtime(&existing.session_id);
                    replaced_peer_session = true;
                }
                PairingSessionCreateResult::IdentityConflict(_) => {
                    return Err(PairingIdentityInvalid);
                }
                PairingSessionCreateResult::IntentConsumed => return Err(PairingSessionConsumed),
                PairingSessionCreateResult::SessionIdCollision => {
                    session_id_collisions += 1;
                    if session_id_collisions >= MAX_SESSION_ID_COLLISION_RETRIES {
                        return Err(PairingInvalidState);
                    }
                }
                PairingSessionCreateResult::CapacityExceeded => {
                    return Err(PairingCapacityExceeded);
                }
            }
        }
    }

    pub async fn handle_proof(
        &self,
        proof: &PairingProofV3,
        caller_app_instance_id: &str,
        remote_address: Option<&str>,
    ) -> Result<PairingProofResponseV3, PairingV3ErrorCode> {
        validate_proof_shape(proof)?;
        let session_id = hex(&proof.session_id);
        let session = self
            .session_store
            .get(&session_id)
            .filter(|s| {
                s.role == PakeRole::Acceptor && s.peer_app_instance_id == caller_app_instance_id
            })
            .ok_or(PairingSessionNotFound)?;
        let source = PairingAttemptSource {
            peer_key_fingerprint: Some(session.peer_key_fingerprint.clone()),
            peer_app_instance_id: Some(session.peer_app_instance_id.clone()),
            remote_address: remote_address.map(Into::into),
        };
        if !self.rate_limiter.try_acquire(&source) {
            return Err(PairingRateLimited);
        }
        let Some(proof_attempt) = self.acceptance_window.try_begin_proof_attempt() else {
            return Err(if self.acceptance_window.is_locked() {
                PairingDisabled
            } else {
                PairingRateLimited
            });
        };
        // From here on, dropping `proof_attempt` releases it; `proof_failure` spends it.
        let negotiating = match self
            .session_store
            .begin_proof(
                &session_id,
                proof.token_generation,
                self.timings.generation_grace_millis,
            )
            .await
        {
            PairingBeginProofResult::Proceed(session) => session,
            PairingBeginProofResult::WrongGeneration
            | PairingBeginProofResult::PinExpired
            | PairingBeginProofResult::AttemptsExhausted
            | PairingBeginProofResult::GenerationNotReady => return Err(PairingPinExpired),
            PairingBeginProofResult::InvalidState(state) => return Err(state_refusal_code(state)),
            PairingBeginProofResult::NotFound => return Err(PairingSessionNotFound),
        };
        let (Some(pake_session), Some(acceptor_share)) = (
            negotiating.pake_session.clone(),
            negotiating.local_pake_share.clone(),
        ) else {
            return Err(self.proof_failure(&session_id, proof_attempt).await);
        };
        let Ok(shared_secret) = pake_session.derive_shared_secret(&proof.initiator_pake_share)
        else {
            return Err(self.proof_failure(&session_id, proof_attempt).await);
        };
        let hash = transcript_hash(&self.build_transcript(
            &negotiating,
            &proof.initiator_pake_share,
            &acceptor_share,
        ));
        if hash.as_slice() != proof.transcript_hash {
            return Err(self.proof_failure(&session_id, proof_attempt).await);
        }
        let keys = derive_session_keys(&hash, shared_secret.as_slice());
        drop(shared_secret);
        let confirmation_valid = constant_time_equals(
            &initiator_confirmation(&keys, &hash),
            &proof.initiator_key_confirmation,
        );
        let identity_valid = confirmation_valid
            && decode_public_key(&negotiating.peer_sign_public_key).is_ok_and(|key| {
                verify_data(
                    &key,
                    &proof.initiator_identity_signature,
                    &identity_signature_payload(PakeRole::Initiator, &hash),
                )
            });
        if !identity_valid {
            return Err(self.proof_failure(&session_id, proof_attempt).await);
        }
        let response = PairingProofResponseV3 {
            session_id: proof.session_id.clone(),
            transcript_hash: hash.to_vec(),
            acceptor_key_confirmation: acceptor_confirmation(&keys, &hash).to_vec(),
            acceptor_identity_signature: sign_data(
                &self.secure_store.secure_key_pair().sign.secret,
                &identity_signature_payload(PakeRole::Acceptor, &hash),
            ),
        };
        match self
            .session_store
            .complete_proof(
                &session_id,
                proof.token_generation,
                hash.to_vec(),
                keys,
                proof.initiator_pake_share.clone(),
            )
            .await
        {
            PairingCompleteProofResult::Confirmed(_) => {}
            PairingCompleteProofResult::WrongGeneration
            | PairingCompleteProofResult::DeadlineExceeded => return Err(PairingPinExpired),
            PairingCompleteProofResult::InvalidState(state) => {
                return Err(state_refusal_code(state));
            }
            PairingCompleteProofResult::NotFound => return Err(PairingSessionNotFound),
        }
        drop(proof_attempt);
        tracing::info!(
            "pairing v3 proof accepted session={}",
            short_id(&session_id)
        );
        Ok(response)
    }

    pub async fn handle_commit(
        &self,
        commit: &PairingCommitV3,
        caller_app_instance_id: &str,
    ) -> Result<PairingCommitAckV3, PairingV3ErrorCode> {
        validate_commit_shape(commit)?;
        let session_id = hex(&commit.session_id);
        let commit_mac_hex = hex(&commit.commit_mac);
        let Some(session) = self.session_store.get(&session_id) else {
            // The card may be pruned already; the receipt cache still resolves retries, but
            // only for the peer that earned the receipt.
            return match self.receipt_cache.lookup(
                &session_id,
                caller_app_instance_id,
                &commit_mac_hex,
            ) {
                Lookup::Hit(ack) => Ok(ack),
                Lookup::Conflict => Err(PairingSessionConsumed),
                Lookup::Miss => Err(PairingSessionNotFound),
            };
        };
        if session.role != PakeRole::Acceptor
            || session.peer_app_instance_id != caller_app_instance_id
        {
            return Err(PairingSessionNotFound);
        }
        match session.state {
            Trusted => match self.receipt_cache.lookup(
                &session_id,
                caller_app_instance_id,
                &commit_mac_hex,
            ) {
                Lookup::Hit(ack) => Ok(ack),
                _ => Err(PairingSessionConsumed),
            },
            PeerConfirmed | Committing => {
                self.accept_commit(&session, commit, &session_id, &commit_mac_hex)
                    .await
            }
            state => Err(state_refusal_code(state)),
        }
    }

    async fn accept_commit(
        &self,
        session: &PairingSession,
        commit: &PairingCommitV3,
        session_id: &str,
        commit_mac_hex: &str,
    ) -> Result<PairingCommitAckV3, PairingV3ErrorCode> {
        let (Some(keys), Some(transcript_hash)) = (&session.session_keys, &session.transcript_hash)
        else {
            return Err(PairingInvalidState);
        };
        if *transcript_hash != commit.transcript_hash
            || !constant_time_equals(&commit_mac(keys, transcript_hash), &commit.commit_mac)
        {
            return Err(PairingProofInvalid);
        }
        if session.state == PeerConfirmed {
            match self.session_store.begin_commit(session_id).await {
                PairingSessionTransitionResult::Success(_)
                | PairingSessionTransitionResult::InvalidState(Committing) => {}
                _ => return Err(PairingInvalidState),
            }
        }
        let ack = PairingCommitAckV3 {
            session_id: commit.session_id.clone(),
            transcript_hash: transcript_hash.clone(),
            receipt_mac: receipt_mac(keys, transcript_hash).to_vec(),
        };
        let peer = session.peer_app_instance_id.as_str();
        let mut canonical_ack = None;
        let mut persistence_failed = false;
        let completed = self
            .session_store
            .complete_trust(session_id, async |_| {
                match self.receipt_cache.lookup(session_id, peer, commit_mac_hex) {
                    Lookup::Hit(cached) => {
                        canonical_ack = Some(cached);
                        true
                    }
                    Lookup::Conflict => false,
                    Lookup::Miss => {
                        if let Err(e) = self
                            .secure_store
                            .save_crypt_public_key(peer, &session.peer_crypt_public_key)
                        {
                            tracing::error!(
                                "pairing v3 key persistence failed session={}: {e}",
                                short_id(session_id)
                            );
                            persistence_failed = true;
                            return false;
                        }
                        match self.receipt_cache.record_or_lookup(
                            session_id,
                            peer,
                            commit_mac_hex,
                            &ack,
                        ) {
                            Record::Inserted(recorded) | Record::Hit(recorded) => {
                                canonical_ack = Some(recorded);
                                true
                            }
                            Record::Conflict => false,
                        }
                    }
                }
            })
            .await;
        if persistence_failed {
            return Err(PairingInvalidState);
        }
        if let PairingSessionTransitionResult::Success(_) = completed {
            self.cleanup_runtime(session_id);
            tracing::info!(
                "pairing v3 session completed session={}",
                short_id(session_id)
            );
            return Ok(canonical_ack.expect("a successful trust guard records the receipt"));
        }
        // Concurrent byte-identical commits wait for the first finalization and then resolve to
        // its original receipt.
        match self.receipt_cache.lookup(session_id, peer, commit_mac_hex) {
            Lookup::Hit(cached) => return Ok(cached),
            Lookup::Conflict => return Err(PairingSessionConsumed),
            Lookup::Miss => {}
        }
        Err(match self.session_store.get(session_id).map(|s| s.state) {
            Some(Trusted) => PairingSessionConsumed,
            Some(state) => state_refusal_code(state),
            None => PairingInvalidState,
        })
    }

    /// Advisory and idempotent: only the calling peer's own active session is cancelled.
    pub async fn handle_cancel(
        &self,
        cancel: &PairingCancelV3,
        caller_app_instance_id: &str,
    ) -> Result<(), PairingV3ErrorCode> {
        if cancel.session_id.len() != SESSION_ID_SIZE {
            return Err(PairingSessionNotFound);
        }
        let session_id = hex(&cancel.session_id);
        let is_callers_active_session = self
            .session_store
            .get(&session_id)
            .is_some_and(|s| s.peer_app_instance_id == caller_app_instance_id && s.is_active());
        // Gate on the atomic transition, not the read above: the session may reach a terminal
        // state in between, and that path already cleaned up.
        if is_callers_active_session
            && let PairingSessionTransitionResult::Success(_) =
                self.session_store.cancel(&session_id).await
        {
            self.cleanup_runtime(&session_id);
            tracing::info!(
                "pairing v3 session cancelled by peer session={}",
                short_id(&session_id)
            );
        }
        Ok(())
    }

    /// Local reject; wins over any session that has not entered trust finalization.
    pub async fn reject_session(&self, session_id: &str) -> bool {
        let rejected = matches!(
            self.session_store.reject(session_id).await,
            PairingSessionTransitionResult::Success(_)
        );
        if rejected {
            self.cleanup_runtime(session_id);
        }
        rejected
    }

    /// Removes a terminal session card (UI dismiss).
    pub fn dismiss_session(&self, session_id: &str) -> bool {
        self.session_store.remove_terminal(session_id)
    }

    // Shared internals

    #[allow(clippy::too_many_arguments)]
    fn prepare_generation(
        &self,
        session_id_bytes: &[u8],
        token_generation: i64,
        initiator_app_instance_id: &str,
        initiator_sign_public_key: &[u8],
        initiator_crypt_public_key: &[u8],
        intent_hash: &[u8],
        acceptor_nonce: &[u8],
    ) -> Result<GenerationMaterial, PakeError> {
        let key_pair = self.secure_store.secure_key_pair();
        let own_sign_public_key = key_pair.sign_public_key_bytes();
        let own_crypt_public_key = key_pair.crypt_public_key_bytes();
        let pin_context = encode_pin_context(
            session_id_bytes,
            token_generation,
            &self.app_info.app_instance_id,
            initiator_app_instance_id,
            &own_sign_public_key,
            &own_crypt_public_key,
            initiator_sign_public_key,
            initiator_crypt_public_key,
        );
        let pin_secret = Zeroizing::new(random_bytes(PIN_SECRET_SIZE));
        let pin = derive_pin(&pin_secret, &pin_context);
        let context = PakeContext::new(
            session_id_bytes,
            initiator_app_instance_id.to_owned(),
            self.app_info.app_instance_id.clone(),
            pin_context,
        )?;
        let pake_session = self
            .pake_provider
            .create_session(PakeRole::Acceptor, &pin, &context)?;
        let local_pake_share = pake_session.local_share().to_vec();
        let pin_expires_at = (self.now_epoch_millis)() + self.timings.pin_lifetime_millis;
        let mut offer = PairingOfferV3 {
            protocol_version: PROTOCOL_VERSION,
            selected_ciphersuite: self.pake_provider.ciphersuite().to_owned(),
            session_id: session_id_bytes.to_vec(),
            request_hash: intent_hash.to_vec(),
            token_generation,
            pin_expires_at,
            initiator_app_instance_id: initiator_app_instance_id.to_owned(),
            acceptor_app_instance_id: self.app_info.app_instance_id.clone(),
            acceptor_sign_public_key: own_sign_public_key,
            acceptor_crypt_public_key: own_crypt_public_key,
            acceptor_nonce: acceptor_nonce.to_vec(),
            acceptor_pake_share: local_pake_share.clone(),
            signature: Vec::new(),
        };
        offer.signature = sign_data(
            &key_pair.sign.secret,
            &encode_offer_signature_payload(&offer),
        );
        Ok(GenerationMaterial {
            pin,
            pake_session: Arc::new(pake_session),
            local_pake_share,
            offer_hash: offer_hash(&offer).to_vec(),
            offer,
            pin_expires_at,
        })
    }

    fn runtime(&self, session_id: &str) -> Option<Arc<AcceptorRuntime>> {
        lock(&self.acceptor_runtimes).get(session_id).cloned()
    }

    fn start_acceptor_runtime(self: &Arc<Self>, session_id: &str, offer: PairingOfferV3) {
        let runtime = Arc::new(AcceptorRuntime {
            current_offer: tokio::sync::Mutex::new(offer),
            rotation_nudge: Notify::new(),
            rotation_task: Mutex::default(),
        });
        lock(&self.acceptor_runtimes).insert(session_id.to_owned(), runtime.clone());
        let task = tokio::spawn(rotation_loop(Arc::downgrade(self), session_id.to_owned()));
        *lock(&runtime.rotation_task) = Some(task);
    }

    /// One rotation step. `None` ends the loop.
    async fn rotate_once(&self, session_id: &str) -> Option<RotationStep> {
        let session = self.session_store.get(session_id)?;
        if !matches!(session.state, PinAvailable | PakeNegotiating) {
            return None;
        }
        let runtime = self.runtime(session_id)?;
        let now = (self.now_epoch_millis)();
        let due_at = session.pin_expires_at.max(session.generation_frozen_until);
        if now < due_at {
            let wait = Duration::from_millis((due_at - now) as u64);
            return Some(RotationStep::Wait(wait, runtime));
        }
        let material = self
            .prepare_generation(
                &session.session_id_bytes,
                session.token_generation + 1,
                &session.peer_app_instance_id,
                &session.peer_sign_public_key,
                &session.peer_crypt_public_key,
                session.intent_hash.as_deref()?,
                &session.local_nonce,
            )
            .ok()?;
        let (generation, offer) = material.into_new_generation();
        // Store rotation and offer replacement publish atomically with respect to retries.
        let mut current_offer = runtime.current_offer.lock().await;
        match self
            .session_store
            .rotate_generation(session_id, session.token_generation, generation)
            .await
        {
            PairingRotateResult::Rotated(rotated) => {
                *current_offer = offer;
                tracing::info!(
                    "pairing v3 generation rotated session={} generation={}",
                    short_id(session_id),
                    rotated.token_generation
                );
                Some(RotationStep::Again)
            }
            PairingRotateResult::Frozen | PairingRotateResult::StaleGeneration => {
                Some(RotationStep::Again)
            }
            PairingRotateResult::InvalidState(_) | PairingRotateResult::NotFound => None,
        }
    }

    fn ensure_maintenance(self: &Arc<Self>) {
        let mut task = lock(&self.maintenance_task);
        if task.as_ref().is_some_and(|t| !t.is_finished()) {
            return;
        }
        *task = Some(tokio::spawn(maintenance_loop(Arc::downgrade(self))));
    }

    /// One maintenance pass. Returns false when the loop should stop.
    async fn maintain_once(&self) -> bool {
        for expired in self.session_store.expire_due_sessions().await {
            self.cleanup_runtime(&expired.session_id);
        }
        self.session_store.prune_terminal(TERMINAL_RETENTION_MILLIS);
        // Stop only under the lock, re-checking emptiness: a session created after an
        // unlocked check saw this task as running and did not start a new one.
        let mut task = lock(&self.maintenance_task);
        if self.session_store.is_empty() {
            *task = None;
            return false;
        }
        true
    }

    fn cleanup_runtime(&self, session_id: &str) {
        let runtime = lock(&self.acceptor_runtimes).remove(session_id);
        if let Some(task) = runtime.and_then(|r| lock(&r.rotation_task).take()) {
            task.abort();
        }
    }

    /// The single funnel for every acceptor-side proof rejection. Each spends the same budgets:
    /// the per-generation attempt (via `record_proof_failure`) and the window-wide failure
    /// budget, so no rejection path is an extra, unbudgeted guess.
    async fn proof_failure(
        &self,
        session_id: &str,
        proof_attempt: ProofAttempt<'_>,
    ) -> PairingV3ErrorCode {
        self.session_store.record_proof_failure(session_id).await;
        if proof_attempt.record_failure() {
            tracing::warn!(
                "pairing v3 acceptance window locked after too many proof failures; \
                 a local Add Device gesture is required to resume"
            );
        }
        // The failed proof invalidated the generation: rotate a fresh PIN right away.
        if let Some(runtime) = self.runtime(session_id) {
            runtime.rotation_nudge.notify_one();
        }
        tracing::info!(
            "pairing v3 proof rejected session={} reason=proof_invalid",
            short_id(session_id)
        );
        PairingProofInvalid
    }

    fn build_transcript(
        &self,
        session: &PairingSession,
        initiator_pake_share: &[u8],
        acceptor_pake_share: &[u8],
    ) -> PairingTranscript {
        let key_pair = self.secure_store.secure_key_pair();
        let own = (
            self.app_info.app_instance_id.clone(),
            session.local_nonce.clone(),
            key_pair.sign_public_key_bytes(),
            key_pair.crypt_public_key_bytes(),
        );
        let peer = (
            session.peer_app_instance_id.clone(),
            session.peer_nonce.clone(),
            session.peer_sign_public_key.clone(),
            session.peer_crypt_public_key.clone(),
        );
        let (initiator, acceptor) = match session.role {
            PakeRole::Acceptor => (peer, own),
            PakeRole::Initiator => (own, peer),
        };
        PairingTranscript {
            protocol_version: PROTOCOL_VERSION,
            selected_ciphersuite: session.selected_ciphersuite.clone(),
            session_id: session.session_id_bytes.clone(),
            token_generation: session.token_generation,
            initiator_app_instance_id: initiator.0,
            acceptor_app_instance_id: acceptor.0,
            initiator_nonce: initiator.1,
            acceptor_nonce: acceptor.1,
            initiator_sign_public_key: initiator.2,
            initiator_crypt_public_key: initiator.3,
            acceptor_sign_public_key: acceptor.2,
            acceptor_crypt_public_key: acceptor.3,
            initiator_pake_share: initiator_pake_share.to_vec(),
            acceptor_pake_share: acceptor_pake_share.to_vec(),
            intent_hash: session
                .intent_hash
                .clone()
                .expect("session without intent hash"),
            offer_hash: session
                .offer_hash
                .clone()
                .expect("session without offer hash"),
            negotiated_capabilities: session.negotiated_capabilities.clone(),
        }
    }

    fn validate_intent_shape(
        &self,
        intent: &PairingIntentV3,
        caller_app_instance_id: &str,
    ) -> Result<(), PairingV3ErrorCode> {
        let initiator_id_len = utf16_len(&intent.initiator_app_instance_id);
        let identity_invalid = intent.target_app_instance_id != self.app_info.app_instance_id
            || intent.initiator_app_instance_id != caller_app_instance_id
            || initiator_id_len == 0
            || initiator_id_len > MAX_APP_INSTANCE_ID_LENGTH
            || intent.initiator_app_instance_id == self.app_info.app_instance_id
            || intent.request_id.len() != REQUEST_ID_SIZE
            || intent.initiator_nonce.len() != NONCE_SIZE
            || utf16_len(&intent.initiator_display_name) > MAX_DISPLAY_NAME_LENGTH
            || !(1..=MAX_KEY_SIZE).contains(&intent.initiator_sign_public_key.len())
            || !(1..=MAX_KEY_SIZE).contains(&intent.initiator_crypt_public_key.len())
            || !(1..=MAX_SIGNATURE_SIZE).contains(&intent.signature.len());
        if identity_invalid {
            return Err(PairingIdentityInvalid);
        }
        if intent.supported_ciphersuites.is_empty()
            || intent.supported_ciphersuites.len() > MAX_CIPHERSUITES
            || intent
                .supported_ciphersuites
                .iter()
                .any(|suite| utf16_len(suite) > MAX_CIPHERSUITE_LENGTH)
        {
            return Err(PairingCiphersuiteUnsupported);
        }
        Ok(())
    }
}

/// Runs until the session leaves the PIN states, its runtime is cleaned up (which aborts this
/// task), or the service is dropped.
impl Drop for PairingProtocolV3Service {
    /// Background tasks hold only `Weak` references; abort them so none outlives the service.
    fn drop(&mut self) {
        for runtime in lock(&self.acceptor_runtimes).values() {
            if let Some(task) = lock(&runtime.rotation_task).take() {
                task.abort();
            }
        }
        if let Some(task) = lock(&self.maintenance_task).take() {
            task.abort();
        }
    }
}

async fn rotation_loop(service: Weak<PairingProtocolV3Service>, session_id: String) {
    loop {
        let Some(strong) = service.upgrade() else {
            return;
        };
        let step = strong.rotate_once(&session_id).await;
        // Wait without keeping the service alive.
        drop(strong);
        match step {
            None => return,
            Some(RotationStep::Again) => {}
            Some(RotationStep::Wait(wait, runtime)) => {
                tokio::select! {
                    () = tokio::time::sleep(wait) => {}
                    () = runtime.rotation_nudge.notified() => {}
                }
            }
        }
    }
}

enum RotationStep {
    /// Re-check at once.
    Again,
    /// Sleep until the PIN is due, or until a failed proof nudges the runtime.
    Wait(Duration, Arc<AcceptorRuntime>),
}

async fn maintenance_loop(service: Weak<PairingProtocolV3Service>) {
    loop {
        tokio::time::sleep(MAINTENANCE_INTERVAL).await;
        let Some(service) = service.upgrade() else {
            return;
        };
        if !service.maintain_once().await {
            return;
        }
    }
}

fn validate_proof_shape(proof: &PairingProofV3) -> Result<(), PairingV3ErrorCode> {
    if proof.session_id.len() != SESSION_ID_SIZE {
        return Err(PairingSessionNotFound);
    }
    if proof.token_generation < 1 {
        return Err(PairingPinExpired);
    }
    if !is_canonical_pake_share(&proof.initiator_pake_share)
        || proof.transcript_hash.len() != HASH_SIZE
        || proof.initiator_key_confirmation.len() != MAC_SIZE
        || !(1..=MAX_SIGNATURE_SIZE).contains(&proof.initiator_identity_signature.len())
    {
        return Err(PairingProofInvalid);
    }
    Ok(())
}

fn validate_commit_shape(commit: &PairingCommitV3) -> Result<(), PairingV3ErrorCode> {
    if commit.session_id.len() != SESSION_ID_SIZE {
        return Err(PairingSessionNotFound);
    }
    if commit.transcript_hash.len() != HASH_SIZE || commit.commit_mac.len() != MAC_SIZE {
        return Err(PairingProofInvalid);
    }
    Ok(())
}

fn is_canonical_pake_share(share: &[u8]) -> bool {
    share.len() == PAKE_SHARE_SIZE && share[0] == PAKE_SHARE_UNCOMPRESSED_PREFIX
}

fn state_refusal_code(state: PairingSessionState) -> PairingV3ErrorCode {
    match state {
        Rejected => PairingRejected,
        Cancelled => PairingCancelled,
        Expired => PairingSessionExpired,
        Trusted | Failed => PairingSessionConsumed,
        _ => PairingInvalidState,
    }
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn short_id(session_id: &str) -> &str {
    session_id.get(..8).unwrap_or(session_id)
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use crosspaste_crypto::SecureKeyPair;
    use crosspaste_crypto::pairing::PairingV3InitiatorEngine;

    use super::*;
    use crate::pairing::acceptance_window::WindowOpenSource;
    use crate::pairing::rate_limiter::{DEFAULT_MAX_GLOBAL, DEFAULT_WINDOW_MILLIS};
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
        let clock = system_clock();
        let secure_io = Arc::new(MemorySecureIo::default());
        let window = Arc::new(PairingAcceptanceWindow::new(
            options.max_proof_failures,
            clock.clone(),
        ));
        window.open(WindowOpenSource::Local, 60_000);
        let enabled = options.v3_enabled;
        let service = Arc::new(PairingProtocolV3Service::new(
            AppInfo {
                app_instance_id: ACCEPTOR_ID.into(),
                app_version: "1.0.0".into(),
                app_revision: "Unknown".into(),
                user_name: "Acceptor".into(),
                pairing_version: Some(3),
            },
            Arc::new(Spake2PakeProvider::new()),
            Arc::new(PairingReceiptCache::with_defaults(clock.clone())),
            Arc::new(PairingRateLimiter::new(
                options.max_attempts_per_key,
                DEFAULT_MAX_GLOBAL,
                DEFAULT_WINDOW_MILLIS,
                clock.clone(),
            )),
            Arc::new(SecureStore::new(
                Arc::new(SecureKeyPair::generate()),
                secure_io.clone(),
            )),
            Arc::new(PairingSessionStore::with_defaults(clock.clone())),
            window,
            Arc::new(move || enabled),
            options.timings,
            clock,
        ));
        Harness { service, secure_io }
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
        async fn intent(
            &self,
            intent: &PairingIntentV3,
        ) -> Result<PairingOfferV3, PairingV3ErrorCode> {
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
}
