using System.Net;
using System.Net.Sockets;
using System.Runtime.InteropServices;
using System.Text;
using Chaos.NaCl;
using CrossPaste.Core;
using CrossPaste.FFI;
using NetSparkleUpdater;
using NetSparkleUpdater.AppCastHandlers;
using NetSparkleUpdater.Enums;
using Xunit;

namespace CrossPaste.Core.Tests;

public sealed class NetSparkleUpdateTests
{
    private sealed class ImmediateDispatcher : IUiDispatcher
    {
        public bool HasThreadAccess => true;
        public bool TryEnqueue(Action action)
        {
            action();
            return true;
        }
    }

    private sealed class FakeSparkleDriver : INetSparkleUpdateDriver
    {
        public WindowsUpdateChannel Channel { get; init; } = WindowsUpdateChannel.Sparkle;
        public bool IsSparkleActive => Channel == WindowsUpdateChannel.Sparkle;

        public SparkleCheckOutcome NextCheckOutcome { get; set; } =
            new(Succeeded: true, HasUpdate: false, Candidate: null);

        public Func<SparkleUpdateCandidate, Action<int>?, SparkleDownloadOutcome>? OnDownload { get; set; }
        public Func<SparkleUpdateCandidate, string, Func<Task<bool>>, Action?, Func<Task>, Task<SparkleInstallResult>>? OnInstall { get; set; }

        public int CheckCalls { get; private set; }
        public int DownloadCalls { get; private set; }
        public int InstallCalls { get; private set; }
        public int CancelCalls { get; private set; }

        public Task<SparkleCheckOutcome> CheckForUpdatesAsync(
            SettingsSnapshot settings,
            string appcastUrl,
            string releasesFallbackUrl,
            CancellationToken cancellationToken)
        {
            CheckCalls++;
            return Task.FromResult(NextCheckOutcome);
        }

        public Task<SparkleDownloadOutcome> DownloadUpdateAsync(
            SettingsSnapshot settings,
            SparkleUpdateCandidate candidate,
            Action<int>? onProgressPercent,
            CancellationToken cancellationToken)
        {
            DownloadCalls++;
            if (OnDownload is not null)
            {
                return Task.FromResult(OnDownload(candidate, onProgressPercent));
            }

            onProgressPercent?.Invoke(50);
            onProgressPercent?.Invoke(100);
            return Task.FromResult(new SparkleDownloadOutcome(
                Succeeded: true,
                Canceled: false,
                SignatureInvalid: false,
                DownloadedFilePath: Path.GetTempFileName(),
                ErrorMessage: null));
        }

        public async Task<SparkleInstallResult> InstallUpdateAsync(
            SparkleUpdateCandidate candidate,
            string downloadedFilePath,
            Func<Task<bool>> tryBeginExitForUpdateAsync,
            Action? onAbortExitForUpdate,
            Func<Task> closeApplicationAsync,
            CancellationToken cancellationToken)
        {
            InstallCalls++;
            if (OnInstall is not null)
            {
                return await OnInstall(
                    candidate,
                    downloadedFilePath,
                    tryBeginExitForUpdateAsync,
                    onAbortExitForUpdate,
                    closeApplicationAsync).ConfigureAwait(false);
            }

            if (!await tryBeginExitForUpdateAsync().ConfigureAwait(false))
            {
                return SparkleInstallResult.DeferredByApp;
            }

            await closeApplicationAsync().ConfigureAwait(false);
            return SparkleInstallResult.Launched;
        }

        public void CancelDownload() => CancelCalls++;
        public void Dispose() { }
    }

    private static (string PublicKeyBase64, byte[] ExpandedPrivateKey) GenerateEd25519KeyPair()
    {
        var seed = new byte[32];
        for (var i = 0; i < seed.Length; i++)
        {
            seed[i] = (byte)(i * 7 + 13);
        }

        Ed25519.KeyPairFromSeed(out var publicKey, out var expandedPrivateKey, seed);
        return (Convert.ToBase64String(publicKey), expandedPrivateKey);
    }

