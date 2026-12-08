# SPDX-License-Identifier: GPL-3.0-or-later
# Builds the bridge and installs it for larp (CNF-Larp):
# - ucb_gta6.dll in mods\ (the GTA-side mod);
# - ucb_uncrashed.dll in mods\ucb\ (the bridge injected into Uncrashed; the
#   loader does not read subfolders, so GTA does not load it);
# - the mod loader as bin\winmm.dll (larp loads none by itself).
# An existing winmm.dll, if it differs, is kept once as
# winmm.dll.avant-ucb. Nothing is deleted.
# -Dev builds the developer's version: the probes of the mod and of the bridge (their dev.rs),
# each inert until its trigger file is present (see docs/dev-probes.md).
param([switch]$Dev)
$ErrorActionPreference = 'Stop'
Set-Location (Split-Path $PSScriptRoot -Parent)
$features = @()
if ($Dev) { $features = @('--features', 'ucb-gta6/dev-probes,ucb-uncrashed/dev-probes') }
# the bench too: it must speak the same protocol version as the bridge
cargo build --release -p ucb-gta6 -p ucb-loader -p ucb-uncrashed -p ucb-bench @features
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$larp = Join-Path $env:LOCALAPPDATA 'CNF-Larp'
if (-not (Test-Path (Join-Path $larp 'bin\larp.exe'))) {
    Write-Error "larp (CNF-Larp) not found in $env:LOCALAPPDATA"
}
$mods = Join-Path $larp 'mods'
$bridge = Join-Path $mods 'ucb'
New-Item -ItemType Directory -Force $bridge | Out-Null

Copy-Item 'target\release\ucb_gta6.dll' $mods -Force
Copy-Item 'target\release\ucb_uncrashed.dll' $bridge -Force

$winmm = Join-Path $larp 'bin\winmm.dll'
$loader = 'target\release\ucb_loader.dll'
$backup = "$winmm.avant-ucb"
if ((Test-Path $winmm) -and -not (Test-Path $backup) -and
    (Get-FileHash $winmm).Hash -ne (Get-FileHash $loader).Hash) {
    Copy-Item $winmm $backup
    Write-Host "previous loader kept:$backup"
}
Copy-Item $loader $winmm -Force

$kind = if ($Dev) { 'developer version (probes)' } else { 'released version' }
Write-Host "larp: ucb_gta6.dll ($kind) in $mods, bridge in $bridge, loader in $winmm"
