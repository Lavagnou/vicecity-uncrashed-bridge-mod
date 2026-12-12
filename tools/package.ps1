# SPDX-License-Identifier: GPL-3.0-or-later
# Builds the released version and packs it for a GitHub release:
#   dist\vicecity-uncrashed-bridge-mod-<version>.zip
# Its folders mirror a larp folder (mods\ucb_gta6.dll, mods\ucb\ucb_uncrashed.dll, and for CNF
# builds of larp only, the mod loader bin\winmm.dll): the player copies them there.
#
# The build machine's paths are kept out of the DLLs (source paths remapped, PDB path reduced to
# its file name), and the script refuses to pack if the user profile path is still found.
$ErrorActionPreference = 'Stop'
Set-Location (Split-Path $PSScriptRoot -Parent)
$repo = (Get-Location).Path

$version = (Select-String -Path 'Cargo.toml' -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value
$name = "vicecity-uncrashed-bridge-mod-$version"

$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
$rustupHome = if ($env:RUSTUP_HOME) { $env:RUSTUP_HOME } else { Join-Path $env:USERPROFILE '.rustup' }
# replaces .cargo\config.toml's rustflags, so +crt-static is repeated; the last matching remap wins
$flags = @(
    '-C', 'target-feature=+crt-static',
    "--remap-path-prefix=$env:USERPROFILE=~",
    "--remap-path-prefix=$cargoHome=cargo",
    "--remap-path-prefix=$rustupHome=rustup",
    "--remap-path-prefix=$repo=.",
    '-C', 'link-arg=/PDBALTPATH:%_PDB%'
)
$env:CARGO_ENCODED_RUSTFLAGS = $flags -join [char]0x1f
try {
    cargo build --release --target-dir target\dist -p ucb-gta6 -p ucb-loader -p ucb-uncrashed
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
} finally {
    Remove-Item Env:\CARGO_ENCODED_RUSTFLAGS
}

$built = 'target\dist\release'
$files = @{
    'bin\winmm.dll'             = "$built\ucb_loader.dll"
    'mods\ucb_gta6.dll'         = "$built\ucb_gta6.dll"
    'mods\ucb\ucb_uncrashed.dll' = "$built\ucb_uncrashed.dll"
}
foreach ($dll in $files.Values) {
    $text = [System.Text.Encoding]::ASCII.GetString([System.IO.File]::ReadAllBytes($dll))
    foreach ($needle in @($env:USERPROFILE, ('Users\' + (Split-Path $env:USERPROFILE -Leaf) + '\'))) {
        if ($text.IndexOf($needle, [StringComparison]::OrdinalIgnoreCase) -ge 0) {
            Write-Error "$dll still holds '$needle': not packed."
        }
    }
}

$stage = Join-Path 'dist' $name
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
foreach ($to in $files.Keys) {
    $dest = Join-Path $stage $to
    New-Item -ItemType Directory -Force (Split-Path $dest -Parent) | Out-Null
    Copy-Item $files[$to] $dest
}
Copy-Item 'LICENSE' $stage
@"
vicecity-uncrashed-bridge-mod $version

Install, in your larp folder (the one holding bin\larp.exe):
- LarpCity (%LOCALAPPDATA%\CNF-Larp-Community): copy the mods folder only
  (merge it with the one there). LarpCity loads mods itself: do not copy
  bin\winmm.dll.
- CNF builds of larp (%LOCALAPPDATA%\CNF-Larp): copy the bin and mods
  folders (merge them). If bin\winmm.dll already exists, keep a copy of
  it first.
Full guide, source code and licence: the GitHub repository this release
comes from (README.md).

Uninstall: delete mods\ucb_gta6.dll and the mods\ucb folder, and on CNF
builds bin\winmm.dll (or put your previous winmm.dll back).
"@ | Set-Content -Encoding utf8 (Join-Path $stage 'INSTALL.txt')

$zip = "dist\$name.zip"
if (Test-Path $zip) { Remove-Item -Force $zip }
Compress-Archive -Path "$stage\*" -DestinationPath $zip
Remove-Item -Recurse -Force $stage
$hash = (Get-FileHash $zip -Algorithm SHA256).Hash.ToLower()
Write-Host "$zip"
Write-Host "SHA-256: $hash"
