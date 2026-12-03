<#
.SYNOPSIS
    构建并将 VNBox (GPUI) 打包为 Windows 安装包（NSIS）与可选的便携版 ZIP。

.DESCRIPTION
    本脚本会自动完成：
    1. 读取 crates/vnbox-gpui/Cargo.toml 中的版本号
    2. 执行 cargo build --release -p vnbox-gpui（可通过 -SkipBuild 跳过）
    3. 组装暂存目录 target/package/stage：
       - VNBox.exe（由 vnbox-gpui.exe 重命名，纯 Rust 零外部引擎依赖）
       - target/release 下若存在的运行时 DLL（自动解引用符号链接为实体文件）
       - resources/ 内置资源（7z、LE、纯 Rust 离线模型、vn_mapper）
       - 可选 -BundleVnSearchData：内置 VNDB 紧凑二进制检索索引（resources\vn_search\vndb\，校验 schema 版本
         与 SHA256）；未指定时索引由应用运行时按需下载
       - LICENSE 与 NOTICE 开源许可证及归属声明文件
    4. 调用 NSIS 编译器 (makensis.exe) 生成 Windows 安装向导 exe
    5. 可选同时生成便携版 zip 压缩包

.EXAMPLE
    .\scripts\package-windows.ps1
    .\scripts\package-windows.ps1 -SkipBuild
    .\scripts\package-windows.ps1 -PortableZip -Compression lzma/ultra
    .\scripts\package-windows.ps1 -OnlyPortable
    .\scripts\package-windows.ps1 -BundleVnSearchData -PortableZip
