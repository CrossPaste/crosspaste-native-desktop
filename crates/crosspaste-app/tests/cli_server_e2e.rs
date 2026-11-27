//! End-to-end integration tests for `CliServer` over real local sockets and the `crosspaste`
//! CLI binary subprocess.

use std::collections::HashMap;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crosspaste_app::app_lock::AppLock;
use crosspaste_app::bootstrap::{Bootstrap, SingleInstanceBootstrap};
use crosspaste_app::cli::api::{
    CLI_API_VERSION, CLI_ENDPOINT_FILE_NAME, CliConfigSetRequest, CliCopyRequest, CliCopyResponse,
    CliMessageDto, CliPairTokenDto, CliPasteDetailDto, CliPasteListDto, CliPasteSummaryDto,
    CliPasteUpdateRequest, CliStatusDto, CliTagCreateRequest, CliTagDto,
};
use crosspaste_app::cli_client::discovery::{
    AppLiveness, CliConfigReader, probe_liveness, read_endpoint_file,
};
use crosspaste_app::cli_client::transport::{CliClient, CliClientError};
use crosspaste_app::config::AppConfig;
use crosspaste_app::{LaunchMode, ServiceHost, ServiceHostOptions};
use crosspaste_core::paste::{
    PasteCollection, PasteData, PasteItem, PasteType, create, paste_state,
};
use crosspaste_crypto::SecureKeyPair;
use crosspaste_platform::pasteboard::{
    ActiveApp, Pasteboard, PasteboardChange, PasteboardContents, RemoteSource,
};

struct MockPasteboard {
    change_count: Mutex<i64>,
    last_written: Mutex<Option<PasteboardContents>>,
}

impl MockPasteboard {
    fn new() -> Self {
        Self {
            change_count: Mutex::new(1),
            last_written: Mutex::new(None),
        }
    }
}

impl Pasteboard for MockPasteboard {
    fn change_count(&self) -> i64 {
        *self.change_count.lock().unwrap()
    }

    fn change(&self, _known: i64) -> PasteboardChange {
        PasteboardChange {
            change_count: self.change_count(),
            remote: RemoteSource::Local,
            from_crosspaste: true,
            concealed: false,
        }
    }

    fn read(&self) -> Option<PasteboardContents> {
        None
    }

    fn active_app(&self) -> Option<ActiveApp> {
        None
    }

    fn write(&self, contents: &PasteboardContents, _local_only: bool) -> Option<i64> {
        *self.last_written.lock().unwrap() = Some(contents.clone());
        let mut count = self.change_count.lock().unwrap();
        *count += 1;
        Some(*count)
    }
}

fn start_isolated_host(
    dir: &Path,
    mode: LaunchMode,
    pasteboard: Option<Arc<dyn Pasteboard>>,
) -> ServiceHost {
    let mut app_lock = AppLock::new(dir);
    let state = app_lock.acquire_lock();
    assert!(state.acquired_lock);
    let config = AppConfig {
        port: 0,
        enable_discovery: false,
        enable_pasteboard_listening: false,
        enable_auto_start_up: false,
        enable_url_preview: false,
        ..AppConfig::default()
    };
    let bootstrap = Bootstrap {
        user_dir: dir.to_path_buf(),
        data_dir: dir.to_path_buf(),
        app_instance_id: "cli-e2e-instance".into(),
        secure_key_pair: SecureKeyPair::generate(),
        config,
    };
    let single = SingleInstanceBootstrap::from_parts(bootstrap, app_lock, state.first_launch);
    ServiceHost::start_with_options(
        mode,
        single,
        ServiceHostOptions {
            apply_launch_at_login: false,
            pasteboard,
            allow_storage_migration: false,
        },
    )
    .expect("ServiceHost should start with CliServer")
}

