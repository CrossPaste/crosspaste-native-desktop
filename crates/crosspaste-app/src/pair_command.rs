//! `crosspaste pair <host>[:port]`: an interim development command that pairs this device, as
//! the initiator, with a running peer, so pairing v3 can be checked against a Kotlin desktop
//! before the UI exists. It follows Kotlin `PairingV3UiController` (`startPairing`, `submitPin`,
//! `recover`) and is replaced by the port of the Kotlin CLI (`CliPairingService`).
//!
//! Trusted keys live in memory until the database lands, so this device forgets the pairing
//! when the command exits; the peer keeps it.

use std::io::{self, BufRead, Write};

use crosspaste_core::dto::pairing_v3::PairingV3ErrorCode::{self, *};
use crosspaste_core::exception::StandardErrorCode;
use crosspaste_crypto::pairing::PROTOCOL_VERSION;

use crate::app_module::AppModule;
use crate::config::DEFAULT_PORT;
use crate::net::HostAndPort;
use crate::pairing::protocol_service::{
    PairingProtocolV3Service, PairingV3PinResult, PairingV3RefreshResult, PairingV3StartResult,
};

pub const PAIR_COMMAND: &str = "pair";

/// `host` or `host:port`; the port defaults to Kotlin's default server port.
pub fn parse_target(arg: &str) -> Result<HostAndPort, String> {
    let (host, port) = match arg.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') => {
            let port = port.parse().map_err(|_| format!("invalid port in {arg}"))?;
            (host, port)
        }
        _ => (arg, DEFAULT_PORT as u16),
    };
    if host.is_empty() {
        return Err(format!("missing host in {arg}"));
    }
    Ok(HostAndPort::new(host, port))
}

pub async fn run_pair(app: &AppModule, to: &HostAndPort) -> Result<(), String> {
    let peer = app
        .sync_client_api
        .sync_info(to)
        .await
        .map_err(|e| format!("cannot reach {to}: {e:?}"))?;
    let peer_id = peer.app_info.app_instance_id;
    let peer_name = peer.endpoint_info.device_name;
    if peer.app_info.pairing_version.unwrap_or(0) < PROTOCOL_VERSION {
        return Err(format!("{peer_name} does not support pairing v3"));
    }
    println!("Pairing with {peer_name} ({peer_id}) at {to}");

    // Kotlin `showPairingCode`: the peer shows its PIN and opens its acceptance window.
    if let Err(e) = app.sync_client_api.show_pairing_code(to).await {
        let not_accepting = [
            StandardErrorCode::REMOTE_SHOW_PAIRING_CODE_DISABLED.code(),
            StandardErrorCode::REMOTE_SHOW_PAIRING_CODE_LOCKED.code(),
        ];
        return Err(
            if e.error_code().is_some_and(|c| not_accepting.contains(&c)) {
                format!(
                    "{peer_name} does not accept pairing requests; open Add Device on it and retry"
                )
            } else {
                format!("{peer_name} is unavailable: {e:?}")
            },
        );
    }

    let service = &app.pairing_protocol_v3_service;
    let session_id = match service.start_pairing(&peer_id, &peer_name, to).await {
        PairingV3StartResult::Started {
            session_id,
            peer_key_fingerprint_display,
            ..
        } => {
            println!(
                "Key fingerprint of {peer_name}: {peer_key_fingerprint_display} \
                 (check it matches the one on its screen)"
            );
            session_id
        }
        PairingV3StartResult::Refused(code) => {
            return Err(format!("{peer_name} refused: {code:?}"));
        }
        PairingV3StartResult::NetworkError(e) => {
            return Err(format!("{peer_name} is unavailable: {e:?}"));
        }
    };

    let paired = enter_pins(service, &session_id, &peer_name, to).await;
    if paired.is_err() {
        service.cancel_session(&session_id, Some(to)).await;
    }
    paired
}

/// Reads PINs until the pairing completes or cannot be recovered without a new session.
async fn enter_pins(
    service: &PairingProtocolV3Service,
    session_id: &str,
    peer_name: &str,
    to: &HostAndPort,
) -> Result<(), String> {
    loop {
        let pin = read_pin(peer_name).await?;
        let mut result = service.submit_pin(session_id, &pin, to).await;
        if let PairingV3PinResult::NetworkError {
            commit_pending: true,
            ..
        } = result
        {
            println!("The commit did not reach {peer_name}; retrying");
            result = service.retry_commit(session_id, to).await;
        }
        match result {
            PairingV3PinResult::Paired { .. } => {
                println!("Paired with {peer_name}");
                return Ok(());
            }
            // Kotlin `pinRecovery`: the generation is spent, so fetch the current offer and
            // let the user enter the (possibly rotated) PIN again.
            PairingV3PinResult::Refused(
                code @ (PairingPinExpired | PairingProofInvalid | PairingRateLimited),
            ) => {
                println!("{}", pin_failure(code));
                match service.refresh_offer(session_id, to).await {
                    PairingV3RefreshResult::Refreshed { .. } => {}
                    other => return Err(format!("cannot get a new PIN: {other:?}")),
                }
            }
            PairingV3PinResult::Refused(code) => {
                return Err(format!("pairing failed: {code:?}"));
            }
            // A lost proof response: only a fresh session converges both sides.
            PairingV3PinResult::NetworkError { failure, .. } => {
                return Err(format!(
                    "{peer_name} did not answer ({failure:?}); run the command again"
                ));
            }
        }
    }
}

fn pin_failure(code: PairingV3ErrorCode) -> &'static str {
    match code {
        PairingProofInvalid => "Incorrect PIN",
        PairingPinExpired => "The PIN expired",
        _ => "Too many attempts; wait a moment",
    }
}

async fn read_pin(peer_name: &str) -> Result<String, String> {
    let prompt = format!("Enter the PIN shown on {peer_name}: ");
    tokio::task::spawn_blocking(move || {
        print!("{prompt}");
        io::stdout().flush().map_err(|e| e.to_string())?;
        let mut line = String::new();
        let read = io::stdin()
            .lock()
            .read_line(&mut line)
            .map_err(|e| e.to_string())?;
        if read == 0 {
            return Err("cancelled".to_owned());
        }
        Ok(line.trim().to_owned())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_with_and_without_port() {
        assert_eq!(
            parse_target("192.168.1.20"),
            Ok(HostAndPort::new("192.168.1.20", 13129))
        );
        assert_eq!(
            parse_target("mac.local:13200"),
            Ok(HostAndPort::new("mac.local", 13200))
        );
        assert_eq!(
            parse_target("fe80::1"),
            Ok(HostAndPort::new("fe80::1", 13129))
        );
        assert!(parse_target("host:port").is_err());
        assert!(parse_target(":13129").is_err());
    }
}
