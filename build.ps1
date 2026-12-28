# 构建脚本：使用 MSVC 工具链编译“OneClick App Switch”Rust 版
# 用法：
#   powershell -ExecutionPolicy Bypass -File build.ps1            # 发布构建，产物拷贝为 OneClick App Switch.exe
#   powershell -ExecutionPolicy Bypass -File build.ps1 -Check     # 仅做 cargo check 语法检查
param(
    [switch]$Check,
    [switch]$NoCopy
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $MyInvocation.MyCommand.Path
Set-Location $root

function Find-VcVars {
    $candidates = @(
        "${env:ProgramFiles}\Microsoft Visual Studio\2022\Community\VC\Auxiliary\Build\vcvars64.bat",
        "${env:ProgramFiles}\Microsoft Visual Studio\2022\Community\VC\Auxiliary\Build\vcvars32.bat",
        "${env:ProgramFiles}\Microsoft Visual Studio\2022\Professional\VC\Auxiliary\Build\vcvars64.bat",
        "${env:ProgramFiles}\Microsoft Visual Studio\2022\Enterprise\VC\Auxiliary\Build\vcvars64.bat",
        "${env:ProgramFiles}\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat",
        "${env:ProgramFiles(x86)}\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat",
        "${env:ProgramFiles(x86)}\Microsoft Visual Studio\2022\Community\VC\Auxiliary\Build\vcvars64.bat"
    )
    foreach ($c in $candidates) {
        if (Test-Path -LiteralPath $c) { return $c }
    }
    $vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
    if (Test-Path -LiteralPath $vswhere) {
        $inst = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath 2>$null
        if ($inst) {
            $vc = Join-Path $inst 'VC\Auxiliary\Build\vcvars64.bat'
            if (Test-Path -LiteralPath $vc) { return $vc }
        }
    }
    return $null
}

$vcvars = Find-VcVars
if (-not $vcvars) {
    Write-Host '未找到 MSVC 工具链（vcvars64.bat）。请先安装 Visual Studio 或 Visual Studio Build Tools（含“使用 C++ 的桌面开发”）。' -ForegroundColor Red
    exit 1
}

if ($Check) {
    $cmd = "call `"$vcvars`" >nul && cd /d `"$root`" && cargo check --message-format=short"
} else {
    $cmd = "call `"$vcvars`" >nul && cd /d `"$root`" && cargo build --release"
}
Write-Host "执行：cargo $(if ($Check) { 'check' } else { 'build --release' })" -ForegroundColor Cyan
& cmd.exe /c $cmd
$code = $LASTEXITCODE
if ($code -ne 0) {
    Write-Host "构建失败（退出码 $code）" -ForegroundColor Red
    exit $code
}

if (-not $Check -and -not $NoCopy) {
    $src = Join-Path $root 'target\release\oneclickapps.exe'
    $dst = Join-Path $root 'OneClick App Switch.exe'
    if (Test-Path -LiteralPath $src) {
        Copy-Item -LiteralPath $src -Destination $dst -Force
        Write-Host "构建完成：$dst" -ForegroundColor Green
        Write-Host ("文件大小：{0:N0} 字节" -f (Get-Item -LiteralPath $dst).Length)
    } else {
        Write-Host '构建完成，但未找到目标 exe' -ForegroundColor Yellow
        exit 1
    }
} else {
    Write-Host '完成' -ForegroundColor Green
}