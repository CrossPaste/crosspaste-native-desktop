//! Command-line parser and executors for the `crosspaste` CLI (1:1 port of Kotlin `:cli`).

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, BufRead, IsTerminal, Read, Write};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use clap::{Args, CommandFactory, Parser, Subcommand, ValueEnum};
use clap_complete::Shell;
use serde::Serialize;
use serde_json::{Map, Value};

use crate::app_module::open_with_logging;
use crate::bootstrap;
use crate::cli::api::{
    CLI_API_VERSION, CliConfigSetRequest, CliCopyRequest, CliCopyResponse, CliDeviceDto,
    CliMessageDto, CliNearbyDeviceDto, CliPairCancelRequest, CliPairInitiateRequest,
    CliPairSessionDto, CliPairSubmitRequest, CliPairSubmitResultDto, CliPairTokenDto,
    CliPasteDetailDto, CliPasteListDto, CliPasteSummaryDto, CliPasteUpdateRequest, CliStatusDto,
    CliTagCreateRequest, CliTagDto,
};
use crate::cli::image_transcoder::MAX_BOX_PX;
use crate::net::HostAndPort;
use crate::paths::{USER_DATA_DIR_ENV, user_data_dir_override};
use crate::{LaunchMode, ServiceHost, ServiceHostError, pair_command, pin_display, send_command};

use super::discovery::{
    AppLiveness, CliConfigReader, is_gui_environment, launch_app, probe_liveness,
    wait_for_app_ready,
};
use super::format::{
    DeviceIdResolution, EDITABLE_PASTE_TYPES, collapse_preview_whitespace,
    create_private_edit_temp_dir, edit_temp_file_name, format_relative_time, format_size,
    normalize_edited_content, print_paste_rows, read_line_no_echo, resolve_device_id,
    resolve_editor, run_editor, sanitize_terminal_text,
};
use super::pick::model::{PickFilters, PickState};
use super::pick::tui::{PickOutcome, PickTui};
use super::terminal::{install_terminal_guard, terminal_size};
use super::terminal_image::{
    InlineImageRenderer, SixelFetchOutcome, TerminalImageDisplay, resolve_terminal_image_display,
    sixel_pixel_box,
};
use super::token::{StdTokenIo, TOKEN_POLL_INTERVAL, execute_token};
use super::transport::{CliClient, CliClientError};

pub const EXIT_OK: u8 = 0;
pub const EXIT_ERROR: u8 = 1;
pub const EXIT_USAGE: u8 = 2;
pub const EXIT_APP_NOT_RUNNING: u8 = 3;
pub const EXIT_CANCELLED: u8 = 130;

const RETRY_BUDGET_RESET_THRESHOLD: Duration = Duration::from_secs(30);
const NEARBY_TIMEOUT: Duration = Duration::from_secs(20);
const INITIATE_TIMEOUT: Duration = Duration::from_secs(30);
const SUBMIT_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_CODE_ATTEMPTS: usize = 5;

const CLI_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Parser, Debug)]
#[command(
    name = "crosspaste",
    about = "CrossPaste CLI - interact with your local CrossPaste application. When input is piped and no command is given, behaves as `copy`: `git log | crosspaste` copies the log.",
    after_help = "Command aliases: c = copy, p = paste, h = history.\n\nExit codes: 0 success, 1 error, 2 usage error, 3 CrossPaste not running."
)]
pub struct RootCli {
    /// Output in JSON format for machine consumption
    #[arg(long, global = true)]
    pub json: bool,

    /// Automatically start CrossPaste if it is not running
    #[arg(long, global = true, conflicts_with = "no_start")]
    pub start: bool,

    /// Never start CrossPaste automatically if it is not running
    #[arg(long = "no-start", global = true, conflicts_with = "start")]
    pub no_start: bool,

    /// Run the CrossPaste headless sync daemon in the foreground
    #[arg(long)]
    pub headless: bool,

    /// Generate a shell completion script and exit (matches Kotlin Clikt `completionOption`)
    #[arg(
        long = "generate-completion",
        value_name = "SHELL",
        value_enum,
        ignore_case = true
    )]
    pub generate_completion: Option<CompletionShell>,

    #[command(subcommand)]
    pub command: Option<CliSubcommand>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum CompletionShell {
    Bash,
    Zsh,
    Fish,
    Powershell,
    Elvish,
}

impl From<CompletionShell> for Shell {
    fn from(shell: CompletionShell) -> Self {
        match shell {
            CompletionShell::Bash => Self::Bash,
            CompletionShell::Zsh => Self::Zsh,
            CompletionShell::Fish => Self::Fish,
            CompletionShell::Powershell => Self::PowerShell,
            CompletionShell::Elvish => Self::Elvish,
        }
    }
}

/// Writes the shell completion script for `crosspaste` into `writer`.
pub fn write_completion_script(shell: CompletionShell, writer: &mut dyn Write) {
    let mut cmd = RootCli::command();
    clap_complete::generate(Shell::from(shell), &mut cmd, "crosspaste", writer);
}

impl RootCli {
    fn auto_start(&self) -> Option<bool> {
        if self.start {
            Some(true)
        } else if self.no_start {
            Some(false)
        } else {
            None
        }
    }
}

#[derive(Subcommand, Debug)]
pub enum CliSubcommand {
    /// Show the status of the CrossPaste application (never starts it; exit code 3 when not running)
    Status,
    /// Copy text via CrossPaste: stores it in history and syncs it to your devices (reads stdin when piped)
    #[command(alias = "c")]
    Copy(CopyArgs),
    /// Show the most recent paste, or a specific paste by ID
    #[command(alias = "p")]
    Paste(PasteArgs),
    /// List or search paste history
    #[command(alias = "h")]
    History(HistoryArgs),
    /// Interactively search paste history and copy the selected paste
    Pick(PickArgs),
    /// Stream new pastes as they arrive, including entries synced from other devices
    Watch(WatchArgs),
    /// Edit a paste in $EDITOR and update it in place (omit ID for the most recent)
    Edit(EditArgs),
    /// Delete a paste by ID
    Delete(DeleteArgs),
    /// List paired devices, or remove / block one
    Devices(DevicesArgs),
    /// Pair with a nearby device by entering the code it displays
    Pair(PairArgs),
    /// Show the pairing code when another device is pairing with this one
    Token(TokenArgs),
    /// View or update configuration
    Config(ConfigArgs),
    /// Manage paste tags
    Tags(TagsArgs),
    /// Show CLI version
    Version,
    /// Send an existing local file or image paste directly to a connected peer
    #[command(name = "send-file", hide = true)]
    SendFile(SendFileArgs),
}

#[derive(Args, Debug)]
pub struct CopyArgs {
    /// Text to copy (omit to read piped stdin, e.g. `git log | crosspaste copy`)
    pub text: Option<String>,
}

#[derive(Args, Debug)]
pub struct PasteArgs {
    /// Paste ID to show (omit for most recent)
    pub id: Option<i64>,

    /// Print only the paste content, exactly as stored (image pastes dump the image bytes)
    #[arg(long, short = 'r')]
    pub raw: bool,

    /// Print only the plain-text summary of the paste content
    #[arg(long, short = 's')]
    pub summary: bool,

    /// With --raw or --summary: do not append a trailing newline
    #[arg(long = "no-newline")]
    pub no_newline: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum ListFormat {
    Table,
    Json,
    Id,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum SortOrder {
    Newest,
    Oldest,
}

impl SortOrder {
    fn as_str(self) -> &'static str {
        match self {
            Self::Newest => "newest",
            Self::Oldest => "oldest",
        }
    }
}

#[derive(Args, Debug)]
pub struct HistoryArgs {
    /// Search words; without them the newest pastes are listed
    pub query: Vec<String>,

    /// Number of items to show
    #[arg(long, short = 'n', default_value_t = 20)]
    pub limit: i64,

    /// Filter by type (text, link, image, file, html, rtf, color); repeat for several
    #[arg(long = "type", short = 't')]
    pub types: Vec<String>,

    /// Filter by tag name
    #[arg(long, short = 'g')]
    pub tag: Option<String>,

    /// Sort by creation time: newest (default) or oldest first
    #[arg(long, short = 's', value_enum)]
    pub sort: Option<SortOrder>,

