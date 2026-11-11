//! Pairing protocol v3 messages (see the desktop repo's `ai/docs/PAIRING_PROTOCOL_V3.md`).
//! Byte fields are Base64. Signatures and MACs are computed over the v3 canonical codec,
//! not over this JSON.

use serde::{Deserialize, Serialize};

use crate::codec::base64_bytes;

/// First message, initiator to acceptor. The signature proves possession of the sign key
/// but does not make it trusted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingIntentV3 {
    pub protocol_version: i32,
    #[serde(with = "base64_bytes")]
    pub request_id: Vec<u8>,
    pub initiator_app_instance_id: String,
    pub target_app_instance_id: String,
    pub initiator_display_name: String,
    #[serde(with = "base64_bytes")]
    pub initiator_sign_public_key: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub initiator_crypt_public_key: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub initiator_nonce: Vec<u8>,
    pub supported_ciphersuites: Vec<String>,
    #[serde(with = "base64_bytes")]
    pub signature: Vec<u8>,
}

/// Acceptor reply; the PIN is displayed locally and never sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingOfferV3 {
    pub protocol_version: i32,
    pub selected_ciphersuite: String,
    #[serde(with = "base64_bytes")]
    pub session_id: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub request_hash: Vec<u8>,
    pub token_generation: i64,
    pub pin_expires_at: i64,
    pub initiator_app_instance_id: String,
    pub acceptor_app_instance_id: String,
    #[serde(with = "base64_bytes")]
    pub acceptor_sign_public_key: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub acceptor_crypt_public_key: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub acceptor_nonce: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub acceptor_pake_share: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub signature: Vec<u8>,
}

/// Initiator proof after the user typed the PIN (the PIN is only the PAKE password).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingProofV3 {
    #[serde(with = "base64_bytes")]
    pub session_id: Vec<u8>,
    pub token_generation: i64,
    #[serde(with = "base64_bytes")]
    pub initiator_pake_share: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub transcript_hash: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub initiator_key_confirmation: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub initiator_identity_signature: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingProofResponseV3 {
    #[serde(with = "base64_bytes")]
    pub session_id: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub transcript_hash: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub acceptor_key_confirmation: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub acceptor_identity_signature: Vec<u8>,
}

/// Explicit initiator commit; lets the acceptor persist the initiator's key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingCommitV3 {
    #[serde(with = "base64_bytes")]
    pub session_id: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub transcript_hash: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub commit_mac: Vec<u8>,
}

/// Acceptor receipt; the initiator persists the acceptor's key only after verifying it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingCommitAckV3 {
    #[serde(with = "base64_bytes")]
    pub session_id: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub transcript_hash: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub receipt_mac: Vec<u8>,
}

/// Advisory cancel of one session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingCancelV3 {
    #[serde(with = "base64_bytes")]
    pub session_id: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingErrorV3 {
    pub code: PairingV3ErrorCode,
}

/// Error codes never reveal how close a PIN guess was or which sub-proof failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PairingV3ErrorCode {
    PairingDisabled,
    PairingVersionUnsupported,
    PairingCiphersuiteUnsupported,
    PairingCapacityExceeded,
    PairingRateLimited,
    PairingSessionNotFound,
    PairingSessionExpired,
    PairingSessionConsumed,
    PairingPinExpired,
    PairingProofInvalid,
    PairingTranscriptMismatch,
    PairingIdentityInvalid,
    PairingInvalidState,
    PairingRejected,
    PairingCancelled,
}
