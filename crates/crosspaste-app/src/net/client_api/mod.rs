//! Port of Kotlin `ClientApiResult` and its `request`/`safeApiCall` helpers. Kotlin's
//! `SuccessResult` becomes `Ok(T)`; every other result is a [`ClientApiError`].
//!
//! Kotlin classifies exceptions through the platform `ExceptionHandler`; here the reqwest error
//! says itself whether it was a timeout or a connection failure, and `PasteClient` reports
//! encryption failures itself.

pub mod pairing_v3;
pub mod pull;
pub mod push;
pub mod sync;

use crosspaste_core::exception::StandardErrorCode;
use crosspaste_core::net::fail::FailResponse;
use reqwest::StatusCode;
use serde::de::DeserializeOwned;

use crate::net::paste_client::PasteResponse;

pub type ClientApiResult<T> = Result<T, ClientApiError>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientApiError {
    /// Kotlin `FailureResult`: the peer answered with an error code.
    Failure(FailResponse),
    ConnectionRefused,
    RequestTimeout,
    /// No key to encrypt for the peer: it is not (or no longer) trusted.
    EncryptFail,
    /// The peer's response does not decrypt: the two devices' keys have diverged.
    DecryptFail,
    UnknownError,
}

impl ClientApiError {
    pub fn with_code(code: StandardErrorCode, message: impl Into<String>) -> Self {
        Self::Failure(FailResponse {
            error_code: code.code(),
            message: message.into(),
        })
    }

    /// Kotlin `createFailureResult(failResponse)`: a code Kotlin does not know becomes
    /// `UNKNOWN_ERROR`.
    fn failure(fail_response: FailResponse) -> Self {
        let error_code = StandardErrorCode::from_code(fail_response.error_code)
            .unwrap_or(StandardErrorCode::UNKNOWN_ERROR)
            .code();
        Self::Failure(FailResponse {
            error_code,
            message: fail_response.message,
        })
    }

    /// The error code the peer answered with, if it answered at all.
    pub fn error_code(&self) -> Option<i32> {
        match self {
            Self::Failure(fail_response) => Some(fail_response.error_code),
            _ => None,
        }
    }
}

/// Kotlin `request(...) { response -> response.body<T>() }`.
pub(crate) fn request_json<T: DeserializeOwned>(
    sent: ClientApiResult<PasteResponse>,
) -> ClientApiResult<T> {
    let response = check_response(sent)?;
    serde_json::from_slice(&response.body).map_err(|e| {
        tracing::error!("request error: {}: {e}", response.url);
        ClientApiError::UnknownError
    })
}

/// Kotlin `request(...) { true }`: success only, the body is ignored.
pub(crate) fn request_unit(sent: ClientApiResult<PasteResponse>) -> ClientApiResult<()> {
    check_response(sent).map(drop)
}

/// Kotlin `request`'s status handling: a 200 response, else the peer's failure. A transport
/// failure is logged here, as Kotlin's `safeApiCall` does (`PasteClient` itself, like Kotlin's,
/// leaves that to the caller).
pub(crate) fn check_response(
    sent: ClientApiResult<PasteResponse>,
) -> ClientApiResult<PasteResponse> {
    let response = sent.inspect_err(|error| match error {
        ClientApiError::RequestTimeout => tracing::warn!("request timeout"),
        ClientApiError::Failure(_) => {}
        error => tracing::error!("request error: {error:?}"),
    })?;
    tracing::debug!("response status: {} {}", response.url, response.status);
    match response.status {
        StatusCode::OK => Ok(response),
        StatusCode::NOT_FOUND => Err(ClientApiError::Failure(FailResponse {
            error_code: StandardErrorCode::NOT_FOUND_API.code(),
            message: "Not found Api".into(),
        })),
        _ => {
            let fail_response: FailResponse =
                serde_json::from_slice(&response.body).map_err(|e| {
                    tracing::error!("request error: {}: {e}", response.url);
                    ClientApiError::UnknownError
                })?;
            tracing::error!("request error: {fail_response:?}");
            Err(ClientApiError::failure(fail_response))
        }
    }
}

/// Kotlin `safeApiCall`'s exception mapping. Logged at debug only: a probe such as telnet
/// expects failures, and the request helpers log the outcome themselves.
pub(crate) fn classify(error: reqwest::Error) -> ClientApiError {
    tracing::debug!("request failed: {}", error_chain(&error));
    if error.is_timeout() {
        ClientApiError::RequestTimeout
    } else if error.is_connect() {
        ClientApiError::ConnectionRefused
    } else {
        ClientApiError::UnknownError
    }
}

/// The error and its causes: reqwest's own message hides why a request failed.
fn error_chain(error: &dyn std::error::Error) -> String {
    let mut chain = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        chain.push_str(": ");
        chain.push_str(&cause.to_string());
        source = cause.source();
    }
    chain
}
