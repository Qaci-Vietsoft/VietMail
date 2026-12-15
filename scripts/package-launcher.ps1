<#
.SYNOPSIS
  Build, stage, and validate a local Windows x64 V-Launcher (F-Eco) package for VietMail.

.DESCRIPTION
  Repeatable local release packaging and validation for VietMail (windows-x64):
  - Validates f-app.toml against F-Eco 1.1 manifest rules and Cargo.toml workspace version
    (also invokes f-dev validate if -FDevPath is provided or f-dev is on PATH).
  - Performs an ordinary release build WITHOUT preview-profile (offline + locked by default,
    -j 2) into an isolated Cargo target directory (default: target\launcher-build) so prior
    target\release\vietmail-desktop.exe artifacts are never overwritten.
  - Runs `cargo run --quiet --package xtask -- release-check --output`.
  - Inspects PE headers (x64, GUI/Console subsystem, packer check, Authenticode status),
    verifies no preview-profile markers and no unintended embedded OAuth secrets.
  - Stages a clean windows-x64 package containing only allowlisted release files
    (vietmail-desktop.exe at root matching `entry`, vietmail-cli.exe, vietmail-mcp.exe,
    OFL-be-vietnam-pro.txt) with zero user profiles, .pdb, .env, or credential files.
  - Packs dist\windows-x64.zip with forward-slash paths, re-verifies ZIP layout and
    SHA-256 hashes against staged files and release-manifest-preview.json, runs an isolated
    offline CLI smoke test, and writes SHA256SUMS.txt + package-report.json.
  - Never publishes and refuses to overwrite an existing -OutDir.

.EXAMPLE
  powershell -ExecutionPolicy Bypass -File scripts/package-launcher.ps1
  powershell -ExecutionPolicy Bypass -File scripts/package-launcher.ps1 -ValidateManifestOnly
  powershell -ExecutionPolicy Bypass -File scripts/package-launcher.ps1 -SkipBuild -OutDir target\launcher-packages\manual-check
