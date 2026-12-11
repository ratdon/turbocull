# Builds dist\turbocull-<version>-windows-x64.zip.
# Run from the repository root on a machine with the toolchain, vcpkg libjpeg-turbo and
# vcpkg libheif[core,libde265] without x265 (docs/contribute.md). The zip never contains anything from samples\.
param(
    [string]$Vcpkg,
    [switch]$IncludeDecoderSources
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

# Resolve the vcpkg root: -Vcpkg > VCPKG_ROOT (Process/User/Machine) > VCPKG_INSTALLATION_ROOT > vcpkg.exe on PATH.
if (-not $Vcpkg) {
    $targets = @('Process', 'User', 'Machine')
    foreach ($variable in @('VCPKG_ROOT', 'VCPKG_INSTALLATION_ROOT')) {
        foreach ($target in $targets) {
            $candidate = [Environment]::GetEnvironmentVariable($variable, $target)
            if ($candidate -and (Test-Path -PathType Container -Path $candidate)) {
                $Vcpkg = $candidate
                break
            }
        }
        if ($Vcpkg) { break }
    }
}
if (-not $Vcpkg) {
    $vcpkgExe = Get-Command vcpkg.exe -ErrorAction SilentlyContinue
    if ($vcpkgExe) {
        $Vcpkg = Split-Path -Parent $vcpkgExe.Source
    }
}
# Last resort: derive the root from PKG_CONFIG_PATH or PATH entries that live
# under <root>\installed\<triplet>\... (e.g. installed\x64-windows\bin).
if (-not $Vcpkg) {
    function Get-VcpkgRootFromInstalledPath([string]$Path) {
        $parts = $Path -split '[\\/]'
        for ($i = 0; $i -lt $parts.Count; $i++) {
            if ($parts[$i] -eq 'installed' -and $i -gt 0) {
                return ($parts[0..($i - 1)] -join '\')
            }
        }
        return $null
    }
    $searchPaths = @()
    $pkgConfig = [Environment]::GetEnvironmentVariable('PKG_CONFIG_PATH')
    if ($pkgConfig) { $searchPaths += $pkgConfig -split ';' }
    $searchPaths += (Get-Item Env:\PATH).Value -split ';'
    foreach ($candidate in $searchPaths) {
        $candidate = $candidate.Trim()
        if (-not $candidate) { continue }
        if ($candidate -match 'installed[\\/]' ) {
            $derived = Get-VcpkgRootFromInstalledPath $candidate
            if ($derived -and (Test-Path -PathType Container -Path $derived)) {
                $Vcpkg = $derived
                break
            }
        }
    }
}
if (-not $Vcpkg -or -not (Test-Path -PathType Container -Path $Vcpkg)) {
    throw "vcpkg root not found. Pass -Vcpkg <path>, set VCPKG_ROOT (or VCPKG_INSTALLATION_ROOT), or add vcpkg.exe to PATH (the root is also derived from PKG_CONFIG_PATH/PATH entries under <root>\installed\<triplet>\...)."
}
$env:VCPKG_ROOT = $Vcpkg

# Allow Cargo to sync the lockfile before the locked release build.
$target = 'x86_64-pc-windows-msvc'
cargo metadata --format-version 1 --filter-platform $target | Out-Null
if ($LASTEXITCODE -ne 0) { throw 'cargo metadata failed' }

# Static CRT: embed the MSVC runtime into TurboCull.exe so the release zip does not
# depend on the Visual C++ Redistributable for the CRT. Vcpkg's DLLs are still
# copied from installed\x64-windows\bin.
$cargoConfigOverride = "target.x86_64-pc-windows-msvc.rustflags=['-C', 'target-feature=+crt-static']"
$exe = Join-Path (Get-Location) 'target\release\turbocull.exe'
# A source file or manifest newer than the EXE means the EXE is stale (for example a
# build from before the HEIF decoder); rebuild instead of packaging old code.
$stale = $false
if (Test-Path -PathType Leaf -Path $exe) {
    $built = (Get-Item $exe).LastWriteTimeUtc
    $sources = @(Get-ChildItem -Recurse -File crates -Include *.rs, Cargo.toml, *.wgsl, *.svg) + @(Get-Item Cargo.toml, Cargo.lock)
    $newer = $sources | Where-Object { $_.LastWriteTimeUtc -gt $built } | Select-Object -First 1
    if ($newer) {
        Write-Host "target\release\turbocull.exe is older than $($newer.FullName); rebuilding."
        $stale = $true
    }
}
if ($IncludeDecoderSources -or $stale -or -not (Test-Path -PathType Leaf -Path $exe)) {
    Write-Host "Running cargo build --release..."
    cargo build --release --locked -p turbocull_egui --bin turbocull --config $cargoConfigOverride
    if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }
} else {
    Write-Host "target\release\turbocull.exe is current; skipping build (packaging only)."
}

# Windows PowerShell 5.1 has no -Encoding utf8NoBOM; write BOM-less UTF-8 through .NET.
$utf8NoBom = [System.Text.UTF8Encoding]::new($false)
function Write-Utf8NoBom([string]$Path, [string[]]$Lines) {
    [System.IO.File]::WriteAllLines((Join-Path (Get-Location).ProviderPath $Path), $Lines, $utf8NoBom)
}

function Find-Dlls([string[]]$Names, [string[]]$SearchPaths) {
    $found = [System.Collections.Generic.List[string]]::new()
    foreach ($name in $Names) {
        foreach ($searchPath in $SearchPaths) {
            $candidate = Join-Path $searchPath $name
            if (Test-Path -PathType Leaf -Path $candidate) {
                $found.Add($candidate)
                break
            }
        }
    }
    return $found
}

$version = (Select-String -Path Cargo.toml -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value
$zipname = "turbocull-$version-windows-x64"
$stage = Join-Path dist $zipname
$triplet = Join-Path $Vcpkg 'installed\x64-windows'
if (-not (Test-Path -PathType Container -Path $triplet)) {
    throw "vcpkg triplet 'installed\x64-windows' not found at '$triplet'. Install libjpeg-turbo:x64-windows via vcpkg (for example: vcpkg install libjpeg-turbo:x64-windows)."
}

if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force (Join-Path $stage 'LICENSES') | Out-Null

Copy-Item $exe (Join-Path $stage 'TurboCull.exe')
# The same multi-size icon that build.rs embeds in the exe, for shortcuts and installers.
$icon = Get-ChildItem target\release\build\turbocull_egui-*\out\turbocull.ico | Sort-Object LastWriteTime | Select-Object -Last 1
if (-not $icon) { throw 'turbocull.ico not found; build the release binary first' }
Copy-Item $icon.FullName (Join-Path $stage 'TurboCull.ico')

# Ship every DLL the EXE imports that lives in the vcpkg bin directory (plus turbojpeg.dll,
# loaded dynamically). System DLLs (KERNEL32.dll, VCRUNTIME140.dll, ...) are expected on the
# target machine or via the VC++ redistributable and are not copied. This avoids missing-DLL
# errors on machines that lack the full toolchain (for example spng.dll).
$vcpkgBin = Join-Path $triplet 'bin'
$dllPorts = @{
    'turbojpeg.dll' = 'libjpeg-turbo'
    'jpeg62.dll' = 'libjpeg-turbo'
    'spng.dll' = 'libspng'
    'z.dll' = 'zlib'
    'libz.dll' = 'zlib'
    'heif.dll' = 'libheif'
    'libde265.dll' = 'libde265'
}

# Discover the DLLs this build actually loads without requiring the heavy
# Visual Studio toolset (dumpbin). Scan each PE's printable strings for names
# ending in .dll, then follow transitive dependencies by scanning the DLLs we
# copy. Copy only matches that exist in vcpkg's bin directory.
function Get-PeDllReferences([string]$Path) {
    $bytes = [System.IO.File]::ReadAllBytes($Path)
    $text = [System.Text.Encoding]::ASCII.GetString($bytes)
    $matches = [regex]::Matches($text, '[A-Za-z0-9_.-]+\.dll\b')
    $names = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)
    foreach ($match in $matches) {
        $names.Add($match.Value) | Out-Null
    }
    foreach ($name in $names) { $name }
}

$queue = [System.Collections.Generic.Queue[string]]::new()
$copied = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)
Get-PeDllReferences -Path $exe | ForEach-Object { $queue.Enqueue($_) }
foreach ($decoder in @('heif.dll', 'libde265.dll')) {
    if (-not (Test-Path -PathType Leaf (Join-Path $vcpkgBin $decoder))) {
        throw "$decoder not found in $vcpkgBin; install libheif[core,libde265]:x64-windows."
    }
    $queue.Enqueue($decoder)
}
while ($queue.Count -gt 0) {
    $dllName = $queue.Dequeue()
    if ($copied.Contains($dllName)) { continue }
    $candidate = Join-Path $vcpkgBin $dllName
    if (Test-Path -PathType Leaf -Path $candidate) {
        $copied.Add($dllName) | Out-Null
        Get-PeDllReferences -Path $candidate | ForEach-Object { $queue.Enqueue($_) }
    }
}
foreach ($dll in ($copied | Sort-Object)) {
    if (-not $dllPorts.ContainsKey($dll)) { throw "Unreviewed native DLL: $dll" }
    Copy-Item (Join-Path $vcpkgBin $dll) $stage
    Write-Host "Packaged DLL: $dll"
}
if (-not $copied.Contains('turbojpeg.dll')) {
    throw 'turbojpeg.dll was not found in the release build and vcpkg bin directory.'
}

