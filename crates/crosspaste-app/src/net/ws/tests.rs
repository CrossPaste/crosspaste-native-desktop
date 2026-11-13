use std::collections::VecDeque;

use axum::body::Bytes;
use axum::http::StatusCode;
use crosspaste_storage::sync::sync_state;
use tokio::io::AsyncWriteExt;
use tokio::time::Instant;

use super::*;
use crate::sync::sync_event::SyncEvent;
use crate::sync::test_support::{Callback, Device, LOOPBACK, host, serve, wait_until};

fn connector(device: &Device) -> WsClientConnector {
    WsClientConnector::new(
        device.app_info.clone(),
        device.secure_store.clone(),
        Arc::default(),
    )
}

async fn dial(port: u16, query: &str) -> ClientSocket {
    tokio_tungstenite::connect_async(format!("ws://{LOOPBACK}:{port}{PATH}?{query}"))
        .await
        .unwrap()
        .0
}

async fn expect_close(socket: &mut impl Socket, code: u16) {
    timeout(Duration::from_secs(8), async {
        loop {
            match socket.receive().await.unwrap() {
                Some(Message::Close(Some(frame))) => {
                    assert_eq!(frame.code, code);
                    return;
                }
                None => panic!("expected WebSocket close code {code}"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
}

async fn authenticate(
    socket: &mut ClientSocket,
    client: &WsClientConnector,
    peer: &str,
) -> WsAuthenticationContext {
    let processor = client.secure_store.get_message_processor(peer).unwrap();
    let session_id = client
        .authenticate_server(socket, peer, &processor)
        .await
        .unwrap();
    let mut auth = WsAuthenticationContext::new(
        session_id,
        client.app.app_instance_id.clone(),
        peer.into(),
        processor,
    );
    let (header, payload) = read_envelope(socket, 1).await.unwrap().unwrap();
    assert_eq!(header.kind, message_type::HEARTBEAT);
    assert!(auth.verify(&header, &payload));
    send_heartbeat(socket, &mut auth, message_type::HEARTBEAT_ACK)
        .await
        .unwrap();
    auth
}

async fn heartbeat_round_trip(socket: &mut ClientSocket, auth: &mut WsAuthenticationContext) {
    send_heartbeat(socket, auth, message_type::HEARTBEAT)
        .await
        .unwrap();
    let (header, payload) = read_envelope(socket, 1).await.unwrap().unwrap();
    assert_eq!(header.kind, message_type::HEARTBEAT_ACK);
    assert!(auth.verify(&header, &payload));
}

#[tokio::test]
async fn replacement_survives_the_previous_connection_closing_and_stops_cleanly() {
    let client = Device::new("client");
    let server = Device::new("server");
    client.pair(&server);
    let server = connector(&server);
    let client = connector(&client);
    let listening = serve(ws_routing(server.clone())).await;
    let query = "appInstanceId=client&targetAppInstanceId=server&authVersion=1";

    let mut old = dial(listening.port, query).await;
    let mut auth = authenticate(&mut old, &client, "server").await;
    heartbeat_round_trip(&mut old, &mut auth).await;
    assert!(server.sessions.is_connected("client"));

    let mut new = dial(listening.port, query).await;
    let mut auth = authenticate(&mut new, &client, "server").await;
    expect_close(&mut old, close_code::NORMAL).await;
    heartbeat_round_trip(&mut new, &mut auth).await;
    assert!(server.sessions.is_connected("client"));

    // Stop cancels a pending handshake as well as the current authenticated session.
    let mut pending = dial(listening.port, query).await;
    let _: WsAuthChallenge = read_auth(&mut pending, message_type::AUTH_CHALLENGE)
        .await
        .unwrap();
    timeout(Duration::from_secs(1), server.sessions.stop())
        .await
        .unwrap();
    expect_close(&mut new, close_code::NORMAL).await;
    expect_close(&mut pending, close_code::NORMAL).await;
    assert!(!server.sessions.is_connected("client"));
    let mut late = dial(listening.port, query).await;
    expect_close(&mut late, close_code::POLICY).await;
}

#[tokio::test]
async fn both_connectors_authenticate_and_close_the_session_on_disconnect() {
    let client = Device::new("client");
    let server = Device::new("server");
    client.pair(&server);
    let server = connector(&server);
    let client = connector(&client);
    let listening = serve(ws_routing(server.clone())).await;
    let address = HostAndPort::new(LOOPBACK, listening.port);
    client.connect_after_heartbeat("server", crate::platform_utils::platform(), address.clone());
    client.connect_after_heartbeat("server", crate::platform_utils::platform(), address);

    wait_until(|| client.sessions.is_connected("server") && server.sessions.is_connected("client"))
        .await;
    client.sessions.stop().await;
    wait_until(|| !server.sessions.is_connected("client")).await;
    server.sessions.stop().await;
}

#[tokio::test]
async fn inbound_rejects_unpaired_identity_wrong_target_and_legacy_loopback() {
    let client = Device::new("client");
    let server = Device::new("server");
    client.pair(&server);
    let server = connector(&server);
    let listening = serve(ws_routing(server.clone())).await;
    for query in [
        "appInstanceId=stranger&targetAppInstanceId=server&authVersion=1",
        "appInstanceId=client&targetAppInstanceId=wrong&authVersion=1",
        "appInstanceId=client&targetAppInstanceId=server",
        "appInstanceId=client&targetAppInstanceId=server&authVersion=2",
        "targetAppInstanceId=server&authVersion=1",
    ] {
        let mut socket = dial(listening.port, query).await;
        expect_close(&mut socket, close_code::POLICY).await;
    }
    assert!(!server.sessions.is_connected("client"));
}

#[tokio::test]
async fn wrong_proof_and_missing_proof_cannot_replace_a_valid_connection() {
    let client = Device::new("client");
    let server = Device::new("server");
    client.pair(&server);
    let server = connector(&server);
    let client = connector(&client);
    let listening = serve(ws_routing(server.clone())).await;
    let query = "appInstanceId=client&targetAppInstanceId=server&authVersion=1";
    let mut valid = dial(listening.port, query).await;
    let mut auth = authenticate(&mut valid, &client, "server").await;

    let mut forged = dial(listening.port, query).await;
    let _: WsAuthChallenge = read_auth(&mut forged, message_type::AUTH_CHALLENGE)
        .await
        .unwrap();
    let proof = WsAuthProof {
        authentication_code: vec![0; 32],
        pairing_version: Some(3),
        capabilities: Vec::new(),
    };
    write_auth(&mut forged, message_type::AUTH_PROOF, &proof)
        .await
        .unwrap();
    expect_close(&mut forged, close_code::POLICY).await;

    let mut stalled = dial(listening.port, query).await;
    let _: WsAuthChallenge = read_auth(&mut stalled, message_type::AUTH_CHALLENGE)
        .await
        .unwrap();
    let started = Instant::now();
    expect_close(&mut stalled, close_code::POLICY).await;
    assert!(started.elapsed() >= AUTH_TIMEOUT - Duration::from_millis(250));

    heartbeat_round_trip(&mut valid, &mut auth).await;
    server.sessions.stop().await;
}

#[tokio::test]
async fn rejects_tampering_replays_and_out_of_order_authenticated_messages() {
    let client = Device::new("client");
    let server = Device::new("server");
    client.pair(&server);
    let server = connector(&server);
    let client = connector(&client);
    let listening = serve(ws_routing(server.clone())).await;
    for failure in ["tamper", "replay", "out of order", "wrong session"] {
        let mut socket = dial(
            listening.port,
            "appInstanceId=client&targetAppInstanceId=server&authVersion=1",
        )
        .await;
        let mut auth = authenticate(&mut socket, &client, "server").await;
        let mut header = WsEnvelopeHeader::new(message_type::HEARTBEAT);
        let mut payload = b"authenticated bytes".to_vec();
        assert!(auth.sign(&mut header, &payload));
        match failure {
            "tamper" => payload[0] ^= 1,
            "replay" => {
                write_envelope(&mut socket, header.clone(), payload.clone(), false)
                    .await
                    .unwrap();
                let (ack, bytes) = read_envelope(&mut socket, 1).await.unwrap().unwrap();
                assert_eq!(ack.kind, message_type::HEARTBEAT_ACK);
                assert!(auth.verify(&ack, &bytes));
            }
            "out of order" => assert!(auth.sign(&mut header, &payload)),
            "wrong session" => header.auth_session_id = Some("other".into()),
            _ => unreachable!(),
        }
        write_envelope(&mut socket, header, payload, false)
            .await
            .unwrap();
        expect_close(&mut socket, close_code::POLICY).await;
        wait_until(|| !server.sessions.is_connected("client")).await;
    }
}

#[tokio::test]
async fn rejects_oversized_frame_and_invalid_chunk_counts() {
    let client = Device::new("client");
    let server = Device::new("server");
    client.pair(&server);
    let server = connector(&server);
    let client = connector(&client);
    let listening = serve(ws_routing(server)).await;
    let query = "appInstanceId=client&targetAppInstanceId=server&authVersion=1";

    let mut socket = dial(listening.port, query).await;
    authenticate(&mut socket, &client, "server").await;
    // The receiver can reject from the declared frame length, before the payload
    // is sent. Write the header alone so a TCP reset during upload cannot hide the close.
    let tokio_tungstenite::MaybeTlsStream::Plain(stream) = socket.get_mut() else {
        panic!("loopback uses plain WebSocket");
    };
    let mut frame = vec![0x82, 0xff]; // final binary frame, masked, 64-bit length
    frame.extend_from_slice(&((FRAME_LIMIT + 1) as u64).to_be_bytes());
    frame.extend_from_slice(&[1, 2, 3, 4]);
    stream.write_all(&frame).await.unwrap();
    expect_close(&mut socket, close_code::SIZE).await;

    for count in [-1, 0, WS_MAX_PAYLOAD_CHUNK_COUNT + 1] {
        let mut socket = dial(listening.port, query).await;
        authenticate(&mut socket, &client, "server").await;
        let mut header = WsEnvelopeHeader::new(message_type::HEARTBEAT);
        header.has_payload = true;
        header.payload_chunk_count = count;
        let text = serde_json::to_string(&header).unwrap();
        socket.send(Message::Text(text.into())).await.unwrap();
        expect_close(&mut socket, close_code::PROTOCOL).await;
    }
}

#[derive(Default)]
struct TestSocket(VecDeque<Message>);

impl Socket for TestSocket {
    async fn receive(&mut self) -> Result<Option<Message>> {
        Ok(self.0.pop_front())
    }

    async fn send(&mut self, message: Message) -> Result<()> {
        self.0.push_back(message);
        Ok(())
    }
}

#[tokio::test]
async fn chunked_envelopes_round_trip_and_reject_a_missing_binary_chunk() {
    let header = WsEnvelopeHeader::new(message_type::PASTE_PUSH);
    let mut payload = vec![42; FRAME_LIMIT + 3];
    payload[FRAME_LIMIT..].copy_from_slice(b"end");
    let mut socket = TestSocket::default();
    assert!(matches!(
        write_envelope(&mut socket, header.clone(), payload.clone(), false).await,
        Err(WsError::TooLarge)
    ));
    assert!(socket.0.is_empty());

    write_envelope(&mut socket, header.clone(), payload.clone(), true)
        .await
        .unwrap();
    socket.0.insert(2, Message::Ping(Bytes::new()));
    let (read, actual) = read_envelope(&mut socket, WS_MAX_PAYLOAD_CHUNK_COUNT)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(read.payload_chunk_count, 2);
    assert_eq!(actual, payload);

    write_envelope(&mut socket, header, payload, true)
        .await
        .unwrap();
    socket.0.pop_back();
    assert!(matches!(
        read_envelope(&mut socket, WS_MAX_PAYLOAD_CHUNK_COUNT).await,
        Err(WsError::Malformed("expected a WebSocket binary chunk"))
    ));
}

#[tokio::test]
async fn a_peer_without_websocket_stays_connected_and_serves_http() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crosspaste_core::paste::{PasteData, paste_state};
    use crosspaste_storage::{paste::SqlPasteDao, path::UserDataPathProvider};

    use crate::config::PasteSyncConfig;
    use crate::net::client_api::pull::PullClientApi;
    use crate::net::paste_client::PasteClient;
    use crate::net::routing::pull::{PullRouting, pull_routing};

    let client = Device::new("client");
    let server = Device::new("server");
    client.pair(&server);
    server.know_as(client.id(), 1, Vec::new(), sync_state::DISCONNECTED, None);
    let manager = server.sync_manager();
    manager.start();
    wait_until(|| manager.get_sync_handler(client.id()).is_some()).await;
    let dao = Arc::new(SqlPasteDao::new(
        server.app_info.clone(),
        server.database.clone(),
        Arc::new(UserDataPathProvider::new("unused".into())),
    ));
    let id = dao
        .create_paste_data(
            &PasteData {
                app_instance_id: server.id().into(),
                paste_state: paste_state::LOADED,
                ..PasteData::default()
            },
            None,
        )
        .unwrap();
    let pull = pull_routing(Arc::new(PullRouting::new(
        server.id().into(),
        dao,
        manager.clone(),
        PasteSyncConfig::default(),
    )));
    let attempts = Arc::new(AtomicUsize::new(0));
    let count = attempts.clone();
    let routes = pull.fallback(move || {
        let count = count.clone();
        async move {
            count.fetch_add(1, Ordering::SeqCst);
            StatusCode::NOT_FOUND
        }
    });
    let served = server.serve_routes(manager.clone(), routes).await;
    client.know(
        &server,
        served.port,
        vec![host(LOOPBACK, 0)],
        sync_state::CONNECTED,
        Some(LOOPBACK),
    );
    let resolver = client.resolver();
    for _ in 0..2 {
        resolver
            .emit_event(SyncEvent::ForceResolve {
                sync_runtime_info: client.stored(server.id()),
                callback: Callback::new().manual(),
            })
            .await;
        wait_until(|| attempts.load(Ordering::SeqCst) > 0).await;
        assert_eq!(client.state_of(server.id()), sync_state::CONNECTED);
    }
    let client_api = PullClientApi::new(
        Arc::new(PasteClient::new(
            client.id().into(),
            client.secure_store.clone(),
        )),
        true,
    );
    let address = HostAndPort::new(LOOPBACK, served.port);
    let records = client_api
        .pull_paste_batch(server.id(), &address, Some(0), 50)
        .await
        .unwrap();
    assert_eq!(
        records.iter().map(|record| record.id).collect::<Vec<_>>(),
        [id]
    );
    manager.stop();
}
