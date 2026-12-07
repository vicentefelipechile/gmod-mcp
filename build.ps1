param(
    [switch]$Linux,
    [switch]$Debug,
    [switch]$Client
)

$ErrorActionPreference = "Stop"

$target = if ($Linux) { "x86_64-unknown-linux-gnu" } else { "x86_64-pc-windows-msvc" }
$profile = if ($Debug) { "debug" } else { "release" }

$features = if ($Client) { @("--features", "client") } else { @() }
cargo build --target $target --profile $profile @features
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$targetRoot = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $PSScriptRoot "target" }
$output = if ($Linux) {
    Join-Path $targetRoot "$target\$profile\libgmod_mcp.so"
} else {
    Join-Path $targetRoot "$target\$profile\gmod_mcp.dll"
}

$realm = if ($Client) { "gmcl" } else { "gmsv" }
$platform = if ($Linux) { "linux64" } else { "win64" }
$name = "${realm}_gmod_mcp_${platform}.dll"
$dist = Join-Path $PSScriptRoot "dist"
New-Item -ItemType Directory -Force -Path $dist | Out-Null
Copy-Item $output (Join-Path $dist $name) -Force

Write-Output "Listo: dist\$name"