#>
[CmdletBinding()]
param(
    [string]$OutDir,
    [string]$TargetDir,
    [ValidateRange(1, 32)]
    [int]$Jobs = 2,
    [switch]$Online,
    [switch]$SkipBuild,
    [switch]$ValidateManifestOnly,
    [switch]$AllowEmbeddedGoogleOAuth,
    [switch]$RequireSigned,
    [switch]$NoRustcWrapper,
    [string]$FDevPath
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem

$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$ManifestPath = Join-Path $RepoRoot 'f-app.toml'
$CargoTomlPath = Join-Path $RepoRoot 'Cargo.toml'
$FontLicenseSource = Join-Path $RepoRoot 'crates\ui-egui\assets\fonts\OFL-be-vietnam-pro.txt'
$Utf8NoBom = New-Object System.Text.UTF8Encoding $false
$Latin1 = [System.Text.Encoding]::GetEncoding('ISO-8859-1')

function Write-Utf8File([string]$Path, [string]$Text) {
    [System.IO.File]::WriteAllText($Path, $Text, $Utf8NoBom)
}

function Get-UnicodeScalarCount([string]$Text) {
    if ($null -eq $Text) { return 0 }
    $count = 0
    for ($i = 0; $i -lt $Text.Length; $i++) {
        if ([char]::IsHighSurrogate($Text[$i]) -and ($i + 1) -lt $Text.Length -and [char]::IsLowSurrogate($Text[$i + 1])) {
            $i++
        }
        $count++
    }
    return $count
}

function Unescape-TomlBasicString([string]$Raw) {
    $sb = New-Object System.Text.StringBuilder
    for ($i = 0; $i -lt $Raw.Length; $i++) {
        $ch = $Raw[$i]
        if ($ch -eq '\' -and ($i + 1) -lt $Raw.Length) {
            $i++
            switch ($Raw[$i]) {
                'n' { [void]$sb.Append("`n") }
                'r' { [void]$sb.Append("`r") }
                't' { [void]$sb.Append("`t") }
                '"' { [void]$sb.Append('"') }
                '\' { [void]$sb.Append('\') }
                default { [void]$sb.Append('\'); [void]$sb.Append($Raw[$i]) }
            }
        } else {
            [void]$sb.Append($ch)
        }
    }
    return $sb.ToString()
}

function Strip-TomlComment([string]$Line) {
    $inString = $false
    $escaped = $false
    for ($i = 0; $i -lt $Line.Length; $i++) {
        $c = $Line[$i]
        if ($inString) {
            if ($escaped) {
                $escaped = $false
            } elseif ($c -eq '\') {
                $escaped = $true
            } elseif ($c -eq '"') {
                $inString = $false
            }
        } else {
            if ($c -eq '"') {
                $inString = $true
            } elseif ($c -eq '#') {
                return $Line.Substring(0, $i)
            }
        }
    }
    return $Line
}

function Parse-TomlStringArray([string]$RawArray) {
    $trimmed = $RawArray.Trim()
    if (-not ($trimmed.StartsWith('[') -and $trimmed.EndsWith(']'))) {
        throw "Expected TOML array, got: $RawArray"
    }
    $inner = $trimmed.Substring(1, $trimmed.Length - 2).Trim()
    $items = New-Object System.Collections.Generic.List[string]
    if ([string]::IsNullOrWhiteSpace($inner)) {
        return @()
    }
    $i = 0
    while ($i -lt $inner.Length) {
        while ($i -lt $inner.Length -and ($inner[$i] -match '[\s,]')) { $i++ }
        if ($i -ge $inner.Length) { break }
        if ($inner[$i] -ne '"') {
            throw "Expected string item in TOML array at offset $i"
        }
        $i++
        $start = $i
        $escaped = $false
        $closed = $false
        while ($i -lt $inner.Length) {
            $c = $inner[$i]
            if ($escaped) {
                $escaped = $false
            } elseif ($c -eq '\') {
                $escaped = $true
            } elseif ($c -eq '"') {
                $closed = $true
                break
            }
            $i++
        }
        if (-not $closed) { throw "Unterminated string in TOML array" }
        $items.Add((Unescape-TomlBasicString $inner.Substring($start, $i - $start)))
        $i++
    }
    return $items.ToArray()
}

function Parse-FAppManifest([string]$Path) {
    if (-not (Test-Path -LiteralPath $Path)) {
        throw "Manifest not found: $Path"
    }
    $raw = [System.IO.File]::ReadAllText($Path, [System.Text.Encoding]::UTF8)
    $lines = $raw -split "`r?`n"

    $top = @{}
    $platforms = New-Object System.Collections.Generic.List[hashtable]
    $scopes = @{}
    $permissions = @{}

    $section = 'root'
    $currentPlatform = $null
    $currentScope = $null

    for ($idx = 0; $idx -lt $lines.Count; $idx++) {
        $clean = (Strip-TomlComment $lines[$idx]).Trim()
        if ([string]::IsNullOrWhiteSpace($clean)) { continue }

        if ($clean -eq '[[platforms]]') {
            $section = 'platform'
            $currentPlatform = @{}
            $platforms.Add($currentPlatform)
            continue
        }
        if ($clean -match '^\[scopes\.([A-Za-z0-9._-]+)\]$') {
            $section = 'scope'
            $scopeName = $Matches[1]
            if (-not $scopes.ContainsKey($scopeName)) { $scopes[$scopeName] = @{} }
            $currentScope = $scopes[$scopeName]
            continue
        }
        if ($clean -eq '[permissions]') {
            $section = 'permissions'
            continue
        }
        if ($clean -match '^\[.*\]$') {
            throw "Unsupported or unknown section in f-app.toml at line $($idx + 1): $clean"
        }

        if ($clean -notmatch '^([A-Za-z0-9_-]+)\s*=\s*(.+)$') {
            throw "Invalid TOML assignment in f-app.toml at line $($idx + 1): $clean"
        }
        $key = $Matches[1]
        $valRaw = $Matches[2].Trim()

        if ($valRaw.StartsWith('[') -and -not $valRaw.EndsWith(']')) {
            $buf = $valRaw
            while (-not $buf.TrimEnd().EndsWith(']')) {
                $idx++
                if ($idx -ge $lines.Count) { throw "Unterminated array for key '$key' in f-app.toml" }
                $nextClean = (Strip-TomlComment $lines[$idx]).Trim()
                if (-not [string]::IsNullOrWhiteSpace($nextClean)) {
                    $buf = "$buf $nextClean"
                }
            }
            $valRaw = $buf.Trim()
        }

        if ($valRaw -eq 'true') {
            $value = $true
        } elseif ($valRaw -eq 'false') {
            $value = $false
        } elseif ($valRaw.StartsWith('[') -and $valRaw.EndsWith(']')) {
            $value = @(Parse-TomlStringArray $valRaw)
        } elseif ($valRaw.StartsWith('"') -and $valRaw.EndsWith('"') -and $valRaw.Length -ge 2) {
            $value = Unescape-TomlBasicString $valRaw.Substring(1, $valRaw.Length - 2)
        } else {
            throw "Unsupported TOML value for key '$key' at line $($idx + 1): $valRaw"
        }

        switch ($section) {
            'root' { $top[$key] = $value }
            'platform' { $currentPlatform[$key] = $value }
            'scope' { $currentScope[$key] = $value }
            'permissions' { $permissions[$key] = $value }
        }
    }

    return @{
        Top         = $top
        Platforms   = $platforms.ToArray()
        Scopes      = $scopes
        Permissions = $permissions
    }
}

function Get-WorkspaceVersion([string]$CargoPath) {
    $inPkg = $false
    foreach ($line in Get-Content -LiteralPath $CargoPath -Encoding UTF8) {
        if ($line -match '^\s*\[') {
            $inPkg = ($line.Trim() -eq '[workspace.package]')
            continue
        }
        if ($inPkg -and $line -match '^\s*version\s*=\s*"([^"]+)"') {
            return $Matches[1]
        }
    }
    throw "Could not read [workspace.package] version from $CargoPath"
}

function Test-HttpsUrl([string]$Url) {
    if ([string]::IsNullOrWhiteSpace($Url)) { return $false }
    if (-not $Url.StartsWith('https://')) { return $false }
    $rest = $Url.Substring(8)
    return (-not [string]::IsNullOrEmpty($rest)) -and (-not $rest.StartsWith('/')) -and (-not $rest.Contains(' '))
}

function Test-SafeEntry([string]$EntryPath) {
    if ([string]::IsNullOrEmpty($EntryPath) -or $EntryPath.Length -gt 255) { return $false }
    if ($EntryPath -notmatch '^[A-Za-z0-9._/-]+$') { return $false }
    foreach ($seg in $EntryPath.Split('/')) {
        if ([string]::IsNullOrEmpty($seg) -or $seg.StartsWith('.') -or $seg.EndsWith('.')) {
            return $false
        }
    }
    return $true
}

function Get-PackagePathKey([string]$EntryName) {
    $segments = @($EntryName -split '[/\\]' | Where-Object { $_ -ne '' -and $_ -ne '.' } | ForEach-Object { $_.TrimEnd('.', ' ').ToLowerInvariant() })
    return ($segments -join '/')
}

function Test-FAppManifest([hashtable]$Parsed, [string]$ExpectedVersion) {
    $errors = New-Object System.Collections.Generic.List[string]
    $top = $Parsed.Top

    $allowedTop = @('id', 'name', 'version', 'license', 'privacy_policy', 'webhook', 'summary', 'description', 'category', 'platforms', 'scopes', 'permissions', 'source', 'terminal', 'website', 'features', 'release_notes')
    foreach ($k in $top.Keys) {
        if ($allowedTop -notcontains $k) { $errors.Add("Unknown top-level key: $k") }
    }

    $id = [string]$top['id']
    if ([string]::IsNullOrWhiteSpace($id)) {
        $errors.Add('id is required')
    } elseif ($id -cnotmatch '^[a-z0-9][a-z0-9._-]{0,62}$') {
        $errors.Add("id '$id' violates F-Eco app_id rules")
    } elseif ($id -cne 'vietmail') {
        $errors.Add("id must remain 'vietmail', got '$id'")
    }

    $name = [string]$top['name']
    if ([string]::IsNullOrWhiteSpace($name)) {
        $errors.Add('name is required')
    } elseif ((Get-UnicodeScalarCount $name) -gt 80) {
        $errors.Add('name exceeds 80 characters')
    }

    $version = [string]$top['version']
    if ([string]::IsNullOrWhiteSpace($version)) {
        $errors.Add('version is required')
    } elseif ($version -notmatch '^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?(\+[0-9A-Za-z.-]+)?$') {
        $errors.Add("version '$version' is not valid SemVer")
    } elseif ($version -ne $ExpectedVersion) {
        $errors.Add("version '$version' does not match Cargo.toml workspace version '$ExpectedVersion'")
    }

    if ([string]::IsNullOrWhiteSpace([string]$top['license'])) {
        $errors.Add('license is required')
    }

    $privacy = [string]$top['privacy_policy']
    if ([string]::IsNullOrWhiteSpace($privacy) -or -not (Test-HttpsUrl $privacy)) {
        $errors.Add("privacy_policy must be a valid https:// URL")
    }

    if ($top.ContainsKey('website') -and -not (Test-HttpsUrl ([string]$top['website']))) {
        $errors.Add("website must be a valid https:// URL")
    }
    if ($top.ContainsKey('webhook') -and -not (Test-HttpsUrl ([string]$top['webhook']))) {
        $errors.Add("webhook must be a valid https:// URL")
    }

    if ($top.ContainsKey('summary') -and (Get-UnicodeScalarCount ([string]$top['summary'])) -gt 200) {
        $errors.Add('summary exceeds 200 characters')
    }

    if ($top.ContainsKey('terminal')) {
        if ($top['terminal'] -isnot [bool]) {
            $errors.Add('terminal must be a boolean')
        } elseif ($top['terminal'] -ne $false) {
            $errors.Add('terminal must be false for VietMail Desktop GUI')
        }
    }

    if ($top.ContainsKey('features')) {
        $feats = @($top['features'])
        if ($feats.Count -gt 12) {
            $errors.Add("features has $($feats.Count) items, maximum is 12")
        }
        for ($i = 0; $i -lt $feats.Count; $i++) {
            $f = [string]$feats[$i]
            $trimmed = $f.Trim()
            if ([string]::IsNullOrEmpty($trimmed)) {
                $errors.Add("features[$i] must not be empty")
            } elseif ((Get-UnicodeScalarCount $trimmed) -gt 120) {
                $errors.Add("features[$i] exceeds 120 characters ($(Get-UnicodeScalarCount $trimmed))")
            }
        }
    }

    if ($top.ContainsKey('release_notes') -and (Get-UnicodeScalarCount ([string]$top['release_notes'])) -gt 2000) {
        $errors.Add("release_notes exceeds 2000 characters ($(Get-UnicodeScalarCount ([string]$top['release_notes'])))")
    }

    $platforms = @($Parsed.Platforms)
    if ($platforms.Count -eq 0) {
        $errors.Add('platforms is required')
    }
    $seenPlatforms = @{}
    $hasWinX64 = $false
    for ($i = 0; $i -lt $platforms.Count; $i++) {
        $p = $platforms[$i]
        $os = [string]$p['os']
        $arch = [string]$p['arch']
        $entry = [string]$p['entry']
        if (@('windows', 'macos') -notcontains $os) { $errors.Add("platforms[$i].os invalid: $os") }
        if (@('x64', 'arm64') -notcontains $arch) { $errors.Add("platforms[$i].arch invalid: $arch") }
        if (-not (Test-SafeEntry $entry)) { $errors.Add("platforms[$i].entry unsafe: $entry") }
        $key = "$os-$arch"
        if ($seenPlatforms.ContainsKey($key)) {
            $errors.Add("duplicate platform: $key")
        } else {
            $seenPlatforms[$key] = $true
        }
        if ($os -eq 'windows' -and $arch -eq 'x64') {
            $hasWinX64 = $true
            if ($entry -cne 'vietmail-desktop.exe') {
                $errors.Add("windows-x64 entry must be 'vietmail-desktop.exe', got '$entry'")
            }
        }
    }
    if (-not $hasWinX64) {
        $errors.Add('platforms must declare windows-x64')
    }

    $allowedScopes = @('profile', 'email', 'locale', 'phone', 'billing', 'purchases')
    foreach ($scopeName in $Parsed.Scopes.Keys) {
        if ($allowedScopes -notcontains $scopeName) {
            $errors.Add("scopes.$scopeName is not a valid F-Eco scope")
            continue
        }
        $decl = $Parsed.Scopes[$scopeName]
        if ([string]::IsNullOrWhiteSpace([string]$decl['purpose'])) {
            $errors.Add("scopes.$scopeName.purpose is required")
        }
        if ($decl.ContainsKey('required') -and $decl['required'] -isnot [bool]) {
            $errors.Add("scopes.$scopeName.required must be boolean")
        }
    }

    $allowedPerms = @('network', 'camera', 'microphone', 'user_folders')
    $allowedFolders = @('documents', 'downloads', 'pictures', 'music', 'videos', 'desktop')
    foreach ($permKey in $Parsed.Permissions.Keys) {
        if ($allowedPerms -notcontains $permKey) {
            $errors.Add("permissions.$permKey is not a valid permission key")
        }
    }
    foreach ($boolPerm in @('network', 'camera', 'microphone')) {
        if ($Parsed.Permissions.ContainsKey($boolPerm) -and $Parsed.Permissions[$boolPerm] -isnot [bool]) {
            $errors.Add("permissions.$boolPerm must be boolean")
        }
    }
    if ($Parsed.Permissions.ContainsKey('user_folders')) {
        $folders = @($Parsed.Permissions['user_folders'])
        for ($i = 0; $i -lt $folders.Count; $i++) {
            if ($allowedFolders -notcontains [string]$folders[$i]) {
                $errors.Add("permissions.user_folders[$i] invalid: $($folders[$i])")
            }
        }
    }

    if ($errors.Count -gt 0) {
        throw ("f-app.toml validation failed:`n  - " + ($errors -join "`n  - "))
    }
}

function Get-PeInspection([string]$Path) {
    $bytes = [System.IO.File]::ReadAllBytes($Path)
    if ($bytes.Length -lt 0x40 -or $bytes[0] -ne 0x4D -or $bytes[1] -ne 0x5A) {
        throw "Not a PE executable (missing MZ): $Path"
    }
    $nt = [BitConverter]::ToInt32($bytes, 0x3C)
    if ($nt -lt 0 -or ($nt + 24) -gt $bytes.Length) {
        throw "Invalid PE header offset in $Path"
    }
    if ($bytes[$nt] -ne 0x50 -or $bytes[$nt + 1] -ne 0x45 -or $bytes[$nt + 2] -ne 0 -or $bytes[$nt + 3] -ne 0) {
        throw "Invalid PE signature in $Path"
    }
    $machine = [BitConverter]::ToUInt16($bytes, $nt + 4)
    $sectionCount = [BitConverter]::ToUInt16($bytes, $nt + 6)
    $optSize = [BitConverter]::ToUInt16($bytes, $nt + 20)
    $optional = $nt + 24
    $optMagic = [BitConverter]::ToUInt16($bytes, $optional)
    $subsystem = [BitConverter]::ToUInt16($bytes, $optional + 0x44)

    $directories = switch ($optMagic) {
        0x10B { $optional + 96 }
        0x20B { $optional + 112 }
        default { throw "Unknown PE optional header magic 0x$('{0:X}' -f $optMagic) in $Path" }
    }
    $dirCount = [BitConverter]::ToUInt32($bytes, $directories - 4)
    $signed = $false
    if ($dirCount -gt 4) {
        $secOffset = [BitConverter]::ToUInt32($bytes, $directories + 32)
        $secSize = [BitConverter]::ToUInt32($bytes, $directories + 36)
        if ($secOffset -gt 0 -and $secSize -ge 8 -and ($secOffset + $secSize) -le $bytes.Length) {
            $certLen = [BitConverter]::ToUInt32($bytes, $secOffset)
            $certKind = [BitConverter]::ToUInt16($bytes, $secOffset + 6)
            $derLen = [Math]::Min([int]$certLen, [int]$secSize) - 8
            if ($certKind -eq 0x0002 -and $derLen -gt 12 -and $bytes[$secOffset + 8] -eq 0x30) {
                $oid = [byte[]]@(0x06, 0x09, 0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x02)
                $scanLimit = [Math]::Min(32, $derLen) - $oid.Length
                for ($i = 0; $i -le $scanLimit; $i++) {
                    $match = $true
                    for ($j = 0; $j -lt $oid.Length; $j++) {
                        if ($bytes[$secOffset + 8 + $i + $j] -ne $oid[$j]) { $match = $false; break }
                    }
                    if ($match) { $signed = $true; break }
                }
            }
        }
    }

    $packerSections = @('UPX0', 'UPX1', '.aspack', '.adata', 'MPRESS1', 'MPRESS2', '.petite', 'PEC2', '.nsp0', '.themida', '.vmp0', '.vmp1')
    $detectedPacker = $null
    $secTable = $optional + $optSize
    $maxSecs = [Math]::Min([int]$sectionCount, 96)
    for ($s = 0; $s -lt $maxSecs; $s++) {
        $off = $secTable + ($s * 40)
        if (($off + 8) -gt $bytes.Length) { break }
        $rawName = [System.Text.Encoding]::ASCII.GetString($bytes, $off, 8).TrimEnd([char]0)
        foreach ($ps in $packerSections) {
            if ($rawName.Equals($ps, [System.StringComparison]::OrdinalIgnoreCase)) {
                $detectedPacker = $ps
                break
            }
        }
        if ($detectedPacker) { break }
    }
    if (-not $detectedPacker) {
        $headLen = [Math]::Min(4096, $bytes.Length)
        $headStr = $Latin1.GetString($bytes, 0, $headLen)
        if ($headStr.IndexOf('UPX!', [System.StringComparison]::Ordinal) -ge 0) {
            $detectedPacker = 'UPX'
        }
    }

    return @{
        Bytes        = $bytes
        Length       = $bytes.LongLength
        Machine      = $machine
        Subsystem    = $subsystem
        Authenticode = if ($signed) { 'signed' } else { 'unsigned' }
        Packer       = $detectedPacker
    }
}

function Test-ByteSequence([byte[]]$Haystack, [string]$Utf8Needle) {
    $needleBytes = [System.Text.Encoding]::UTF8.GetBytes($Utf8Needle)
    $hayStr = $Latin1.GetString($Haystack)
    $needleStr = $Latin1.GetString($needleBytes)
    return ($hayStr.IndexOf($needleStr, [System.StringComparison]::Ordinal) -ge 0)
}

function Get-StreamSha256([System.IO.Stream]$Stream) {
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try {
        $hashBytes = $sha.ComputeHash($Stream)
        return ([BitConverter]::ToString($hashBytes) -replace '-', '').ToLowerInvariant()
    } finally {
        $sha.Dispose()
    }
}

function Get-FileSha256([string]$Path) {
    $fs = [System.IO.File]::OpenRead($Path)
    try {
        return Get-StreamSha256 $fs
    } finally {
        $fs.Dispose()
    }
}

function Invoke-Native([string]$Label, [scriptblock]$Action) {
    Write-Output "==> $Label"
    & $Action
    if ($LASTEXITCODE -ne 0) {
        throw "$Label failed with exit code $LASTEXITCODE"
    }
}

# ---- 1. Validate f-app.toml & Cargo version ----------------------------------------------------
$Version = Get-WorkspaceVersion $CargoTomlPath
$ParsedManifest = Parse-FAppManifest $ManifestPath
Test-FAppManifest -Parsed $ParsedManifest -ExpectedVersion $Version
Write-Output "OK manifest (local strict F-Eco 1.1 schema): $($ParsedManifest.Top['id']) $Version (windows-x64 -> vietmail-desktop.exe)"

$ResolvedFDev = $null
if (-not [string]::IsNullOrWhiteSpace($FDevPath)) {
    if (-not (Test-Path -LiteralPath $FDevPath)) {
        throw "-FDevPath not found: $FDevPath"
    }
    $ResolvedFDev = (Resolve-Path -LiteralPath $FDevPath).Path
} else {
    $cmd = Get-Command 'f-dev' -ErrorAction SilentlyContinue
    if ($cmd) { $ResolvedFDev = $cmd.Source }
}

if ($ResolvedFDev) {
    Invoke-Native "f-dev validate ($ResolvedFDev)" { & $ResolvedFDev validate --manifest $ManifestPath }
} else {
    Write-Output "NOTE f-dev binary not found on PATH; verified with built-in F-Eco 1.1 manifest validator."
}

if ($ValidateManifestOnly) {
    Write-Output "Manifest validation succeeded (-ValidateManifestOnly)."
    exit 0
}

# ---- 2. Resolve isolated build target & non-overwriting output directory -----------------------
if ([string]::IsNullOrWhiteSpace($TargetDir)) {
    if (-not [string]::IsNullOrWhiteSpace($env:CARGO_TARGET_DIR)) {
        $TargetDir = $env:CARGO_TARGET_DIR
    } else {
        $TargetDir = Join-Path $RepoRoot 'target\launcher-build'
    }
}
$TargetDir = [System.IO.Path]::GetFullPath($TargetDir)

if ([string]::IsNullOrWhiteSpace($OutDir)) {
    $stamp = (Get-Date).ToString('yyyyMMdd-HHmmss')
    $OutDir = Join-Path $RepoRoot "target\launcher-packages\vietmail-$Version-windows-x64-$stamp"
}
$OutDir = [System.IO.Path]::GetFullPath($OutDir)

if (Test-Path -LiteralPath $OutDir) {
    throw "Refusing to overwrite existing output directory: $OutDir"
}

$ReleaseDir = Join-Path $TargetDir 'release'
$StagingRoot = Join-Path $OutDir 'staging'
$StagingPlatform = Join-Path $StagingRoot 'windows-x64'
$DistDir = Join-Path $OutDir 'dist'
$ZipPath = Join-Path $DistDir 'windows-x64.zip'

# ---- 3. Clean environment + ordinary release build (NO preview-profile) ------------------------
$EnvKeysToIsolate = @(
    'VIETMAIL_GEMINI_CLIENT_ID',
    'VIETMAIL_GEMINI_CLIENT_SECRET',
    'VIETMAIL_GEMINI_PROJECT',
    'FECO_LAUNCH_CODE',
    'FECO_CLIENT_ID',
    'FECO_SERVER_URL',
    'FECO_ISSUER_URL',
    'FECO_ISSUER',
    'FECO_API_URL',
    'FECO_APP_DATA_DIR',
    'FECO_LAUNCHER_URL',
    'FECO_LAUNCHER_SECRET',
    'FSDK_REDIRECT_URI',
    'FSDK_SCOPES'
)
if (-not $AllowEmbeddedGoogleOAuth) {
    $EnvKeysToIsolate += @('VIETMAIL_GOOGLE_CLIENT_ID', 'VIETMAIL_GOOGLE_CLIENT_SECRET')
}

$SavedEnv = @{}
foreach ($k in ($EnvKeysToIsolate + @('CARGO_TARGET_DIR'))) {
    $SavedEnv[$k] = [Environment]::GetEnvironmentVariable($k, 'Process')
}

Push-Location $RepoRoot
try {
    foreach ($k in $EnvKeysToIsolate) {
        [Environment]::SetEnvironmentVariable($k, $null, 'Process')
    }
    [Environment]::SetEnvironmentVariable('CARGO_TARGET_DIR', $TargetDir, 'Process')

    $CargoFlags = @('--locked', '-j', "$Jobs")
    if (-not $Online) {
        $CargoFlags = @('--offline') + $CargoFlags
    }
    if ($NoRustcWrapper) {
        $wrapperCfg = if ($PSVersionTable.PSVersion.Major -lt 7) { 'build.rustc-wrapper=\"\"' } else { 'build.rustc-wrapper=""' }
        $CargoFlags += @('--config', $wrapperCfg)
    }

    if (-not $SkipBuild) {
        Invoke-Native "cargo build release (ordinary, no preview-profile, target=$TargetDir)" {
            cargo build @CargoFlags --release -p vietmail-ui-egui --bin vietmail-desktop -p vietmail-cli --bin vietmail-cli -p vietmail-mcp --bin vietmail-mcp
        }
    } else {
        Write-Output "==> Skipping cargo build (-SkipBuild); validating existing binaries in $ReleaseDir"
    }

    Invoke-Native "cargo xtask release-check --output" {
        cargo run --quiet @CargoFlags --package xtask -- release-check --output
    }

    $PreviewManifestPath = Join-Path $TargetDir 'release-manifest-preview.json'
    if (-not (Test-Path -LiteralPath $PreviewManifestPath)) {
        throw "Expected release-manifest-preview.json at $PreviewManifestPath"
    }
    $PreviewJson = Get-Content -LiteralPath $PreviewManifestPath -Raw -Encoding UTF8 | ConvertFrom-Json

    # ---- 4. Inspect built executables (PE, non-preview, no leaked OAuth, Authenticode) ---------
    $BinarySpecs = @(
        @{ Name = 'vietmail-desktop.exe'; ExpectedSubsystem = 2; Role = 'gui-entry' },
        @{ Name = 'vietmail-cli.exe';     ExpectedSubsystem = 3; Role = 'cli' },
        @{ Name = 'vietmail-mcp.exe';     ExpectedSubsystem = 3; Role = 'mcp' }
    )
    $BinaryReports = @{}
    $AnyUnsigned = $false

    foreach ($spec in $BinarySpecs) {
        $binPath = Join-Path $ReleaseDir $spec.Name
        if (-not (Test-Path -LiteralPath $binPath)) {
            throw "Missing built executable: $binPath"
        }
        $pe = Get-PeInspection $binPath
        if ($pe.Machine -ne 0x8664) {
            throw "$($spec.Name): PE machine is 0x$('{0:X}' -f $pe.Machine), expected 0x8664 (windows-x64)"
        }
        if ($pe.Subsystem -ne $spec.ExpectedSubsystem) {
            throw "$($spec.Name): PE subsystem is $($pe.Subsystem), expected $($spec.ExpectedSubsystem)"
        }
        if ($pe.Packer) {
            throw "$($spec.Name): detected packer '$($pe.Packer)' (rejected by F-Eco scan)"
        }
        if ($pe.Authenticode -ne 'signed') {
            $AnyUnsigned = $true
            if ($RequireSigned) {
                throw "$($spec.Name): missing Authenticode signature (-RequireSigned)"
            }
        }

        $hasPreviewMarker = $false
        $embeddedOAuthDetected = $false
        if ($spec.Name -eq 'vietmail-desktop.exe') {
            $previewNeedles = @('VietMail Preview R2 (thử nghiệm)', 'VietMail-Preview-20261214-R2')
            foreach ($needle in $previewNeedles) {
                if (Test-ByteSequence -Haystack $pe.Bytes -Utf8Needle $needle) {
                    $hasPreviewMarker = $true
                    throw "$($spec.Name) appears to have been built with preview-profile (found marker '$needle'); ordinary release build required."
                }
            }
            $oauthNeedles = @('apps.googleusercontent.com', 'GOCSPX-', 'AIzaSy', '"client_secret":')
            foreach ($needle in $oauthNeedles) {
                if (Test-ByteSequence -Haystack $pe.Bytes -Utf8Needle $needle) {
                    $embeddedOAuthDetected = $true
                    if (-not $AllowEmbeddedGoogleOAuth) {
                        throw "$($spec.Name) contains unexpected OAuth/secret marker '$needle' without -AllowEmbeddedGoogleOAuth."
                    }
                }
            }
        }

        $sha256 = Get-FileSha256 $binPath
        $BinaryReports[$spec.Name] = [ordered]@{
            length            = $pe.Length
            sha256            = $sha256
            pe_machine        = '0x8664'
            pe_subsystem      = $pe.Subsystem
            authenticode      = $pe.Authenticode
            packer            = 'none'
            preview_profile   = $hasPreviewMarker
            embedded_oauth    = $embeddedOAuthDetected
        }
        Write-Output "OK $($spec.Name): x64, subsystem=$($pe.Subsystem), authenticode=$($pe.Authenticode), sha256=$sha256"
    }

    # ---- 5. Clean staging (allowlist only, zero profiles or secrets) ---------------------------
    if (-not (Test-Path -LiteralPath $FontLicenseSource)) {
        throw "Missing font license: $FontLicenseSource"
    }
    New-Item -ItemType Directory -Force -Path $StagingPlatform, $DistDir | Out-Null

    $AllowlistedFiles = @(
        @{ Source = (Join-Path $ReleaseDir 'vietmail-desktop.exe'); Name = 'vietmail-desktop.exe' },
        @{ Source = (Join-Path $ReleaseDir 'vietmail-cli.exe');     Name = 'vietmail-cli.exe' },
        @{ Source = (Join-Path $ReleaseDir 'vietmail-mcp.exe');     Name = 'vietmail-mcp.exe' },
        @{ Source = $FontLicenseSource;                             Name = 'OFL-be-vietnam-pro.txt' }
    )
    foreach ($item in $AllowlistedFiles) {
        Copy-Item -LiteralPath $item.Source -Destination (Join-Path $StagingPlatform $item.Name)
    }
    Copy-Item -LiteralPath $ManifestPath -Destination (Join-Path $OutDir 'f-app.toml')
    Copy-Item -LiteralPath $PreviewManifestPath -Destination (Join-Path $OutDir 'release-manifest-preview.json')

    # Verify staging contains ONLY the allowlisted files (no profiles, .pdb, .env, google-oauth.json, etc.)
    $stagedItems = @(Get-ChildItem -LiteralPath $StagingPlatform -Force -Recurse)
    $expectedNames = @($AllowlistedFiles | ForEach-Object { $_.Name } | Sort-Object)
    $actualNames = @($stagedItems | ForEach-Object {
        if ($_.PSIsContainer) { throw "Unexpected directory in clean staging: $($_.FullName)" }
        $_.Name
    } | Sort-Object)
    if (($expectedNames -join '|') -ne ($actualNames -join '|')) {
        throw "Staging file mismatch. Expected: $($expectedNames -join ', '). Actual: $($actualNames -join ', ')"
    }

    # ---- 6. Create windows-x64.zip with forward-slash paths & verify ---------------------------
    $zip = [System.IO.Compression.ZipFile]::Open($ZipPath, [System.IO.Compression.ZipArchiveMode]::Create)
    try {
        foreach ($name in $expectedNames) {
            $src = Join-Path $StagingPlatform $name
            [void][System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile(
                $zip, $src, $name, [System.IO.Compression.CompressionLevel]::Optimal
            )
        }
    } finally {
        $zip.Dispose()
    }

    $zipFileInfo = Get-Item -LiteralPath $ZipPath
    $maxPackageBytes = 2L * 1024 * 1024 * 1024
    if ($zipFileInfo.Length -gt $maxPackageBytes) {
        throw "ZIP exceeds F-Eco 2 GB limit: $($zipFileInfo.Length) bytes"
    }

    # Re-open ZIP and validate F-Eco layout + SHA-256 against staged files & release-manifest-preview.json
    $zipRead = [System.IO.Compression.ZipFile]::OpenRead($ZipPath)
    $zipEntryReports = @{}
    $seenKeys = @{}
    $foundEntry = $false
    try {
        if ($zipRead.Entries.Count -gt 10000) {
            throw "ZIP exceeds F-Eco 10,000 entry limit"
        }
        foreach ($entry in $zipRead.Entries) {
            $eName = $entry.FullName
            if ($eName.Contains('\') -or $eName.StartsWith('/') -or $eName -match '(^|/)\.\.(/|$)') {
                throw "Unsafe ZIP entry path: $eName"
            }
            $key = Get-PackagePathKey $eName
            if ($seenKeys.ContainsKey($key)) {
                throw "Duplicate case/path key in ZIP: '$($seenKeys[$key])' vs '$eName'"
            }
            $seenKeys[$key] = $eName
            if ($eName -ceq 'vietmail-desktop.exe') { $foundEntry = $true }

            $stream = $entry.Open()
            try {
                $zipEntrySha = Get-StreamSha256 $stream
            } finally {
                $stream.Dispose()
            }

            $stagedPath = Join-Path $StagingPlatform $eName
            if (-not (Test-Path -LiteralPath $stagedPath)) {
                throw "Unexpected entry inside ZIP: $eName"
            }
            $stagedSha = Get-FileSha256 $stagedPath
            $stagedLen = (Get-Item -LiteralPath $stagedPath).Length
            if ($zipEntrySha -ne $stagedSha -or $entry.Length -ne $stagedLen) {
                throw "ZIP integrity mismatch for $eName"
            }
            $previewFile = $PreviewJson.package_files.$eName
            if ($null -eq $previewFile) {
                throw "Entry $eName missing from release-manifest-preview.json"
            }
            if ($previewFile.hashes.sha256 -ne $zipEntrySha -or [int64]$previewFile.length -ne $entry.Length) {
                throw "release-manifest-preview.json hash/length mismatch for $eName"
            }
            $zipEntryReports[$eName] = [ordered]@{
                length = $entry.Length
                sha256 = $zipEntrySha
            }
        }
    } finally {
        $zipRead.Dispose()
    }
    if (-not $foundEntry) {
        throw "ZIP missing manifest entry 'vietmail-desktop.exe' at package root"
    }
    if ($zipEntryReports.Count -ne $expectedNames.Count) {
        throw "ZIP entry count mismatch: got $($zipEntryReports.Count), expected $($expectedNames.Count)"
    }
    $ZipSha256 = Get-FileSha256 $ZipPath
    Write-Output "OK windows-x64.zip: $($zipFileInfo.Length) bytes, $($zipEntryReports.Count) entries verified, sha256=$ZipSha256"

    # ---- 7. Safe offline CLI smoke test in throwaway temp dir ----------------------------------
    $SmokeDir = Join-Path $OutDir '_smoke_tmp'
    New-Item -ItemType Directory -Force -Path $SmokeDir | Out-Null
    $CliSmokeOk = $false
    try {
        $stagedCli = Join-Path $StagingPlatform 'vietmail-cli.exe'
        $cliOut = & $stagedCli --data-dir $SmokeDir account list
        if ($LASTEXITCODE -ne 0) {
            throw "vietmail-cli.exe smoke test failed with exit code $LASTEXITCODE"
        }
        $cliParsed = $cliOut | ConvertFrom-Json
        if ($null -eq $cliParsed.ok) {
            throw "vietmail-cli.exe smoke test unexpected JSON output: $cliOut"
        }
        $CliSmokeOk = $true
        Write-Output "OK vietmail-cli.exe offline smoke test: $cliOut"
    } finally {
        Remove-Item -LiteralPath $SmokeDir -Recurse -Force -ErrorAction SilentlyContinue
    }

    # ---- 8. Write SHA256SUMS.txt and package-report.json ---------------------------------------
    $gitHead = (git -C $RepoRoot rev-parse HEAD 2>$null)
    $gitDirty = [bool](git -C $RepoRoot status --porcelain 2>$null)

    $sumLines = New-Object System.Collections.Generic.List[string]
    $sumLines.Add("$ZipSha256  dist/windows-x64.zip")
    $manifestSha = Get-FileSha256 (Join-Path $OutDir 'f-app.toml')
    $sumLines.Add("$manifestSha  f-app.toml")
    foreach ($name in $expectedNames) {
        $sumLines.Add("$($zipEntryReports[$name].sha256)  staging/windows-x64/$name")
    }
    Write-Utf8File (Join-Path $OutDir 'SHA256SUMS.txt') (($sumLines -join "`n") + "`n")

    $report = [ordered]@{
        schema_version      = 1
        generated_at        = (Get-Date).ToString('o')
        git_head            = $gitHead
        git_dirty           = $gitDirty
        manifest            = [ordered]@{
            id        = $ParsedManifest.Top['id']
            name      = $ParsedManifest.Top['name']
            version   = $Version
            platform  = 'windows-x64'
            entry     = 'vietmail-desktop.exe'
            sha256    = $manifestSha
        }
        package_zip         = [ordered]@{
            path      = 'dist/windows-x64.zip'
            length    = $zipFileInfo.Length
            sha256    = $ZipSha256
            entries   = $zipEntryReports
        }
        binaries            = $BinaryReports
        checks              = [ordered]@{
            f_eco_manifest_schema = $true
            f_dev_validate_ran    = [bool]$ResolvedFDev
            xtask_release_check   = $true
            ordinary_non_preview  = $true
            clean_staging_only    = $true
            cli_offline_smoke     = $CliSmokeOk
            published             = $false
        }
        limitations         = @(
            $(if ($AnyUnsigned) { 'Binaries are unsigned (no Authenticode); F-Eco server rejects unsigned Windows packages with invalid_package.' }),
            $(if (-not $AllowEmbeddedGoogleOAuth) { 'No Google Desktop OAuth client embedded; clean machines show NOT_PACKAGED for 1-click Gmail unless VIETMAIL_GOOGLE_CLIENT_ID/SECRET or google-oauth.json is supplied.' }),
            'Optional Gemini OAuth reads VIETMAIL_GEMINI_CLIENT_ID/SECRET/PROJECT at runtime only and is not injected by F-Launcher.',
            'Ordinary MSVC build links dynamic CRT (VCRUNTIME140.dll / UCRT); clean Windows machines may require Visual C++ Redistributable x64.',
            'No embedded PE version resource / icon; Windows Toast notifications require Start Menu shortcut with AppUserModelID VietSoft.VietMail.',
            $(if ($gitDirty) { 'Built from a dirty working tree; official 0.1.0 release must be built from a clean tagged commit.' })
        ) | Where-Object { -not [string]::IsNullOrWhiteSpace($_) }
    }
    Write-Utf8File (Join-Path $OutDir 'package-report.json') (($report | ConvertTo-Json -Depth 8) + "`n")

    Write-Output ""
    Write-Output "DONE local windows-x64 Launcher package (not published):"
    Write-Output "  Output dir : $OutDir"
    Write-Output "  Package ZIP: $ZipPath"
    Write-Output "  ZIP SHA-256: $ZipSha256"
    if ($AnyUnsigned) {
        Write-Warning "Executables are UNSIGNED (Authenticode required before F-Eco portal submission)."
    }
} finally {
    Pop-Location
    foreach ($k in $SavedEnv.Keys) {
        [Environment]::SetEnvironmentVariable($k, $SavedEnv[$k], 'Process')
    }
}
