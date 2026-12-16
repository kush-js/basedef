# Offline Windows tests. Pass the native basedef.exe built for this runner.
#   powershell -NoProfile -File tests/installer.ps1 -Binary path\to\basedef.exe
#   pwsh -NoProfile -File tests/installer.ps1 -Binary path\to\basedef.exe
param([Parameter(Mandatory = $true)][string]$Binary)

$ErrorActionPreference = 'Stop'
$installer = [IO.Path]::GetFullPath("$PSScriptRoot\..\install.ps1")
$Binary = (Resolve-Path -LiteralPath $Binary).ProviderPath
$reported = & $Binary --version
if ($LASTEXITCODE -ne 0 -or $reported -isnot [string] -or $reported -cnotmatch '\Abasedef (\S+)\z') {
    throw "Unexpected --version output from ${Binary}: $reported"
}
$tag = 'v' + $Matches[1]
$binaryHash = (Get-FileHash -LiteralPath $Binary).Hash

# Publish only the target matching the executable's PE machine field, even
# when the hosting PowerShell itself is running under emulation.
$reader = [IO.BinaryReader]::new([IO.File]::OpenRead($Binary))
try {
    $reader.BaseStream.Position = 0x3c
    $reader.BaseStream.Position = $reader.ReadInt32() + 4
    $machine = $reader.ReadUInt16()
} finally {
    $reader.Dispose()
}
if ($machine -eq 0x8664) { $triple = 'x86_64-pc-windows-msvc' }
elseif ($machine -eq 0xaa64) { $triple = 'aarch64-pc-windows-msvc' }
else { throw "Unsupported PE machine: $machine" }

$work = [IO.Path]::Combine([IO.Path]::GetTempPath(), 'basedef test.' + [IO.Path]::GetRandomFileName())
$mirror = "$work\local releases"
$latest = "$mirror\latest\download\VERSION"
$release = "$mirror\download\$tag"
$asset = "basedef-$triple.gz"
$archive = "$release\$asset"
$defaultDir = "$work\Local AppData\basedef\bin"
$destination = "$defaultDir\basedef.exe"

function Write-Checksum {
    $hash = (Get-FileHash -LiteralPath $archive).Hash.ToLowerInvariant()
    [IO.File]::WriteAllText("$archive.sha256", "$hash  $asset`n")
}

function Assert-Installed([string]$directory) {
    if ((Get-FileHash -LiteralPath "$directory\basedef.exe").Hash -ne $binaryHash) {
        throw "Installed executable in $directory differs from the release."
    }
    if ([IO.Directory]::GetFileSystemEntries($directory).Length -ne 1) {
        throw "Unexpected files left in $directory."
    }
}

function Assert-Rejected([string]$description, [string]$reason) {
    $failure = $null
    try { & $installer | Out-Null }
    catch { $failure = $_.Exception.Message }
    if (!$failure) { throw "${description}: installer unexpectedly succeeded." }
    if ($reason -and !$failure.Contains($reason)) {
        throw "${description}: unexpected error: $failure"
    }
    # The wrong-version fixture contains the same executable under another tag.
    # Even replacing the prior CLI with identical bytes must be detected.
    if ([IO.File]::GetLastWriteTimeUtc($destination) -ne $installedAt) {
        throw "${description}: existing installation was removed or overwritten."
    }
}

