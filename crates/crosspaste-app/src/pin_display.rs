//! Interim headless stand-in for the acceptor's PIN cards (Kotlin `PairingV3TokenCards`): the
//! headless service prints each incoming pairing v3 session's PIN to stdout, so a peer can pair
//! with this device, as the initiator, before the UI exists. Kotlin's CLI exposes the same PINs
//! to the local user (`CliPairingService.v3AcceptorRequests`). Replaced by the UI.
//!
//! Only the acceptor's own PIN is printed, as the screen would show it; it never reaches the
//! network or the log.

use std::collections::HashMap;
use std::io::Write;

use crosspaste_crypto::pairing::PakeRole;
use tokio::sync::watch;

use crate::pairing::session::PairingSessionUiState;
use crate::pairing::session_state::PairingSessionState;

/// What was last announced for one session: its PIN generation, or its terminal state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Announced {
    Pin(i64),
    Done,
}

/// Remembers what each acceptor session last announced, so a session prints one line per PIN
/// generation and one when it ends.
#[derive(Default)]
pub struct PinDisplay {
    announced: HashMap<String, Announced>,
}

impl PinDisplay {
    /// The lines to print for a new snapshot of the sessions.
    pub fn update(&mut self, sessions: &[PairingSessionUiState]) -> Vec<String> {
        let mut lines = Vec::new();
        let acceptor = sessions.iter().filter(|s| s.role == PakeRole::Acceptor);
        for session in acceptor {
            let last = self.announced.get(&session.session_id).copied();
            if last == Some(Announced::Done) {
                continue;
            }
            let peer = peer_name(session);
            let next = match (session.state, &session.pin) {
                (PairingSessionState::PinAvailable, Some(pin)) => {
                    if last == Some(Announced::Pin(session.token_generation)) {
                        continue;
                    }
                    lines.push(format!(
                        "Pairing request from {peer} (key fingerprint {}). Enter this PIN on it: {pin}",
                        session.peer_key_fingerprint_display
                    ));
                    Announced::Pin(session.token_generation)
                }
                (PairingSessionState::Trusted, _) => {
                    lines.push(format!("Paired with {peer}."));
                    Announced::Done
                }
                (state, _) if state.is_terminal() => {
                    // Only a session that showed a PIN reports how it ended.
                    if last.is_some() {
                        lines.push(format!("Pairing with {peer} ended: {state:?}."));
                    }
                    Announced::Done
                }
                _ => continue,
            };
            self.announced.insert(session.session_id.clone(), next);
        }
        // Forget sessions the store has pruned.
        self.announced
            .retain(|id, _| sessions.iter().any(|s| &s.session_id == id));
        lines
    }
}

fn peer_name(session: &PairingSessionUiState) -> &str {
    if session.peer_display_name.trim().is_empty() {
        &session.peer_app_instance_id
    } else {
        &session.peer_display_name
    }
}

/// Prints PIN lines until the session store goes away.
pub async fn run(mut sessions: watch::Receiver<Vec<PairingSessionUiState>>) {
    let mut display = PinDisplay::default();
    loop {
        let lines = display.update(&sessions.borrow_and_update());
        if !lines.is_empty() {
            let mut stdout = std::io::stdout().lock();
            for line in lines {
                let _ = writeln!(stdout, "{line}");
            }
            let _ = stdout.flush();
        }
        if sessions.changed().await.is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use PairingSessionState::*;

    fn session(
        id: &str,
        role: PakeRole,
        state: PairingSessionState,
        generation: i64,
    ) -> PairingSessionUiState {
        PairingSessionUiState {
            session_id: id.into(),
            role,
            peer_display_name: "Kotlin Mac".into(),
            peer_app_instance_id: "peer".into(),
            peer_key_fingerprint_display: "AB12-CD34".into(),
            pin: (state == PinAvailable).then(|| format!("12345{generation}")),
            pin_expires_at: 0,
            token_generation: generation,
            state,
            created_at: 0,
        }
    }

    #[test]
    fn prints_each_pin_generation_once() {
        let mut display = PinDisplay::default();
        let first = [session("s", PakeRole::Acceptor, PinAvailable, 1)];
        let lines = display.update(&first);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("Kotlin Mac"));
        assert!(lines[0].contains("AB12-CD34"));
        assert!(lines[0].ends_with("123451"));
        assert!(display.update(&first).is_empty());

        let rotated = display.update(&[session("s", PakeRole::Acceptor, PinAvailable, 2)]);
        assert_eq!(rotated.len(), 1);
        assert!(rotated[0].ends_with("123452"));
    }

    #[test]
    fn reports_the_end_once() {
        let mut display = PinDisplay::default();
        display.update(&[session("s", PakeRole::Acceptor, PinAvailable, 1)]);
        assert!(
            display
                .update(&[session("s", PakeRole::Acceptor, PakeNegotiating, 1)])
                .is_empty()
        );
        let trusted = [session("s", PakeRole::Acceptor, Trusted, 1)];
        assert_eq!(display.update(&trusted), ["Paired with Kotlin Mac."]);
        assert!(display.update(&trusted).is_empty());

        display.update(&[session("t", PakeRole::Acceptor, PinAvailable, 1)]);
        let expired = display.update(&[session("t", PakeRole::Acceptor, Expired, 1)]);
        assert_eq!(expired, ["Pairing with Kotlin Mac ended: Expired."]);
    }

    #[test]
    fn ignores_initiator_sessions_and_silent_ends() {
        let mut display = PinDisplay::default();
        assert!(
            display
                .update(&[session("i", PakeRole::Initiator, PinAvailable, 1)])
                .is_empty()
        );
        // Refused before a PIN was shown: nothing to report.
        assert!(
            display
                .update(&[session("s", PakeRole::Acceptor, Failed, 1)])
                .is_empty()
        );
    }

    #[test]
    fn falls_back_to_the_instance_id_and_forgets_pruned_sessions() {
        let mut display = PinDisplay::default();
        let mut unnamed = session("s", PakeRole::Acceptor, PinAvailable, 1);
        unnamed.peer_display_name = " ".into();
        assert!(display.update(&[unnamed.clone()])[0].contains("from peer "));
        display.update(&[]);
        assert_eq!(display.update(&[unnamed]).len(), 1);
    }
}