# HEIF decoding (design 5.7): TurboCull loads heif.dll at run time from its own folder
# first, and heif.dll imports libde265.dll. Never bundle an HEVC/AVC encoder: x265 and
# x264 are GPL. Refuse when vcpkg holds one or libheif was built with the hevc feature.
$encoders = @(Get-ChildItem -File $vcpkgBin | Where-Object { $_.Name -match '^(lib)?x26[45]' })
if ($encoders) {
    throw "Encoder libraries found in ${vcpkgBin}: $($encoders.Name -join ', '). Install libheif without x265 (vcpkg install `"libheif[core,libde265]:x64-windows`" after removing x265) and package again."
}
$heifAbi = Join-Path $triplet 'share\libheif\vcpkg_abi_info.txt'
if (-not (Test-Path -PathType Leaf -Path $heifAbi)) {
    throw "libheif is not installed in $triplet. Install it without x265: vcpkg install `"libheif[core,libde265]:x64-windows`" (docs/contribute.md)."
}
$heifFeatures = Select-String -Path $heifAbi -Pattern '^features\s+(.*)$' | Select-Object -First 1
if (-not $heifFeatures -or $heifFeatures.Matches[0].Groups[1].Value -match '\b(hevc|x265|x264)\b') {
    throw "libheif in $triplet was built with an encoder feature or its features are unknown ('$heifAbi'). Reinstall it as libheif[core,libde265]."
}
$heifLists = @(Get-ChildItem (Join-Path $Vcpkg 'installed\vcpkg\info') -Filter 'libheif_*_x64-windows.list')
if ($heifLists.Count -ne 1 -or $heifLists[0].Name -notmatch '^libheif_(.+)_x64-windows\.list$') {
    throw 'Expected exactly one installed libheif version record in vcpkg.'
}
$heifVersion = $Matches[1]
python (Join-Path $PSScriptRoot 'package_native.py') --check-heif-version $heifVersion
if ($LASTEXITCODE -ne 0) { throw 'Upgrade vcpkg libheif to 1.23.7 or later before packaging.' }
$de265Version = (Get-ChildItem (Join-Path $Vcpkg 'installed\vcpkg\info') -Filter 'libde265_*_x64-windows.list' | Select-Object -First 1).Name -replace '^libde265_(.+)_x64-windows\.list$', '$1'
$heifUpstreamVersion = $heifVersion -replace '#\d+$', ''
$de265UpstreamVersion = $de265Version -replace '#\d+$', ''
$vcpkgCommit = $null
try { $vcpkgCommit = (& git -C $Vcpkg rev-parse HEAD 2>$null) } catch { $vcpkgCommit = $null }
if (-not $vcpkgCommit -or $vcpkgCommit -notmatch '^[0-9a-f]{40}$') { $vcpkgCommit = '(unknown; vcpkg is not a git checkout)' }

