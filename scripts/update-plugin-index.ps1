$ErrorActionPreference = 'Stop'
$repoRoot = Split-Path -Parent $PSScriptRoot
$pluginRoot = Join-Path $repoRoot 'plugin'
$utf8 = [System.Text.UTF8Encoding]::new($false)

$defs = @(
    @{
        id = 'nh'
        shortName = 'NH'
        name = 'Nhentai'
        version = '2.0.0pre5'
        description = '支持浏览和搜索 Nhentai 画廊，提供按语言筛选、随机本子、查看评论与账号收藏同步。'
        icon = 'assets/nh.svg'
        assets = @('assets/nh.svg', 'assets/nh-favicon.png')
        nativeLibs = @()
    },
    @{
        id = 'jm'
        shortName = 'JM'
        name = '18comic (JM)'
        version = '2.0.0pre8'
        description = '支持浏览和搜索 18comic (禁漫天堂)，提供线路测速、多章节阅读下载与账号收藏同步。'
        icon = 'assets/jm-icon.jpg'
        assets = @('assets/jm-icon.jpg')
        nativeLibs = @(@{ name = 'jcon'; path = 'bin/windows-x64/jcon.dll'; abiVersion = 2 })
    },
    @{
        id = 'ht'
        shortName = 'HT'
        name = 'Hitomi.la'
        version = '2.0.0pre6'
        description = '支持浏览和搜索 Hitomi.la 作品，提供多标签组合筛选、语言筛选与本地收藏。'
        icon = 'assets/hitomi-icon.png'
        assets = @('assets/hitomi-icon.png')
        nativeLibs = @()
    },
    @{
        id = 'pica'
        shortName = 'PICA'
        name = '哔咔漫画'
        version = '2.0.0pre3'
        description = '本机 Pica Comic Now 适配器，支持账号登录、搜索和分章阅读。'
        icon = 'assets/icon.svg'
        assets = @('assets/icon.svg')
        nativeLibs = @()
    }
)

$indexEntries = @()

foreach ($d in $defs) {
    $id = $d.id
    $dir = Join-Path $pluginRoot $id
    $entryPath = Join-Path $dir 'plugin.js'
    if (-not (Test-Path -LiteralPath $entryPath)) {
        throw "Missing plugin script: $entryPath"
    }
    if (Get-Command node -ErrorAction SilentlyContinue) {
        & node --check $entryPath
        if ($LASTEXITCODE -ne 0) { throw "JS syntax check failed for $entryPath" }
    }

    # Normalize plugin.js to LF so SHA-256 & byte size match Git / GitHub Raw blobs identically across OSes.
    $rawText = [System.IO.File]::ReadAllText($entryPath, $utf8)
    if ($rawText.Contains("`r`n")) {
        [System.IO.File]::WriteAllText($entryPath, $rawText.Replace("`r`n", "`n"), $utf8)
    }

    $entryHash = (Get-FileHash -LiteralPath $entryPath -Algorithm SHA256).Hash.ToLowerInvariant()
    $entrySize = (Get-Item -LiteralPath $entryPath).Length
    $totalSize = $entrySize
    $nativeEntries = @()

    foreach ($lib in $d.nativeLibs) {
        $lp = Join-Path $dir $lib.path
        if (-not (Test-Path -LiteralPath $lp)) {
            throw "Missing plugin native library: $lp"
        }
        $lh = (Get-FileHash -LiteralPath $lp -Algorithm SHA256).Hash.ToLowerInvariant()
        $ls = (Get-Item -LiteralPath $lp).Length
        $totalSize += $ls
        $nativeEntries += [ordered]@{
            name = $lib.name
            path = $lib.path
            abiVersion = $lib.abiVersion
            sha256 = $lh
            size = $ls
        }
    }

    $manifest = [ordered]@{
        id = $id
        shortName = $d.shortName
        name = $d.name
        version = $d.version
        runtime = 'js'
        abiVersion = 2
        minAppVersion = '2.0.0-pre1'
        description = $d.description
        icon = $d.icon
        entry = 'plugin.js'
        sha256 = $entryHash
        size = $totalSize
        assets = $d.assets
        nativeLibs = $nativeEntries
    }
    [System.IO.File]::WriteAllText((Join-Path $dir 'manifest.json'), ($manifest | ConvertTo-Json -Depth 6), $utf8)

    $indexEntries += [ordered]@{
        id = $id
        shortName = $d.shortName
        name = $d.name
        version = $d.version
        runtime = 'js'
        abiVersion = 2
        minAppVersion = '2.0.0-pre1'
        description = $d.description
        icon = "$id/$($d.icon)"
        manifest = "$id/manifest.json"
        entry = "$id/plugin.js"
        sha256 = $entryHash
        size = $totalSize
        assets = @($d.assets | ForEach-Object { "$id/$_" })
        nativeLibs = $nativeEntries
    }
    Write-Host ("Indexed plugin {0}: {1:N0} bytes  entry_sha256={2}" -f $id, $totalSize, $entryHash.Substring(0, 12))
}

$idxObj = [ordered]@{
    schemaVersion = 2
    updatedAt = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')
    plugins = $indexEntries
}
[System.IO.File]::WriteAllText((Join-Path $pluginRoot 'index.json'), ($idxObj | ConvertTo-Json -Depth 7), $utf8)
Write-Host "Updated plugin/index.json successfully."
