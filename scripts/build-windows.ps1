#Requires -Version 5.1
<#
.SYNOPSIS
    FilmClasp (影夹) Windows 11 x64 一键本地构建脚本
.DESCRIPTION
    自动校验 Rust / Node.js 环境，执行前端类型检查与单测，并构建 Windows 11 x64 NSIS 安装包 (.exe)。
#>
$ErrorActionPreference = "Stop"

$RepoRoot = Resolve-Path (Join-Path $PSScriptRoot "..")
$DesktopDir = Join-Path $RepoRoot "apps\desktop"

Write-Host "=== 1. 检查 Windows 11 构建工具链 ===" -ForegroundColor Cyan
foreach ($cmd in @("node", "npm", "cargo", "rustc")) {
    if (-not (Get-Command $cmd -ErrorAction SilentlyContinue)) {
        Write-Error "缺少必要工具: $cmd。请先安装 Rust (rustup, MSVC 工具链) 与 Node.js 22+。"
    }
}
Write-Host ("Rust: " + (rustc --version))
Write-Host ("Node: " + (node --version))

Write-Host "=== 2. 安装前端依赖并校验 TypeScript / 单测 ===" -ForegroundColor Cyan
Push-Location $DesktopDir
try {
    npm install
    npm run typecheck
    npm test
    Write-Host "=== 3. 构建 FilmClasp Windows 11 x64 NSIS 安装包 ===" -ForegroundColor Cyan
    npm run tauri -- build --bundles nsis --target x86_64-pc-windows-msvc
} finally {
    Pop-Location
}

$OutDir = Join-Path $RepoRoot "target\x86_64-pc-windows-msvc\release\bundle\nsis"
if (Test-Path $OutDir) {
    Write-Host "`n构建完成，Windows 11 安装包输出在:" -ForegroundColor Green
    Get-ChildItem $OutDir -Filter "*.exe" | ForEach-Object {
        Write-Host ("  " + $_.FullName + " (" + [math]::Round($_.Length / 1MB, 2) + " MiB)")
    }
}