    private static UpdateEndpoints TestEndpoints(string appcastUrl = "https://example.test/appcast-windows.xml") => new(
        MetadataPropertiesUrl: "https://example.test/metadata.properties",
        VersionApiUrl: "https://example.test/desktop.json",
        ReleasesUrl: "https://example.test/releases",
        MacosAppcastUrl: "https://example.test/appcast-macos.xml",
        WindowsAppcastUrl: appcastUrl,
        MicrosoftStoreUri: "ms-windows-store://pdp?productId=9P6X7D7DMCCR");

    [Fact]
    public void StrictEd25519Verifier_AcceptsValidSignatureAndRejectsMissingTamperedOrKeyless()
    {
        var (publicKey, expandedPrivateKey) = GenerateEd25519KeyPair();
        var verifier = new StrictEd25519SoftwareDownloadVerifier(publicKey);

        Assert.Equal(SecurityMode.OnlyVerifySoftwareDownloads, verifier.SecurityMode);
        Assert.True(verifier.HasValidKeyInformation());

        var tempFile = Path.GetTempFileName();
        try
        {
            var payload = Encoding.UTF8.GetBytes("CrossPaste signed Windows installer payload v3.2.0");
            File.WriteAllBytes(tempFile, payload);
            var validSignature = Convert.ToBase64String(Ed25519.Sign(payload, expandedPrivateKey));

            Assert.Equal(ValidationResult.Valid, verifier.VerifySignatureOfFile(validSignature, tempFile));

            // Missing signature MUST be Invalid (never Unchecked).
            Assert.Equal(ValidationResult.Invalid, verifier.VerifySignatureOfFile(string.Empty, tempFile));
            Assert.Equal(ValidationResult.Invalid, verifier.VerifySignatureOfFile("   ", tempFile));

            // Tampered binary MUST be Invalid.
            File.WriteAllBytes(tempFile, Encoding.UTF8.GetBytes("CrossPaste TAMPERED payload"));
            Assert.Equal(ValidationResult.Invalid, verifier.VerifySignatureOfFile(validSignature, tempFile));

            // Verifier without valid key MUST reject even non-empty signatures (never Unchecked).
            var keyless = new StrictEd25519SoftwareDownloadVerifier(null);
            Assert.False(keyless.HasValidKeyInformation());
            Assert.Equal(ValidationResult.Invalid, keyless.VerifySignatureOfFile(validSignature, tempFile));
        }
        finally
        {
            if (File.Exists(tempFile))
            {
                File.Delete(tempFile);
            }
        }
    }

    [Fact]
    public void CrossPasteWindowsAppCastFilter_FiltersByOsArchitectureSignatureAndSemVer()
    {
        var items = new List<AppCastItem>
        {
            new()
            {
                Version = "3.4.0.1",
                ShortVersion = "3.4.0",
                OperatingSystem = "macos",
                DownloadLink = "https://oss.crosspaste.com/site/CrossPaste-3.4.0.dmg",
                DownloadSignature = "sig-mac",
            },
            new()
            {
                Version = "3.3.0.1",
                ShortVersion = "3.3.0",
                OperatingSystem = "windows-arm64",
                DownloadLink = "https://oss.crosspaste.com/site/CrossPaste-3.3.0-arm64.exe",
                DownloadSignature = "sig-arm64",
            },
            new()
            {
                Version = "3.2.0.1",
                ShortVersion = "3.2.0",
                OperatingSystem = "windows-x64",
                DownloadLink = "https://oss.crosspaste.com/site/CrossPaste-3.2.0-x64.exe",
                DownloadSignature = "", // unsigned -> must be rejected
            },
            new()
            {
                Version = "3.1.0.5",
                ShortVersion = "3.1.0",
                OperatingSystem = "windows-x64",
                DownloadLink = "https://oss.crosspaste.com/site/CrossPaste-3.1.0-x64.exe",
                DownloadSignature = "sig-x64",
            },
            new()
            {
                Version = "3.0.0.1",
                ShortVersion = "3.0.0",
                OperatingSystem = "windows",
                DownloadLink = "https://oss.crosspaste.com/site/CrossPaste-3.0.0.exe",
                DownloadSignature = "sig-old",
            },
        };

        var x64Filter = new CrossPasteWindowsAppCastFilter(targetArch: Architecture.X64, requireSignature: true);
        var x64Result = x64Filter.GetFilteredAppCastItems(SemVerLike.Parse("3.0.0"), items);
        var x64Item = Assert.Single(x64Result);
        Assert.Equal("3.1.0", x64Item.ShortVersion);

        var arm64Filter = new CrossPasteWindowsAppCastFilter(targetArch: Architecture.Arm64, requireSignature: true);
        var arm64Result = arm64Filter.GetFilteredAppCastItems(SemVerLike.Parse("3.0.0"), items);
        var arm64Item = Assert.Single(arm64Result);
        Assert.Equal("3.3.0", arm64Item.ShortVersion);
    }

