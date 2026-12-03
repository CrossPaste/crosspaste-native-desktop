using System.Diagnostics;
using System.Globalization;
using System.IO.Compression;

namespace CrossPaste.Core;

/// <summary>
/// Target package format for Windows NetSparkle update feeds and local verification.
/// </summary>
public enum WindowsUpdatePackageKind
{
    /// <summary>Desktop installer binary (<c>.exe</c> / <c>.msi</c>) from <c>appcast-windows.xml</c>.</summary>
    Installer,

    /// <summary>Portable ZIP archive (<c>.zip</c>) from <c>appcast-windows-portable.xml</c>.</summary>
    PortableZip,
}

/// <summary>
/// Helpers for native Windows portable ZIP self-update:
/// - Detects portable ZIP installations (<c>&lt;root&gt;\bin\CrossPaste.exe</c> + <c>&lt;root&gt;\app\bin\crosspaste-cli.exe</c>)
///   and verifies directory writability so read-only folders fall back safely to <see cref="WindowsUpdateChannel.ManualFallback"/>.
/// - Derives <c>appcast-windows-portable.xml</c> from the configured installer appcast URL.
/// - Safely extracts and validates Ed25519-verified portable ZIPs (zip-slip, symlink, zip-bomb, and layout checks)
///   BEFORE exiting the running app.
/// - Launches a 100% static Windows PowerShell 5.1-compatible <c>robocopy /MIR</c> apply script with backup and
///   automatic rollback, passing every path via <see cref="ProcessStartInfo.Environment"/> without string interpolation.
/// </summary>
public static class WindowsPortableZipUpdater
{
    public const string DefaultPortableAppcastUrl = "https://oss.crosspaste.com/site/appcast-windows-portable.xml";
    public const string ApplyFailureMarkerFileName = "portable-apply.failed";
    public const string ApplyLogFileName = "portable-apply.log";

    public const int MaxZipEntries = 20_000;
    public const long MaxTotalExtractedBytes = 1024L * 1024L * 1024L;

    private static readonly string[] RequiredStagedRelativePaths =
    [
        "bin/CrossPaste.exe",
        "bin/crosspaste_ffi.dll",
        "app/bin/crosspaste-cli.exe",
        "LICENSE",
    ];

    private static readonly HashSet<string> ForbiddenZipEntriesLower = new(StringComparer.Ordinal)
    {
        "crosspaste.exe",
        "bin/bin/crosspaste-cli.exe",
        "netsparkle_ed25519.pub",
    };