#[test]
fn cli_server_full_lifecycle_and_api_endpoints() {
    let dir = tempfile::tempdir().unwrap();
    let mock_pb = Arc::new(MockPasteboard::new());
    let mut host = start_isolated_host(dir.path(), LaunchMode::Gui, Some(mock_pb.clone()));

    let endpoint_path = dir.path().join(CLI_ENDPOINT_FILE_NAME);
    assert!(
        endpoint_path.exists(),
        "cli-endpoint.json must be written on start"
    );
    let endpoint = read_endpoint_file(&endpoint_path).expect("valid cli-endpoint.json");
    assert_eq!(endpoint.api_version, CLI_API_VERSION);
    assert_eq!(endpoint.app_instance_id, "cli-e2e-instance");

    let client = CliClient::new(endpoint.clone());

    host.block_on(async {
        // 1. Liveness probe & status
        let mut reader = CliConfigReader::new_with_dir(dir.path().to_path_buf(), true);
        assert_eq!(probe_liveness(&mut reader).await, AppLiveness::Running);

        let status: CliStatusDto = client.get_json("/cli/status", None).await.unwrap();
        assert_eq!(status.app_instance_id, "cli-e2e-instance");
        assert_eq!(status.api_version, CLI_API_VERSION);
        assert_eq!(status.paste_count, 0);

        // 2. Copy -> Latest -> By ID -> Copy-by-ID
        let copy_body = serde_json::to_string(&CliCopyRequest {
            text: "hello crosspaste cli".into(),
        })
        .unwrap();
        let created: CliCopyResponse = client
            .post_json("/cli/copy", &copy_body, None)
            .await
            .unwrap();
        assert!(created.id > 0);
        assert!(mock_pb.last_written.lock().unwrap().is_some());

        let latest: CliPasteDetailDto = client
            .get_json("/cli/paste/latest?includeRaw=true", None)
            .await
            .unwrap();
        assert_eq!(latest.id, created.id);
        assert_eq!(latest.type_name, "text");
        assert_eq!(latest.source.as_deref(), Some("CLI"));
        assert_eq!(latest.content.as_deref(), Some("hello crosspaste cli"));
        assert_eq!(latest.raw_content.as_deref(), Some("hello crosspaste cli"));

        let recopy: CliMessageDto = client
            .post_json(&format!("/cli/paste/{}/copy", created.id), "", None)
            .await
            .unwrap();
        assert!(recopy.message.contains(&created.id.to_string()));

        // 3. In-place CAS edit: valid update + stale hash conflict
        let update_body = serde_json::to_string(&CliPasteUpdateRequest {
            content: "edited cli text".into(),
            expected_hash: latest.hash.clone(),
        })
        .unwrap();
        let updated: CliMessageDto = client
            .put_json(&format!("/cli/paste/{}", created.id), &update_body, None)
            .await
            .unwrap();
        assert!(updated.message.contains("updated"));

        let conflict = client
            .put_json::<CliMessageDto>(&format!("/cli/paste/{}", created.id), &update_body, None)
            .await
            .unwrap_err();
        assert!(matches!(conflict, CliClientError::Http { status: 409, .. }));

        // 4. Tags CRUD + History filtering
        let tag_body = serde_json::to_string(&CliTagCreateRequest {
            name: "Work".into(),
        })
        .unwrap();
        let tag: CliTagDto = client
            .post_json("/cli/tags", &tag_body, None)
            .await
            .unwrap();
        assert_eq!(tag.name, "Work");

        let tags: Vec<CliTagDto> = client.get_json("/cli/tags", None).await.unwrap();
        assert_eq!(tags.len(), 1);
        assert_eq!(tags[0].id, tag.id);

        let history: CliPasteListDto = client
            .get_json(
                "/cli/history?q=edited&type=text&type=link&sort=newest",
                None,
            )
            .await
            .unwrap();
        assert_eq!(history.items.len(), 1);
        assert_eq!(history.items[0].id, created.id);
        assert_eq!(history.items[0].preview, "edited cli text");

        let tag_deleted: CliMessageDto = client
            .delete_json(&format!("/cli/tags/{}", tag.id), None)
            .await
            .unwrap();
        assert!(tag_deleted.message.contains("deleted"));

        // 5. Config read + update + blocked key rejection
        let cfg: HashMap<String, serde_json::Value> =
            client.get_json("/cli/config", None).await.unwrap();
        assert!(cfg.contains_key("enableEncryptSync"));

        let set_ok = serde_json::to_string(&CliConfigSetRequest {
            key: "enableEncryptSync".into(),
            value: "true".into(),
        })
        .unwrap();
        let set_resp: CliMessageDto = client.put_json("/cli/config", &set_ok, None).await.unwrap();
        assert!(set_resp.message.contains("enableEncryptSync"));

        let blocked = serde_json::to_string(&CliConfigSetRequest {
            key: "port".into(),
            value: "12345".into(),
        })
        .unwrap();
        let blocked_err = client
            .put_json::<CliMessageDto>("/cli/config", &blocked, None)
            .await
            .unwrap_err();
        assert!(matches!(
            blocked_err,
            CliClientError::Http { status: 400, .. }
        ));

        // 6. Pairing token endpoint + acceptance window arming
        let token_snap: CliPairTokenDto = client
            .get_json("/cli/pair/token?arm=start", None)
            .await
            .unwrap();
        assert!(token_snap.requests.is_empty());

        // 7. Delete paste + 404 on second delete
        let del: CliMessageDto = client
            .delete_json(&format!("/cli/paste/{}", created.id), None)
            .await
            .unwrap();
        assert!(del.message.contains("deleted"));
        let del_again = client
            .delete_json::<CliMessageDto>(&format!("/cli/paste/{}", created.id), None)
            .await
            .unwrap_err();
        assert!(matches!(
            del_again,
            CliClientError::Http { status: 404, .. }
        ));
    });

    assert!(
        host.app()
            .unwrap()
            .pairing_protocol_v3_service
            .acceptance_window()
            .is_open(),
        "GET /cli/pair/token?arm=start must open the v3 acceptance window"
    );

    // Shutdown removes endpoint file and socket.
    let socket_path = endpoint.socket_path.clone();
    host.shutdown();
    assert!(!endpoint_path.exists());
    if !socket_path.starts_with("tcp://") {
        assert!(!Path::new(&socket_path).exists());
    }
}