    [Fact]
    public async Task NetSparkleUpdateDriver_LiveAppCastCheckDownloadAndTamperDetection()
    {
        var (publicKey, expandedPrivateKey) = GenerateEd25519KeyPair();
        var goodPayload = Encoding.UTF8.GetBytes("CrossPaste-Setup-3.5.0-x64-binary-bytes");
        var goodSignature = Convert.ToBase64String(Ed25519.Sign(goodPayload, expandedPrivateKey));
        var badPayload = Encoding.UTF8.GetBytes("Corrupted-or-tampered-installer-bytes");

        using var listener = new TcpListener(IPAddress.Loopback, 0);
        listener.Start();
        var port = ((IPEndPoint)listener.LocalEndpoint).Port;
        var baseUrl = $"http://127.0.0.1:{port}";

        var appcastXml = $"""
            <?xml version="1.0" encoding="utf-8"?>
            <rss version="2.0" xmlns:sparkle="http://www.andymatuschak.org/xml-namespaces/sparkle">
              <channel>
                <title>CrossPaste Windows Updates</title>
                <item>
                  <title>Version 3.5.0</title>
                  <sparkle:releaseNotesLink>https://github.com/CrossPaste/crosspaste-desktop/releases/tag/3.5.0.12</sparkle:releaseNotesLink>
                  <enclosure
                    url="{baseUrl}/CrossPaste-3.5.0-x64.exe"
                    sparkle:version="3.5.0.12"
                    sparkle:shortVersionString="3.5.0"
                    sparkle:os="windows-x64"
                    sparkle:edSignature="{goodSignature}"
                    length="{goodPayload.Length}"
                    type="application/octet-stream" />
                </item>
              </channel>
            </rss>
            """;

        var serveTampered = false;
        using var serverCts = new CancellationTokenSource(TimeSpan.FromSeconds(15));
        var serverTask = Task.Run(async () =>
        {
            while (!serverCts.IsCancellationRequested)
            {
                TcpClient client;
                try
                {
                    client = await listener.AcceptTcpClientAsync(serverCts.Token).ConfigureAwait(false);
                }
                catch
                {
                    break;
                }

                _ = Task.Run(async () =>
                {
                    using (client)
                    await using (var stream = client.GetStream())
                    {
                        var reqBuf = new byte[2048];
                        var read = await stream.ReadAsync(reqBuf, serverCts.Token).ConfigureAwait(false);
                        var reqText = Encoding.ASCII.GetString(reqBuf, 0, read);
                        var firstLine = reqText.Split("\r\n")[0];
                        var path = firstLine.Split(' ').Length > 1 ? firstLine.Split(' ')[1] : "/";

                        byte[] body;
                        string contentType;
                        if (path.EndsWith("appcast-windows.xml", StringComparison.Ordinal))
                        {
                            body = Encoding.UTF8.GetBytes(appcastXml);
                            contentType = "application/xml; charset=utf-8";
                        }
                        else
                        {
                            body = serveTampered ? badPayload : goodPayload;
                            contentType = "application/octet-stream";
                        }

                        var header = $"HTTP/1.1 200 OK\r\nContent-Type: {contentType}\r\nContent-Length: {body.Length}\r\nConnection: close\r\n\r\n";
                        var headerBytes = Encoding.ASCII.GetBytes(header);
                        await stream.WriteAsync(headerBytes, serverCts.Token).ConfigureAwait(false);
                        await stream.WriteAsync(body, serverCts.Token).ConfigureAwait(false);
                    }
                }, serverCts.Token);
            }
        });

        var tempDir = Path.Combine(Path.GetTempPath(), "crosspaste-netsparkle-test-" + Guid.NewGuid().ToString("N"));
        try
        {
            using var driver = new NetSparkleUpdateDriver(
                isPackagedStoreAppOverride: false,
                publicEd25519KeyOverride: publicKey,
                appcastUrlOverride: $"{baseUrl}/appcast-windows.xml",
                targetArchitecture: Architecture.X64,
                downloadDirectory: tempDir,
                checkTimeout: TimeSpan.FromSeconds(5));

            Assert.Equal(WindowsUpdateChannel.Sparkle, driver.Channel);
            Assert.True(driver.IsSparkleActive);

            var settings = SettingsStore.DefaultSnapshot(appVersion: "3.0.0");
            var check = await driver.CheckForUpdatesAsync(
                settings,
                $"{baseUrl}/appcast-windows.xml",
                "https://example.test/releases",
                CancellationToken.None);

            Assert.True(check.Succeeded);
            Assert.True(check.HasUpdate);
            Assert.NotNull(check.Candidate);
            Assert.Equal("3.5.0", check.Candidate!.Version);
            Assert.Equal("3.5.0.12", check.Candidate.Tag);

            // 1. Valid signed download succeeds and verifies Ed25519 signature.
            var progressValues = new List<int>();
            var dl = await driver.DownloadUpdateAsync(
                settings,
                check.Candidate,
                pct => progressValues.Add(pct),
                CancellationToken.None);

            Assert.True(dl.Succeeded);
            Assert.False(dl.SignatureInvalid);
            Assert.NotNull(dl.DownloadedFilePath);
            Assert.True(File.Exists(dl.DownloadedFilePath));
            Assert.Contains(100, progressValues);

            // 2. Tampered download fails Ed25519 signature verification.
            File.Delete(dl.DownloadedFilePath!);
            serveTampered = true;
            var tampered = await driver.DownloadUpdateAsync(
                settings,
                check.Candidate,
                null,
                CancellationToken.None);

            Assert.False(tampered.Succeeded);
            Assert.True(tampered.SignatureInvalid);
        }
        finally
        {
            serverCts.Cancel();
            listener.Stop();
            try
            {
                await serverTask;
            }
            catch
            {
                // Ignore server shutdown cancellation.
            }

            if (Directory.Exists(tempDir))
            {
                Directory.Delete(tempDir, recursive: true);
            }
        }
    }