$saved = @{}
foreach ($name in 'LOCALAPPDATA', 'BASEDEF_INSTALL_DIR', 'BASEDEF_VERSION', 'BASEDEF_DOWNLOAD_BASE', 'Path') {
    $saved[$name] = [Environment]::GetEnvironmentVariable($name)
}
try {
    $env:LOCALAPPDATA = "$work\Local AppData"
    $env:BASEDEF_INSTALL_DIR = $null
    $env:BASEDEF_VERSION = $null
    $env:BASEDEF_DOWNLOAD_BASE = [Uri]::new($mirror).AbsoluteUri + '/'
    [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($latest))
    [void][IO.Directory]::CreateDirectory($release)
    [IO.File]::WriteAllText($latest, "$tag`r`n")
    $source = [IO.File]::OpenRead($Binary)
    try {
        $gzip = [IO.Compression.GZipStream]::new([IO.File]::Create($archive), [IO.Compression.CompressionLevel]::Fastest)
        try { $source.CopyTo($gzip) }
        finally { $gzip.Dispose() }
    } finally {
        $source.Dispose()
    }
    Write-Checksum

    $output = (& $installer) -join "`n"
    Assert-Installed $defaultDir
    if ((& $destination --version) -cne $reported -or $LASTEXITCODE -ne 0) {
        throw 'Installed basedef.exe does not run as expected.'
    }
    if (!$output.Contains("$defaultDir is not on PATH") -or $env:Path -cne $saved.Path) {
        throw 'Expected PATH guidance without changing PATH.'
    }
    [IO.File]::SetLastWriteTimeUtc($destination, [DateTime]::new(2001, 1, 1, 0, 0, 0, [DateTimeKind]::Utc))
    $installedAt = [IO.File]::GetLastWriteTimeUtc($destination)

    [IO.File]::WriteAllText("$archive.sha256", ('0' * 64) + "  $asset`n")
    Assert-Rejected 'bad checksum' 'Checksum mismatch'
    [IO.File]::WriteAllText("$archive.sha256", 'not a checksum')
    Assert-Rejected 'malformed checksum' 'Invalid SHA-256'
    Write-Checksum

    $env:BASEDEF_VERSION = "$tag+wrong"
    [IO.Directory]::Move($release, "$release+wrong")
    Assert-Rejected 'version mismatch' "Downloaded binary reports '$reported'"
    [IO.Directory]::Move("$release+wrong", $release)
    $env:BASEDEF_VERSION = "$tag`nother"
    Assert-Rejected 'newline in version' 'BASEDEF_VERSION must look like'
    $env:BASEDEF_VERSION = $null
    [IO.File]::WriteAllText($latest, "$tag/../../other`n")
    Assert-Rejected 'unsafe release pointer' 'BASEDEF_VERSION must look like'
    [IO.File]::Delete($latest)
    Assert-Rejected 'missing release pointer'

    $localBase = $env:BASEDEF_DOWNLOAD_BASE
    $env:BASEDEF_DOWNLOAD_BASE = 'http://127.0.0.1:1/releases'
    Assert-Rejected 'plain HTTP' 'BASEDEF_DOWNLOAD_BASE must be an https:// URL'
    $env:BASEDEF_DOWNLOAD_BASE = 'file://127.0.0.1/share/releases'
    Assert-Rejected 'UNC mirror' 'BASEDEF_DOWNLOAD_BASE must be an https:// URL'
    $env:BASEDEF_DOWNLOAD_BASE = $localBase
    $env:BASEDEF_INSTALL_DIR = 'relative'
    Assert-Rejected 'relative install directory' 'must be an absolute path'
    $env:BASEDEF_INSTALL_DIR = "$work\directory"
    [void][IO.Directory]::CreateDirectory("$work\directory\basedef.exe")
    Assert-Rejected 'directory destination' 'is a directory'
    if (![IO.Directory]::Exists("$work\directory\basedef.exe")) { throw 'Directory was removed.' }

    # Exercise the text | iex entrypoint, pinning without a latest pointer,
    # and replacement of a pre-existing executable in a custom directory.
    $env:BASEDEF_VERSION = $tag
    $env:BASEDEF_INSTALL_DIR = "$work\custom install\bin"
    $env:Path = $env:BASEDEF_INSTALL_DIR + ';' + $saved.Path
    [void][IO.Directory]::CreateDirectory($env:BASEDEF_INSTALL_DIR)
    [IO.File]::WriteAllText("$env:BASEDEF_INSTALL_DIR\basedef.exe", 'previous installation')
    $output = (Get-Content -Raw -LiteralPath $installer | Invoke-Expression) -join "`n"
    Assert-Installed $env:BASEDEF_INSTALL_DIR
    if ($output.Contains('is not on PATH') -or !$output.Contains('Run: basedef --version')) {
        throw 'Expected run instructions without redundant PATH guidance.'
    }

    $env:BASEDEF_INSTALL_DIR = $null
    [IO.File]::WriteAllText($archive, 'not a gzip stream')
    Assert-Rejected 'unverified corrupt archive' 'Checksum mismatch'
    Write-Checksum
    Assert-Rejected 'correctly hashed corrupt archive'
    Assert-Installed $defaultDir
    'Windows installer, integrity, version, replacement, PATH and preservation tests passed.'
} finally {
    foreach ($name in $saved.Keys) { [Environment]::SetEnvironmentVariable($name, $saved[$name]) }
    if ([IO.Directory]::Exists($work)) { [IO.Directory]::Delete($work, $true) }
}