    // 100% static Windows PowerShell 5.1-compatible script with zero dynamic string interpolation.
    // Every path and numeric parameter is read from ProcessStartInfo.Environment:
    // 1. Waits for parent PID to exit; aborts without touching install dir on timeout.
    // 2. Re-verifies staged bin\CrossPaste.exe and app\bin\crosspaste-cli.exe exist.
    // 3. Backs up install dir into a writable backup dir under the update temp root.
    // 4. Mirrors staged tree over install dir via `robocopy /MIR` and confirms both executables exist.
    // 5. On any apply failure, rolls back from backup, writes failure marker, and relaunches previous build.
    // 6. On success, cleans up backup/staging/zip/marker and relaunches updated bin\CrossPaste.exe.
    public const string StaticPortableZipApplyScript =
        "$ErrorActionPreference = 'Continue'; " +
        "function Write-CpLog([string]$msg) { " +
        "  $logPath = $env:CROSSPASTE_UPDATE_LOG; " +
        "  if (-not [string]::IsNullOrWhiteSpace($logPath)) { " +
        "    try { Add-Content -LiteralPath $logPath -Value ('[cp-up] ' + $msg) -Encoding UTF8 } catch {} " +
        "  } " +
        "}; " +
        "function Write-CpMarker([string]$msg) { " +
        "  Write-CpLog ('FAILED: ' + $msg); " +
        "  $m = $env:CROSSPASTE_UPDATE_MARKER; " +
        "  if (-not [string]::IsNullOrWhiteSpace($m)) { " +
        "    try { Set-Content -LiteralPath $m -Value $msg -Encoding UTF8 } catch {} " +
        "  } " +
        "}; " +
        "function Start-CpRelaunch([string]$targetExe, [string]$workDir) { " +
        "  if (-not [string]::IsNullOrWhiteSpace($targetExe) -and (Test-Path -LiteralPath $targetExe -PathType Leaf)) { " +
        "    try { " +
        "      if (-not [string]::IsNullOrWhiteSpace($workDir) -and (Test-Path -LiteralPath $workDir -PathType Container)) { " +
        "        Start-Process -FilePath $targetExe -WorkingDirectory $workDir " +
        "      } else { " +
        "        Start-Process -FilePath $targetExe " +
        "      } " +
        "    } catch {} " +
        "  } " +
        "}; " +
        "$src = if ($null -ne $env:CROSSPASTE_UPDATE_SRC) { $env:CROSSPASTE_UPDATE_SRC.Trim().TrimEnd('\\', '/') } else { '' }; " +
        "$dst = if ($null -ne $env:CROSSPASTE_UPDATE_DST) { $env:CROSSPASTE_UPDATE_DST.Trim().TrimEnd('\\', '/') } else { '' }; " +
        "$bak = if ($null -ne $env:CROSSPASTE_UPDATE_BAK) { $env:CROSSPASTE_UPDATE_BAK.Trim().TrimEnd('\\', '/') } else { '' }; " +
        "$exe = if ($null -ne $env:CROSSPASTE_UPDATE_EXE) { $env:CROSSPASTE_UPDATE_EXE.Trim() } else { '' }; " +
        "$cli = if ($null -ne $env:CROSSPASTE_UPDATE_CLI) { $env:CROSSPASTE_UPDATE_CLI.Trim() } else { '' }; " +
        "$srcExe = if ($null -ne $env:CROSSPASTE_UPDATE_SRC_EXE) { $env:CROSSPASTE_UPDATE_SRC_EXE.Trim() } else { '' }; " +
        "$srcCli = if ($null -ne $env:CROSSPASTE_UPDATE_SRC_CLI) { $env:CROSSPASTE_UPDATE_SRC_CLI.Trim() } else { '' }; " +
        "$zip = if ($null -ne $env:CROSSPASTE_UPDATE_ZIP) { $env:CROSSPASTE_UPDATE_ZIP.Trim() } else { '' }; " +
        "$relaunch = if ($null -ne $env:CROSSPASTE_UPDATE_RELAUNCH_PATH) { $env:CROSSPASTE_UPDATE_RELAUNCH_PATH.Trim() } else { '' }; " +
        "Write-CpLog '=== portable apply-update started ==='; " +
        "if ([string]::IsNullOrWhiteSpace($src) -or [string]::IsNullOrWhiteSpace($dst) -or [string]::IsNullOrWhiteSpace($bak) -or $dst.Length -le 3) { " +
        "  Write-CpMarker 'apply-update failed: invalid update paths (install untouched)'; " +
        "  exit 1 " +
        "}; " +
        "$p = 0; $timeoutSec = 90; " +
        "if ([int]::TryParse($env:CROSSPASTE_UPDATE_WAIT_TIMEOUT_SECONDS, [ref]$timeoutSec) -and $timeoutSec -lt 1) { $timeoutSec = 1 }; " +
        "if ([int]::TryParse($env:CROSSPASTE_UPDATE_PARENT_PID, [ref]$p) -and $p -gt 0) { " +
        "  $deadline = [DateTime]::UtcNow.AddSeconds($timeoutSec); " +
        "  while ($true) { " +
        "    $proc = Get-Process -Id $p -ErrorAction SilentlyContinue; " +
        "    if ($null -eq $proc) { break }; " +
        "    if ([DateTime]::UtcNow -ge $deadline) { " +
        "      Write-CpMarker 'apply-update failed: parent process did not exit in time (install untouched)'; " +
        "      exit 1 " +
        "    }; " +
        "    Start-Sleep -Milliseconds 250 " +
        "  } " +
        "}; " +
        "if ([string]::IsNullOrWhiteSpace($srcExe) -or -not (Test-Path -LiteralPath $srcExe -PathType Leaf) -or [string]::IsNullOrWhiteSpace($srcCli) -or -not (Test-Path -LiteralPath $srcCli -PathType Leaf)) { " +
        "  Write-CpMarker 'apply-update failed: staging incomplete (install untouched)'; " +
        "  Start-CpRelaunch $relaunch $dst; " +
        "  exit 1 " +
        "}; " +
        "if (Test-Path -LiteralPath $bak) { Remove-Item -LiteralPath $bak -Recurse -Force -ErrorAction SilentlyContinue }; " +
        "& robocopy.exe $dst $bak /E /R:2 /W:1 /NP /NFL /NDL | Out-Null; " +
        "$bk = $LASTEXITCODE; " +
        "Write-CpLog ('backup exit=' + $bk); " +
        "if ($bk -ge 8) { " +
        "  Write-CpMarker ('apply-update failed: backup code ' + $bk + ' (install untouched)'); " +
        "  if (Test-Path -LiteralPath $src) { Remove-Item -LiteralPath $src -Recurse -Force -ErrorAction SilentlyContinue }; " +
        "  Start-CpRelaunch $relaunch $dst; " +
        "  exit 1 " +
        "}; " +
        "& robocopy.exe $src $dst /MIR /R:5 /W:2 /NP /NFL /NDL | Out-Null; " +
        "$rc = $LASTEXITCODE; " +
        "Write-CpLog ('apply exit=' + $rc); " +
        "$exeOk = (-not [string]::IsNullOrWhiteSpace($exe)) -and (Test-Path -LiteralPath $exe -PathType Leaf); " +
        "$cliOk = (-not [string]::IsNullOrWhiteSpace($cli)) -and (Test-Path -LiteralPath $cli -PathType Leaf); " +
        "if ($rc -ge 8 -or -not $exeOk -or -not $cliOk) { " +
        "  Write-CpLog 'apply failed or binaries missing, restoring from backup'; " +
        "  & robocopy.exe $bak $dst /MIR /R:5 /W:2 /NP /NFL /NDL | Out-Null; " +
        "  $rb = $LASTEXITCODE; " +
        "  Write-CpLog ('rollback exit=' + $rb); " +
        "  if (Test-Path -LiteralPath $src) { Remove-Item -LiteralPath $src -Recurse -Force -ErrorAction SilentlyContinue }; " +
        "  if ($rb -ge 8) { " +
        "    Write-CpMarker ('apply-update failed: apply ' + $rc + ' AND rollback ' + $rb + ' - install may be broken') " +
        "  } else { " +
        "    if (Test-Path -LiteralPath $bak) { Remove-Item -LiteralPath $bak -Recurse -Force -ErrorAction SilentlyContinue }; " +
        "    Write-CpMarker ('apply-update failed: apply code ' + $rc + ', rolled back ok') " +
        "  }; " +
        "  Start-CpRelaunch $relaunch $dst; " +
        "  exit 1 " +
        "}; " +
        "if (Test-Path -LiteralPath $bak) { Remove-Item -LiteralPath $bak -Recurse -Force -ErrorAction SilentlyContinue }; " +
        "if (Test-Path -LiteralPath $src) { Remove-Item -LiteralPath $src -Recurse -Force -ErrorAction SilentlyContinue }; " +
        "if (-not [string]::IsNullOrWhiteSpace($zip) -and (Test-Path -LiteralPath $zip -PathType Leaf)) { Remove-Item -LiteralPath $zip -Force -ErrorAction SilentlyContinue }; " +
        "$marker = $env:CROSSPASTE_UPDATE_MARKER; " +
        "if (-not [string]::IsNullOrWhiteSpace($marker) -and (Test-Path -LiteralPath $marker -PathType Leaf)) { Remove-Item -LiteralPath $marker -Force -ErrorAction SilentlyContinue }; " +
        "Write-CpLog '=== done: success ==='; " +
        "Start-CpRelaunch $relaunch $dst; " +
        "exit 0";