    [Fact]
    public async Task UpdateCheckStore_SparkleAutoDownloadTransitionsToReadyAndTriggersInstall()
    {
        var dispatcher = new ImmediateDispatcher();
        var downloadedPath = Path.GetTempFileName();
        var exitCalled = false;
        var showWindowCalls = 0;

        try
        {
            var candidate = new SparkleUpdateCandidate(
                Version: "3.6.0",
                Tag: "3.6.0.1",
                DownloadUrl: "https://oss.crosspaste.com/site/CrossPaste-3.6.0-x64.exe",
                ReleaseUrl: "https://example.test/releases/tag/3.6.0.1",
                Signature: "valid-sig");

            var fakeDriver = new FakeSparkleDriver
            {
                Channel = WindowsUpdateChannel.Sparkle,
                NextCheckOutcome = new SparkleCheckOutcome(true, true, candidate),
                OnDownload = (_, onProgress) =>
                {
                    onProgress?.Invoke(40);
                    onProgress?.Invoke(100);
                    return new SparkleDownloadOutcome(true, false, false, downloadedPath, null);
                },
            };

            using var store = new UpdateCheckStore(
                dispatcher,
                _ => { },
                getEndpoints: () => TestEndpoints(),
                sparkleDriver: fakeDriver);
            store.OnRequestShowMainWindowForUpdate = () => showWindowCalls++;
            store.OnRequestExitApplicationForUpdate = () =>
            {
                exitCalled = true;
                return Task.CompletedTask;
            };

            using var localeStore = new LocaleStore(dispatcher);
            using var notificationStore = new NotificationStore(dispatcher);
            var settings = SettingsStore.DefaultSnapshot(appVersion: "3.0.0") with
            {
                AutoDownloadUpdate = true,
            };

            // Background check with AutoDownloadUpdate=true downloads silently and surfaces ReadyToInstall modal.
            await store.CheckForUpdatesAsync(settings, localeStore, notificationStore, userInitiated: false);

            Assert.Equal(1, fakeDriver.CheckCalls);
            Assert.Equal(1, fakeDriver.DownloadCalls);
            Assert.Equal(UpdateInstallPhase.ReadyToInstall, store.InstallPhase);
            Assert.True(store.HasReadyInstaller);
            Assert.True(store.ShowUpdateDialog);
            Assert.Equal(1, showWindowCalls);

            // Clicking primary button ("Restart and update") installs and requests clean app exit.
            await store.TriggerPrimaryUpdateActionAsync(settings, localeStore, notificationStore);
            Assert.Equal(1, fakeDriver.InstallCalls);
            Assert.True(exitCalled);
        }
        finally
        {
            if (File.Exists(downloadedPath))
            {
                File.Delete(downloadedPath);
            }
        }
    }

