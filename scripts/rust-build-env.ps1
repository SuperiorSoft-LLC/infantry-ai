# Dot-source before any Rust build: . scripts/rust-build-env.ps1 [-Owner]
# RUST-BUILD-SPEED-1. Every value is a named setting; override by setting the variable first.
param([switch]$Owner)
# BUILD-ROOT-1: every default below is inside the build root (scripts/build-root.ps1); no AppData, no literal user path.
. (Join-Path $PSScriptRoot 'build-root.ps1')
$buildRoot = Get-InfantryBuildRoot
$cache = if ($env:INFANTRY_RUST_CACHE_ROOT) { $env:INFANTRY_RUST_CACHE_ROOT } else { $buildRoot }
$env:SCCACHE_DIR = if ($env:SCCACHE_DIR) { $env:SCCACHE_DIR } else { Join-Path $cache 'sccache' }
$env:SCCACHE_CACHE_SIZE = if ($env:SCCACHE_CACHE_SIZE) { $env:SCCACHE_CACHE_SIZE } else { '20G' }
$sccache = Join-Path $cache 'bin\sccache.exe'
if (Test-Path $sccache) { $env:RUSTC_WRAPPER = $sccache } elseif ($found = (Get-Command sccache -ErrorAction SilentlyContinue).Source) { $env:RUSTC_WRAPPER = $found }
# STORAGE-2: EVERY build (owner and workers, any worktree) shares ONE target dir outside the worktrees, so N worktrees
# cost one set of dependency artifacts, not N rust/target folders. Cargo locks it, so builds queue (AGENTS.md rule 7).
# Same folder as the machine-local <checkout>\.cargo\config.toml and ui-live-preview.ps1. Setting: INFANTRY_CARGO_TARGET_DIR.
# Trimmed by scripts/cargo-target-sweep.ps1 (run after each MERGED step). -Owner is kept for callers; it no longer differs.
$sharedTarget = if ($env:INFANTRY_CARGO_TARGET_DIR) { $env:INFANTRY_CARGO_TARGET_DIR } else { Join-Path $buildRoot 'cargo-target' }
if (-not $env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR = $sharedTarget }
# npm / pnpm caches and this shell's temp folder, inside the build root unless the caller already put them there.
foreach ($pair in @(@('npm_config_cache', 'npm-cache'), @('npm_config_store_dir', 'pnpm-store'))) {
  if (-not (Test-InsideBuildRoot ([Environment]::GetEnvironmentVariable($pair[0])) $buildRoot)) { [Environment]::SetEnvironmentVariable($pair[0], (Join-Path $buildRoot $pair[1])) }
}
if (-not (Test-InsideBuildRoot $env:TEMP $buildRoot)) {
  $shellTmp = Join-Path $buildRoot "tmp\shell-$PID"; New-Item -ItemType Directory -Force $shellTmp | Out-Null
  $env:TEMP = $shellTmp; $env:TMP = $shellTmp
}
