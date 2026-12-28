param(
    [switch]$Linux,
    [switch]$Debug,
    [switch]$Client,
    [switch]$HostProcess
)

$ErrorActionPreference = "Stop"

$target = if ($Linux) { "x86_64-unknown-linux-gnu" } else { "x86_64-pc-windows-msvc" }
$profile = if ($Debug) { "debug" } else { "release" }
$platform = if ($Linux) { "linux64" } else { "win64" }
$targetRoot = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $PSScriptRoot "target" }
$dist = Join-Path $PSScriptRoot "dist"

if ($HostProcess) {
    cargo build --target $target --profile $profile --bin gmod_mcp_host
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    $exeExt = if ($Linux) { "" } else { ".exe" }
    $output = Join-Path $targetRoot "$target\$profile\gmod_mcp_host$exeExt"
    $name = "gmod_mcp_host_${platform}$exeExt"
    New-Item -ItemType Directory -Force -Path $dist | Out-Null
    Copy-Item $output (Join-Path $dist $name) -Force
    Write-Output "Listo: dist\$name"
    exit 0
}

$features = if ($Client) { @("--features", "client") } else { @() }
cargo build --target $target --profile $profile @features
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$output = if ($Linux) {
    Join-Path $targetRoot "$target\$profile\libgmod_mcp.so"
} else {
    Join-Path $targetRoot "$target\$profile\gmod_mcp.dll"
}

$realm = if ($Client) { "gmcl" } else { "gmsv" }
$name = "${realm}_gmod_mcp_${platform}.dll"
New-Item -ItemType Directory -Force -Path $dist | Out-Null
Copy-Item $output (Join-Path $dist $name) -Force

Write-Output "Listo: dist\$name"