    [Fact]
    public async Task UpdateCheckStore_StoreChannelDisablesAutoDownloadAndDeepLinksToStore()
    {
        var dispatcher = new ImmediateDispatcher();
        var openedUrls = new List<string>();
        var fakeDriver = new FakeSparkleDriver
        {
            Channel = WindowsUpdateChannel.Store,
        };

        using var store = new UpdateCheckStore(
            dispatcher,
            url => openedUrls.Add(url),
            getEndpoints: () => TestEndpoints(),
            fetchTextAsync: (_, _, _) => Task.FromResult<string?>("app.version=3.7.0\napp.revision=1"),
            evalMetadataProperties: (current, _) =>
                new UpdateCheckEvaluation(true, current, "3.7.0", "3.7.0.1", "https://example.test/releases/tag/3.7.0.1"),
            sparkleDriver: fakeDriver);

        Assert.Equal(WindowsUpdateChannel.Store, store.Channel);
        Assert.False(store.SupportsAutoDownloadSetting);

        using var localeStore = new LocaleStore(dispatcher);
        using var notificationStore = new NotificationStore(dispatcher);
        var settings = SettingsStore.DefaultSnapshot(appVersion: "3.0.0");

        await store.CheckForUpdatesAsync(settings, localeStore, notificationStore, userInitiated: true);
        Assert.Equal(0, fakeDriver.CheckCalls);
        Assert.Equal(0, fakeDriver.DownloadCalls);
        Assert.True(store.ShowUpdateDialog);

        await store.TriggerPrimaryUpdateActionAsync(settings, localeStore, notificationStore);
        Assert.Single(openedUrls);
        Assert.Equal("ms-windows-store://pdp?productId=9P6X7D7DMCCR", openedUrls[0]);
        Assert.False(store.ShowUpdateDialog);
    }

    [Fact]
    public async Task UpdateCheckStore_SignatureMismatchSetsChecksumFailureKey()
    {
        var dispatcher = new ImmediateDispatcher();
        var candidate = new SparkleUpdateCandidate(
            Version: "3.8.0",
            Tag: "3.8.0.1",
            DownloadUrl: "https://oss.crosspaste.com/site/CrossPaste-3.8.0-x64.exe",
            ReleaseUrl: "https://example.test/releases/tag/3.8.0.1",
            Signature: "bad-sig");

        var fakeDriver = new FakeSparkleDriver
        {
            Channel = WindowsUpdateChannel.Sparkle,
            NextCheckOutcome = new SparkleCheckOutcome(true, true, candidate),
            OnDownload = (_, _) => new SparkleDownloadOutcome(false, false, SignatureInvalid: true, null, "bad sig"),
        };

        using var store = new UpdateCheckStore(
            dispatcher,
            _ => { },
            getEndpoints: () => TestEndpoints(),
            sparkleDriver: fakeDriver);

        using var localeStore = new LocaleStore(dispatcher);
        using var notificationStore = new NotificationStore(dispatcher);
        var settings = SettingsStore.DefaultSnapshot(appVersion: "3.0.0") with
        {
            AutoDownloadUpdate = false,
        };

        await store.CheckForUpdatesAsync(settings, localeStore, notificationStore, userInitiated: true);
        Assert.Equal(UpdateInstallPhase.Available, store.InstallPhase);
        Assert.Equal(0, fakeDriver.DownloadCalls);

        await store.TriggerPrimaryUpdateActionAsync(settings, localeStore, notificationStore);
        Assert.Equal(1, fakeDriver.DownloadCalls);
        Assert.Equal(UpdateInstallPhase.Failed, store.InstallPhase);
        Assert.Equal("update_checksum_mismatch", store.FailureReasonKey);
        Assert.True(store.ShowUpdateDialog);
    }

