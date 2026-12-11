# SPDX-License-Identifier: GPL-3.0-or-later
# Builds the bridge and installs it into a larp folder:
# - ucb_gta6.dll in mods\ (the GTA-side mod);
# - ucb_uncrashed.dll in mods\ucb\ (the bridge injected into Uncrashed; mods\ subfolders are not
#   loaded, so GTA does not load it);
# - CNF builds only: the mod loader as bin\winmm.dll (they load no mod by themselves). LarpCity
#   loads mods\*.dll itself: no loader.
# An existing winmm.dll, if it differs, is kept once as winmm.dll.avant-ucb. Nothing is deleted.
#
# -Larp <folder>: the larp folder (the one holding bin\larp.exe); by default %LOCALAPPDATA%\CNF-Larp.
# -Dev builds the developer's version: the probes of the mod and of the bridge (their dev.rs),
# each inert until its trigger file is present (see docs/dev-probes.md).
param([switch]$Dev, [string]$Larp = (Join-Path $env:LOCALAPPDATA 'CNF-Larp'))
$ErrorActionPreference = 'Stop'
Set-Location (Split-Path $PSScriptRoot -Parent)
if (-not (Test-Path (Join-Path $Larp 'bin\larp.exe'))) {
    Write-Error "no larp in $Larp (bin\larp.exe): pass its folder with -Larp"
}
$build = Join-Path $Larp 'BUILD.txt'
$isLarpCity = (Test-Path $build) -and ((Get-Content $build -Raw) -match 'LarpCity')

$features = @()
if ($Dev) { $features = @('--features', 'ucb-gta6/dev-probes,ucb-uncrashed/dev-probes') }
# the bench too: it must speak the same protocol version as the bridge
cargo build --release -p ucb-gta6 -p ucb-loader -p ucb-uncrashed -p ucb-bench @features
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$mods = Join-Path $Larp 'mods'
$bridge = Join-Path $mods 'ucb'
New-Item -ItemType Directory -Force $bridge | Out-Null

Copy-Item 'target\release\ucb_gta6.dll' $mods -Force
Copy-Item 'target\release\ucb_uncrashed.dll' $bridge -Force

$kind = if ($Dev) { 'developer version (probes)' } else { 'released version' }
if ($isLarpCity) {
    Write-Host "LarpCity: ucb_gta6.dll ($kind) in $mods, bridge in $bridge (LarpCity loads mods itself)"
    exit 0
}

$winmm = Join-Path $Larp 'bin\winmm.dll'
$loader = 'target\release\ucb_loader.dll'
$backup = "$winmm.avant-ucb"
if ((Test-Path $winmm) -and -not (Test-Path $backup) -and
    (Get-FileHash $winmm).Hash -ne (Get-FileHash $loader).Hash) {
    Copy-Item $winmm $backup
    Write-Host "previous loader kept:$backup"
}
Copy-Item $loader $winmm -Force
Write-Host "larp (CNF): ucb_gta6.dll ($kind) in $mods, bridge in $bridge, loader in $winmm"