    /// Output format: table (default), json, or id
    #[arg(long, value_enum)]
    pub format: Option<ListFormat>,
}

#[derive(Args, Debug)]
pub struct PickArgs {
    /// Initial search words (same as typing them in the picker)
    pub query: Vec<String>,

    /// Size of the fetched history window
    #[arg(long, short = 'n', default_value_t = 100)]
    pub limit: i64,

    /// Initial type filter (text, link, image, file, html, rtf, color); repeat for several
    #[arg(long = "type", short = 't')]
    pub types: Vec<String>,

    /// Initial tag filter
    #[arg(long, short = 'g')]
    pub tag: Option<String>,

    /// Sort by creation time: newest (default) or oldest first
    #[arg(long, short = 's', value_enum)]
    pub sort: Option<SortOrder>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum WatchFormat {
    Line,
    Json,
    Id,
}

#[derive(Args, Debug)]
pub struct WatchArgs {
    /// Only stream these types (text, link, image, file, html, rtf, color); repeat for several
    #[arg(long = "type", short = 't')]
    pub types: Vec<String>,

    /// Only stream pastes carrying this tag
    #[arg(long, short = 'g')]
    pub tag: Option<String>,

    /// Output format: line (default), json, or id
    #[arg(long, value_enum)]
    pub format: Option<WatchFormat>,
}

#[derive(Args, Debug)]
pub struct EditArgs {
    /// Paste ID to edit (omit for most recent)
    pub id: Option<i64>,
}

#[derive(Args, Debug)]
pub struct DeleteArgs {
    /// Paste ID to delete
    pub id: i64,
}

#[derive(Args, Debug)]
pub struct DevicesArgs {
    #[command(subcommand)]
    pub subcommand: Option<DevicesSubcommand>,
}

#[derive(Subcommand, Debug)]
pub enum DevicesSubcommand {
    /// Unpair a device (it stops syncing until paired again)
    Remove {
        /// App instance id of a paired device; a unique prefix is enough
        device: String,
    },
    /// Hide a nearby unpaired device from discovery
    Block {
        /// App instance id of a nearby device; a unique prefix is enough
        device: String,
    },
    /// Let a blocked device show up in discovery again
    Unblock {
        /// App instance id of the blocked device
        device: String,
    },
}

#[derive(Args, Debug)]
pub struct PairArgs {
    /// App instance id of the device to pair with (skips the interactive device list)
    #[arg(long)]
    pub target: Option<String>,

    /// Legacy direct target `<host>[:port]` for headless pairing without a running daemon
    #[arg(hide = true)]
    pub direct_target: Option<String>,
}

#[derive(Args, Debug)]
pub struct TokenArgs {
    /// Wait for a pairing request to arrive instead of failing when there is none, and accept v3 pairing while waiting
    #[arg(long)]
    pub wait: bool,

    /// How long --wait waits, in seconds
    #[arg(long, default_value_t = 600)]
    pub timeout: u64,
}

#[derive(Args, Debug)]
pub struct ConfigArgs {
    #[command(subcommand)]
    pub subcommand: Option<ConfigSubcommand>,
}

#[derive(Subcommand, Debug)]
pub enum ConfigSubcommand {
    /// Set a configuration value
    Set {
        /// Configuration key
        key: String,
        /// New value
        value: String,
    },
}

#[derive(Args, Debug)]
pub struct TagsArgs {
    #[command(subcommand)]
    pub subcommand: Option<TagsSubcommand>,
}

#[derive(Subcommand, Debug)]
pub enum TagsSubcommand {
    /// Create a new tag
    Create {
        /// Tag name
        name: String,
    },
    /// Delete a tag
    Delete {
        /// Tag ID to delete
        id: i64,
    },
}

#[derive(Args, Debug)]
pub struct SendFileArgs {
    pub paste_id: i64,
    pub peer_id: String,
}

#[derive(Clone, Copy)]
struct CliRunContext {
    json: bool,
    auto_start: Option<bool>,
}

/// Entry point invoked by `crates/crosspaste-app/src/main.rs`.
pub fn run_from_args<I, T>(args: I) -> ExitCode
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let parsed = match RootCli::try_parse_from(args) {
        Ok(cli) => cli,
        Err(err) => {
            let code = if err.use_stderr() {
                EXIT_USAGE
            } else {
                EXIT_OK
            };
            let _ = err.print();
            return ExitCode::from(code);
        }
    };

    if let Some(shell) = parsed.generate_completion {
        let mut buf = Vec::new();
        write_completion_script(shell, &mut buf);
        let mut stdout = io::stdout().lock();
        if let Err(err) = stdout.write_all(&buf)
            && err.kind() != io::ErrorKind::BrokenPipe
        {
            eprintln!("Error: failed to write shell completion script: {err}");
            return ExitCode::from(EXIT_ERROR);
        }
        return ExitCode::from(EXIT_OK);
    }

    if parsed.headless {
        return run_headless();
    }

    let ctx = CliRunContext {
        json: parsed.json,
        auto_start: parsed.auto_start(),
    };

    match parsed.command {
        None => {
            if io::stdin().is_terminal() {
                eprintln!("Error: missing command (pipe input via stdin to copy it without one)");
                return ExitCode::from(EXIT_USAGE);
            }
            let content = match read_piped_stdin() {
                Ok(text) => text,
                Err(code) => return ExitCode::from(code),
            };
            run_with_runtime(|rt| rt.block_on(cmd_copy(ctx, content)))
        }
        Some(CliSubcommand::Version) => {
            cmd_version(ctx);
            ExitCode::from(EXIT_OK)
        }
        Some(CliSubcommand::Status) => run_with_runtime(|rt| rt.block_on(cmd_status(ctx))),
        Some(CliSubcommand::Copy(args)) => {
            let content = match args.text {
                Some(text) => text,
                None => {
                    if io::stdin().is_terminal() {
                        eprintln!("Error: provide text as an argument, or pipe it via stdin");
                        return ExitCode::from(EXIT_USAGE);
                    }
                    match read_piped_stdin() {
                        Ok(text) => text,
                        Err(code) => return ExitCode::from(code),
                    }
                }
            };
            run_with_runtime(|rt| rt.block_on(cmd_copy(ctx, content)))
        }
        Some(CliSubcommand::Paste(args)) => {
            if args.raw && args.summary {
                eprintln!("Error: --raw and --summary are mutually exclusive");
                return ExitCode::from(EXIT_USAGE);
            }
            if args.no_newline && !args.raw && !args.summary {
                eprintln!("Error: --no-newline requires --raw or --summary");
                return ExitCode::from(EXIT_USAGE);
            }
            run_with_runtime(|rt| rt.block_on(cmd_paste(ctx, args)))
        }
        Some(CliSubcommand::History(args)) => {
            run_with_runtime(|rt| rt.block_on(cmd_history(ctx, args)))
        }
        Some(CliSubcommand::Pick(args)) => {
            if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
                eprintln!(
                    "Error: pick requires an interactive terminal; for pipes use: crosspaste history --format id | fzf"
                );
                return ExitCode::from(EXIT_USAGE);
            }
            if args.limit < 1 {
                eprintln!("Error: --limit must be at least 1");
                return ExitCode::from(EXIT_USAGE);
            }
            run_with_multi_thread_runtime(|rt| rt.block_on(cmd_pick(ctx, args)))
        }
        Some(CliSubcommand::Watch(args)) => {
            run_with_runtime(|rt| rt.block_on(cmd_watch(ctx, args)))
        }
        Some(CliSubcommand::Edit(args)) => {
            if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
                eprintln!("Error: edit requires an interactive terminal");
                return ExitCode::from(EXIT_USAGE);
            }
            run_with_runtime(|rt| rt.block_on(cmd_edit(ctx, args.id)))
        }
        Some(CliSubcommand::Delete(args)) => {
            run_with_runtime(|rt| rt.block_on(cmd_delete(ctx, args.id)))
        }
        Some(CliSubcommand::Devices(args)) => {
            run_with_runtime(|rt| rt.block_on(cmd_devices(ctx, args)))
        }
        Some(CliSubcommand::Tags(args)) => run_with_runtime(|rt| rt.block_on(cmd_tags(ctx, args))),
        Some(CliSubcommand::Config(args)) => {
            run_with_runtime(|rt| rt.block_on(cmd_config(ctx, args)))
        }
        Some(CliSubcommand::Pair(args)) => {
            if let Some(direct) = args.direct_target {
                return run_direct_pair(&direct);
            }
            if !io::stdin().is_terminal() {
                eprintln!(
                    "Error: pair requires an interactive terminal: the pairing code shown on the target device has to be typed in."
                );
                return ExitCode::from(EXIT_USAGE);
            }
            run_with_runtime(|rt| rt.block_on(cmd_pair(ctx, args.target)))
        }
        Some(CliSubcommand::Token(args)) => {
            if args.timeout == 0 {
                eprintln!("Error: --timeout must be at least 1");
                return ExitCode::from(EXIT_USAGE);
            }
            run_with_runtime(|rt| rt.block_on(cmd_token(ctx, args)))
        }
        Some(CliSubcommand::SendFile(args)) => run_direct_send_file(args),
    }
}

