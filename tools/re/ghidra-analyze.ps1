# SPDX-License-Identifier: GPL-3.0-or-later
# Imports the game image prepared by larp into a Ghidra project and runs the full analysis
# (several hours, about 16 GB of memory: do not play meanwhile). See docs/dev-probes.md.
# Needs GHIDRA_INSTALL_DIR, and a JDK (JAVA_HOME, or java on the path).
param(
    # The image to analyse; by default the game image in larp's cache (the largest one).
    [string]$Image,
    # Where the Ghidra project goes.
    [string]$Project = (Join-Path $env:LOCALAPPDATA 'ucb-re\ghidra'),
    [string]$MaxMem = '20G'
)
$ErrorActionPreference = 'Stop'
if (-not $env:GHIDRA_INSTALL_DIR) { Write-Error 'GHIDRA_INSTALL_DIR is not set' }
if (-not $env:JAVA_HOME) {
    # Ghidra's launcher wants it: the JDK of the java on the path
    $java = (Get-Command java -ErrorAction SilentlyContinue).Source
    if (-not $java) { Write-Error 'no JAVA_HOME and no java on the path' }
    $env:JAVA_HOME = Split-Path (Split-Path $java -Parent) -Parent
}
if (-not $Image) {
    $Image = (Get-ChildItem (Join-Path $env:LOCALAPPDATA 'CNF-Larp\cache\images\larp-image-*.dll') |
        Sort-Object Length -Descending | Select-Object -First 1).FullName
}
New-Item -ItemType Directory -Force $Project | Out-Null
$env:GHIDRA_HEADLESS_MAXMEM = $MaxMem
& (Join-Path $env:GHIDRA_INSTALL_DIR 'support\analyzeHeadless.bat') $Project gta6 -import $Image `
    -analysisTimeoutPerFile 86400 -log (Join-Path $Project '..\analysis.log')
exit $LASTEXITCODE
