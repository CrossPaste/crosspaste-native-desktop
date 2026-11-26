using CrossPaste.FFI;

namespace CrossPaste.Core;

/// <summary>
/// Validation and formatting helpers for the built-in MCP Server settings sub-page,
/// matching Kotlin <c>McpContentView.kt</c> and macOS <c>McpExtensionView</c>.
/// </summary>
public static class McpExtensionConfig
{
    public const ushort DefaultPort = 13130;
    public const int MinPort = 1024;
    public const int MaxPort = 65535;
    public const string HttpPath = "/mcp";

    public static ushort ResolvePort(ushort rawPort) =>
        rawPort >= MinPort ? rawPort : DefaultPort;

    public static string EndpointUrl(ushort port) =>
        $"http://127.0.0.1:{ResolvePort(port)}{HttpPath}";

    public static string ClaudeCommand(ushort port) =>
        $"claude mcp add --transport http crosspaste {EndpointUrl(port)}";

    public static bool TryParseValidPort(string? raw, out ushort port)
    {
        if (!string.IsNullOrWhiteSpace(raw)
            && int.TryParse(raw.Trim(), out var parsed)
            && parsed >= MinPort
            && parsed <= MaxPort)
        {
            port = (ushort)parsed;
            return true;
        }

        port = 0;
        return false;
    }
}

/// <summary>
/// Validation helpers for the Extensions Proxy section (matching Kotlin <c>ProxySection.kt</c>
/// and macOS <c>ProxySectionCard</c>).
/// </summary>
public static class ProxySettingsHelper
{
    public const string ProtocolHttp = "HTTP";
    public const string ProtocolSocks = "SOCKS";

    public static string NormalizeProtocol(string? protocol) =>
        string.Equals(protocol?.Trim(), ProtocolSocks, StringComparison.OrdinalIgnoreCase)
            ? ProtocolSocks
            : ProtocolHttp;

    public static bool TryValidateManualProxy(
        string? rawHost,
        string? rawPort,
        out string trimmedHost,
        out string trimmedPort)
    {
        trimmedHost = rawHost?.Trim() ?? string.Empty;
        trimmedPort = rawPort?.Trim() ?? string.Empty;

        if (string.IsNullOrEmpty(trimmedHost))
        {
            return false;
        }

        if (!int.TryParse(trimmedPort, out var portNum) || portNum < 1 || portNum > 65535)
        {
            return false;
        }

        return true;
    }
}

/// <summary>
/// Windows CLI tool status copy and action keys matching Kotlin <c>CliToolSettingView.kt</c>.
/// </summary>
public static class CliToolPresentation
{
    public static CliToolStatus DefaultProbingStatus() => new(
        State: CliSymlinkState.Probing,
        CommandName: "crosspaste-cli",
        BinaryPath: null,
        LinkPath: string.Empty,
        Shells: Array.Empty<ShellAvailability>());

    public static string TitleKey(CliSymlinkState state) => "command_line";

    public static string SubtitleKey(CliSymlinkState state, bool isDebugBuild) => state switch
    {
        CliSymlinkState.Translocated => "cli_tool_translocated_desc",
        CliSymlinkState.Conflict => "cli_tool_conflict_desc",
        CliSymlinkState.ExternallyManaged => "cli_tool_external_desc",
        CliSymlinkState.BinaryMissing => isDebugBuild ? "cli_binary_missing_dev_desc" : "cli_binary_missing_desc",
        CliSymlinkState.NotInstalled => "cli_tool_windows_path_desc",
        CliSymlinkState.NeedsRepair => "cli_tool_windows_shadowed_desc",
        _ => "install_cli_tool_desc",
    };

    public static string ActionKey(CliSymlinkState state) => state switch
    {
        CliSymlinkState.NeedsRepair => "repair",
        _ => "add_to_path",
    };

    public static bool IsActionable(CliSymlinkState state) =>
        state is CliSymlinkState.NotInstalled or CliSymlinkState.NeedsRepair;
}