fn run_with_runtime<F>(f: F) -> ExitCode
where
    F: FnOnce(&tokio::runtime::Runtime) -> u8,
{
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("Error: failed to initialize async runtime: {err}");
            return ExitCode::from(EXIT_ERROR);
        }
    };
    ExitCode::from(f(&runtime))
}

fn run_with_multi_thread_runtime<F>(f: F) -> ExitCode
where
    F: FnOnce(&tokio::runtime::Runtime) -> u8,
{
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("Error: failed to initialize async runtime: {err}");
            return ExitCode::from(EXIT_ERROR);
        }
    };
    ExitCode::from(f(&runtime))
}

fn read_piped_stdin() -> Result<String, u8> {
    let mut buf = Vec::new();
    if let Err(err) = io::stdin().read_to_end(&mut buf) {
        eprintln!("Error: failed to read stdin: {err}");
        return Err(EXIT_ERROR);
    }
    if buf.is_empty() {
        eprintln!("Error: stdin was empty; nothing to copy");
        return Err(EXIT_USAGE);
    }
    String::from_utf8(buf).map_err(|_| {
        eprintln!("Error: stdin is not valid UTF-8 text");
        EXIT_ERROR
    })
}

fn print_json<T: Serialize>(value: &T) {
    match serde_json::to_string_pretty(value) {
        Ok(text) => println!("{text}"),
        Err(err) => eprintln!("Error: failed to format JSON output: {err}"),
    }
}

fn print_message(ctx: CliRunContext, response: &CliMessageDto) {
    if ctx.json {
        print_json(response);
    } else {
        println!("{}", response.message);
    }
}

/// Runs an operation with a connected [`CliClient`], executing the D5 liveness check, optional
/// auto-start, dev-endpoint note, API-version mismatch warning, and single retry on restart
/// (or time-aware persistent retry when `persistent_reconnect == true`).
async fn run_cli<F, Fut>(ctx: CliRunContext, persistent_reconnect: bool, mut op: F) -> u8
where
    F: FnMut(CliClient) -> Fut,
    Fut: std::future::Future<Output = Result<u8, CliClientError>>,
{
    let mut config_reader = match CliConfigReader::for_current_env() {
        Ok(reader) => reader,
        Err(err) => {
            eprintln!("Error: {err}");
            return EXIT_ERROR;
        }
    };

    if let Err(code) = ensure_app_running(ctx, &mut config_reader).await {
        return code;
    }

    let mut retried_after_restart = false;
    let mut version_warning_shown = false;
    let mut dev_notice_shown = false;

    loop {
        if !dev_notice_shown && config_reader.is_dev_endpoint_active() {
            eprintln!("Note: talking to a dev CrossPaste instance.");
            dev_notice_shown = true;
        }
        let Some(endpoint) = config_reader.read_active_endpoint() else {
            if retried_after_restart {
                eprintln!("Error: CrossPaste is not running. Please start the application first.");
                return EXIT_APP_NOT_RUNNING;
            }
            retried_after_restart = true;
            if let Err(code) = ensure_app_running(ctx, &mut config_reader).await {
                return code;
            }
            continue;
        };

        let client = CliClient::new(endpoint);
        if !version_warning_shown && client.has_api_version_mismatch() {
            eprintln!(
                "Warning: CLI API version {CLI_API_VERSION} does not match the running app's version {}; consider updating both.",
                client.endpoint().api_version
            );
            version_warning_shown = true;
        }

        let attempt_start = Instant::now();
        match op(client).await {
            Ok(code) => return code,
            Err(CliClientError::AppNotRunning) => {
                if persistent_reconnect && attempt_start.elapsed() >= RETRY_BUDGET_RESET_THRESHOLD {
                    retried_after_restart = false;
                }
                if retried_after_restart {
                    eprintln!(
                        "Error: CrossPaste is not running. Please start the application first."
                    );
                    return EXIT_APP_NOT_RUNNING;
                }
                retried_after_restart = true;
                if let Err(code) = ensure_app_running(ctx, &mut config_reader).await {
                    return code;
                }
            }
            Err(err) => {
                eprintln!("Error: {err}");
                return EXIT_ERROR;
            }
        }
    }
}

async fn ensure_app_running(
    ctx: CliRunContext,
    config_reader: &mut CliConfigReader,
) -> Result<(), u8> {
    match probe_liveness(config_reader).await {
        AppLiveness::Running => Ok(()),
        AppLiveness::Starting => {
            eprintln!("CrossPaste is starting; waiting for it to become ready...");
            if wait_for_app_ready(config_reader).await {
                Ok(())
            } else {
                eprintln!(
                    "Error: Timed out waiting for CrossPaste to become ready. Please check the application manually."
                );
                Err(EXIT_ERROR)
            }
        }
        AppLiveness::NotRunning => start_app(ctx, config_reader).await,
    }
}

async fn start_app(ctx: CliRunContext, config_reader: &mut CliConfigReader) -> Result<(), u8> {
    if let Some(override_dir) = user_data_dir_override() {
        eprintln!(
            "Error: CrossPaste is not running at {} (set via {USER_DATA_DIR_ENV}). Start that instance yourself.",
            override_dir.display()
        );
        return Err(EXIT_APP_NOT_RUNNING);
    }

    let gui = is_gui_environment();
    if !consent_to_start(ctx, !gui) {
        return Err(EXIT_APP_NOT_RUNNING);
    }

    eprintln!("Starting CrossPaste...");
    if !launch_app(gui) {
        eprintln!("Error: Failed to launch CrossPaste. Please start the application manually.");
        return Err(EXIT_ERROR);
    }
    if !wait_for_app_ready(config_reader).await {
        eprintln!(
            "Error: Timed out waiting for CrossPaste to become ready. Please check the application manually."
        );
        return Err(EXIT_ERROR);
    }
    Ok(())
}