#[test]
fn headless_mode_refuses_paste_copy_by_id_with_501() {
    let dir = tempfile::tempdir().unwrap();
    let mut host = start_isolated_host(dir.path(), LaunchMode::Headless, None);
    let endpoint = read_endpoint_file(&dir.path().join(CLI_ENDPOINT_FILE_NAME)).unwrap();
    let client = CliClient::new(endpoint);

    host.block_on(async {
        let copy_body = serde_json::to_string(&CliCopyRequest {
            text: "headless paste".into(),
        })
        .unwrap();
        let created: CliCopyResponse = client
            .post_json("/cli/copy", &copy_body, None)
            .await
            .unwrap();

        let err = client
            .post_json::<CliMessageDto>(&format!("/cli/paste/{}/copy", created.id), "", None)
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            CliClientError::Http {
                status: 501,
                has_server_message: true,
                ..
            }
        ));
    });

    host.shutdown();
}

#[test]
fn watch_streams_new_arrivals_without_replaying_baseline() {
    let dir = tempfile::tempdir().unwrap();
    let mut host = start_isolated_host(dir.path(), LaunchMode::Headless, None);
    let endpoint = read_endpoint_file(&dir.path().join(CLI_ENDPOINT_FILE_NAME)).unwrap();

    // Seed baseline paste before watch subscribes.
    let dao = host.app().unwrap().paste_dao().clone();
    let baseline_item = PasteItem::Text(create::text(
        vec!["text/plain".into()],
        "baseline before watch".into(),
        None,
    ));
    let _baseline_id = dao
        .create_paste_data(
            &PasteData {
                app_instance_id: "cli-e2e-instance".into(),
                paste_type: PasteType::TEXT.code,
                paste_appear_item: Some(baseline_item.clone()),
                paste_collection: PasteCollection::default(),
                hash: baseline_item.hash().to_owned(),
                size: baseline_item.size(),
                paste_state: paste_state::LOADED,
                ..PasteData::default()
            },
            Some(paste_state::LOADED),
        )
        .unwrap();

    host.block_on(async {
        let watch_client = CliClient::new(endpoint.clone());
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        let watch_task = tokio::spawn(async move {
            let _ = watch_client
                .stream_lines("/cli/watch", |line| {
                    let _ = tx.send(line);
                })
                .await;
        });

        // Give the watch handler a moment to capture its baseline snapshot.
        tokio::time::sleep(Duration::from_millis(150)).await;

        let post_client = CliClient::new(endpoint.clone());
        let copy_body = serde_json::to_string(&CliCopyRequest {
            text: "fresh watch arrival".into(),
        })
        .unwrap();
        let created: CliCopyResponse = post_client
            .post_json("/cli/copy", &copy_body, None)
            .await
            .unwrap();

        let line = tokio::time::timeout(Duration::from_secs(3), rx.recv())
            .await
            .expect("watch event should arrive promptly")
            .expect("watch channel open");
        let summary: CliPasteSummaryDto = serde_json::from_str(&line).unwrap();
        assert_eq!(summary.id, created.id);
        assert_eq!(summary.preview, "fresh watch arrival");

        watch_task.abort();
    });

    host.shutdown();
}