Copy-Item UNLICENSE (Join-Path $stage 'LICENSES\TurboCull-UNLICENSE.txt')
Copy-Item LICENSE-MIT (Join-Path $stage 'LICENSES\TurboCull-LICENSE-MIT.txt')
Copy-Item LICENSE-APACHE (Join-Path $stage 'LICENSES\TurboCull-LICENSE-APACHE.txt')
foreach ($portName in ($copied | ForEach-Object { $dllPorts[$_] } | Sort-Object -Unique)) {
    Copy-Item (Join-Path $triplet "share\$portName\copyright") (Join-Path $stage "LICENSES\$portName.txt")
}
$sourceNote = 'This build does not include corresponding decoder source. Do not redistribute it.'
if ($IncludeDecoderSources) {
    if ($vcpkgCommit -notmatch '^[0-9a-f]{40}$') { throw 'A vcpkg git checkout is required for public packaging.' }
    $sources = New-Item -ItemType Directory (Join-Path $stage 'SOURCES')
    foreach ($port in @(
        @{ Name = 'libheif'; Version = $heifUpstreamVersion; Features = 'core;libde265' },
        @{ Name = 'libde265'; Version = $de265UpstreamVersion; Features = 'core' }
    )) {
        $name = $port.Name
        $abi = Get-Content (Join-Path $triplet "share\$name\vcpkg_abi_info.txt") -Raw
        $features = [regex]::Escape($port.Features)
        if ($abi -notmatch "(?m)^features $features\r?$") {
            throw "$name was not built with exactly these features: $($port.Features)."
        }
        $portDirectory = Join-Path $Vcpkg "ports\$name"
        foreach ($file in Get-ChildItem -File $portDirectory) {
            $hash = (Get-FileHash -Algorithm SHA256 $file.FullName).Hash.ToLowerInvariant()
            $entry = [regex]::Escape($file.Name)
            if ($abi -notmatch "(?m)^$entry $hash\r?$") {
                throw "Installed $name ABI does not match port input $($file.Name)."
            }
        }
        $portfile = Get-Content (Join-Path $portDirectory 'portfile.cmake') -Raw
        $checksum = [regex]::Match($portfile, 'SHA512 ([0-9a-f]{128})')
        $archive = Join-Path $Vcpkg "downloads\strukturag-$name-v$($port.Version).tar.gz"
        if (-not $checksum.Success -or (Get-FileHash -Algorithm SHA512 $archive).Hash -ne $checksum.Groups[1].Value) {
            throw "Source archive does not match the $name port checksum."
        }
        Copy-Item $archive $sources.FullName
        Copy-Item -Recurse $portDirectory (Join-Path $sources.FullName $name)
        Copy-Item (Join-Path $triplet "share\$name\vcpkg_abi_info.txt") (Join-Path $sources.FullName "$name-abi.txt")
    }
    $sourceNote = 'Exact upstream archives, port recipes, patches and recorded build inputs are in SOURCES.'
}
Write-Utf8NoBom (Join-Path $stage 'LICENSES\README-HEIF.txt') @(
    'HEIF/HEIC/HIF decoding in TurboCull',
    '',
    "heif.dll is libheif $heifVersion and libde265.dll is libde265 $de265Version. Both are licensed",
    'under the GNU Lesser General Public License, version 3 (LGPL-3.0-only); full texts and',
    'copyright notices: LICENSES\libheif.txt and LICENSES\libde265.txt.',
    '',
    'Source code:',
    "  libheif   https://github.com/strukturag/libheif (tag v$heifUpstreamVersion)",
    "  libde265  https://github.com/strukturag/libde265 (tag v$de265UpstreamVersion)",
    "  Built with the vcpkg ports libheif[core,libde265] and libde265 (triplet x64-windows) at vcpkg commit",
    "  $vcpkgCommit, https://github.com/microsoft/vcpkg (ports\libheif, ports\libde265).",
    "  Rebuild with vcpkg install `"libheif[core,libde265]:x64-windows`" at that revision.",
    "  $sourceNote",
    '',
    'TurboCull does not link these libraries into TurboCull.exe. It loads heif.dll at run time',
    'and calls only its public C API to decode images. You may replace heif.dll and',
    'libde265.dll with your own compatible builds; TurboCull does not check their checksums.',
    'No HEVC or AVC encoder (x265, x264) is included.'
)

python (Join-Path $PSScriptRoot 'package_notices.py') --target $target --stage $stage
if ($LASTEXITCODE -ne 0) { throw 'Rust licence report generation failed' }

Write-Utf8NoBom (Join-Path $stage 'NATIVE-NOTICES.txt') @(
    'Native libraries: see LICENSES\ for notices for the bundled DLLs. SQLite is compiled in (public domain).'
    "HEIF decoding: libheif $heifVersion (heif.dll) and libde265 $de265Version (libde265.dll), LGPL-3.0-only, loaded at run time and replaceable; see LICENSES\README-HEIF.txt, LICENSES\libheif.txt and LICENSES\libde265.txt."
)

$readmeLines = [System.Collections.Generic.List[string]]::new()
$readmeLines.Add("TurboCull $version (Windows x64)")
$readmeLines.Add('')
$readmeLines.Add('Start: double-click TurboCull.exe. Keep all DLLs in the same folder as the EXE.')
$readmeLines.Add('Requires: Windows 10 or 11 x64, and the Microsoft Visual C++ 2015-2022 Redistributable')
$readmeLines.Add('(x64), https://aka.ms/vs/17/release/vc_redist.x64.exe, if it is not already installed.')
$readmeLines.Add('Version check: TurboCull.exe --version | Out-String   (PowerShell)')
$readmeLines.Add('Settings and local decision databases live under %APPDATA% and %LOCALAPPDATA%; see the')
$readmeLines.Add('documentation. For the portable zip, uninstall by deleting the extracted folder.')
$readmeLines.Add('')
$readmeLines.Add('Work on copies of your photos. This build is not code-signed, so Windows')
$readmeLines.Add('SmartScreen may ask before the first start.')
$readmeLines.Add('Licence texts and reports: LICENSES\, THIRD-PARTY-NOTICES.txt, CARGO-ABOUT-NOTICES.txt and NATIVE-NOTICES.txt.')
$readmeLines.Add('')
$readmeLines.Add('HEIF/HEIC/HIF photos are decoded by heif.dll and libde265.dll (LGPL-3.0). You may replace')
$readmeLines.Add('them with your own builds; see LICENSES\README-HEIF.txt.')
Write-Utf8NoBom (Join-Path $stage 'README.txt') $readmeLines.ToArray()

$leaked = Get-ChildItem -Recurse $stage -Include *.arw, *.jpg, *.jpeg, *.xmp, *.hif, *.heic, *.heif
if ($leaked) { throw "Photo files must never be packaged: $($leaked.FullName -join ', ')" }
$bundledEncoders = Get-ChildItem -Recurse -File $stage | Where-Object { $_.Name -match '^(lib)?x26[45]' }
if ($bundledEncoders) { throw "Encoder libraries must never be packaged: $($bundledEncoders.FullName -join ', ')" }

$zip = Join-Path dist "$zipname.zip"
if (Test-Path $zip) { Remove-Item -Force $zip }
# Compress-Archive (PowerShell 5.1) hits MAX_PATH on long staging paths; use
# .NET ZipFile::CreateFromDirectory instead, which handles long paths.
[System.Reflection.Assembly]::LoadWithPartialName('System.IO.Compression.FileSystem') | Out-Null
[System.IO.Compression.ZipFile]::CreateFromDirectory($stage, $zip, [System.IO.Compression.CompressionLevel]::Optimal, $false)
$hash = (Get-FileHash -Algorithm SHA256 $zip).Hash.ToLowerInvariant()
"$hash  $zipname.zip" | Set-Content -Path "$zip.sha256" -Encoding ascii
Get-ChildItem $stage, $zip | Select-Object Name, Length
"SHA-256 $hash"
