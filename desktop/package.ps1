$ErrorActionPreference = 'Stop'
$project = Split-Path -Parent $PSScriptRoot
$dist = Join-Path $project 'dist'
if (-not (Get-Command cargo.exe -ErrorAction SilentlyContinue)) {
    $env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"
}
function Invoke-Checked {
    param([string]$Program, [string[]]$Arguments)
    & $Program @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$Program exited with code $LASTEXITCODE" }
}

$rustHost = Invoke-Checked rustc.exe @('-vV')
if ($rustHost -notcontains 'host: x86_64-pc-windows-msvc') {
    throw 'Packaging requires the x86_64-pc-windows-msvc Rust toolchain.'
}
New-Item -ItemType Directory -Path $dist -Force | Out-Null
$prevRustFlags = $env:RUSTFLAGS
$prevCFlags = $env:CFLAGS_x86_64_pc_windows_msvc
$env:RUSTFLAGS = (($prevRustFlags, '-C', 'link-arg=/OPT:REF', '-C', 'link-arg=/OPT:ICF=10', '-C', 'link-arg=/DEBUG:NONE', '-C', 'link-arg=/INCREMENTAL:NO') -join ' ').Trim()
$env:CFLAGS_x86_64_pc_windows_msvc = (($prevCFlags, '/O1', '/Os', '/Gy') -join ' ').Trim()
try {
    Invoke-Checked cargo.exe @('build', '--locked', '--release', '--target-dir', "$PSScriptRoot/target", '--manifest-path', "$PSScriptRoot/Cargo.toml")
} finally {
    $env:RUSTFLAGS = $prevRustFlags
    $env:CFLAGS_x86_64_pc_windows_msvc = $prevCFlags
}

$destination = Join-Path $dist 'EH-Web-Windows-x64.exe'
$staged = Join-Path $dist ".eh-web-$([guid]::NewGuid()).exe"
try {
    Copy-Item -LiteralPath "$PSScriptRoot/target/release/eh-web-desktop.exe" -Destination $staged
    if (Test-Path -LiteralPath $destination) {
        [System.IO.File]::Replace($staged, $destination, [NullString]::Value)
    } else {
        [System.IO.File]::Move($staged, $destination)
    }
} finally {
    if (Test-Path -LiteralPath $staged) { Remove-Item -LiteralPath $staged -Force }
}
Write-Output $destination