fn consent_to_start(ctx: CliRunContext, headless: bool) -> bool {
    match ctx.auto_start {
        Some(true) => true,
        Some(false) => {
            eprintln!("Error: CrossPaste is not running.");
            false
        }
        None => {
            if io::stdin().is_terminal() {
                let prompt = if headless {
                    "CrossPaste is not running. Start the headless daemon now? [Y/n]: "
                } else {
                    "CrossPaste is not running. Start it now? [Y/n]: "
                };
                let stdin = io::stdin();
                loop {
                    eprint!("{prompt}");
                    let _ = io::stderr().flush();
                    let mut line = String::new();
                    match stdin.lock().read_line(&mut line) {
                        Ok(0) | Err(_) => return false,
                        Ok(_) => match line.trim().to_ascii_lowercase().as_str() {
                            "" | "y" | "yes" => return true,
                            "n" | "no" => {
                                eprintln!("Error: CrossPaste is not running.");
                                return false;
                            }
                            _ => eprintln!("Please answer y or n."),
                        },
                    }
                }
            } else {
                eprintln!(
                    "Error: CrossPaste is not running. Use 'crosspaste --start <command>' to launch it automatically."
                );
                false
            }
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct VersionInfo<'a> {
    cli_version: &'a str,
}

fn cmd_version(ctx: CliRunContext) {
    if ctx.json {
        print_json(&VersionInfo {
            cli_version: CLI_VERSION,
        });
    } else {
        println!("CLI version:  {CLI_VERSION}");
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StatusOutput {
    running: bool,
    state: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    app_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    app_instance_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    api_version: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    port: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pasteboard_listening: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    device_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    paste_count: Option<i64>,
}

async fn cmd_status(ctx: CliRunContext) -> u8 {
    let mut config_reader = match CliConfigReader::for_current_env() {
        Ok(r) => r,
        Err(err) => {
            eprintln!("Error: {err}");
            return EXIT_ERROR;
        }
    };
    match probe_liveness(&mut config_reader).await {
        AppLiveness::Running => {
            if config_reader.is_dev_endpoint_active() {
                eprintln!("Note: talking to a dev CrossPaste instance.");
            }
            let Some(ep) = config_reader.read_active_endpoint() else {
                return print_not_ready(ctx, "Not running", "not_running");
            };
            let client = CliClient::new(ep);
            if client.has_api_version_mismatch() {
                eprintln!(
                    "Warning: CLI API version {CLI_API_VERSION} does not match the running app's version {}; consider updating both.",
                    client.endpoint().api_version
                );
            }
            match client.get_json::<CliStatusDto>("/cli/status", None).await {
                Ok(status) => {
                    if ctx.json {
                        print_json(&StatusOutput {
                            running: true,
                            state: "running",
                            app_version: Some(status.app_version),
                            app_instance_id: Some(status.app_instance_id),
                            api_version: Some(status.api_version),
                            port: Some(status.port),
                            pasteboard_listening: Some(status.pasteboard_listening),
                            device_count: Some(status.device_count),
                            paste_count: Some(status.paste_count),
                        });
                    } else {
                        let listening = if status.pasteboard_listening {
                            "Active"
                        } else {
                            "Inactive"
                        };
                        let status_text = colorize("Running", "\x1b[32m");
                        println!("CrossPaste v{}", status.app_version);
                        println!("  Status:      {status_text}");
                        println!("  Port:        {}", status.port);
                        println!("  Pasteboard:  {listening}");
                        println!("  Devices:     {}", status.device_count);
                        println!("  Pastes:      {}", status.paste_count);
                        println!("  Instance:    {}", status.app_instance_id);
                    }
                    EXIT_OK
                }
                Err(CliClientError::AppNotRunning) => {
                    print_not_ready(ctx, "Not running", "not_running")
                }
                Err(err) => match probe_liveness(&mut config_reader).await {
                    AppLiveness::Running => {
                        eprintln!("Error: {err}");
                        EXIT_ERROR
                    }
                    AppLiveness::Starting => print_not_ready(ctx, "Starting", "starting"),
                    AppLiveness::NotRunning => print_not_ready(ctx, "Not running", "not_running"),
                },
            }
        }
        AppLiveness::Starting => print_not_ready(ctx, "Starting", "starting"),
        AppLiveness::NotRunning => print_not_ready(ctx, "Not running", "not_running"),
    }
}

fn print_not_ready(ctx: CliRunContext, label: &str, state: &'static str) -> u8 {
    if ctx.json {
        print_json(&StatusOutput {
            running: false,
            state,
            app_version: None,
            app_instance_id: None,
            api_version: None,
            port: None,
            pasteboard_listening: None,
            device_count: None,
            paste_count: None,
        });
    } else {
        let code = if state == "starting" {
            "\x1b[33m"
        } else {
            "\x1b[31m"
        };
        println!("CrossPaste");
        println!("  Status:      {}", colorize(label, code));
    }
    EXIT_APP_NOT_RUNNING
}

async fn cmd_copy(ctx: CliRunContext, content: String) -> u8 {
    run_cli(ctx, false, |client| {
        let content = content.clone();
        async move {
            let body = serde_json::to_string(&CliCopyRequest { text: content })
                .map_err(|e| CliClientError::Other(e.to_string()))?;
            let response: CliCopyResponse = client.post_json("/cli/copy", &body, None).await?;
            if ctx.json {
                print_json(&response);
            } else {
                println!("Copied to CrossPaste (id={}).", response.id);
            }
            Ok(EXIT_OK)
        }
    })
    .await
}

async fn cmd_paste(ctx: CliRunContext, args: PasteArgs) -> u8 {
    run_cli(ctx, false, |client| {
        let raw = args.raw;
        let summary = args.summary;
        let no_newline = args.no_newline;
        let id = args.id;
        async move {
            let base = id
                .map(|id| format!("/cli/paste/{id}"))
                .unwrap_or_else(|| "/cli/paste/latest".to_owned());
            let path = if raw {
                format!("{base}?includeRaw=true")
            } else {
                base
            };
            let detail: CliPasteDetailDto = client.get_json(&path, None).await?;
            if raw && detail.type_name == "image" {
                return Ok(stream_raw_image(&detail));
            }
            if raw {
                if detail.raw_content.is_none() && detail.content.is_some() {
                    eprintln!(
                        "Error: the running CrossPaste app does not support --raw yet; update (or restart) the app, or use --summary instead."
                    );
                    return Ok(EXIT_ERROR);
                }
                return Ok(print_content_only(
                    &detail,
                    detail.raw_content.as_deref(),
                    no_newline,
                ));
            }
            if summary {
                return Ok(print_content_only(
                    &detail,
                    detail.content.as_deref(),
                    no_newline,
                ));
            }
            if ctx.json {
                print_json(&detail);
                return Ok(EXIT_OK);
            }
            let fav = if detail.tagged { " [tagged]" } else { "" };
            let remote = if detail.remote { " (remote)" } else { "" };
            println!("Paste #{}{fav}{remote}", detail.id);
            println!("  Type:    {}", detail.type_name);
            println!("  Source:  {}", detail.source.as_deref().unwrap_or("-"));
            println!("  Size:    {}", format_size(detail.size));
            println!("  Time:    {}", format_relative_time(detail.create_time));
            println!("  Hash:    {}", detail.hash);
            if !detail.file_paths.is_empty() {
                println!("  Files:");
                for file_path in &detail.file_paths {
                    println!("    {file_path}");
                }
            }
            if let Some(content) = &detail.content
                && detail.file_paths.is_empty()
            {
                println!("  Content:");
                for line in content.lines() {
                    println!("    {line}");
                }
            }
            if detail.type_name == "image" && io::stdout().is_terminal() {
                render_paste_inline_images(&client, &detail).await;
            }
            Ok(EXIT_OK)
        }
    })
    .await
}

async fn render_paste_inline_images(client: &CliClient, detail: &CliPasteDetailDto) {
    let stdin_tty = io::stdin().is_terminal();
    let stdout_tty = io::stdout().is_terminal();
    let Some(display) = resolve_terminal_image_display(stdin_tty, stdout_tty) else {
        return;
    };
    let term_width = terminal_size().width as i64;
    let (sixel_w, sixel_h) = sixel_pixel_box(term_width, i64::from(MAX_BOX_PX), display);
    let mut renderer = InlineImageRenderer::new(
        Some(display.protocol),
        |chunk| {
            let mut stdout = io::stdout().lock();
            let _ = stdout.write_all(chunk.as_bytes());
            let _ = stdout.flush();
        },
        |note| println!("  {note}"),
    );
    renderer
        .render(&detail.file_paths, |index| async move {
            match client
                .get_raw_image(detail.id, index, sixel_w, sixel_h)
                .await
            {
                Ok(img) => SixelFetchOutcome::Image(img),
                Err(CliClientError::Http {
                    status: 503,
                    has_server_message: true,
                    message,
                }) => SixelFetchOutcome::Unavailable(message),
                Err(_) => SixelFetchOutcome::Skip,
            }
        })
        .await;
}

fn print_content_only(detail: &CliPasteDetailDto, content: Option<&str>, no_newline: bool) -> u8 {
    let Some(content) = content else {
        eprintln!(
            "Error: paste #{} ({}) has no content.",
            detail.id, detail.type_name
        );
        return EXIT_ERROR;
    };
    let mut stdout = io::stdout().lock();
    let res = if no_newline {
        stdout.write_all(content.as_bytes())
    } else {
        stdout
            .write_all(content.as_bytes())
            .and_then(|_| stdout.write_all(b"\n"))
    };
    if let Err(err) = res {
        eprintln!("Error: failed to write output: {err}");
        return EXIT_ERROR;
    }
    let _ = stdout.flush();
    EXIT_OK
}

fn stream_raw_image(detail: &CliPasteDetailDto) -> u8 {
    match detail.file_paths.as_slice() {
        [] => {
            eprintln!(
                "Error: the running CrossPaste app does not expose image file paths yet; update (or restart) the app."
            );
            EXIT_ERROR
        }
        [single] => match File::open(single) {
            Ok(mut file) => {
                let mut stdout = io::stdout().lock();
                if let Err(err) = io::copy(&mut file, &mut stdout) {
                    eprintln!(
                        "Error: cannot read the stored image of paste #{}: {err}",
                        detail.id
                    );
                    return EXIT_ERROR;
                }
                let _ = stdout.flush();
                EXIT_OK
            }
            Err(err) => {
                eprintln!(
                    "Error: cannot read the stored image of paste #{}: {err}",
                    detail.id
                );
                EXIT_ERROR
            }
        },
        many => {
            eprintln!(
                "Error: paste #{} contains {} images; --raw needs a single image. Paths:",
                detail.id,
                many.len()
            );
            for path in many {
                eprintln!("  {path}");
            }
            EXIT_ERROR
        }
    }
}

pub fn build_list_query(
    limit: i64,
    types: &[String],
    tag: Option<&str>,
    sort: Option<SortOrder>,
    query: Option<&str>,
) -> String {
    let mut serializer = form_urlencoded::Serializer::new(String::new());
    if let Some(q) = query {
        serializer.append_pair("q", q);
    }
    serializer.append_pair("limit", &limit.to_string());
    for ty in types {
        serializer.append_pair("type", ty);
    }
    if let Some(tag) = tag {
        serializer.append_pair("tag", tag);
    }
    if let Some(sort) = sort {
        serializer.append_pair("sort", sort.as_str());
    }
    format!("?{}", serializer.finish())
}

pub fn build_watch_query(types: &[String], tag: Option<&str>) -> String {
    if types.is_empty() && tag.is_none() {
        return String::new();
    }
    let mut serializer = form_urlencoded::Serializer::new(String::new());
    for ty in types {
        serializer.append_pair("type", ty);
    }
    if let Some(tag) = tag {
        serializer.append_pair("tag", tag);
    }
    format!("?{}", serializer.finish())
}

async fn cmd_history(ctx: CliRunContext, args: HistoryArgs) -> u8 {
    let joined_query = args.query.join(" ");
    let search_query = (!joined_query.trim().is_empty()).then_some(joined_query);
    let format = args.format.unwrap_or(if ctx.json {
        ListFormat::Json
    } else {
        ListFormat::Table
    });

    run_cli(ctx, false, |client| {
        let qs = build_list_query(
            args.limit,
            &args.types,
            args.tag.as_deref(),
            args.sort,
            search_query.as_deref(),
        );
        let search_query = search_query.clone();
        async move {
            let list: CliPasteListDto = client.get_json(&format!("/cli/history{qs}"), None).await?;
            match format {
                ListFormat::Json => print_json(&list),
                ListFormat::Id => {
                    for item in &list.items {
                        println!("{}", item.id);
                    }
                }
                ListFormat::Table => {
                    if list.items.is_empty() {
                        match search_query {
                            None => println!("No pastes found."),
                            Some(q) => println!("No results found for \"{q}\"."),
                        }
                    } else {
                        println!("{} of {} pastes:", list.items.len(), list.total);
                        println!();
                        print_paste_rows(&list.items, true, true);
                    }
                }
            }
            Ok(EXIT_OK)
        }
    })
    .await
}

async fn cmd_pick(ctx: CliRunContext, args: PickArgs) -> u8 {
    // External SIGTERM/SIGHUP/SIGINT/console-close must never strand the shell in raw mode on the
    // alternate screen (in-band Ctrl-C arrives as a key event).
    install_terminal_guard();

    // Probe once before entering raw mode: the Sixel DA1 probe runs its own raw-mode transaction,
    // and Ctrl-E editor round-trips reuse the cached result.
    let image_display =
        resolve_terminal_image_display(io::stdin().is_terminal(), io::stdout().is_terminal());

    let mut session_state: Option<PickState> = None;
    loop {
        match run_pick_session(ctx, &args, &mut session_state, image_display).await {
            PickSessionResult::Done(code) => return code,
            PickSessionResult::Edit(paste_id) => {
                let edit_code = cmd_edit(ctx, Some(paste_id)).await;
                if edit_code != EXIT_OK {
                    return edit_code;
                }
            }
        }
    }
}

enum PickSessionResult {
    Done(u8),
    Edit(i64),
}

async fn run_pick_session(
    ctx: CliRunContext,
    args: &PickArgs,
    session_state: &mut Option<PickState>,
    image_display: Option<TerminalImageDisplay>,
) -> PickSessionResult {
    let state_slot = std::sync::Arc::new(std::sync::Mutex::new(session_state.take()));
    let outcome_slot = std::sync::Arc::new(std::sync::Mutex::new(None::<PickOutcome>));

    let exit_code = run_cli(ctx, false, |client| {
        let state_slot = state_slot.clone();
        let outcome_slot = outcome_slot.clone();
        let initial_query = args.query.clone();
        let initial_types = args.types.clone();
        let initial_tag = args.tag.clone();
        let initial_sort = args.sort;
        let limit = args.limit;
        async move {
            let existing = state_slot.lock().unwrap_or_else(|e| e.into_inner()).take();
            let mut state = match existing {
                Some(existing) => existing,
                None => {
                    create_pick_state(
                        &client,
                        &initial_query,
                        &initial_types,
                        initial_tag.as_deref(),
                        initial_sort,
                    )
                    .await
                }
            };

            let mut tui = PickTui::new(client.clone(), &mut state, limit, image_display);
            let run_result = tui.run().await;
            *state_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(state);

            let outcome = run_result?;
            if let PickOutcome::Copied(ref item) = outcome {
                let response = copy_paste_by_id(&client, item.id).await?;
                report_picked_copy(ctx, item, &response);
            }
            *outcome_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(outcome);
            Ok(EXIT_OK)
        }
    })
    .await;

    *session_state = state_slot.lock().unwrap_or_else(|e| e.into_inner()).take();
    if exit_code != EXIT_OK {
        return PickSessionResult::Done(exit_code);
    }

    match outcome_slot
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
    {
        Some(PickOutcome::Copied(_)) => PickSessionResult::Done(EXIT_OK),
        Some(PickOutcome::Edit(item)) => PickSessionResult::Edit(item.id),
        Some(PickOutcome::Cancelled) => PickSessionResult::Done(EXIT_CANCELLED),
        None => PickSessionResult::Done(EXIT_OK),
    }
}

async fn create_pick_state(
    client: &CliClient,
    query_words: &[String],
    types: &[String],
    tag: Option<&str>,
    sort: Option<SortOrder>,
) -> PickState {
    let tag_names: Vec<String> = client
        .get_json::<Vec<CliTagDto>>("/cli/tags", None)
        .await
        .map(|tags| tags.into_iter().map(|t| t.name).collect())
        .unwrap_or_default();

    let resolved_tag = tag.map(|given| {
        tag_names
            .iter()
            .find(|t| t.eq_ignore_ascii_case(given))
            .cloned()
            .unwrap_or_else(|| given.to_owned())
    });

    PickState::new(
        sanitize_terminal_text(&query_words.join(" ")),
        PickFilters {
            types: types.iter().map(|t| t.to_ascii_lowercase()).collect(),
            tag: resolved_tag,
            sort_newest: sort != Some(SortOrder::Oldest),
        },
        tag_names,
    )
}

async fn copy_paste_by_id(client: &CliClient, id: i64) -> Result<CliMessageDto, CliClientError> {
    match client
        .post_json::<CliMessageDto>(&format!("/cli/paste/{id}/copy"), "", None)
        .await
    {
        Ok(resp) => Ok(resp),
        Err(CliClientError::Http {
            status: 404,
            has_server_message: false,
            ..
        }) => Err(CliClientError::Other(
            "the running CrossPaste app does not support pick's copy yet; update (or restart) the app."
                .to_owned(),
        )),
        Err(err) => Err(err),
    }
}

fn report_picked_copy(ctx: CliRunContext, item: &CliPasteSummaryDto, response: &CliMessageDto) {
    if ctx.json {
        print_json(response);
        return;
    }
    let check = colorize("✔", "\x1b[32m");
    println!(
        "{check} Copied #{} ({}, {})",
        item.id,
        item.type_name,
        format_size(item.size)
    );
}

async fn cmd_watch(ctx: CliRunContext, args: WatchArgs) -> u8 {
    let format = args.format.unwrap_or(if ctx.json {
        WatchFormat::Json
    } else {
        WatchFormat::Line
    });
    let qs = build_watch_query(&args.types, args.tag.as_deref());

    run_cli(ctx, true, |client| {
        let path = format!("/cli/watch{qs}");
        async move {
            match client
                .stream_lines(&path, |line| emit_watch_event(&line, format))
                .await
            {
                Ok(()) => Ok(EXIT_OK),
                Err(CliClientError::Http {
                    status: 404,
                    has_server_message: false,
                    ..
                }) => {
                    eprintln!(
                        "Error: the running CrossPaste app does not support 'watch'; please update the app."
                    );
                    Ok(EXIT_ERROR)
                }
                Err(err) => Err(err),
            }
        }
    })
    .await
}

fn emit_watch_event(line: &str, format: WatchFormat) {
    let Ok(item) = serde_json::from_str::<CliPasteSummaryDto>(line) else {
        eprintln!("Warning: skipped an unparseable watch event.");
        return;
    };
    let mut stdout = io::stdout().lock();
    let _ = match format {
        WatchFormat::Json => writeln!(stdout, "{line}"),
        WatchFormat::Id => writeln!(stdout, "{}", item.id),
        WatchFormat::Line => writeln!(stdout, "{}", collapse_preview_whitespace(&item.preview)),
    };
    let _ = stdout.flush();
}

async fn cmd_delete(ctx: CliRunContext, id: i64) -> u8 {
    run_cli(ctx, false, |client| async move {
        let response: CliMessageDto = client
            .delete_json(&format!("/cli/paste/{id}"), None)
            .await?;
        print_message(ctx, &response);
        Ok(EXIT_OK)
    })
    .await
}

async fn cmd_devices(ctx: CliRunContext, args: DevicesArgs) -> u8 {
    match args.subcommand {
        None => {
            run_cli(ctx, false, |client| async move {
                let devices: Vec<CliDeviceDto> = client.get_json("/cli/devices", None).await?;
                if ctx.json {
                    print_json(&devices);
                } else if devices.is_empty() {
                    println!("No paired devices.");
                } else {
                    println!("{} device(s):", devices.len());
                    println!();
                    for device in &devices {
                        let name = device.note_name.as_deref().unwrap_or(&device.device_name);
                        let addr = device
                            .connect_host_address
                            .as_deref()
                            .map(|h| format!("{h}:{}", device.port))
                            .unwrap_or_else(|| "-".to_owned());
                        let mut perms = Vec::new();
                        if device.allow_send {
                            perms.push("send");
                        }
                        if device.allow_receive {
                            perms.push("recv");
                        }
                        println!("  {name}");
                        println!("    Platform:  {}", device.platform);
                        println!("    Version:   v{}", device.app_version);
                        println!(
                            "    State:     {}",
                            style_connect_state(device.connect_state)
                        );
                        println!("    Address:   {addr}");
                        println!("    Perms:     {}", perms.join(","));
                        println!();
                    }
                }
                Ok(EXIT_OK)
            })
            .await
        }
        Some(DevicesSubcommand::Remove { device }) => {
            run_cli(ctx, false, |client| {
                let device = device.clone();
                async move {
                    let paired: Vec<CliDeviceDto> = client.get_json("/cli/devices", None).await?;
                    let ids: Vec<String> = paired.into_iter().map(|d| d.app_instance_id).collect();
                    let id = match resolve_or_report(&device, &ids, "paired device") {
                        Ok(id) => id,
                        Err(code) => return Ok(code),
                    };
                    let resp: CliMessageDto = client
                        .delete_json(&format!("/cli/devices/{id}"), None)
                        .await?;
                    print_message(ctx, &resp);
                    Ok(EXIT_OK)
                }
            })
            .await
        }
        Some(DevicesSubcommand::Block { device }) => {
            run_cli(ctx, false, |client| {
                let device = device.clone();
                async move {
                    let nearby: Vec<CliNearbyDeviceDto> =
                        client.get_json("/cli/pair/nearby", None).await?;
                    let ids: Vec<String> = nearby.into_iter().map(|d| d.app_instance_id).collect();
                    let id = match resolve_or_report(&device, &ids, "nearby device") {
                        Ok(id) => id,
                        Err(code) => return Ok(code),
                    };
                    let resp: CliMessageDto = client
                        .post_json(&format!("/cli/devices/{id}/block"), "", None)
                        .await?;
                    print_message(ctx, &resp);
                    Ok(EXIT_OK)
                }
            })
            .await
        }
        Some(DevicesSubcommand::Unblock { device }) => {
            if device.trim().is_empty() {
                eprintln!("Error: device id must not be blank");
                return EXIT_USAGE;
            }
            run_cli(ctx, false, |client| {
                let device = device.clone();
                async move {
                    let resp: CliMessageDto = client
                        .delete_json(&format!("/cli/devices/{device}/block"), None)
                        .await?;
                    print_message(ctx, &resp);
                    Ok(EXIT_OK)
                }
            })
            .await
        }
    }
}

fn resolve_or_report(input: &str, ids: &[String], kind: &str) -> Result<String, u8> {
    match resolve_device_id(input, ids) {
        DeviceIdResolution::Resolved(id) => Ok(id),
        DeviceIdResolution::NotFound => {
            eprintln!("Error: no {kind} matches '{input}'");
            Err(EXIT_USAGE)
        }
        DeviceIdResolution::Ambiguous(matches) => {
            eprintln!(
                "Error: '{input}' matches several devices: {}",
                matches.join(", ")
            );
            Err(EXIT_USAGE)
        }
    }
}

fn style_connect_state(state: i32) -> String {
    let (name, ansi) = match state {
        0 => ("Connected", "\x1b[32m"),
        1 => ("Connecting", "\x1b[33m"),
        2 => ("Disconnected", "\x1b[31m"),
        3 => ("Unmatched", "\x1b[31m"),
        4 => ("Unverified", "\x1b[31m"),
        5 => ("Incompatible", "\x1b[31m"),
        _ => ("Unknown", "\x1b[31m"),
    };
    colorize(name, ansi)
}

fn colorize(text: &str, ansi: &str) -> String {
    if io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none() {
        format!("{ansi}{text}\x1b[0m")
    } else {
        text.to_owned()
    }
}

async fn cmd_tags(ctx: CliRunContext, args: TagsArgs) -> u8 {
    match args.subcommand {
        None => {
            run_cli(ctx, false, |client| async move {
                let tags: Vec<CliTagDto> = client.get_json("/cli/tags", None).await?;
                if ctx.json {
                    print_json(&tags);
                } else if tags.is_empty() {
                    println!("No tags defined.");
                } else {
                    println!("{} tag(s):", tags.len());
                    println!();
                    for tag in &tags {
                        println!("  #{}  {}", tag.id, tag.name);
                    }
                }
                Ok(EXIT_OK)
            })
            .await
        }
        Some(TagsSubcommand::Create { name }) => {
            run_cli(ctx, false, |client| {
                let name = name.clone();
                async move {
                    let body = serde_json::to_string(&CliTagCreateRequest { name })
                        .map_err(|e| CliClientError::Other(e.to_string()))?;
                    let tag: CliTagDto = client.post_json("/cli/tags", &body, None).await?;
                    if ctx.json {
                        print_json(&tag);
                    } else {
                        println!("Tag '{}' created (id={}).", tag.name, tag.id);
                    }
                    Ok(EXIT_OK)
                }
            })
            .await
        }
        Some(TagsSubcommand::Delete { id }) => {
            run_cli(ctx, false, |client| async move {
                let resp: CliMessageDto =
                    client.delete_json(&format!("/cli/tags/{id}"), None).await?;
                print_message(ctx, &resp);
                Ok(EXIT_OK)
            })
            .await
        }
    }
}

async fn cmd_config(ctx: CliRunContext, args: ConfigArgs) -> u8 {
    match args.subcommand {
        None => {
            run_cli(ctx, false, |client| async move {
                let config: Map<String, Value> = client.get_json("/cli/config", None).await?;
                if ctx.json {
                    print_json(&config);
                } else {
                    println!("Configuration:");
                    println!();
                    let mut entries: Vec<(&String, &Value)> = config.iter().collect();
                    entries.sort_by(|a, b| a.0.cmp(b.0));
                    let max_len = entries.iter().map(|(k, _)| k.len()).max().unwrap_or(0);
                    for (k, v) in entries {
                        let rendered = match v {
                            Value::String(s) => s.clone(),
                            other => other.to_string(),
                        };
                        println!("  {k:<max_len$}  {rendered}");
                    }
                }
                Ok(EXIT_OK)
            })
            .await
        }
        Some(ConfigSubcommand::Set { key, value }) => {
            run_cli(ctx, false, |client| {
                let key = key.clone();
                let value = value.clone();
                async move {
                    let body = serde_json::to_string(&CliConfigSetRequest { key, value })
                        .map_err(|e| CliClientError::Other(e.to_string()))?;
                    let resp: CliMessageDto = client.put_json("/cli/config", &body, None).await?;
                    print_message(ctx, &resp);
                    Ok(EXIT_OK)
                }
            })
            .await
        }
    }
}

async fn cmd_edit(ctx: CliRunContext, id: Option<i64>) -> u8 {
    let editor = resolve_editor();
    let fetched = std::sync::Arc::new(std::sync::Mutex::new(None::<CliPasteDetailDto>));
    let fetch_code = run_cli(ctx, false, |client| {
        let fetched = fetched.clone();
        async move {
            let base = id
                .map(|id| format!("/cli/paste/{id}"))
                .unwrap_or_else(|| "/cli/paste/latest".to_owned());
            let detail: CliPasteDetailDto = client
                .get_json(&format!("{base}?includeRaw=true"), None)
                .await?;
            *fetched.lock().unwrap_or_else(|e| e.into_inner()) = Some(detail);
            Ok(EXIT_OK)
        }
    })
    .await;
    if fetch_code != EXIT_OK {
        return fetch_code;
    }
    let Some(detail) = fetched.lock().unwrap_or_else(|e| e.into_inner()).take() else {
        return EXIT_ERROR;
    };

    if !EDITABLE_PASTE_TYPES.contains(&detail.type_name.as_str()) {
        eprintln!(
            "Error: paste #{} ({}) cannot be edited as text.",
            detail.id, detail.type_name
        );
        return EXIT_ERROR;
    }
    let Some(original) = detail.raw_content.as_deref().or(detail.content.as_deref()) else {
        eprintln!(
            "Error: paste #{} ({}) cannot be edited as text.",
            detail.id, detail.type_name
        );
        return EXIT_ERROR;
    };

    let temp_dir = match create_private_edit_temp_dir() {
        Ok(dir) => dir,
        Err(_) => {
            eprintln!("Error: could not create a private temporary directory for editing.");
            return EXIT_ERROR;
        }
    };
    let temp_file = temp_dir
        .path()
        .join(edit_temp_file_name(detail.id, &detail.type_name));
    if let Err(err) = fs::write(&temp_file, original) {
        eprintln!(
            "Error: cannot write the edit file {}: {err}",
            temp_file.display()
        );
        return EXIT_ERROR;
    }

    match run_editor(&editor, &temp_file) {
        Ok(0) => {}
        Ok(status) => {
            eprintln!("Error: editor '{editor}' failed (status {status}); paste left as is.");
            return EXIT_ERROR;
        }
        Err(err) => {
            eprintln!("Error: failed to launch editor '{editor}': {err}");
            return EXIT_ERROR;
        }
    }

    let raw_edited = match fs::read_to_string(&temp_file) {
        Ok(content) => content,
        Err(err) => {
            eprintln!(
                "Error: cannot read the edited file back from {}: {err}",
                temp_file.display()
            );
            return EXIT_ERROR;
        }
    };
    let edited = normalize_edited_content(original, &raw_edited);
    if edited == original {
        println!("No changes; paste left as is.");
        return EXIT_OK;
    }
    if edited.is_empty() {
        eprintln!("Error: edited content is empty; paste left as is.");
        return EXIT_ERROR;
    }

    let paste_id = detail.id;
    let expected_hash = detail.hash;
    run_cli(ctx, false, |client| {
        let edited = edited.clone();
        let expected_hash = expected_hash.clone();
        async move {
            let body = serde_json::to_string(&CliPasteUpdateRequest {
                content: edited,
                expected_hash,
            })
            .map_err(|e| CliClientError::Other(e.to_string()))?;
            match client
                .put_json::<CliMessageDto>(&format!("/cli/paste/{paste_id}"), &body, None)
                .await
            {
                Ok(resp) => {
                    print_message(ctx, &resp);
                    Ok(EXIT_OK)
                }
                Err(CliClientError::Http {
                    status: 404,
                    has_server_message: false,
                    ..
                }) => {
                    eprintln!(
                        "Error: the running CrossPaste app does not support editing pastes in place; please update the app."
                    );
                    Ok(EXIT_ERROR)
                }
                Err(err) => Err(err),
            }
        }
    })
    .await
}

async fn cmd_pair(ctx: CliRunContext, target: Option<String>) -> u8 {
    run_cli(ctx, false, |client| {
        let target = target.clone();
        async move {
            let target_id = match target {
                Some(id) => id,
                None => match select_pair_device(&client).await? {
                    Some(id) => id,
                    None => return Ok(EXIT_ERROR),
                },
            };

            eprintln!("Contacting the device...");
            let init_body = serde_json::to_string(&CliPairInitiateRequest {
                app_instance_id: target_id,
            })
            .map_err(|e| CliClientError::Other(e.to_string()))?;
            let session: CliPairSessionDto = client
                .post_json("/cli/pair/initiate", &init_body, Some(INITIATE_TIMEOUT))
                .await?;

            let code_label = if session.credential_type == "V3_PIN" {
                "PIN"
            } else {
                "code"
            };
            eprintln!();
            eprintln!(
                "'{}' now shows a 6-digit {code_label}. Confirm on that device if prompted.",
                sanitize_terminal_text(&session.device_name)
            );
            if let Some(fp) = &session.peer_fingerprint
                && !fp.is_empty()
            {
                eprintln!("Peer key fingerprint: {fp}");
            }

            let mut paired = false;
            let mut attempts = 0usize;
            while attempts < MAX_CODE_ATTEMPTS {
                eprint!("Enter the {code_label} (input hidden, q to cancel): ");
                let _ = io::stderr().flush();
                let input = read_line_no_echo();
                eprintln!();
                let Some(raw) = input else {
                    eprintln!("Pairing cancelled.");
                    break;
                };
                let trimmed = raw.trim();
                if trimmed.eq_ignore_ascii_case("q") {
                    eprintln!("Pairing cancelled.");
                    break;
                }
                if trimmed.len() != 6 || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
                    eprintln!("The {code_label} must be exactly 6 digits.");
                    continue;
                }
                attempts += 1;
                let submit_body = serde_json::to_string(&CliPairSubmitRequest {
                    session_id: session.session_id.clone(),
                    code: trimmed.to_owned(),
                })
                .map_err(|e| CliClientError::Other(e.to_string()))?;
                let result: CliPairSubmitResultDto = client
                    .post_json("/cli/pair/submit", &submit_body, Some(SUBMIT_TIMEOUT))
                    .await?;
                if result.paired {
                    if ctx.json {
                        print_json(&result);
                    } else {
                        println!("{}", result.message);
                    }
                    paired = true;
                    break;
                }
                eprintln!("{}", result.message);
                if !result.retryable {
                    break;
                }
            }

            if !paired {
                if attempts >= MAX_CODE_ATTEMPTS {
                    eprintln!("Error: Too many failed attempts.");
                }
                if let Ok(cancel_body) = serde_json::to_string(&CliPairCancelRequest {
                    session_id: session.session_id,
                }) {
                    let _ = client
                        .post_json::<CliMessageDto>("/cli/pair/cancel", &cancel_body, None)
                        .await;
                }
                return Ok(EXIT_ERROR);
            }
            Ok(EXIT_OK)
        }
    })
    .await
}

struct PairCandidate {
    app_instance_id: String,
    display_name: String,
    platform: String,
    app_version: String,
    unsupported: bool,
}

async fn select_pair_device(client: &CliClient) -> Result<Option<String>, CliClientError> {
    eprintln!("Searching for nearby devices...");
    let nearby: Vec<CliNearbyDeviceDto> = client
        .get_json("/cli/pair/nearby?refresh=true", Some(NEARBY_TIMEOUT))
        .await?;
    let devices: Vec<CliDeviceDto> = client.get_json("/cli/devices", None).await?;
    let mut candidates: Vec<PairCandidate> = nearby
        .iter()
        .map(|d| PairCandidate {
            app_instance_id: d.app_instance_id.clone(),
            display_name: d.device_name.clone(),
            platform: d.platform.clone(),
            app_version: d.app_version.clone(),
            unsupported: d.credential_type == "QR_BEARER_TOKEN",
        })
        .collect();
    for dev in devices {
        if dev.connect_state == 4
            && !nearby
                .iter()
                .any(|n| n.app_instance_id == dev.app_instance_id)
        {
            candidates.push(PairCandidate {
                app_instance_id: dev.app_instance_id,
                display_name: dev.note_name.unwrap_or(dev.device_name),
                platform: dev.platform,
                app_version: dev.app_version,
                unsupported: false,
            });
        }
    }

    if candidates.is_empty() {
        eprintln!(
            "Error: No devices available for pairing. Make sure CrossPaste is running on the other device and both are on the same network."
        );
        return Ok(None);
    }

    eprintln!();
    for (idx, c) in candidates.iter().enumerate() {
        let marker = if c.unsupported {
            " (app too old for CLI pairing)"
        } else {
            ""
        };
        eprintln!(
            "  {}. {} ({} v{}){marker}",
            idx + 1,
            sanitize_terminal_text(&c.display_name),
            c.platform,
            c.app_version
        );
    }
    eprintln!();

    let stdin = io::stdin();
    loop {
        eprint!("Select a device [1-{}], or q to cancel: ", candidates.len());
        let _ = io::stderr().flush();
        let mut line = String::new();
        match stdin.lock().read_line(&mut line) {
            Ok(0) | Err(_) => return Ok(None),
            Ok(_) => {
                let answer = line.trim();
                if answer.eq_ignore_ascii_case("q") {
                    return Ok(None);
                }
                if let Ok(index) = answer.parse::<usize>()
                    && (1..=candidates.len()).contains(&index)
                {
                    return Ok(Some(candidates[index - 1].app_instance_id.clone()));
                }
                eprintln!("Please enter a number between 1 and {}.", candidates.len());
            }
        }
    }
}

async fn cmd_token(ctx: CliRunContext, args: TokenArgs) -> u8 {
    // Fix the wall-clock deadline before `run_cli` so a restart retry shares the same budget.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(args.timeout);
    run_cli(ctx, false, |client| async move {
        let mut io = StdTokenIo;
        execute_token(
            args.wait,
            args.timeout,
            deadline,
            ctx.json,
            TOKEN_POLL_INTERVAL,
            &mut io,
            |arm| {
                let client = client.clone();
                let path = arm.request_path();
                // In --wait mode let the shared wall-clock `deadline` in `execute_token` govern
                // timeout rather than cutting off slow requests at the 5s transport default; add
                // a small margin so the outer deadline always wins cleanly and falls through to
                // the empty snapshot instead of surfacing a transport timeout error.
                let request_timeout = args.wait.then(|| {
                    deadline
                        .saturating_duration_since(tokio::time::Instant::now())
                        .saturating_add(Duration::from_secs(1))
                });
                async move {
                    client
                        .get_json::<CliPairTokenDto>(&path, request_timeout)
                        .await
                }
            },
        )
        .await
    })
    .await
}

fn run_direct_pair(target: &str) -> ExitCode {
    let to: HostAndPort = match pair_command::parse_target(target) {
        Ok(to) => to,
        Err(err) => {
            eprintln!("Error: {err}");
            return ExitCode::from(EXIT_USAGE);
        }
    };
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("Error: failed to start the async runtime: {err}");
            return ExitCode::from(EXIT_ERROR);
        }
    };
    let bootstrap = match bootstrap::bootstrap() {
        Ok(b) => b,
        Err(err) => {
            eprintln!("Error: CrossPaste failed to bootstrap: {err}");
            return ExitCode::from(EXIT_ERROR);
        }
    };
    runtime.block_on(async move {
        let Some(app) = open_with_logging(bootstrap) else {
            return ExitCode::from(EXIT_ERROR);
        };
        match pair_command::run_pair(&app, &to).await {
            Ok(()) => ExitCode::from(EXIT_OK),
            Err(err) => {
                eprintln!("{err}");
                ExitCode::from(EXIT_ERROR)
            }
        }
    })
}

fn run_direct_send_file(args: SendFileArgs) -> ExitCode {
    let parsed = match send_command::parse([
        OsString::from("crosspaste"),
        OsString::from(send_command::SEND_COMMAND),
        OsString::from(args.paste_id.to_string()),
        OsString::from(args.peer_id),
    ]) {
        Ok(Some(cmd)) => cmd,
        Ok(None) => return ExitCode::from(EXIT_USAGE),
        Err(err) => {
            eprintln!("Error: {err}");
            return ExitCode::from(EXIT_USAGE);
        }
    };
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("Error: failed to start the async runtime: {err}");
            return ExitCode::from(EXIT_ERROR);
        }
    };
    let bootstrap = match bootstrap::bootstrap() {
        Ok(b) => b,
        Err(err) => {
            eprintln!("Error: CrossPaste failed to bootstrap: {err}");
            return ExitCode::from(EXIT_ERROR);
        }
    };
    runtime.block_on(send_command::run(bootstrap, parsed))
}