    [Fact]
    public void WindowsInstallerLaunchSafety_AllowlistsExtensionsGeneratesSafeFilenameAndAvoidsInterpolation()
    {
        Assert.Equal(".exe", WindowsInstallerLaunchSafety.TryResolveSupportedInstallerExtension("https://oss.crosspaste.com/site/CrossPaste-3.5.0-x64.exe"));
        Assert.Equal(".msi", WindowsInstallerLaunchSafety.TryResolveSupportedInstallerExtension("https://oss.crosspaste.com/site/CrossPaste-3.5.0-x64.MSI"));

        // Reject trailing-slash URLs and non-installer / script extensions.
        Assert.Null(WindowsInstallerLaunchSafety.TryResolveSupportedInstallerExtension("https://oss.crosspaste.com/site/download/"));
        Assert.Null(WindowsInstallerLaunchSafety.TryResolveSupportedInstallerExtension("https://oss.crosspaste.com/site/update.cmd"));
        Assert.Null(WindowsInstallerLaunchSafety.TryResolveSupportedInstallerExtension("https://oss.crosspaste.com/site/update.bat"));
        Assert.Null(WindowsInstallerLaunchSafety.TryResolveSupportedInstallerExtension("https://oss.crosspaste.com/site/update.ps1"));
        Assert.Null(WindowsInstallerLaunchSafety.TryResolveSupportedInstallerExtension("https://oss.crosspaste.com/site/update.zip"));
        Assert.Null(WindowsInstallerLaunchSafety.TryResolveSupportedInstallerExtension("file:///C:/temp/setup.exe"));

        // Untrusted metacharacters in the URL filename never leak into the local file name.
        var maliciousUrl = "https://oss.crosspaste.com/site/CrossPaste%26calc%7Cevil.exe";
        var safeName = WindowsInstallerLaunchSafety.BuildSafeInstallerFileName("3.5.0&calc", maliciousUrl, "sig123");
        Assert.NotNull(safeName);
        Assert.Matches(@"^CrossPaste-update-[A-Za-z0-9._-]+\.exe$", safeName!);
        Assert.DoesNotContain("&", safeName);
        Assert.DoesNotContain("|", safeName);
        Assert.DoesNotContain("calc", safeName);

        var allowedDir = Path.Combine(Path.GetTempPath(), "CrossPaste Safety Test With Spaces");
        var validPath = Path.Combine(allowedDir, safeName);
        var fakeRelaunch = Path.Combine(allowedDir, "CrossPaste.Windows.exe");
        var psi = WindowsInstallerLaunchSafety.BuildInstallerLaunchStartInfo(
            validPath,
            allowedDir,
            parentProcessId: 4242,
            relaunchExecutablePath: fakeRelaunch,
            waitTimeoutSeconds: 45);
        Assert.NotNull(psi);
        Assert.False(psi!.UseShellExecute);
        Assert.Equal("powershell.exe", psi.FileName);
        Assert.Equal("4242", psi.Environment["CROSSPASTE_UPDATE_PARENT_PID"]);
        Assert.Equal("45", psi.Environment["CROSSPASTE_UPDATE_WAIT_TIMEOUT_SECONDS"]);
        Assert.Equal(Path.GetFullPath(validPath), psi.Environment["CROSSPASTE_UPDATE_INSTALLER_PATH"]);
        Assert.Equal("exe", psi.Environment["CROSSPASTE_UPDATE_INSTALLER_KIND"]);
        Assert.Equal(fakeRelaunch, psi.Environment["CROSSPASTE_UPDATE_RELAUNCH_PATH"]);
        // Command argument must be the static script constant, never containing the file path.
        Assert.Contains(WindowsInstallerLaunchSafety.StaticInstallerLauncherScript, psi.ArgumentList);
        Assert.DoesNotContain(psi.ArgumentList, arg => arg.Contains(safeName, StringComparison.Ordinal));
        // MSI launch must explicitly quote $path so spaces in %TEMP% do not break msiexec /i.
        Assert.Contains("$quotedPath", WindowsInstallerLaunchSafety.StaticInstallerLauncherScript, StringComparison.Ordinal);
        Assert.Contains("CROSSPASTE_UPDATE_RELAUNCH_PATH", WindowsInstallerLaunchSafety.StaticInstallerLauncherScript, StringComparison.Ordinal);

        // Reject traversal, unsafe filenames, and paths outside allowedDir.
        Assert.Null(WindowsInstallerLaunchSafety.BuildInstallerLaunchStartInfo(
            Path.Combine(allowedDir, "..", "other.exe"), allowedDir, 4242));
        Assert.Null(WindowsInstallerLaunchSafety.BuildInstallerLaunchStartInfo(
            Path.Combine(allowedDir, "sub", safeName), allowedDir, 4242));
        Assert.Null(WindowsInstallerLaunchSafety.BuildInstallerLaunchStartInfo(
            Path.Combine(allowedDir, "bad&name.exe"), allowedDir, 4242));
    }

