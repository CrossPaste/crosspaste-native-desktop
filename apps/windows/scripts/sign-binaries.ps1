[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string[]]$Files,

    [string]$CertPath = $env:CROSSPASTE_SIGN_CERT_PATH,

    [string]$CertPassword = $env:CROSSPASTE_SIGN_CERT_PASSWORD,

    [string]$CertSha1 = $env:CROSSPASTE_SIGN_CERT_SHA1,

    [string]$TimestampUrl = $(if ($env:CROSSPASTE_TIMESTAMP_URL) { $env:CROSSPASTE_TIMESTAMP_URL } else { "http://timestamp.digicert.com" }),

    [string]$Description = "CrossPaste",

    [string]$DescriptionUrl = "https://crosspaste.com"
)

$ErrorActionPreference = "Stop"

function Resolve-SignTool {
    $cmd = Get-Command "signtool.exe" -ErrorAction SilentlyContinue
    if ($cmd) {
        return $cmd.Source
    }

    $kitsRoot = "${env:ProgramFiles(x86)}\Windows Kits\10\bin"
    if (Test-Path -LiteralPath $kitsRoot -PathType Container) {
        $hostArch = if ([System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture -eq [System.Runtime.InteropServices.Architecture]::Arm64) { "arm64" } else { "x64" }
        $candidates = Get-ChildItem -LiteralPath $kitsRoot -Directory |
            Sort-Object Name -Descending |
            ForEach-Object {
                Join-Path $_.FullName "$hostArch\signtool.exe"
                Join-Path $_.FullName "x64\signtool.exe"
                Join-Path $_.FullName "x86\signtool.exe"
            } |
            Where-Object { Test-Path -LiteralPath $_ -PathType Leaf }
        if ($candidates) {
            return $candidates[0]
        }
    }

    throw "signtool.exe was not found on PATH or under Windows Kits 10. Install the Windows 10/11 SDK."
}

$HasCertFile = -not [string]::IsNullOrWhiteSpace($CertPath)
$HasCertSha1 = -not [string]::IsNullOrWhiteSpace($CertSha1)
if (-not $HasCertFile -and -not $HasCertSha1) {
    throw "No Authenticode certificate configured. Provide -CertPath (CROSSPASTE_SIGN_CERT_PATH) or -CertSha1 (CROSSPASTE_SIGN_CERT_SHA1)."
}
if ($HasCertFile -and -not (Test-Path -LiteralPath $CertPath -PathType Leaf)) {
    throw "Signing certificate file not found: $CertPath"
}
if ($HasCertFile) {
    $CertPath = (Resolve-Path -LiteralPath $CertPath).Path
}

$SignToolExe = Resolve-SignTool

foreach ($file in $Files) {
    if (-not (Test-Path -LiteralPath $file -PathType Leaf)) {
        throw "File to sign does not exist: $file"
    }
    $resolvedFile = (Resolve-Path -LiteralPath $file).Path

    $signArgs = @("sign", "/fd", "SHA256", "/td", "SHA256", "/tr", $TimestampUrl, "/d", $Description, "/du", $DescriptionUrl)
    if ($HasCertFile) {
        $signArgs += @("/f", $CertPath)
        if (-not [string]::IsNullOrWhiteSpace($CertPassword)) {
            $signArgs += @("/p", $CertPassword)
        }
    } else {
        $signArgs += @("/sha1", $CertSha1)
    }
    $signArgs += $resolvedFile

    Write-Host "==> Signing $(Split-Path -Leaf $resolvedFile)..."
    & $SignToolExe @signArgs
    if ($LASTEXITCODE -ne 0) {
        throw "signtool sign failed for $resolvedFile (exit code $LASTEXITCODE)."
    }

    & $SignToolExe verify /pa $resolvedFile | Out-Null
    if ($LASTEXITCODE -ne 0) {
        throw "signtool verify failed for $resolvedFile (exit code $LASTEXITCODE)."
    }
}

Write-Host "==> Signed and verified $($Files.Count) file(s)."