fn run_headless() -> ExitCode {
    let mut host = match ServiceHost::start(LaunchMode::Headless) {
        Ok(host) => host,
        Err(ServiceHostError::AlreadyRunning { running_pid }) => {
            let pid = running_pid
                .map(|pid| format!(" (pid {pid})"))
                .unwrap_or_default();
            eprintln!(
                "Error: another CrossPaste instance is already running{pid}. \
                 Only one CrossPaste process (desktop app or headless daemon) can run per user."
            );
            return ExitCode::from(EXIT_ERROR);
        }
        Err(error) => {
            tracing::error!("{error}");
            return ExitCode::from(EXIT_ERROR);
        }
    };

    let pins = host.runtime_handle().zip(host.app()).map(|(rt, app)| {
        let sessions = app
            .pairing_protocol_v3_service
            .session_store()
            .subscribe_ui_sessions();
        rt.spawn(pin_display::run(sessions))
    });
    tracing::info!("CrossPaste started in headless mode");
    host.block_on(shutdown_signal());
    if let Some(pins) = pins {
        pins.abort();
    }
    host.shutdown();
    tracing::info!("CrossPaste stopped");
    ExitCode::from(EXIT_OK)
}

async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(e) = tokio::signal::ctrl_c().await {
            tracing::error!("failed to listen for Ctrl-C: {e}");
            std::future::pending::<()>().await;
        }
    };

    #[cfg(unix)]
    let terminate = async {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut sigterm) => {
                sigterm.recv().await;
            }
            Err(e) => {
                tracing::error!("failed to listen for SIGTERM: {e}");
                std::future::pending::<()>().await;
            }
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generate_completion_flag_parses_supported_shells_case_insensitively() {
        for (arg, expected) in [
            ("bash", CompletionShell::Bash),
            ("ZSH", CompletionShell::Zsh),
            ("Fish", CompletionShell::Fish),
            ("powershell", CompletionShell::Powershell),
            ("elvish", CompletionShell::Elvish),
        ] {
            let cli = RootCli::try_parse_from(["crosspaste", "--generate-completion", arg])
                .unwrap_or_else(|e| panic!("failed to parse shell {arg}: {e}"));
            assert_eq!(cli.generate_completion, Some(expected));
        }

        assert!(
            RootCli::try_parse_from(["crosspaste", "--generate-completion", "unknown"]).is_err()
        );
    }

    #[test]
    fn write_completion_script_emits_non_empty_scripts_with_subcommands() {
        for shell in [
            CompletionShell::Bash,
            CompletionShell::Zsh,
            CompletionShell::Fish,
            CompletionShell::Powershell,
            CompletionShell::Elvish,
        ] {
            let mut buf = Vec::new();
            write_completion_script(shell, &mut buf);
            let script = String::from_utf8(buf).expect("completion script should be valid UTF-8");
            assert!(
                !script.trim().is_empty(),
                "empty completion script for {shell:?}"
            );
            assert!(
                script.contains("crosspaste"),
                "missing command name in {shell:?} script"
            );
            assert!(
                script.contains("history") && script.contains("status") && script.contains("pick"),
                "missing core subcommands in {shell:?} script"
            );
        }
    }
}