    [Fact]
    public async Task NetSparkleUpdateDriver_RejectsUnsupportedUrlWithoutHanging()
    {
        var (publicKey, _) = GenerateEd25519KeyPair();
        using var driver = new NetSparkleUpdateDriver(
            isPackagedStoreAppOverride: false,
            publicEd25519KeyOverride: publicKey,
            targetArchitecture: Architecture.X64);

        var trailingSlashCandidate = new SparkleUpdateCandidate(
            Version: "3.9.0",
            Tag: "3.9.0.1",
            DownloadUrl: "https://example.test/download/",
            ReleaseUrl: "https://example.test/releases",
            Signature: "sig");

        var settings = SettingsStore.DefaultSnapshot(appVersion: "3.0.0");
        var outcome = await driver.DownloadUpdateAsync(
            settings,
            trailingSlashCandidate,
            null,
            CancellationToken.None).WaitAsync(TimeSpan.FromSeconds(3));

        Assert.False(outcome.Succeeded);
        Assert.False(outcome.Canceled);
    }

    [Fact]
    public async Task UpdateCheckStore_PeriodicCheckDispatchesOnUiThreadAndRespectsReadyGate()
    {
        var dispatcher = new ManualUiDispatcher();
        var fakeDriver = new FakeSparkleDriver
        {
            Channel = WindowsUpdateChannel.Sparkle,
            NextCheckOutcome = new SparkleCheckOutcome(true, false, null),
        };

        using var store = new UpdateCheckStore(
            dispatcher,
            _ => { },
            getEndpoints: () => TestEndpoints(),
            sparkleDriver: fakeDriver);

        var stateChangedDuringBackground = false;
        var draining = false;
        store.StateChanged += () =>
        {
            if (!draining)
            {
                stateChangedDuringBackground = true;
            }
        };

        using var localeStore = new LocaleStore(dispatcher);
        using var notificationStore = new NotificationStore(dispatcher);
        var settings = SettingsStore.DefaultSnapshot(appVersion: "3.0.0");

        var ready = false;
        store.StartPeriodicChecks(
            settingsProvider: () => settings,
            localeStore: localeStore,
            notificationStore: notificationStore,
            interval: TimeSpan.FromSeconds(30),
            isReadyProvider: () => ready);

        // Wait for the background timer to enqueue its initial tick onto ManualUiDispatcher.
        var deadline = DateTime.UtcNow.AddSeconds(3);
        while (dispatcher.PendingCount == 0 && DateTime.UtcNow < deadline)
        {
            await Task.Delay(20);
        }

        Assert.True(dispatcher.PendingCount > 0);
        Assert.False(stateChangedDuringBackground);
        Assert.Equal(0, fakeDriver.CheckCalls);

        // Drain while not ready -> check must be skipped.
        draining = true;
        dispatcher.DrainAll();
        draining = false;
        Assert.Equal(0, fakeDriver.CheckCalls);

        // Now mark ready and restart periodic checks -> tick executes on UI dispatcher.
        ready = true;
        store.StartPeriodicChecks(
            settingsProvider: () => settings,
            localeStore: localeStore,
            notificationStore: notificationStore,
            interval: TimeSpan.FromSeconds(30),
            isReadyProvider: () => ready);

        deadline = DateTime.UtcNow.AddSeconds(3);
        while (dispatcher.PendingCount == 0 && DateTime.UtcNow < deadline)
        {
            await Task.Delay(20);
        }

        Assert.False(stateChangedDuringBackground);
        draining = true;
        dispatcher.DrainAll();
        draining = false;

        deadline = DateTime.UtcNow.AddSeconds(3);
        while (fakeDriver.CheckCalls == 0 && DateTime.UtcNow < deadline)
        {
            await Task.Delay(20);
        }
        Assert.Equal(1, fakeDriver.CheckCalls);
        store.StopPeriodicChecks();
    }

