//! Legacy (v1/v2) key exchange, pairing and trust messages. Byte fields are Base64.

use serde::{Deserialize, Serialize};

use crate::codec::base64_bytes;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyExchangeRequest {
    #[serde(with = "base64_bytes")]
    pub sign_public_key: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub crypt_public_key: Vec<u8>,
    pub timestamp: i64,
    #[serde(with = "base64_bytes")]
    pub signature: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyExchangeResponse {
    #[serde(with = "base64_bytes")]
    pub sign_public_key: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub crypt_public_key: Vec<u8>,
    pub timestamp: i64,
    #[serde(with = "base64_bytes")]
    pub signature: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingRequest {
    #[serde(with = "base64_bytes")]
    pub sign_public_key: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub crypt_public_key: Vec<u8>,
    pub token: i32,
    pub timestamp: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingResponse {
    #[serde(with = "base64_bytes")]
    pub sign_public_key: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub crypt_public_key: Vec<u8>,
    pub timestamp: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrustRequest {
    pub pairing_request: PairingRequest,
    #[serde(with = "base64_bytes")]
    pub signature: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrustResponse {
    pub pairing_response: PairingResponse,
    #[serde(with = "base64_bytes")]
    pub signature: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrustConfirmRequest {
    pub timestamp: i64,
    #[serde(with = "base64_bytes")]
    pub signature: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrustConfirmResponse {
    pub timestamp: i64,
    #[serde(with = "base64_bytes")]
    pub signature: Vec<u8>,
}
