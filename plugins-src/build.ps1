$ErrorActionPreference = 'Stop'
$srcRoot = $PSScriptRoot
$repoRoot = Split-Path -Parent $PSScriptRoot
$pluginOutRoot = Join-Path $repoRoot 'plugin'
if (-not (Get-Command cargo.exe -ErrorAction SilentlyContinue)) {
    $env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"
}

Write-Host "Building EH Web Provider plugins (nh, jm, ht)..."
& cargo.exe build --offline --release --manifest-path (Join-Path $srcRoot 'Cargo.toml') --workspace
if ($LASTEXITCODE -ne 0) {
    throw "cargo build failed for plugin workspace"
}

$targetRelease = Join-Path $srcRoot 'target\release'
$utf8NoBom = [System.Text.UTF8Encoding]::new($false)

$defs = @(
    @{
        id = 'nh'
        shortName = 'NH'
        name = 'Nhentai'
        version = '2.0.0-pre1'
        description = 'Nhentai (nhentai.net) 官方 API v2 来源插件，支持搜索、国家筛选、随机画廊、评论与 API Key 收藏同步。'
        icon = 'assets/nh.svg'
        assets = @('assets/nh.svg', 'assets/nh-favicon.png')
    },
    @{
        id = 'jm'
        shortName = 'JM'
        name = '18comic (JM)'
        version = '2.0.0-pre1'
        description = '18comic / JMComic 来源插件，内置分流节点测速、多章节阅读下载、反混淆拼图与账号收藏/历史同步。'
        icon = 'assets/jm-icon.jpg'
        assets = @('assets/jm-icon.jpg')
    },
    @{
        id = 'ht'
        shortName = 'HT'
        name = 'Hitomi.la'
        version = '2.0.0-pre1'
        description = 'Hitomi.la 来源插件，支持压缩 .nozomi Range 分页、多标签并发交集/OR/排除、gg.js 动态图片路由与本地收藏。'
        icon = 'assets/hitomi-icon.png'
        assets = @('assets/hitomi-icon.png')
    }
)

$indexEntries = @()

foreach ($d in $defs) {
    $id = $d.id
    $dllSrc = Join-Path $targetRelease "$id.dll"
    if (-not (Test-Path -LiteralPath $dllSrc)) {
        throw "Missing compiled plugin binary: $dllSrc"
    }
    $binDir = Join-Path $pluginOutRoot "$id\bin\windows-x64"
    New-Item -ItemType Directory -Path $binDir -Force | Out-Null
    $dllDst = Join-Path $binDir "$id.dll"
    Copy-Item -LiteralPath $dllSrc -Destination $dllDst -Force

    $hash = (Get-FileHash -LiteralPath $dllDst -Algorithm SHA256).Hash.ToLowerInvariant()
    $size = (Get-Item -LiteralPath $dllDst).Length

    $manifest = [ordered]@{
        id = $id
        shortName = $d.shortName
        name = $d.name
        version = $d.version
        abiVersion = 1
        minAppVersion = '2.0.0-pre1'
        description = $d.description
        icon = $d.icon
        binary = "bin/windows-x64/$id.dll"
        sha256 = $hash
        size = $size
        assets = $d.assets
    }
    $manifestJson = $manifest | ConvertTo-Json -Depth 5
    [System.IO.File]::WriteAllText((Join-Path $pluginOutRoot "$id\manifest.json"), $manifestJson, $utf8NoBom)

    $indexEntries += [ordered]@{
        id = $id
        shortName = $d.shortName
        name = $d.name
        version = $d.version
        abiVersion = 1
        minAppVersion = '2.0.0-pre1'
        description = $d.description
        icon = "$id/$($d.icon)"
        manifest = "$id/manifest.json"
        binary = "$id/bin/windows-x64/$id.dll"
        sha256 = $hash
        size = $size
        assets = @($d.assets | ForEach-Object { "$id/$_" })
    }
    Write-Host ("Built plugin {0}: {1:N0} bytes  sha256={2}" -f $id, $size, $hash.Substring(0, 12))
}

$indexObj = [ordered]@{
    schemaVersion = 1
    updatedAt = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')
    plugins = $indexEntries
}
$indexJson = $indexObj | ConvertTo-Json -Depth 6
[System.IO.File]::WriteAllText((Join-Path $pluginOutRoot 'index.json'), $indexJson, $utf8NoBom)
Write-Host "Updated plugin/index.json successfully."
