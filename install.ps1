# Gmail Native - installer for Windows (x86_64).
#
# Downloads the latest release archive, verifies its SHA-256 checksum and installs it to
# %LOCALAPPDATA%\Programs\GmailNative, plus a Start Menu shortcut. No administrator rights.
#
# The checksum is published next to the archive, so it protects against corrupted downloads,
# not against a compromised GitHub account. To avoid trusting the release, build from source.
#
# Run:  powershell -ExecutionPolicy Bypass -File install.ps1
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$Repo    = 'shlok2721-web/gmail-native'
$Target  = 'windows-x86_64'
$Archive = "gmail-native-$Target.zip"
$Base    = "https://github.com/$Repo/releases/latest/download"
$InstallDir = Join-Path $env:LOCALAPPDATA 'Programs\GmailNative'
$Tmp = Join-Path ([System.IO.Path]::GetTempPath()) ([System.Guid]::NewGuid().ToString())
New-Item -ItemType Directory -Path $Tmp | Out-Null

try {
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
    Write-Host "==> Downloading $Archive..."
    Invoke-WebRequest -Uri "$Base/$Archive" -OutFile (Join-Path $Tmp $Archive) -UseBasicParsing
    Invoke-WebRequest -Uri "$Base/$Archive.sha256" -OutFile (Join-Path $Tmp "$Archive.sha256") -UseBasicParsing

    Write-Host '==> Verifying checksum...'
    $expected = ((Get-Content (Join-Path $Tmp "$Archive.sha256") -TotalCount 1) -split '\s+')[0].ToLowerInvariant()
    $actual = (Get-FileHash -Algorithm SHA256 (Join-Path $Tmp $Archive)).Hash.ToLowerInvariant()
    if ($expected -ne $actual) {
        throw "Checksum mismatch (expected $expected, got $actual). Nothing was installed."
    }

    Write-Host '==> Installing...'
    Expand-Archive -Path (Join-Path $Tmp $Archive) -DestinationPath $Tmp -Force
    $Src = Join-Path $Tmp "gmail-native-$Target"
    New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
    Copy-Item (Join-Path $Src 'gmail-native.exe') $InstallDir -Force
    foreach ($doc in 'README.md', 'LICENSE', 'SECURITY.md') {
        if (Test-Path (Join-Path $Src $doc)) { Copy-Item (Join-Path $Src $doc) $InstallDir -Force }
    }

    $Shortcut = Join-Path ([Environment]::GetFolderPath('Programs')) 'Gmail Native.lnk'
    $Shell = New-Object -ComObject WScript.Shell
    $Link = $Shell.CreateShortcut($Shortcut)
    $Link.TargetPath = Join-Path $InstallDir 'gmail-native.exe'
    $Link.WorkingDirectory = $InstallDir
    $Link.Description = 'A small, private, native Gmail client'
    $Link.Save()

    # Let the app register itself without opening a window: the Start Menu icon and the
    # login shortcut for the notifier (the same exe, run with --background).
    try {
        Start-Process -FilePath (Join-Path $InstallDir 'gmail-native.exe') -ArgumentList '--register' -Wait -WindowStyle Hidden
    } catch {
        Write-Host "    (could not register the login entry now; it is created the first time you start the app)"
    }

    Write-Host "==> Done. Installed to $InstallDir (Start Menu: Gmail Native)."
    Write-Host '    Windows SmartScreen may warn on first launch because the binary is not code-signed.'
}
finally {
    Remove-Item -Recurse -Force $Tmp -ErrorAction SilentlyContinue
}
