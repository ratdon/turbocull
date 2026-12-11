param(
    [string]$Vcpkg,
    [string]$InnoSetup = "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe"
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

if (-not (Test-Path -PathType Leaf $InnoSetup)) {
    throw "Inno Setup compiler not found: $InnoSetup"
}

Push-Location (Split-Path -Parent $PSScriptRoot)
try {
    & "$PSScriptRoot\package-windows.ps1" -Vcpkg $Vcpkg -IncludeDecoderSources
    $version = (Select-String -Path Cargo.toml -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value
    $output = (Resolve-Path dist).Path
    $stage = Join-Path $output "turbocull-$version-windows-x64"
    & $InnoSetup "/DAppVersion=$version" "/DStageDir=$stage" "/DOutputDir=$output" "$PSScriptRoot\windows-installer.iss"
    if ($LASTEXITCODE -ne 0) { throw 'Inno Setup compilation failed.' }

    $name = "turbocull-$version-windows-x64-setup.exe"
    $installer = Join-Path $output $name
    $hash = (Get-FileHash -Algorithm SHA256 $installer).Hash.ToLowerInvariant()
    "$hash  $name" | Set-Content -Path "$installer.sha256" -Encoding ascii
} finally {
    Pop-Location
}