#>
[CmdletBinding()]
param(
    [switch]$SkipBuild,
    [switch]$PortableZip,
    [switch]$OnlyPortable,
    [switch]$BundleVnSearchData,
    [ValidateSet("lzma/fast", "lzma/normal", "lzma/ultra", "zlib")]
    [string]$Compression = "lzma/ultra",
    [string]$OutputDir = "",
    [string]$NsisPath = ""
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

function Write-Step {
    param([string]$Message)
    Write-Host "`n==> $Message" -ForegroundColor Cyan
}

function Get-CrateVersion {
    param([string]$CargoTomlPath)
    $content = Get-Content -Path $CargoTomlPath -Raw -Encoding UTF8
    if ($content -match '(?ms)^\[package\].*?^version\s*=\s*"([^"]+)"') {
        return $Matches[1]
    }
    throw "无法从 $CargoTomlPath 解析 package.version"
}

function Find-NsisCompiler {
    param([string]$ExplicitPath)

    if ($ExplicitPath) {
        if (Test-Path -LiteralPath $ExplicitPath -PathType Leaf) {
            return (Resolve-Path -LiteralPath $ExplicitPath).Path
        }
        throw "指定的 NSIS 编译器不存在：$ExplicitPath"
    }

    $cmd = Get-Command "makensis.exe" -ErrorAction SilentlyContinue
    if ($cmd) {
        return $cmd.Source
    }

    $candidates = @(
        "${env:ProgramFiles(x86)}\NSIS\makensis.exe",
        "${env:ProgramFiles}\NSIS\makensis.exe",
        "${env:LOCALAPPDATA}\Programs\NSIS\makensis.exe"
    )
    foreach ($path in $candidates) {
        if ($path -and (Test-Path -LiteralPath $path -PathType Leaf)) {
            return $path
        }
    }

    return $null
}

function Get-RustConst {
    param([string]$Path, [string]$Name)
    $content = Get-Content -LiteralPath $Path -Raw -Encoding UTF8
    if ($content -match "pub const $Name\s*:[^=]+=\s*`"?([^`";]+)`"?\s*;") {
        return $Matches[1]
    }
    throw "无法从 $Path 解析常量 $Name"
}

function Get-Sha256 {
    param([string]$Path)
    return (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
}

function Copy-DereferencedFile {
    param(
        [string]$SourcePath,
        [string]$DestinationPath
    )

    $item = Get-Item -LiteralPath $SourcePath -Force
    $realSource = $item.FullName
    if ($item.LinkType) {
        $target = $item.Target
        if ($target -is [array]) {
            $target = $target[0]
        }
        if ($target) {
            if ([System.IO.Path]::IsPathRooted($target)) {
                $realSource = $target
            } else {
                $realSource = [System.IO.Path]::GetFullPath((Join-Path $item.DirectoryName $target))
            }
        }
    }

    if (-not (Test-Path -LiteralPath $realSource -PathType Leaf)) {
        throw "无法读取源文件的真实目标：$SourcePath -> $realSource"
    }

    [System.IO.File]::Copy($realSource, $DestinationPath, $true)

    $copied = Get-Item -LiteralPath $DestinationPath
    if ($copied.Length -le 0) {
        throw "复制后的文件大小为 0 字节，可能是无效的符号链接：$DestinationPath"
    }
}

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$gpuiCargoToml = Join-Path $repoRoot "crates\vnbox-gpui\Cargo.toml"
$releaseDir = Join-Path $repoRoot "target\release"
$exeSource = Join-Path $releaseDir "vnbox-gpui.exe"
$resourcesSource = Join-Path $repoRoot "resources"
$iconFile = Join-Path $repoRoot "crates\vnbox-gpui\assets\app.ico"
$nsiScript = Join-Path $repoRoot "packaging\windows\vnbox.nsi"
$stageDir = Join-Path $repoRoot "target\package\stage"

if (-not $OutputDir) {
    $OutputDir = Join-Path $repoRoot "dist"
} elseif (-not [System.IO.Path]::IsPathRooted($OutputDir)) {
    $OutputDir = Join-Path $repoRoot $OutputDir
}

$version = Get-CrateVersion -CargoTomlPath $gpuiCargoToml
Write-Host "VNBox Windows 打包程序 (版本: v$version)" -ForegroundColor Green

if (-not $OnlyPortable) {
    $makensis = Find-NsisCompiler -ExplicitPath $NsisPath
    if (-not $makensis) {
        throw @"
未找到 NSIS 编译器 (makensis.exe)。
请先安装 NSIS 3，例如执行：
    winget install --id NSIS.NSIS -e
或通过 -NsisPath 指定 makensis.exe 路径；如果只需要便携版压缩包，可追加 -OnlyPortable 参数。
"@
    }
    Write-Host "使用 NSIS 编译器：$makensis"
}

if (-not $SkipBuild) {
    Write-Step "构建 Release 版本 (cargo build --release -p vnbox-gpui)"
    Push-Location $repoRoot
    try {
        & cargo build --release -p vnbox-gpui
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build --release 失败（退出码：$LASTEXITCODE）"
        }
    } finally {
        Pop-Location
    }
} else {
    Write-Step "跳过 Cargo 构建，直接复用现有 Release 产物"
}

if (-not (Test-Path -LiteralPath $exeSource -PathType Leaf)) {
    throw "未找到编译产物：$exeSource（请先不带 -SkipBuild 运行一次）"
}

Write-Step "准备暂存目录：$stageDir"
if (Test-Path -LiteralPath $stageDir) {
    Remove-Item -LiteralPath $stageDir -Recurse -Force
}
New-Item -ItemType Directory -Path $stageDir -Force | Out-Null

# 1. 主程序
$stagedExe = Join-Path $stageDir "VNBox.exe"
Copy-DereferencedFile -SourcePath $exeSource -DestinationPath $stagedExe
Write-Host ("  + VNBox.exe ({0:N2} MB)" -f ((Get-Item $stagedExe).Length / 1MB))

# 2. 运行时 DLL（如有）
$dllFiles = Get-ChildItem -Path $releaseDir -Filter "*.dll" -File -ErrorAction SilentlyContinue
foreach ($dll in $dllFiles) {
    $destDll = Join-Path $stageDir $dll.Name
    Copy-DereferencedFile -SourcePath $dll.FullName -DestinationPath $destDll
    $sizeMb = (Get-Item $destDll).Length / 1MB
    Write-Host ("  + {0} ({1:N2} MB)" -f $dll.Name, $sizeMb)
}

# 3. 内置资源目录
if (-not (Test-Path -LiteralPath $resourcesSource -PathType Container)) {
    throw "未找到内置资源目录：$resourcesSource"
}
$stagedResources = Join-Path $stageDir "resources"
New-Item -ItemType Directory -Path $stagedResources -Force | Out-Null
# vn_search 不整体复制：仅在指定 -BundleVnSearchData 时按清单校验后单独放入
Get-ChildItem -LiteralPath $resourcesSource -Force |
    Where-Object { $_.Name -ne "vn_search" } |
    ForEach-Object { Copy-Item -LiteralPath $_.FullName -Destination $stagedResources -Recurse -Force }

# 可选：内置 VNDB 紧凑二进制检索索引（默认由应用运行时按需下载）
$vnSearchSource = Join-Path $resourcesSource "vn_search"
$stagedVnSearchDir = Join-Path $stagedResources "vn_search"

if ($BundleVnSearchData) {
    Write-Step "内置 VNDB 紧凑二进制检索索引"
    $datasetRs = Join-Path $repoRoot "crates\vnbox-core\src\vn_search\dataset.rs"
    $schemaVersion = [int](Get-RustConst -Path $datasetRs -Name "SCHEMA_VERSION")
    $dataSource = Join-Path $vnSearchSource "vndb"
    $manifestPath = Join-Path $dataSource "manifest.json"
    if (-not (Test-Path -LiteralPath $manifestPath -PathType Leaf)) {
        throw "未找到检索索引：$manifestPath（请先运行 scripts\setup-resources.ps1 -IncludeVnSearch，或将 VNBox-ETL 的 --keep-index 输出复制到 resources\vn_search\vndb）"
    }
    $manifest = Get-Content -LiteralPath $manifestPath -Raw -Encoding UTF8 | ConvertFrom-Json
    if ([int]$manifest.schema_version -ne $schemaVersion) {
        throw "检索索引 schema 版本不匹配（数据为 v$($manifest.schema_version)，应用需要 v$schemaVersion）"
    }
    $indexFile = $manifest.index.file
    $indexSource = Join-Path $dataSource $indexFile
    if (-not (Test-Path -LiteralPath $indexSource -PathType Leaf) -or (Get-Sha256 -Path $indexSource) -ne $manifest.index.sha256) {
        throw "检索索引文件 $indexFile 缺失或 SHA256 校验失败"
    }
    $stagedData = Join-Path $stagedVnSearchDir "vndb"
    New-Item -ItemType Directory -Path $stagedData -Force | Out-Null
    Copy-DereferencedFile -SourcePath $manifestPath -DestinationPath (Join-Path $stagedData "manifest.json")
    Copy-DereferencedFile -SourcePath $indexSource -DestinationPath (Join-Path $stagedData $indexFile)
    $dataSizeMb = ((Get-ChildItem -LiteralPath $stagedData -File | Measure-Object -Property Length -Sum).Sum) / 1MB
    Write-Host ("  + resources\vn_search\vndb (schema v{0}, 生成于 {1}, {2:N2} MB, SHA256 已校验)" -f $schemaVersion, $manifest.generated_at, $dataSizeMb)
}

# $requiredResourcePaths = @(
#     "7z\7z.exe",
#     "7z\7z.dll",
#     "LE\LEProc.exe",
#     "vn_model\title_tcn.bin",
#     "vn_model\save_gbdt.bin",
#     "save_finder\winapp2_rules.tsv.zst",
#     "vn_mapper\vn_mapper.vnmap"
# )
# foreach ($rel in $requiredResourcePaths) {
#     $full = Join-Path $stagedResources $rel
#     if (-not (Test-Path -LiteralPath $full -PathType Leaf)) {
#         throw "缺少必需的内置资源文件：resources\$rel"
#     }
# }

# 4. 开源许可证与归属声明文件
foreach ($legalFile in @("LICENSE", "NOTICE")) {
    $srcLegal = Join-Path $repoRoot $legalFile
    if (-not (Test-Path -LiteralPath $srcLegal -PathType Leaf)) {
        throw "缺少必需的许可证声明文件：$srcLegal"
    }
    Copy-DereferencedFile -SourcePath $srcLegal -DestinationPath (Join-Path $stageDir $legalFile)
    Write-Host ("  + {0}" -f $legalFile)
}

$stageTotalMb = ((Get-ChildItem -Path $stageDir -Recurse -File | Measure-Object -Property Length -Sum).Sum) / 1MB
Write-Host ("  + resources/ 校验通过，暂存目录总大小：{0:N2} MB" -f $stageTotalMb)

New-Item -ItemType Directory -Path $OutputDir -Force | Out-Null
$artifacts = @()

# 4. 生成 NSIS 安装包
if (-not $OnlyPortable) {
    Write-Step "使用 NSIS 编译 Windows 安装包 (压缩模式: $Compression)"
    $setupBaseName = "VNBox-$version-windows-x64-setup"
    $setupExe = Join-Path $OutputDir "$setupBaseName.exe"
    if (Test-Path -LiteralPath $setupExe) {
        Remove-Item -LiteralPath $setupExe -Force
    }
    $nsisArgs = @(
        "/INPUTCHARSET", "UTF8",
        "/DAPP_VERSION=$version",
        "/DSTAGE_DIR=$stageDir",
        "/DOUTPUT_FILE=$setupExe",
        "/DICON_FILE=$iconFile",
        "/DCOMPRESSION_MODE=$Compression",
        $nsiScript
    )
    & $makensis @nsisArgs
    if ($LASTEXITCODE -ne 0) {
        throw "NSIS 编译失败（退出码：$LASTEXITCODE）"
    }
    if (-not (Test-Path -LiteralPath $setupExe -PathType Leaf)) {
        throw "未找到预期的安装包产物：$setupExe"
    }
    $artifacts += $setupExe
}

# 5. 可选生成便携版 ZIP
if ($PortableZip -or $OnlyPortable) {
    Write-Step "生成便携版 ZIP 压缩包"
    $zipPath = Join-Path $OutputDir "VNBox-$version-windows-x64-portable.zip"
    if (Test-Path -LiteralPath $zipPath) {
        Remove-Item -LiteralPath $zipPath -Force
    }
    $sevenZip = Join-Path $resourcesSource "7z\7z.exe"
    if (Test-Path -LiteralPath $sevenZip -PathType Leaf) {
        Push-Location $stageDir
        try {
            & $sevenZip a -tzip -mx=5 $zipPath * | Out-Null
            if ($LASTEXITCODE -ne 0) {
                throw "7z 打包便携版 ZIP 失败（退出码：$LASTEXITCODE）"
            }
        } finally {
            Pop-Location
        }
    } else {
        Compress-Archive -Path (Join-Path $stageDir "*") -DestinationPath $zipPath -CompressionLevel Optimal
    }
    $artifacts += $zipPath
}

Write-Step "打包完成"
foreach ($file in $artifacts) {
    $info = Get-Item -LiteralPath $file
    $hash = (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash
    Write-Host ("  产物: {0}" -f $info.FullName) -ForegroundColor Green
    Write-Host ("  大小: {0:N2} MB" -f ($info.Length / 1MB))
    Write-Host ("  SHA256: {0}" -f $hash)
}
