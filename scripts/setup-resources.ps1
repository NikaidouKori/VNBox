<#
.SYNOPSIS
    自动下载并准备 VNBox 开发、测试与打包所需的外部模型、数据库与运行时工具到 resources/ 目录。

.DESCRIPTION
    本脚本会拉取并校验以下内容（已存在且非空的文件默认跳过，可传 -Force 强制重新获取）：
    1. 跨库映射数据库（resources/vn_mapper/vn_mapper.vnmap）来自 VNBox-ETL（VNM1 紧凑二进制格式，源数据 PotatoDBMapper）。
    2. 7-Zip-zstd（7z.exe, 7z.dll, License.txt）来自 mcmilk/7-Zip-zstd Release，纯解包提取不安装。
    3. Locale Emulator（LEProc.exe, LoaderDll.dll, LocaleEmulator.dll, LECommonLibrary.dll）
       来自 xupefei/Locale-Emulator Release，其中 LECommonLibrary.dll 直接从 LEInstaller.exe
       的嵌入式 .NET 资源无执行提取，不写入系统注册表。
    4. 可选（-IncludeVnSearch）：下载 VNDB 紧凑二进制检索索引（解包至 resources/vn_search/vndb/，校验 SHA256，
       供开发测试与 package-windows.ps1 -BundleVnSearchData 打包使用）。

    说明：纯 Rust 离线模型（resources/vn_model/title_tcn.bin 与 save_gbdt.bin，合计约 0.66 MB）
    已直接随仓库分发，本脚本仅在末尾执行完整性校验。

.EXAMPLE
    .\scripts\setup-resources.ps1
    .\scripts\setup-resources.ps1 -IncludeVnSearch -Force
