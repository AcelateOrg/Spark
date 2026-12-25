# Spark CLI installer for Windows.
#
# Downloads matching spark.exe and spark-editor.exe from the latest GitHub release into
# %LOCALAPPDATA%\Spark\bin, verifies the SHA-256 published next to the archive and adds the folder to the user PATH.
# Manual installer: use a trusted copy of this script. See the README for archive installation. Options:
#   SPARK_VERSION = vX.Y.Z     install a specific published release
#   SPARK_BIN     = C:\tools   install into this folder
#   SPARK_NO_PATH = 1          do not touch PATH
#   SPARK_CLI_ONLY = 1         allow no editor in a folder without one (release documents still required)
#   SPARK_ZIP     = file.zip   install from a verified local spark-windows-x64.zip
#   SPARK_REPO    = owner/repo download from a fork (default AcelateOrg/Spark)
#   SPARK_ALLOW_UNVERIFIED = 1 install a release that has no .sha256 file

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$repo = if ($env:SPARK_REPO) { $env:SPARK_REPO } else { 'AcelateOrg/Spark' }
$assetName = 'spark-windows-x64.zip'

$bin = if ($env:SPARK_BIN) { $env:SPARK_BIN } else { Join-Path $env:LOCALAPPDATA 'Spark\bin' }
# An exclusive scratch directory on the destination volume keeps moves literal and local.
$absolute = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($bin)
$bin = [IO.Directory]::CreateDirectory($absolute).FullName
$tmp = [IO.Path]::Combine($bin, '.spark-install-' + [guid]::NewGuid().ToString('N'))
$created = New-Item -ItemType Directory -Path $tmp
if ($created.FullName -ne $tmp -or ($created.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
    throw "cannot create a private installation directory under $bin"
}
$keep = $false
$documents = [ordered]@{
    'LICENSE' = 'spark-license.txt'
    'THIRD_PARTY_LICENSES.md' = 'spark-third-party-licenses.txt'
    'README.md' = 'spark-release.md'
}

try {
    $zip = Join-Path $tmp 'spark.zip'
    if ($env:SPARK_ZIP) {
        if (-not (Test-Path -LiteralPath $env:SPARK_ZIP -PathType Leaf)) { throw "SPARK_ZIP must be a file" }
        Copy-Item -LiteralPath $env:SPARK_ZIP -Destination $zip
        $tag = 'local'
    } else {
        [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
        $api = if ($env:SPARK_VERSION) { "https://api.github.com/repos/$repo/releases/tags/$($env:SPARK_VERSION)" }
               else { "https://api.github.com/repos/$repo/releases/latest" }
        try {
            $release = Invoke-RestMethod -Uri $api -Headers @{ 'User-Agent' = 'spark-installer' }
        } catch {
            if ($_.Exception.Response -and [int]$_.Exception.Response.StatusCode -eq 404) {
                throw "No matching Spark release is available in $repo. Build from source or set SPARK_ZIP to a verified local archive. See https://github.com/$repo#install"
            }
            throw
        }
        $asset = $release.assets | Where-Object { $_.name -eq $assetName } | Select-Object -First 1
        if (-not $asset) { throw "release $($release.tag_name) has no $assetName" }
        $tag = $release.tag_name
        Write-Host "Downloading Spark $tag ..."
        Invoke-WebRequest -Uri $asset.browser_download_url -OutFile $zip -UseBasicParsing
        $sumAsset = $release.assets | Where-Object { $_.name -eq "$assetName.sha256" } | Select-Object -First 1
        if ($sumAsset) {
            $sumFile = Join-Path $tmp 'spark.sha256'
            Invoke-WebRequest -Uri $sumAsset.browser_download_url -OutFile $sumFile -UseBasicParsing
            $expected = ((Get-Content -LiteralPath $sumFile -TotalCount 1) -split '\s+')[0].ToLower()
            $actual = (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash.ToLower()
            if ($actual -ne $expected) { throw "checksum mismatch for $assetName (expected $expected, got $actual)" }
        } elseif ($env:SPARK_ALLOW_UNVERIFIED -ne '1') {
            throw "release $tag has no $assetName.sha256, so the download cannot be verified (older release? set SPARK_ALLOW_UNVERIFIED=1 to install anyway)"
        }
    }

    # Stage only explicitly named root entries. No recursive cleanup is needed.
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $archive = [IO.Compression.ZipFile]::OpenRead($zip)
    $programs = @()
    try {
        foreach ($name in 'spark.exe', 'spark-editor.exe') {
            $dst = Join-Path $bin $name
            if (Test-Path -LiteralPath $dst -PathType Container) { throw "$dst is a folder" }
            $entry = $archive.GetEntry($name)
            if (-not $entry) {
                if ($name -eq 'spark.exe') { throw "$assetName does not contain spark.exe" }
                if ($env:SPARK_CLI_ONLY -ne '1' -or (Test-Path -LiteralPath $dst)) {
                    throw "$assetName has no spark-editor.exe; CLI-only installs require SPARK_CLI_ONLY=1 and a folder without an editor"
                }
                continue
            }
            [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, (Join-Path $tmp $name))
            $programs += $name
        }
        foreach ($document in $documents.Keys) {
            $name = $documents[$document]
            $dst = Join-Path $bin $name
            $present = Get-Item -LiteralPath $dst -Force -ErrorAction SilentlyContinue
            if ($present -and ($present.PSIsContainer -or ($present.Attributes -band [IO.FileAttributes]::ReparsePoint))) {
                throw "$dst is not a regular file"
            }
            $entry = $archive.GetEntry($document)
            if (-not $entry -or $entry.Length -eq 0 -or $entry.Length -gt 8388608) {
                throw "$assetName is missing a readable $document"
            }
            $typeBits = ($entry.ExternalAttributes -shr 16) -band 0xf000
            if ($typeBits -notin 0, 0x8000) { throw "$assetName has a non-file $document" }
            [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, (Join-Path $tmp $name))
        }
    } finally { $archive.Dispose() }

    function Get-SparkOutput([string]$path, [string]$arguments) {
        # ProcessStartInfo uses the literal path, including any [brackets] in the chosen
        # installation directory. The GUI editor also writes to redirected stdout.
        $p = [Diagnostics.Process]::new()
        try {
            $p.StartInfo.FileName = $path
            $p.StartInfo.Arguments = $arguments
            $p.StartInfo.UseShellExecute = $false
            $p.StartInfo.CreateNoWindow = $true
            $p.StartInfo.WindowStyle = [Diagnostics.ProcessWindowStyle]::Hidden
            $p.StartInfo.RedirectStandardOutput = $true
            $p.StartInfo.StandardOutputEncoding = [Text.UTF8Encoding]::new($false, $true)
            if (-not $p.Start()) { throw "could not start $label" }
            $text = $p.StandardOutput.ReadToEndAsync()
            if (-not $p.WaitForExit(30000)) { $p.Kill(); throw 'timed out' }
            if ($p.ExitCode -ne 0) { throw "exit code $($p.ExitCode)" }
            if (-not $text.Wait(5000)) { throw 'timed out reading Spark output' }
            return $text.Result
        } catch { throw "$arguments failed: $($_.Exception.Message)" }
        finally { $p.Dispose() }
    }
    function Get-BuildIdentity([string]$path, [string]$label) {
        $line = (Get-SparkOutput $path '--version').TrimEnd([char[]]"`r`n")
        # A legacy pair can omit the commit on both sides, never on just one.
        $identity = ' ([0-9]+\.[0-9]+\.[0-9]+([-+][0-9A-Za-z.+-]+)?( \(([0-9a-f]{40}|[0-9a-f]{64})\))?)$'
        if ($line -cmatch ('^' + [regex]::Escape($label) + $identity)) { return $Matches[1] }
        throw "unexpected $label --version output"
    }
    $exe = Join-Path $bin 'spark.exe'
    $build = @{}
    foreach ($name in $programs) {
        $build[$name] = Get-BuildIdentity (Join-Path $tmp $name) ([IO.Path]::GetFileNameWithoutExtension($name))
    }
    if ($programs.Count -eq 2 -and $build['spark.exe'] -cne $build['spark-editor.exe']) {
        throw "Spark build mismatch: CLI $($build['spark.exe']), editor $($build['spark-editor.exe'])"
    }

    $mpl = [IO.File]::ReadAllText((Join-Path $tmp $documents['LICENSE']))
    if ($mpl -cnotmatch '^Mozilla Public License Version 2\.0') {
        throw "$assetName does not contain the Spark MPL-2.0 license"
    }
    $embedded = Get-SparkOutput (Join-Path $tmp 'spark.exe') 'licenses'
    $noticePath = Join-Path $tmp $documents['THIRD_PARTY_LICENSES.md']
    if ([Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($embedded)) -cne
        [Convert]::ToBase64String([IO.File]::ReadAllBytes($noticePath))) {
        throw "$assetName third-party notices do not match the Spark executable"
    }

    # File.Move never overwrites or treats a destination directory as a request to move into it.
    $names = $programs + @($documents.Values)
    $changes = @()
    try {
        foreach ($name in $names) {
            $step = @{
                dst = Join-Path $bin $name
                new = Join-Path $tmp $name
                old = Join-Path $tmp "old-$name"
                saved = $false
                installed = $false
            }
            $changes = ,$step + $changes
            if ([IO.File]::Exists($step.dst)) {
                [IO.File]::Move($step.dst, $step.old)
                $step.saved = $true
            }
            [IO.File]::Move($step.new, $step.dst)
            $step.installed = $true
        }
    } catch {
        $err = $_.Exception.Message
        foreach ($step in $changes) {
            try {
                if ($step.installed) { [IO.File]::Move($step.dst, $step.new) }
                if ($step.saved) { [IO.File]::Move($step.old, $step.dst) }
            } catch {
                $keep = $true
                Write-Warning "Cannot restore $($step.dst): $($_.Exception.Message)"
            }
        }
        if ($keep) { throw "cannot install: $err (rollback incomplete; recovery files kept in $tmp)" }
        throw "cannot install: $err (the previous version was kept)"
    }
    # Only a successful commit may discard this run's backups. Windows may still be running one.
    foreach ($step in $changes) {
        if ($step.saved) {
            try { [IO.File]::Delete($step.old) }
            catch { Write-Warning "After closing Spark and checking the new install, remove this backup: $($step.old)" }
        }
    }
    # The engine for browsers (`spark build --web`). It names its version, and spark.exe does not use another one, so a
    # failure here costs only that command.
    try {
        $web = Join-Path $bin 'web'
        [IO.Directory]::CreateDirectory($web) | Out-Null
        $archive = [IO.Compression.ZipFile]::OpenRead($zip)
        try {
            foreach ($name in 'spark_web.js', 'spark_web_bg.wasm.gz', 'engine.json') {
                $entry = $archive.GetEntry("web/$name")
                if ($entry) { [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, (Join-Path $web $name), $true) }
            }
        } finally { $archive.Dispose() }
    } catch { Write-Warning "No engine for browsers in ${web}: $($_.Exception.Message)" }
} finally {
    # Never sweep previous installations, even on failure. Only remove the directory if empty.
    $created.Refresh()
    if ($created.Exists -and -not ($created.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        $files = @('spark.zip', 'spark.sha256')
        if (-not $keep) { $files += @('spark.exe', 'spark-editor.exe') + @($documents.Values) }
        foreach ($file in $files) {
            try { [IO.File]::Delete((Join-Path $tmp $file)) }
            catch { Write-Warning "Cannot remove temporary file: $tmp\$file" }
        }
        if (-not $keep) {
            try { [IO.Directory]::Delete($tmp) }
            catch { Write-Warning "Installation directory retained: $tmp" }
        }
    }
}

if (-not $env:SPARK_NO_PATH) {
    $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
    $parts = @($userPath -split ';' | Where-Object { $_ })
    if ($parts -notcontains $bin) {
        [Environment]::SetEnvironmentVariable('Path', (($parts + $bin) -join ';'), 'User')
        Write-Host "Added $bin to your PATH. Open a new terminal to use 'spark'."
    }
    if (($env:Path -split ';') -notcontains $bin) { $env:Path = "$env:Path;$bin" }
}

Write-Host "spark $($build['spark.exe'])"
Write-Host "Spark $tag installed to $exe"
Write-Host "Licenses and release source: $(Join-Path $bin $documents['README.md'])"
if (Test-Path -LiteralPath (Join-Path $bin 'spark-editor.exe') -PathType Leaf) { Write-Host "Editor: spark editor" }
Write-Host "Next:  spark new mygame   then   spark mygame"
