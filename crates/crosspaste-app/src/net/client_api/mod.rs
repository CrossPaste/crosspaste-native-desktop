//! Port of Kotlin `ClientApiResult` and its `request`/`safeApiCall` helpers. Kotlin's
//! `SuccessResult` becomes `Ok(T)`; every other result is a [`ClientApiError`].
//!
//! Kotlin classifies exceptions through the platform `ExceptionHandler`; here the reqwest error
//! says itself whether it was a timeout or a connection failure. `EncryptFail` and
//! `DecryptFail` come with the encrypted sync requests.

pub mod pairing_v3;
pub mod sync;

use crosspaste_core::exception::StandardErrorCode;
use crosspaste_core::net::fail::FailResponse;
use reqwest::{Response, StatusCode};
use serde::de::DeserializeOwned;

pub type ClientApiResult<T> = Result<T, ClientApiError>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientApiError {
    /// Kotlin `FailureResult`: the peer answered with an error code.
    Failure(FailResponse),
    ConnectionRefused,
    RequestTimeout,
    UnknownError,
}

impl ClientApiError {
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
pub(crate) async fn request_json<T: DeserializeOwned>(
    sent: reqwest::Result<Response>,
) -> ClientApiResult<T> {
    let response = check_response(sent).await?;
    response.json().await.map_err(classify)
}

/// Kotlin `request(...) { true }`: success only, the body is ignored.
pub(crate) async fn request_unit(sent: reqwest::Result<Response>) -> ClientApiResult<()> {
    discard_body(check_response(sent).await?).await;
    Ok(())
}

async fn check_response(sent: reqwest::Result<Response>) -> ClientApiResult<Response> {
    let response = sent.map_err(classify)?;
    let status = response.status();
    tracing::debug!("response status: {} {status}", response.url());
    match status {
        StatusCode::OK => Ok(response),
        StatusCode::NOT_FOUND => {
            discard_body(response).await;
            Err(ClientApiError::Failure(FailResponse {
                error_code: StandardErrorCode::NOT_FOUND_API.code(),
                message: "Not found Api".into(),
            }))
        }
        _ => {
            let fail_response: FailResponse = response.json().await.map_err(classify)?;
            tracing::error!("request error: {fail_response:?}");
            Err(ClientApiError::failure(fail_response))
        }
    }
}

/// Reads an unused body to the end so the connection can go back to the pool. A failure only
/// costs the reuse, so it is ignored.
async fn discard_body(response: Response) {
    let _ = response.bytes().await;
}

/// Kotlin `safeApiCall`'s exception mapping.
fn classify(error: reqwest::Error) -> ClientApiError {
    if error.is_timeout() {
        tracing::warn!("request timeout: {}", error_chain(&error));
        ClientApiError::RequestTimeout
    } else if error.is_connect() {
        tracing::error!("request error: {}", error_chain(&error));
        ClientApiError::ConnectionRefused
    } else {
        tracing::error!("request error: {}", error_chain(&error));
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