#>
[CmdletBinding()]
param(
    [switch]$Force,
    [switch]$IncludeVnSearch,
    [string]$HfEndpoint = "",
    [string]$HfRepo = "NikaidouKori/vnbox-models",
    [string]$SevenZipZstdUrl = "https://github.com/mcmilk/7-Zip-zstd/releases/download/v26.05-v1.5.7-R1/7z26.05-zstd-x64.exe",
    [string]$BootstrapSevenZipMsiUrl = "https://www.7-zip.org/a/7z2606-x64.msi",
    [string]$LocaleEmulatorUrl = "https://github.com/xupefei/Locale-Emulator/releases/download/v2.5.0.1/Locale.Emulator.2.5.0.1.zip",
    [string]$VnMapperUrl = "https://github.com/NikaidouKori/VNBox-ETL/releases/download/vn-mapper-latest/vn_mapper.vnmap",
    [string]$VnSearchUrl = "https://github.com/NikaidouKori/VNBox-ETL/releases/download/vndb-data-latest/vndb.zip"
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

try {
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12 -bor [Net.SecurityProtocolType]::Tls13
} catch {
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
}

function Write-Step {
    param([string]$Message)
    Write-Host "`n==> $Message" -ForegroundColor Cyan
}

function Test-NonEmptyFile {
    param([string]$Path)
    return (Test-Path -LiteralPath $Path -PathType Leaf) -and ((Get-Item -LiteralPath $Path).Length -gt 0)
}

function Ensure-Directory {
    param([string]$Path)
    if (-not (Test-Path -LiteralPath $Path -PathType Container)) {
        New-Item -ItemType Directory -Path $Path -Force | Out-Null
    }
}

function Download-File {
    param(
        [string]$Url,
        [string]$DestinationPath,
        [string]$Label = ""
    )

    $display = if ($Label) { $Label } else { Split-Path -Leaf $DestinationPath }
    Ensure-Directory -Path (Split-Path -Parent $DestinationPath)
    $tmpPath = "$DestinationPath.tmp"
    if (Test-Path -LiteralPath $tmpPath) {
        Remove-Item -LiteralPath $tmpPath -Force
    }

    Write-Host "  下载 $display <- $Url"
    $headers = @{ "User-Agent" = "VNBox-SetupResources/1.0" }
    try {
        Invoke-WebRequest -Uri $Url -OutFile $tmpPath -Headers $headers -MaximumRedirection 10 -UseBasicParsing
    } catch {
        if (Test-Path -LiteralPath $tmpPath) {
            Remove-Item -LiteralPath $tmpPath -Force -ErrorAction SilentlyContinue
        }
        throw "下载失败 ($display): $($_.Exception.Message)"
    }

    if (-not (Test-NonEmptyFile -Path $tmpPath)) {
        Remove-Item -LiteralPath $tmpPath -Force -ErrorAction SilentlyContinue
        throw "下载结果为空文件：$Url"
    }

    Move-Item -LiteralPath $tmpPath -Destination $DestinationPath -Force
    $sizeMb = (Get-Item -LiteralPath $DestinationPath).Length / 1MB
    Write-Host ("  + 已保存 {0} ({1:N2} MB)" -f $display, $sizeMb) -ForegroundColor Green
}

function Get-BootstrapSevenZip {
    param(
        [string]$TempRoot,
        [string]$ResourcesSevenZipExe,
        [string]$MsiUrl
    )

    $copyTarget = Join-Path $TempRoot "bootstrap-7z.exe"
    $candidates = @(
        $ResourcesSevenZipExe,
        (Join-Path $env:ProgramFiles "7-Zip\7z.exe"),
        (Join-Path ${env:ProgramFiles(x86)} "7-Zip\7z.exe")
    )
    $cmd = Get-Command "7z.exe" -ErrorAction SilentlyContinue
    if ($cmd) {
        $candidates += $cmd.Source
    }

    foreach ($cand in $candidates) {
        if ($cand -and (Test-NonEmptyFile -Path $cand)) {
            $candDir = Split-Path -Parent $cand
            $candDll = Join-Path $candDir "7z.dll"
            Copy-Item -LiteralPath $cand -Destination $copyTarget -Force
            if (Test-NonEmptyFile -Path $candDll) {
                Copy-Item -LiteralPath $candDll -Destination (Join-Path $TempRoot "7z.dll") -Force
            }
            return $copyTarget
        }
    }

    Write-Host "  本机未检测到 7z.exe，正在拉取官方 MSI 进行无安装解包..."
    $msiPath = Join-Path $TempRoot "7z-bootstrap.msi"
    $msiExtractDir = Join-Path $TempRoot "msi-extract"
    Ensure-Directory -Path $msiExtractDir
    Download-File -Url $MsiUrl -DestinationPath $msiPath -Label "7-Zip Bootstrap MSI"

    $proc = Start-Process -FilePath "msiexec.exe" -ArgumentList @("/a", "`"$msiPath`"", "/qn", "TARGETDIR=`"$msiExtractDir`"") -Wait -PassThru -NoNewWindow
    if ($proc.ExitCode -ne 0) {
        throw "msiexec 解包 7-Zip MSI 失败（退出码：$($proc.ExitCode)）"
    }

    $foundExe = Get-ChildItem -Path $msiExtractDir -Recurse -Filter "7z.exe" -File | Select-Object -First 1
    if (-not $foundExe) {
        throw "未在 MSI 解包目录中找到 7z.exe：$msiExtractDir"
    }
    return $foundExe.FullName
}

function Extract-LeCommonLibrary {
    param(
        [string]$InstallerExePath,
        [string]$DestinationDllPath
    )

    if (-not (Test-NonEmptyFile -Path $InstallerExePath)) {
        throw "未找到 LEInstaller.exe：$InstallerExePath"
    }

    $bytes = [System.IO.File]::ReadAllBytes($InstallerExePath)
    $asm = [System.Reflection.Assembly]::Load($bytes)
    $stream = $asm.GetManifestResourceStream("LEInstaller.Properties.Resources.resources")
    if (-not $stream) {
        throw "无法在 LEInstaller.exe 中找到嵌入式资源 LEInstaller.Properties.Resources.resources"
    }

    $reader = [System.Resources.ResourceReader]::new($stream)
    try {
        $dllBytes = $null
        $enumerator = $reader.GetEnumerator()
        while ($enumerator.MoveNext()) {
            if ($enumerator.Key -eq "LECommonLibrary") {
                $dllBytes = [byte[]]$enumerator.Value
                break
            }
        }
        if (-not $dllBytes -or $dllBytes.Length -eq 0) {
            throw "未在 LEInstaller.exe 资源中找到 LECommonLibrary"
        }
        [System.IO.File]::WriteAllBytes($DestinationDllPath, $dllBytes)
    } finally {
        $reader.Close()
        $stream.Dispose()
    }
}

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$resourcesDir = Join-Path $repoRoot "resources"

if (-not $HfEndpoint) {
    $HfEndpoint = if ($env:HF_ENDPOINT) { $env:HF_ENDPOINT } else { "https://huggingface.co" }
}
$HfEndpoint = $HfEndpoint.TrimEnd("/")

$tempRoot = Join-Path ([System.IO.Path]::GetTempPath()) ("vnbox-setup-" + [Guid]::NewGuid().ToString("N"))
Ensure-Directory -Path $tempRoot

try {
    Write-Host "VNBox 资源准备脚本" -ForegroundColor Green
    Write-Host "  仓库根目录: $repoRoot"

    # 1. PotatoDBMapper 映射数据库（VNM1）
    Write-Step "1/4 获取跨库映射数据库 (vn_mapper.vnmap)"
    $vnMapperPath = Join-Path $resourcesDir "vn_mapper\vn_mapper.vnmap"
    if (-not $Force -and (Test-NonEmptyFile -Path $vnMapperPath)) {
        Write-Host "  = 跳过已存在：resources\vn_mapper\vn_mapper.vnmap"
    } else {
        Download-File -Url $VnMapperUrl -DestinationPath $vnMapperPath -Label "vn_mapper.vnmap"
    }

    # 2. 7-Zip-zstd
    Write-Step "2/4 获取 7-Zip-zstd (7z.exe / 7z.dll)"
    $sevenZipDir = Join-Path $resourcesDir "7z"
    Ensure-Directory -Path $sevenZipDir
    $sevenZipExe = Join-Path $sevenZipDir "7z.exe"
    $sevenZipDll = Join-Path $sevenZipDir "7z.dll"
    $sevenZipLicense = Join-Path $sevenZipDir "License.txt"
    if (-not $Force -and (Test-NonEmptyFile -Path $sevenZipExe) -and (Test-NonEmptyFile -Path $sevenZipDll) -and (Test-NonEmptyFile -Path $sevenZipLicense)) {
        Write-Host "  = 跳过已存在：resources\7z\7z.exe & 7z.dll"
    } else {
        $bootstrapExe = Get-BootstrapSevenZip -TempRoot $tempRoot -ResourcesSevenZipExe $sevenZipExe -MsiUrl $BootstrapSevenZipMsiUrl
        $zstdPackage = Join-Path $tempRoot "7z-zstd-x64.exe"
        $zstdExtractDir = Join-Path $tempRoot "7z-zstd-extract"
        Ensure-Directory -Path $zstdExtractDir
        Download-File -Url $SevenZipZstdUrl -DestinationPath $zstdPackage -Label "7-Zip-zstd 安装包"

        & $bootstrapExe x $zstdPackage "-o$zstdExtractDir" -y | Out-Null
        if ($LASTEXITCODE -ne 0) {
            throw "使用 7z 解包 $SevenZipZstdUrl 失败（退出码：$LASTEXITCODE）"
        }

        $extractedExe = Get-ChildItem -Path $zstdExtractDir -Recurse -Filter "7z.exe" -File | Select-Object -First 1
        $extractedDll = Get-ChildItem -Path $zstdExtractDir -Recurse -Filter "7z.dll" -File | Select-Object -First 1
        $extractedLic = Get-ChildItem -Path $zstdExtractDir -Recurse -Filter "License.txt" -File | Select-Object -First 1
        if (-not $extractedExe -or -not $extractedDll) {
            throw "未能从 $SevenZipZstdUrl 解包结果中找到 7z.exe 与 7z.dll"
        }

        Copy-Item -LiteralPath $extractedExe.FullName -Destination $sevenZipExe -Force
        Copy-Item -LiteralPath $extractedDll.FullName -Destination $sevenZipDll -Force
        if ($extractedLic -and ($Force -or -not (Test-NonEmptyFile -Path $sevenZipLicense))) {
            Copy-Item -LiteralPath $extractedLic.FullName -Destination $sevenZipLicense -Force
        }
        Write-Host "  + 已提取 7z.exe、7z.dll 至 resources\7z\" -ForegroundColor Green
    }

    # 3. Locale Emulator
    Write-Step "3/4 获取 Locale Emulator 组件"
    $leDir = Join-Path $resourcesDir "LE"
    Ensure-Directory -Path $leDir
    $leTargets = @("LEProc.exe", "LoaderDll.dll", "LocaleEmulator.dll", "LECommonLibrary.dll")
    $leMissing = @($leTargets | Where-Object { -not (Test-NonEmptyFile -Path (Join-Path $leDir $_)) })
    if (-not $Force -and $leMissing.Count -eq 0) {
        Write-Host "  = 跳过已存在：resources\LE\ 核心组件完整"
    } else {
        $leZip = Join-Path $tempRoot "LocaleEmulator.zip"
        $leExtractDir = Join-Path $tempRoot "le-extract"
        Ensure-Directory -Path $leExtractDir
        Download-File -Url $LocaleEmulatorUrl -DestinationPath $leZip -Label "Locale Emulator ZIP"
        Expand-Archive -LiteralPath $leZip -DestinationPath $leExtractDir -Force

        foreach ($name in @("LEProc.exe", "LoaderDll.dll", "LocaleEmulator.dll")) {
            $src = Get-ChildItem -Path $leExtractDir -Recurse -Filter $name -File | Select-Object -First 1
            if (-not $src) {
                throw "未在 Locale Emulator 压缩包中找到 $name"
            }
            Copy-Item -LiteralPath $src.FullName -Destination (Join-Path $leDir $name) -Force
        }

        $installerExe = Get-ChildItem -Path $leExtractDir -Recurse -Filter "LEInstaller.exe" -File | Select-Object -First 1
        if (-not $installerExe) {
            throw "未在 Locale Emulator 压缩包中找到 LEInstaller.exe"
        }
        Extract-LeCommonLibrary -InstallerExePath $installerExe.FullName -DestinationDllPath (Join-Path $leDir "LECommonLibrary.dll")

        foreach ($copying in @("COPYING.txt", "COPYING.LESSER")) {
            $srcCopying = Get-ChildItem -Path $leExtractDir -Recurse -Filter $copying -File | Select-Object -First 1
            $dstCopying = Join-Path $leDir $copying
            if ($srcCopying -and ($Force -or -not (Test-NonEmptyFile -Path $dstCopying))) {
                Copy-Item -LiteralPath $srcCopying.FullName -Destination $dstCopying -Force
            }
        }
        Write-Host "  + 已提取 LEProc.exe、LoaderDll.dll、LocaleEmulator.dll 与 LECommonLibrary.dll 至 resources\LE\" -ForegroundColor Green
    }

    # 4. 可选：VNDB Parquet 检索数据集（vndb/）
    Write-Step "4/4 检查 VNDB 检索数据集 (可选)"
    $vnSearchDir = Join-Path $resourcesDir "vn_search"
    $vnSearchData = Join-Path $vnSearchDir "vndb"
    $hasVnSearch = Test-NonEmptyFile -Path (Join-Path $vnSearchData "manifest.json")
    if (-not $IncludeVnSearch) {
        if ($hasVnSearch) {
            Write-Host "  = 已存在 resources\vn_search\vndb"
        } else {
            Write-Host "  = 默认跳过（可在应用内设置中按需在线下载，或运行本脚本时追加 -IncludeVnSearch）"
        }
    } elseif (-not $Force -and $hasVnSearch) {
        Write-Host "  = 跳过已存在：resources\vn_search\vndb"
    } else {
        Ensure-Directory -Path $vnSearchDir
        $zipPath = Join-Path $tempRoot "vndb.zip"
        $stageDir = Join-Path $tempRoot "vndb"
        Download-File -Url $VnSearchUrl -DestinationPath $zipPath -Label "vndb.zip"
        Expand-Archive -LiteralPath $zipPath -DestinationPath $stageDir -Force
        $manifestPath = Join-Path $stageDir "manifest.json"
        if (-not (Test-NonEmptyFile -Path $manifestPath)) {
            throw "vndb.zip 缺少 manifest.json"
        }
        $manifest = Get-Content -LiteralPath $manifestPath -Raw -Encoding UTF8 | ConvertFrom-Json
        $indexFile = Join-Path $stageDir $manifest.index.file
        $indexHash = (Get-FileHash -LiteralPath $indexFile -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($indexHash -ne $manifest.index.sha256) {
            throw "检索索引文件 $($manifest.index.file) SHA256 校验失败"
        }
        if (Test-Path -LiteralPath $vnSearchData) {
            Remove-Item -LiteralPath $vnSearchData -Recurse -Force
        }
        Move-Item -LiteralPath $stageDir -Destination $vnSearchData
        $dataSizeMb = (Get-ChildItem -LiteralPath $vnSearchData -File | Measure-Object -Property Length -Sum).Sum / 1MB
        Write-Host ("  + 已保存 resources\vn_search\vndb (schema v{0}, {1:N2} MB)" -f $manifest.schema_version, $dataSizeMb) -ForegroundColor Green
    }

    # 最终必需文件校验
    $requiredFiles = @(
        "7z\7z.exe",
        "7z\7z.dll",
        "LE\LEProc.exe",
        "LE\LEConfig.xml",
        "LE\LECommonLibrary.dll",
        "LE\LoaderDll.dll",
        "LE\LocaleEmulator.dll",
        "vn_model\title_tcn.bin",
        "vn_model\save_gbdt.bin",
        "save_finder\winapp2_rules.tsv.zst",
        "vn_mapper\vn_mapper.vnmap"
    )
    foreach ($rel in $requiredFiles) {
        $full = Join-Path $resourcesDir $rel
        if (-not (Test-NonEmptyFile -Path $full)) {
            throw "资源校验失败，缺少或为空：resources\$rel"
        }
    }

    Write-Host "`n所有必需资源已就绪！" -ForegroundColor Green
    Write-Host "之后即可运行 cargo test -p vnbox-core 或 cargo run。" -ForegroundColor Green
} finally {
    if (Test-Path -LiteralPath $tempRoot) {
        Remove-Item -LiteralPath $tempRoot -Recurse -Force -ErrorAction SilentlyContinue
    }
}