#[test]
fn cli_binary_commands_work_against_running_host_and_stopped_status_exits_3() {
    let bin = env!("CARGO_BIN_EXE_crosspaste");
    let dir = tempfile::tempdir().unwrap();

    // 1. Version works offline.
    let ver = Command::new(bin)
        .args(["--json", "version"])
        .output()
        .unwrap();
    assert!(ver.status.success());
    let ver_json: serde_json::Value = serde_json::from_slice(&ver.stdout).unwrap();
    assert!(
        ver_json["cliVersion"]
            .as_str()
            .is_some_and(|v| !v.is_empty())
    );

    // 2. Status when not running exits with code 3.
    let stopped = Command::new(bin)
        .env("CROSSPASTE_USER_DATA_DIR", dir.path())
        .args(["--json", "status"])
        .output()
        .unwrap();
    assert_eq!(stopped.status.code(), Some(3));
    let stopped_json: serde_json::Value = serde_json::from_slice(&stopped.stdout).unwrap();
    assert_eq!(stopped_json["running"], false);
    assert_eq!(stopped_json["state"], "not_running");

    // 3. Start host, exercise copy (arg + implicit stdin pipe), paste, history, tags, delete.
    let mut host = start_isolated_host(dir.path(), LaunchMode::Headless, None);

    let running = Command::new(bin)
        .env("CROSSPASTE_USER_DATA_DIR", dir.path())
        .args(["--json", "status"])
        .output()
        .unwrap();
    assert!(running.status.success());
    let running_json: serde_json::Value = serde_json::from_slice(&running.stdout).unwrap();
    assert_eq!(running_json["running"], true);
    assert_eq!(running_json["appInstanceId"], "cli-e2e-instance");

    // Implicit piped copy (`echo ... | crosspaste`).
    let mut pipe_child = Command::new(bin)
        .env("CROSSPASTE_USER_DATA_DIR", dir.path())
        .args(["--json"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    use std::io::Write;
    pipe_child
        .stdin
        .take()
        .unwrap()
        .write_all(b"piped from stdin")
        .unwrap();
    let pipe_out = pipe_child.wait_with_output().unwrap();
    assert!(
        pipe_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&pipe_out.stderr)
    );
    let copied: CliCopyResponse = serde_json::from_slice(&pipe_out.stdout).unwrap();

    // Alias `p -r --no-newline` reproduces bytes verbatim.
    let pasted = Command::new(bin)
        .env("CROSSPASTE_USER_DATA_DIR", dir.path())
        .args(["p", "-r", "--no-newline"])
        .output()
        .unwrap();
    assert!(pasted.status.success());
    assert_eq!(pasted.stdout, b"piped from stdin");

    // Alias `h --format id` returns the created paste ID.
    let hist = Command::new(bin)
        .env("CROSSPASTE_USER_DATA_DIR", dir.path())
        .args(["h", "--format", "id"])
        .output()
        .unwrap();
    assert!(hist.status.success());
    assert_eq!(
        String::from_utf8_lossy(&hist.stdout).trim(),
        copied.id.to_string()
    );

    // Delete by ID.
    let del = Command::new(bin)
        .env("CROSSPASTE_USER_DATA_DIR", dir.path())
        .args(["delete", &copied.id.to_string()])
        .output()
        .unwrap();
    assert!(del.status.success());

    host.shutdown();
}