    [Fact]
    public async Task UpdateCheckStore_InstallDefersWhenAppCannotExitAndRestoresReadyState()
    {
        var dispatcher = new ImmediateDispatcher();
        var downloadedPath = Path.GetTempFileName();
        var exitCalled = false;

        try
        {
            var candidate = new SparkleUpdateCandidate(
                Version: "3.6.0",
                Tag: "3.6.0.1",
                DownloadUrl: "https://oss.crosspaste.com/site/CrossPaste-3.6.0-x64.exe",
                ReleaseUrl: "https://example.test/releases/tag/3.6.0.1",
                Signature: "valid-sig");

            var fakeDriver = new FakeSparkleDriver
            {
                Channel = WindowsUpdateChannel.Sparkle,
                NextCheckOutcome = new SparkleCheckOutcome(true, true, candidate),
                OnDownload = (_, _) => new SparkleDownloadOutcome(true, false, false, downloadedPath, null),
            };

            using var store = new UpdateCheckStore(
                dispatcher,
                _ => { },
                getEndpoints: () => TestEndpoints(),
                sparkleDriver: fakeDriver);

            var allowExit = false;
            store.TryBeginExitForUpdateAsync = () => Task.FromResult(allowExit);
            store.OnRequestExitApplicationForUpdate = () =>
            {
                exitCalled = true;
                return Task.CompletedTask;
            };

            using var localeStore = new LocaleStore(dispatcher);
            using var notificationStore = new NotificationStore(dispatcher);
            var settings = SettingsStore.DefaultSnapshot(appVersion: "3.0.0") with
            {
                AutoDownloadUpdate = true,
            };

            await store.CheckForUpdatesAsync(settings, localeStore, notificationStore, userInitiated: false);
            Assert.Equal(UpdateInstallPhase.ReadyToInstall, store.InstallPhase);

            // Atomic post-verify exit gate blocks install during storage migration and restores ReadyToInstall.
            await store.TriggerPrimaryUpdateActionAsync(settings, localeStore, notificationStore);
            Assert.Equal(1, fakeDriver.InstallCalls);
            Assert.False(exitCalled);
            Assert.Equal(UpdateInstallPhase.ReadyToInstall, store.InstallPhase);

            // Once migration completes, retrying succeeds and exits cleanly.
            allowExit = true;
            await store.TriggerPrimaryUpdateActionAsync(settings, localeStore, notificationStore);
            Assert.Equal(2, fakeDriver.InstallCalls);
            Assert.True(exitCalled);
        }
        finally
        {
            if (File.Exists(downloadedPath))
            {
                File.Delete(downloadedPath);
            }
        }
    }

    [Fact]
    public async Task StaticInstallerLauncherScript_AbortsOnParentTimeoutWithoutRunningInstaller()
    {
        if (!OperatingSystem.IsWindows())
        {
            return;
        }

        var dir = Path.Combine(Path.GetTempPath(), "CrossPaste Timeout Test " + Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(dir);
        var dummyInstaller = Path.Combine(dir, "CrossPaste-update-0123456789abcdef.exe");
        File.WriteAllText(dummyInstaller, "not-executed");
        try
        {
            // Wait on our own running process PID with 1s timeout -> must exit with code 1 without launching dummyInstaller.
            var psi = WindowsInstallerLaunchSafety.BuildInstallerLaunchStartInfo(
                dummyInstaller,
                dir,
                parentProcessId: Environment.ProcessId,
                relaunchExecutablePath: null,
                waitTimeoutSeconds: 1);
            Assert.NotNull(psi);

            using var proc = System.Diagnostics.Process.Start(psi!);
            Assert.NotNull(proc);
            await proc!.WaitForExitAsync().WaitAsync(TimeSpan.FromSeconds(10));
            Assert.Equal(1, proc.ExitCode);
        }
        finally
        {
            if (Directory.Exists(dir))
            {
                Directory.Delete(dir, recursive: true);
            }
        }
    }
}