    /// <summary>
    /// Detects whether <paramref name="baseDirectory"/> represents a CrossPaste Windows portable ZIP layout
    /// (<c>&lt;installRoot&gt;\bin\CrossPaste.exe</c> + <c>&lt;installRoot&gt;\app\bin\crosspaste-cli.exe</c>)
    /// and returns <c>&lt;installRoot&gt;</c> without trailing separators, or <c>null</c> otherwise.
    /// </summary>
    public static string? TryDetectPortableInstallRoot(string? baseDirectory)
    {
        if (string.IsNullOrWhiteSpace(baseDirectory))
        {
            return null;
        }

        string fullBase;
        try
        {
            fullBase = Path.GetFullPath(baseDirectory.Trim())
                .TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar);
        }
        catch
        {
            return null;
        }

        if (!string.Equals(Path.GetFileName(fullBase), "bin", StringComparison.OrdinalIgnoreCase))
        {
            return null;
        }

        var installRoot = Path.GetDirectoryName(fullBase)?
            .TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar);
        if (string.IsNullOrWhiteSpace(installRoot) || IsFilesystemRoot(installRoot))
        {
            return null;
        }

        // Never treat MSIX WindowsApps or Inno Setup installs as portable ZIP directories.
        if (installRoot.Contains($"{Path.DirectorySeparatorChar}WindowsApps{Path.DirectorySeparatorChar}", StringComparison.OrdinalIgnoreCase)
            || installRoot.EndsWith($"{Path.DirectorySeparatorChar}WindowsApps", StringComparison.OrdinalIgnoreCase)
            || File.Exists(Path.Combine(installRoot, "unins000.exe"))
            || File.Exists(Path.Combine(fullBase, "unins000.exe")))
        {
            return null;
        }

        var guiExe = Path.Combine(fullBase, "CrossPaste.exe");
        var cliExe = Path.Combine(installRoot, "app", "bin", "crosspaste-cli.exe");
        if (!File.Exists(guiExe) || !File.Exists(cliExe))
        {
            return null;
        }

        return installRoot;
    }

    /// <summary>
    /// Probes actual filesystem write permission on the portable install directory (and its <c>bin</c> / <c>app\bin</c>
    /// subdirectories) by creating and removing a temporary zero-byte file.
    /// </summary>
    public static bool IsDirectoryWritable(string? installRoot)
    {
        if (string.IsNullOrWhiteSpace(installRoot) || IsFilesystemRoot(installRoot) || !Directory.Exists(installRoot))
        {
            return false;
        }

        string[] dirsToProbe =
        [
            installRoot,
            Path.Combine(installRoot, "bin"),
            Path.Combine(installRoot, "app", "bin"),
        ];

        foreach (var dir in dirsToProbe)
        {
            if (!Directory.Exists(dir))
            {
                return false;
            }

            var probeFile = Path.Combine(dir, $".crosspaste-write-probe-{Guid.NewGuid():N}.tmp");
            try
            {
                using (File.Create(probeFile))
                {
                }
            }
            catch
            {
                return false;
            }
            finally
            {
                try
                {
                    if (File.Exists(probeFile))
                    {
                        File.Delete(probeFile);
                    }
                }
                catch
                {
                    // Best-effort probe cleanup.
                }
            }
        }

        return true;
    }

    /// <summary>
    /// Derives the portable ZIP appcast URL from the configured Windows installer appcast URL
    /// (for example <c>.../site/appcast-windows.xml</c> -> <c>.../site/appcast-windows-portable.xml</c>).
    /// </summary>
    public static string ResolvePortableAppcastUrl(string? installerAppcastUrl)
    {
        if (string.IsNullOrWhiteSpace(installerAppcastUrl))
        {
            return DefaultPortableAppcastUrl;
        }

        var trimmed = installerAppcastUrl.Trim();
        if (!Uri.TryCreate(trimmed, UriKind.Absolute, out var uri)
            || (uri.Scheme != Uri.UriSchemeHttps && uri.Scheme != Uri.UriSchemeHttp))
        {
            return DefaultPortableAppcastUrl;
        }

        var builder = new UriBuilder(uri);
        var path = builder.Path;
        var lastSlash = path.LastIndexOf('/');
        var prefix = lastSlash >= 0 ? path[..(lastSlash + 1)] : "/";
        builder.Path = prefix + "appcast-windows-portable.xml";
        return builder.Uri.ToString();
    }

    /// <summary>
    /// Extracts a verified portable ZIP into <paramref name="stagingDir"/> while enforcing zip-slip,
    /// symlink, zip-bomb, forbidden-entry, and required Kotlin-compatible portable layout checks.
    /// On failure, removes <paramref name="stagingDir"/> before returning <c>false</c>.
    /// </summary>
    public static bool ExtractAndValidatePortableZip(
        string zipPath,
        string stagingDir,
        out string? errorMessage)
    {
        errorMessage = null;

        if (string.IsNullOrWhiteSpace(zipPath) || !File.Exists(zipPath))
        {
            errorMessage = "Portable update archive does not exist.";
            return false;
        }

        if (string.IsNullOrWhiteSpace(stagingDir))
        {
            errorMessage = "Staging directory path is empty.";
            return false;
        }

        var fullStagingDir = Path.GetFullPath(stagingDir)
            .TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar);
        if (IsFilesystemRoot(fullStagingDir))
        {
            errorMessage = "Staging directory cannot be a filesystem root.";
            return false;
        }

        var stagingPrefix = fullStagingDir + Path.DirectorySeparatorChar;
        var pathComparison = OperatingSystem.IsWindows()
            ? StringComparison.OrdinalIgnoreCase
            : StringComparison.Ordinal;

        try
        {
            if (Directory.Exists(fullStagingDir))
            {
                Directory.Delete(fullStagingDir, recursive: true);
            }
            Directory.CreateDirectory(fullStagingDir);

            using var archive = ZipFile.OpenRead(zipPath);
            if (archive.Entries.Count == 0 || archive.Entries.Count > MaxZipEntries)
            {
                errorMessage = $"Portable update archive entry count ({archive.Entries.Count}) is outside allowed bounds.";
                TryDeleteDirectory(fullStagingDir);
                return false;
            }

            long totalExtractedBytes = 0;
            var buffer = new byte[64 * 1024];

            foreach (var entry in archive.Entries)
            {
                var rawName = entry.FullName;
                if (string.IsNullOrEmpty(rawName))
                {
                    errorMessage = "Portable update archive contains an empty entry name.";
                    TryDeleteDirectory(fullStagingDir);
                    return false;
                }

                var normalized = rawName.Replace('\\', '/');
                if (normalized.StartsWith('/')
                    || (normalized.Length >= 2 && char.IsLetter(normalized[0]) && normalized[1] == ':')
                    || normalized.Split('/').Any(seg => seg == ".."))
                {
                    errorMessage = $"Portable update archive contains unsafe path entry '{rawName}'.";
                    TryDeleteDirectory(fullStagingDir);
                    return false;
                }

                // Reject Unix symlink entries (0120000).
                var unixFileType = (entry.ExternalAttributes >> 16) & 0xF000;
                if (unixFileType == 0xA000)
                {
                    errorMessage = $"Portable update archive contains forbidden symlink entry '{rawName}'.";
                    TryDeleteDirectory(fullStagingDir);
                    return false;
                }

                var relativeOsPath = normalized.Replace('/', Path.DirectorySeparatorChar);
                var destPath = Path.GetFullPath(Path.Combine(fullStagingDir, relativeOsPath));
                if (!destPath.StartsWith(stagingPrefix, pathComparison))
                {
                    errorMessage = $"Portable update archive entry escapes staging directory: '{rawName}'.";
                    TryDeleteDirectory(fullStagingDir);
                    return false;
                }

                if (normalized.EndsWith('/'))
                {
                    Directory.CreateDirectory(destPath);
                    continue;
                }

                var lower = normalized.ToLowerInvariant();
                if (ForbiddenZipEntriesLower.Contains(lower) || lower.EndsWith(".pdb", StringComparison.Ordinal))
                {
                    errorMessage = $"Portable update archive contains forbidden entry '{rawName}'.";
                    TryDeleteDirectory(fullStagingDir);
                    return false;
                }

                var parentDir = Path.GetDirectoryName(destPath);
                if (!string.IsNullOrEmpty(parentDir))
                {
                    Directory.CreateDirectory(parentDir);
                }

                using var entryStream = entry.Open();
                using var outStream = new FileStream(destPath, FileMode.Create, FileAccess.Write, FileShare.None);
                int read;
                while ((read = entryStream.Read(buffer, 0, buffer.Length)) > 0)
                {
                    totalExtractedBytes += read;
                    if (totalExtractedBytes > MaxTotalExtractedBytes)
                    {
                        errorMessage = "Portable update archive exceeded maximum uncompressed size limit.";
                        outStream.Dispose();
                        TryDeleteDirectory(fullStagingDir);
                        return false;
                    }
                    outStream.Write(buffer, 0, read);
                }
            }

            foreach (var required in RequiredStagedRelativePaths)
            {
                var requiredPath = Path.Combine(fullStagingDir, required.Replace('/', Path.DirectorySeparatorChar));
                if (!File.Exists(requiredPath))
                {
                    errorMessage = $"Portable update archive is missing required file '{required}'.";
                    TryDeleteDirectory(fullStagingDir);
                    return false;
                }
            }

            return true;
        }
        catch (Exception ex)
        {
            errorMessage = $"Failed to extract portable update archive: {ex.Message}";
            TryDeleteDirectory(fullStagingDir);
            return false;
        }
    }

    /// <summary>
    /// Builds a structured <see cref="ProcessStartInfo"/> that launches <see cref="StaticPortableZipApplyScript"/>
    /// with all paths passed via environment variables (no shell string interpolation).
    /// </summary>
    public static ProcessStartInfo? BuildPortableZipApplyStartInfo(
        string stagingDir,
        string installRoot,
        string backupDir,
        int parentProcessId,
        string? zipPathToClean = null,
        string? logPath = null,
        string? failureMarkerPath = null,
        string? relaunchExecutablePath = null,
        int waitTimeoutSeconds = 90)
    {
        if (string.IsNullOrWhiteSpace(stagingDir)
            || string.IsNullOrWhiteSpace(installRoot)
            || string.IsNullOrWhiteSpace(backupDir))
        {
            return null;
        }

        string fullSrc;
        string fullDst;
        string fullBak;
        try
        {
            fullSrc = Path.GetFullPath(stagingDir).TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar);
            fullDst = Path.GetFullPath(installRoot).TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar);
            fullBak = Path.GetFullPath(backupDir).TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar);
        }
        catch
        {
            return null;
        }

        if (IsFilesystemRoot(fullSrc) || IsFilesystemRoot(fullDst) || IsFilesystemRoot(fullBak))
        {
            return null;
        }

        var comparison = OperatingSystem.IsWindows()
            ? StringComparison.OrdinalIgnoreCase
            : StringComparison.Ordinal;
        if (string.Equals(fullSrc, fullDst, comparison)
            || string.Equals(fullBak, fullDst, comparison)
            || string.Equals(fullSrc, fullBak, comparison)
            || fullBak.StartsWith(fullDst + Path.DirectorySeparatorChar, comparison)
            || fullSrc.StartsWith(fullDst + Path.DirectorySeparatorChar, comparison)
            || fullDst.StartsWith(fullBak + Path.DirectorySeparatorChar, comparison)
            || fullDst.StartsWith(fullSrc + Path.DirectorySeparatorChar, comparison))
        {
            return null;
        }

        var stagedExe = Path.Combine(fullSrc, "bin", "CrossPaste.exe");
        var stagedCli = Path.Combine(fullSrc, "app", "bin", "crosspaste-cli.exe");
        if (!File.Exists(stagedExe) || !File.Exists(stagedCli))
        {
            return null;
        }

        var targetExe = Path.Combine(fullDst, "bin", "CrossPaste.exe");
        var targetCli = Path.Combine(fullDst, "app", "bin", "crosspaste-cli.exe");
        var effectiveRelaunch = relaunchExecutablePath is null
            ? targetExe
            : relaunchExecutablePath.Trim();

        var psi = new ProcessStartInfo
        {
            FileName = "powershell.exe",
            UseShellExecute = false,
            CreateNoWindow = true,
            WindowStyle = ProcessWindowStyle.Hidden,
        };
        psi.ArgumentList.Add("-NoProfile");
        psi.ArgumentList.Add("-NonInteractive");
        psi.ArgumentList.Add("-WindowStyle");
        psi.ArgumentList.Add("Hidden");
        psi.ArgumentList.Add("-Command");
        psi.ArgumentList.Add(StaticPortableZipApplyScript);

        psi.Environment["CROSSPASTE_UPDATE_PARENT_PID"] = parentProcessId.ToString(CultureInfo.InvariantCulture);
        psi.Environment["CROSSPASTE_UPDATE_WAIT_TIMEOUT_SECONDS"] = Math.Max(1, waitTimeoutSeconds).ToString(CultureInfo.InvariantCulture);
        psi.Environment["CROSSPASTE_UPDATE_SRC"] = fullSrc;
        psi.Environment["CROSSPASTE_UPDATE_DST"] = fullDst;
        psi.Environment["CROSSPASTE_UPDATE_BAK"] = fullBak;
        psi.Environment["CROSSPASTE_UPDATE_EXE"] = targetExe;
        psi.Environment["CROSSPASTE_UPDATE_CLI"] = targetCli;
        psi.Environment["CROSSPASTE_UPDATE_SRC_EXE"] = stagedExe;
        psi.Environment["CROSSPASTE_UPDATE_SRC_CLI"] = stagedCli;
        psi.Environment["CROSSPASTE_UPDATE_RELAUNCH_PATH"] = effectiveRelaunch;

        if (!string.IsNullOrWhiteSpace(zipPathToClean))
        {
            psi.Environment["CROSSPASTE_UPDATE_ZIP"] = Path.GetFullPath(zipPathToClean);
        }
        if (!string.IsNullOrWhiteSpace(logPath))
        {
            psi.Environment["CROSSPASTE_UPDATE_LOG"] = Path.GetFullPath(logPath);
        }
        if (!string.IsNullOrWhiteSpace(failureMarkerPath))
        {
            psi.Environment["CROSSPASTE_UPDATE_MARKER"] = Path.GetFullPath(failureMarkerPath);
        }

        return psi;
    }

    /// <summary>
    /// Reads and deletes the previous portable apply failure marker if present so a rolled-back update
    /// is surfaced to the user on the next startup.
    /// </summary>
    public static string? ConsumePreviousApplyFailure(string? downloadDirectory)
    {
        if (string.IsNullOrWhiteSpace(downloadDirectory))
        {
            return null;
        }

        try
        {
            var markerPath = Path.Combine(downloadDirectory, ApplyFailureMarkerFileName);
            if (!File.Exists(markerPath))
            {
                return null;
            }

            var text = File.ReadAllText(markerPath).Trim();
            File.Delete(markerPath);
            return string.IsNullOrEmpty(text) ? "apply-update failed" : text;
        }
        catch
        {
            return null;
        }
    }

    internal static bool IsFilesystemRoot(string path)
    {
        if (string.IsNullOrWhiteSpace(path))
        {
            return true;
        }

        var trimmed = path.Trim().TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar);
        if (trimmed.Length == 0)
        {
            return true;
        }

        if (trimmed.Length == 2 && char.IsLetter(trimmed[0]) && trimmed[1] == ':')
        {
            return true;
        }

        try
        {
            var full = Path.GetFullPath(path);
            var root = Path.GetPathRoot(full);
            if (string.IsNullOrEmpty(root))
            {
                return true;
            }

            var comparison = OperatingSystem.IsWindows()
                ? StringComparison.OrdinalIgnoreCase
                : StringComparison.Ordinal;
            return string.Equals(
                full.TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar),
                root.TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar),
                comparison);
        }
        catch
        {
            return true;
        }
    }

    internal static void TryDeleteDirectory(string path)
    {
        try
        {
            if (Directory.Exists(path))
            {
                Directory.Delete(path, recursive: true);
            }
        }
        catch
        {
            // Best-effort cleanup.
        }
    }
}
