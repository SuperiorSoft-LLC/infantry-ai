# SPDX-License-Identifier: Apache-2.0
# Copyright (c) SuperiorSoft LLC
# BUILD-ROOT-1: the folder every build, cache and temp file goes in. Dot-source it, then call Get-InfantryBuildRoot.
# Same rule as the daemon's `paths.buildRoot` setting (rust/crates/infantry-daemon/src/build_root.rs): the setting's value
# when given (a script cannot read the daemon, so it arrives as INFANTRY_BUILD_ROOT), else
# <INFANTRY_OS_FILES_ROOT>\Dev\work\build-root. With neither it REFUSES: no guessed folder, no AppData, no other drive.
function Get-InfantryBuildRoot {
  $r = $env:INFANTRY_BUILD_ROOT
  if (-not $r -and $env:INFANTRY_OS_FILES_ROOT) { $r = Join-Path $env:INFANTRY_OS_FILES_ROOT 'Dev\work\build-root' }
  if (-not $r) { throw 'no build root: set INFANTRY_BUILD_ROOT (the paths.buildRoot setting) or INFANTRY_OS_FILES_ROOT; not guessing a folder' }
  if (-not [IO.Path]::IsPathRooted($r)) { throw "the build root must be an absolute folder, not '$r'" }
  $r
}
function Test-InsideBuildRoot([string]$Path, [string]$Root) {
  if (-not $Path -or -not [IO.Path]::IsPathRooted($Path)) { return $false }
  $p = [IO.Path]::GetFullPath($Path).TrimEnd('\', '/'); $r = [IO.Path]::GetFullPath($Root).TrimEnd('\', '/')
  $p.Equals($r, 'OrdinalIgnoreCase') -or $p.StartsWith($r + [IO.Path]::DirectorySeparatorChar, 'OrdinalIgnoreCase')
}
