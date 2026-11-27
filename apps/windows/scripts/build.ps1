[CmdletBinding()]
param(
    [ValidateSet("Debug", "Release")]
    [string]$Configuration = "Release",

    [ValidateSet("x64", "ARM64")]
    [string]$Platform = "x64",

    [ValidateSet("None", "SelfContained", "NativeAot")]
    [string]$PublishMode = "SelfContained",

    [switch]$InstallBindgen,
    [switch]$SkipTests
)

$ErrorActionPreference = "Stop"

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$WindowsDir = Split-Path -Parent $ScriptDir

$RustProfile = if ($Configuration -eq "Release") { "release" } else { "debug" }
$Rid = if ($Platform -eq "ARM64") { "win-arm64" } else { "win-x64" }

$GenScript = Join-Path $ScriptDir "gen-bindings.ps1"
$GenParams = @{
    Profile = $RustProfile
    Platform = $Platform
}
if ($InstallBindgen) {
    $GenParams.InstallBindgen = $true
}
& $GenScript @GenParams

$TestProj = Join-Path $WindowsDir "tests\CrossPaste.Core.Tests\CrossPaste.Core.Tests.csproj"
if (-not $SkipTests) {
    $HostArch = [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString()
    $TargetTestArch = if ($Platform -eq "ARM64") { "arm64" } else { "x64" }
    $HostMatchesTarget = ($Platform -eq "ARM64" -and $HostArch -eq "Arm64") -or ($Platform -eq "x64" -and $HostArch -eq "X64")

    if ($HostMatchesTarget) {
        Write-Host "==> Running CrossPaste.Core.Tests ($Configuration | $TargetTestArch, including live FFI smoke test)..."
        & dotnet test $TestProj -c $Configuration -a $TargetTestArch
    } else {
        Write-Host "==> Cross-building $Platform on $HostArch host; running managed unit tests only (skipping FfiSmoke)..."
        & dotnet test $TestProj -c $Configuration --filter "Category!=FfiSmoke"
    }
    if ($LASTEXITCODE -ne 0) {
        throw "dotnet test failed."
    }
}

$WinProj = Join-Path $WindowsDir "src\CrossPaste.Windows\CrossPaste.Windows.csproj"
if ($PublishMode -eq "None") {
    Write-Host "==> Building CrossPaste.Windows ($Configuration | $Platform)..."
    & dotnet build $WinProj -c $Configuration "-p:Platform=$Platform" "-p:RuntimeIdentifier=$Rid"
    if ($LASTEXITCODE -ne 0) {
        throw "dotnet build failed."
    }
    exit 0
}

$OutDir = Join-Path $WindowsDir "dist\$($PublishMode.ToLowerInvariant())-$Rid"
if (Test-Path $OutDir) {
    Remove-Item -Recurse -Force $OutDir
}

$PublishArgs = @(
    "publish", $WinProj,
    "-c", $Configuration,
    "-r", $Rid,
    "-p:Platform=$Platform",
    "-p:SelfContained=true",
    "-p:WindowsAppSDKSelfContained=true",
    "-o", $OutDir
)

if ($PublishMode -eq "NativeAot") {
    $PublishArgs += "-p:PublishAot=true"
    $PublishArgs += "-p:PublishTrimmed=true"
} else {
    $PublishArgs += "-p:PublishAot=false"
}

Write-Host "==> Publishing CrossPaste.Windows ($PublishMode | $Configuration | $Rid) -> $OutDir"
& dotnet @PublishArgs
if ($LASTEXITCODE -ne 0) {
    throw "dotnet publish ($PublishMode) failed."
}

$TotalBytes = (Get-ChildItem -Path $OutDir -Recurse -File | Measure-Object -Property Length -Sum).Sum
$TotalMb = [math]::Round($TotalBytes / 1MB, 2)
$ExePath = Join-Path $OutDir "CrossPaste.Windows.exe"
$DllPath = Join-Path $OutDir "crosspaste_ffi.dll"
$CliPath = Join-Path $OutDir "bin\crosspaste-cli.exe"
if (-not (Test-Path $CliPath)) {
    throw "Expected bundled CLI executable at $CliPath"
}
$ExeMb = if (Test-Path $ExePath) { [math]::Round((Get-Item $ExePath).Length / 1MB, 2) } else { 0 }
$DllMb = if (Test-Path $DllPath) { [math]::Round((Get-Item $DllPath).Length / 1MB, 2) } else { 0 }
$CliMb = [math]::Round((Get-Item $CliPath).Length / 1MB, 2)

Write-Host "==> Published to: $OutDir"
Write-Host "    Total size:          $TotalMb MB"
Write-Host "    CrossPaste.Windows:  $ExeMb MB"
Write-Host "    crosspaste_ffi.dll:  $DllMb MB"
Write-Host "    bin\crosspaste-cli:  $CliMb MB"
