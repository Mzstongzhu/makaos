# MAKAOS 一键构建脚本
#
# 用途：从源码重新生成 boot\makaos.iso
#
# 前置条件：
#   1. 已安装 Rust        https://rustup.rs
#   2. 已装裸机目标        rustup target add x86_64-unknown-none
#   3. 已安装 Python 3    https://www.python.org
#
# 用法（在 PowerShell 里，于本文件所在目录执行）：
#     powershell -ExecutionPolicy Bypass -File .\build.ps1
#
# 产物：
#     ..\boot\makaos.iso    可引导镜像（BIOS + UEFI 双启动）
#
# 说明：如果你只是想运行 MAKAOS，不需要执行这个脚本，
#       直接使用 boot\makaos.iso 即可。

$ErrorActionPreference = 'Stop'
$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$root = Split-Path -Parent $here

function Fail($msg) {
    Write-Host ""
    Write-Host "构建失败: $msg" -ForegroundColor Red
    exit 1
}

Write-Host '==> 检查工具链' -ForegroundColor Cyan
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    Fail '找不到 cargo。请先安装 Rust: https://rustup.rs  (安装后请重开终端)'
}
if (-not (Get-Command python -ErrorAction SilentlyContinue)) {
    Fail '找不到 python。请先安装 Python 3: https://www.python.org  (安装时勾选 Add to PATH)'
}
$targetList = & rustc --print target-list 2>&1
if (-not ($targetList -contains 'x86_64-unknown-none')) { Fail 'rustc 不支持 x86_64-unknown-none，请更新 Rust' }
Write-Host '    工具链 OK'

Write-Host '==> 编译内核' -ForegroundColor Cyan
Push-Location (Join-Path $here 'makaos-kernel')
try {
    & cargo build --release
    if ($LASTEXITCODE -ne 0) { Pop-Location; Fail '内核编译失败，请查看上面的错误信息' }
}
finally {
    if ((Get-Location).Path -eq (Join-Path $here 'makaos-kernel')) { Pop-Location }
}

$kernel = Join-Path $here 'makaos-kernel\target\x86_64-unknown-none\release\makaos-kernel'
if (-not (Test-Path -LiteralPath $kernel)) { Fail "没有找到内核产物: $kernel" }
Write-Host ("    内核: {0:N0} 字节" -f (Get-Item -LiteralPath $kernel).Length)

Write-Host '==> 生成 ISO' -ForegroundColor Cyan
$iso = Join-Path $root 'boot\makaos.iso'
New-Item -ItemType Directory -Force -Path (Split-Path $iso) | Out-Null

# 如果目标 ISO 正被别的程序占用（比如编辑器或虚拟机打开着它），
# 先构建到临时文件，最后再替换，这样构建不会白做。
function Test-Locked($path) {
    if (-not (Test-Path -LiteralPath $path)) { return $false }
    try {
        $s = [IO.File]::Open($path, 'Open', 'ReadWrite', 'None')
        $s.Close()
        return $false
    }
    catch { return $true }
}

$target = $iso
if (Test-Locked $iso) {
    $target = Join-Path $env:TEMP 'makaos-build.iso'
    Write-Host '    注意: boot\makaos.iso 正被占用，先构建到临时位置' -ForegroundColor Yellow
}

& python (Join-Path $here 'build_iso.py') `
    --kernel $kernel `
    --limine (Join-Path $here 'limine') `
    --conf (Join-Path $here 'limine.conf') `
    --out $target
if ($LASTEXITCODE -ne 0) { Fail '生成 ISO 失败' }

Write-Host '==> 写入 BIOS 引导代码' -ForegroundColor Cyan
$limine = Join-Path $root 'tools\limine\limine-tool-windows-x86\limine.exe'
if (Test-Path -LiteralPath $limine) {
    $prevPref = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    & $limine bios-install --force $target *> $null
    $limineExit = $LASTEXITCODE
    $ErrorActionPreference = $prevPref
    if ($limineExit -eq 0) {
        Write-Host '    BIOS 引导代码已写入（支持老式电脑和 U 盘启动）'
    }
    else {
        Write-Host '    警告: BIOS 引导代码写入失败，UEFI 仍可启动' -ForegroundColor Yellow
    }
}
else {
    Write-Host '    提示: 没找到 limine.exe，跳过 BIOS 引导代码' -ForegroundColor Yellow
}

# 临时镜像构建好了，替换到正式位置。
if ($target -ne $iso) {
    if (Test-Locked $iso) {
        Write-Host ''
        Write-Host '    新镜像已生成，但 boot\makaos.iso 仍被占用，无法覆盖。' -ForegroundColor Yellow
        Write-Host "    新文件在: $target" -ForegroundColor Yellow
        Write-Host '    请关闭占用它的程序（编辑器/虚拟机），再运行一次本脚本。' -ForegroundColor Yellow
        exit 2
    }
    Copy-Item -LiteralPath $target -Destination $iso -Force
    Remove-Item -LiteralPath $target -Force -ErrorAction SilentlyContinue
}

Write-Host '==> 检查镜像' -ForegroundColor Cyan
& python (Join-Path $here 'check_iso.py')
$check = $LASTEXITCODE

Write-Host ''
if ($check -eq 0) {
    Write-Host '==> 完成' -ForegroundColor Green
    Write-Host ("    {0}  ({1:N2} MB)" -f $iso, ((Get-Item -LiteralPath $iso).Length / 1MB))
    Write-Host '    下一步: 用 VirtualBox 或 Ventoy 启动它，见 docs\01-新手入门.md'
}
else {
    Write-Host '==> ISO 已生成，但自检未通过，请查看上面的 [!] 项' -ForegroundColor Yellow
}
