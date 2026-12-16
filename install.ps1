# basedef installer for Windows PowerShell 5.1 and PowerShell 7.
#
#   irm https://basedef.sh/install.ps1 | iex
#
# BASEDEF_VERSION       release tag to install (default: latest stable GitHub Release)
# BASEDEF_INSTALL_DIR   absolute install directory (default: %LOCALAPPDATA%\basedef\bin)
# BASEDEF_DOWNLOAD_BASE GitHub Releases root or an equivalent HTTPS or file:/// mirror

# Keep preferences and helpers local even when invoked with Invoke-Expression.
& {
    $ErrorActionPreference = 'Stop'
    if ([Environment]::OSVersion.Platform -ne [PlatformID]::Win32NT) {
        throw 'Use install.sh on Linux or macOS.'
    }

    # Read the machine environment, not the architecture of an emulated PowerShell.
    $machine = [Environment]::GetEnvironmentVariable('PROCESSOR_ARCHITECTURE', 'Machine')
    $triple = switch ($machine) {
        'AMD64' { 'x86_64-pc-windows-msvc' }
        'ARM64' { 'aarch64-pc-windows-msvc' }
        default { throw "Unsupported architecture '$machine'; install on AMD64 or ARM64." }
    }

    $installDir = $env:BASEDEF_INSTALL_DIR
    if (!$installDir) {
        if (!$env:LOCALAPPDATA) { throw 'LOCALAPPDATA is not set; set BASEDEF_INSTALL_DIR.' }
        $installDir = [IO.Path]::Combine($env:LOCALAPPDATA, 'basedef\bin')
    }
    if ($installDir -notmatch '\A[A-Za-z]:[\\/]') {
        throw 'BASEDEF_INSTALL_DIR must be an absolute path on a local drive.'
    }
    $destination = [IO.Path]::GetFullPath([IO.Path]::Combine($installDir, 'basedef.exe'))
    $installDir = [IO.Path]::GetDirectoryName($destination)
    if ([IO.Directory]::Exists($destination)) {
        throw "$destination is a directory; remove it or choose another BASEDEF_INSTALL_DIR."
    }

    $root = $env:BASEDEF_DOWNLOAD_BASE
    if (!$root) { $root = 'https://github.com/kush-js/basedef/releases' }
    $base = [Uri]::new($root.TrimEnd('/') + '/', [UriKind]::Absolute)
    $local = $root -match '\Afile:///[a-z]:/' -and $base.IsFile -and !$base.IsUnc
    if ((!$local -and $base.Scheme -ne 'https') -or $base.Query -or $base.Fragment) {
        throw 'BASEDEF_DOWNLOAD_BASE must be an https:// URL or local file:/// mirror.'
    }

    function Save-Download([string]$resource, [string]$path) {
        $url = [Uri]::new($base, $resource)
        if ($local) {
            [IO.File]::Copy($url.LocalPath, $path)
            return
        }

        # .NET Framework follows HTTPS-to-HTTP redirects by default. Check each hop.
        for ($hop = 0; $hop -le 10; $hop++) {
            if ($url.Scheme -ne 'https') { throw 'Refusing a non-HTTPS download redirect.' }
            $response = $client.GetAsync($url, [Net.Http.HttpCompletionOption]::ResponseHeadersRead).GetAwaiter().GetResult()
            try {
                if ([int]$response.StatusCode -in 301, 302, 303, 307, 308) {
                    $url = [Uri]::new($url, $response.Headers.Location)
                    continue
                }
                [void]$response.EnsureSuccessStatusCode()
                $file = [IO.File]::Create($path)
                try { [void]$response.Content.CopyToAsync($file).GetAwaiter().GetResult() }
                finally { $file.Dispose() }
                return
            } finally {
                $response.Dispose()
            }
        }
        throw "Too many redirects downloading $resource."
    }

    # Stage beside the destination so replacement never crosses volumes.
    $stage = [IO.Path]::Combine($installDir, '.basedef-install.' + [IO.Path]::GetRandomFileName())
    [void][IO.Directory]::CreateDirectory($stage)
    $client = $null
    try {
        if (!$local) {
            Add-Type -AssemblyName System.Net.Http
            $handler = [Net.Http.HttpClientHandler]::new()
            $handler.AllowAutoRedirect = $false
            $client = [Net.Http.HttpClient]::new($handler)
            $client.DefaultRequestHeaders.UserAgent.ParseAdd('basedef-installer')
        }

        # Resolve latest once before fetching the checksum and archive.
        $version = $env:BASEDEF_VERSION
        if (!$version) {
            $latest = [IO.Path]::Combine($stage, 'VERSION')
            Save-Download 'latest/download/VERSION' $latest
            $version = [IO.File]::ReadAllText($latest).TrimEnd([char[]]"`r`n")
        }
        if ($version -cnotmatch '\Av[0-9]+\.[0-9]+\.[0-9]+([-+][0-9A-Za-z][0-9A-Za-z.+-]*)?\z') {
            throw 'BASEDEF_VERSION must look like v1.2.3 or v1.2.3-rc.1.'
        }

        $asset = "download/$version/basedef-$triple.gz"
        $archive = [IO.Path]::Combine($stage, 'basedef.gz')
        $binary = [IO.Path]::Combine($stage, 'basedef.exe')
        "Downloading basedef $version for $triple..."
        Save-Download "$asset.sha256" "$archive.sha256"
        if ([IO.File]::ReadAllText("$archive.sha256") -notmatch '\A([0-9a-f]{64})(\s|\z)') {
            throw "Invalid SHA-256 for $asset."
        }
        $checksum = $Matches[1]
        Save-Download $asset $archive
        $source = [IO.File]::OpenRead($archive)
        try {
            if ((Get-FileHash -InputStream $source -Algorithm SHA256).Hash -ne $checksum) {
                throw "Checksum mismatch for $asset; refusing to install."
            }
            $source.Position = 0
            $gzip = [IO.Compression.GZipStream]::new($source, [IO.Compression.CompressionMode]::Decompress, $true)
            try {
                $file = [IO.File]::Create($binary)
                try { $gzip.CopyTo($file) }
                finally { $file.Dispose() }
            } finally {
                $gzip.Dispose()
            }
        } finally {
            $source.Dispose()
        }

        $reported = & $binary --version
        if ($LASTEXITCODE -ne 0) { throw 'Downloaded binary failed to run; refusing to install.' }
        $expected = 'basedef ' + $version.Substring(1)
        if ($reported -isnot [string] -or $reported -cne $expected) {
            throw "Downloaded binary reports '$reported', expected '$expected'; refusing to install."
        }

        if ([IO.File]::Exists($destination)) {
            [IO.File]::Replace($binary, $destination, [NullString]::Value)
        } else {
            [IO.File]::Move($binary, $destination)
        }
    } finally {
        if ($client) { $client.Dispose() }
        [IO.Directory]::Delete($stage, $true)
    }

    "Installed $expected at $destination"
    if (($env:Path -split ';') -notcontains $installDir) {
        "$installDir is not on PATH. Add it to your user Path in Environment Variables and open a new shell."
        'For this PowerShell session only, run:'
        "  `$env:Path = '$($installDir.Replace("'", "''"));' + `$env:Path"
    }
    'Run: basedef --version'
}
