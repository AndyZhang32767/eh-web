param(
    [ValidatePattern('^\d+\.\d+\.\d+$')]
    [string]$NodeVersion = '24.20.0',
    [ValidatePattern('^EH-Web-[A-Za-z0-9-]+\.exe$')]
    [string]$ExeName = 'EH-Web-Windows-x64.exe'
)

$ErrorActionPreference = 'Stop'
$project = Split-Path -Parent $PSScriptRoot
$dist = Join-Path $project 'dist'
$scratch = Join-Path ([System.IO.Path]::GetTempPath()) "eh-web-build-$([guid]::NewGuid())"
$package = Join-Path $scratch 'bundle'
$web = Join-Path $package 'web'
$runtime = Join-Path $package 'runtime'

if (-not (Get-Command cargo.exe -ErrorAction SilentlyContinue)) {
    $env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"
}
$previousBundle = $env:EH_DESKTOP_BUNDLE
$previousHash = $env:EH_DESKTOP_BUNDLE_HASH

function Invoke-Checked {
    param([string]$Program, [string[]]$Arguments)
    & $Program @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$Program exited with code $LASTEXITCODE" }
}

try {
    $rustHost = Invoke-Checked rustc.exe @('-vV')
    if ($rustHost -notcontains 'host: x86_64-pc-windows-msvc') {
        throw 'Packaging requires the x86_64-pc-windows-msvc Rust toolchain.'
    }
    New-Item -ItemType Directory -Path $web, $runtime, $dist -Force | Out-Null
    Copy-Item -LiteralPath "$project/README.md" -Destination $package
    Copy-Item -LiteralPath "$project/server", "$project/public", "$project/package.json", "$project/package-lock.json" -Destination $web -Recurse
    Invoke-Checked npm.cmd @('--prefix', $web, 'ci', '--omit=dev', '--no-audit', '--no-fund')

    $nodeName = "node-v$NodeVersion-win-x64.zip"
    $nodeBase = "https://nodejs.org/dist/v$NodeVersion"
    $checksums = Invoke-Checked curl.exe @('-fsSL', "$nodeBase/SHASUMS256.txt")
    $checksum = $checksums | Where-Object { $_ -match "^[a-f0-9]{64}\s+$([regex]::Escape($nodeName))$" } | Select-Object -First 1
    if (-not $checksum) { throw "Missing SHA-256 checksum for $nodeName" }
    $nodeZip = Join-Path $scratch $nodeName
    Invoke-Checked curl.exe @('-fsSL', "$nodeBase/$nodeName", '-o', $nodeZip)
    if ((Get-FileHash -LiteralPath $nodeZip).Hash -ne $checksum.Substring(0, 64)) { throw "SHA-256 mismatch for $nodeName" }
    $nodeFolder = [System.IO.Path]::GetFileNameWithoutExtension($nodeName)
    Invoke-Checked tar.exe @('-xf', $nodeZip, '-C', $scratch, "$nodeFolder/node.exe", "$nodeFolder/LICENSE")
    Copy-Item -LiteralPath "$scratch/$nodeFolder/node.exe", "$scratch/$nodeFolder/LICENSE" -Destination $runtime
    $nodeEngine = [version](Invoke-Checked "$runtime/node.exe" @('-p', 'process.versions.node'))
    if ($nodeEngine -lt [version]'22.19.0') { throw 'The bundled Node.js version must be 22.19.0 or later.' }

    $bundle = Join-Path $scratch 'bundle.tar.gz'
    Invoke-Checked tar.exe @('-czf', $bundle, '-C', $package, 'runtime', 'web', 'README.md')
    $env:EH_DESKTOP_BUNDLE = $bundle
    $env:EH_DESKTOP_BUNDLE_HASH = (Get-FileHash -LiteralPath $bundle).Hash.ToLowerInvariant()
    Invoke-Checked cargo.exe @('build', '--locked', '--release', '--features', 'standalone', '--target-dir', "$PSScriptRoot/target", '--manifest-path', "$PSScriptRoot/Cargo.toml")

    $destination = Join-Path $dist $ExeName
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
} finally {
    $env:EH_DESKTOP_BUNDLE = $previousBundle
    $env:EH_DESKTOP_BUNDLE_HASH = $previousHash
    if (Test-Path -LiteralPath $scratch) {
        $resolved = (Resolve-Path -LiteralPath $scratch).ProviderPath
        $tempPath = [System.IO.Path]::GetFullPath([System.IO.Path]::GetTempPath()).TrimEnd('\') + '\'
        if ($resolved.StartsWith($tempPath, [StringComparison]::OrdinalIgnoreCase) -and (Split-Path -Leaf $resolved) -like 'eh-web-build-*') {
            Remove-Item -LiteralPath $resolved -Recurse -Force
        }
    }
}
