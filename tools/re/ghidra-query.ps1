# SPDX-License-Identifier: GPL-3.0-or-later
# Runs one of the scripts of this folder on the analysed image, read-only. Examples:
#   .\tools\re\ghidra-query.ps1 DecompileAt.java C:\tmp\vas.txt C:\tmp\out.txt 200
#   .\tools\re\ghidra-query.ps1 RefsNear.java C:\tmp\globals.txt C:\tmp\out.txt 256 16 600
# See docs/dev-probes.md for each script's arguments.
[CmdletBinding(PositionalBinding = $false)]
param(
    [Parameter(Mandatory, Position = 0)][string]$Script,
    [Parameter(ValueFromRemainingArguments)][string[]]$ScriptArgs,
    [string]$Project = (Join-Path $env:LOCALAPPDATA 'ucb-re\ghidra'),
    # The program in the project (the image's file name); by default the game image's name.
    [string]$Program,
    [string]$MaxMem = '14G'
)
$ErrorActionPreference = 'Stop'
if (-not $env:GHIDRA_INSTALL_DIR) { Write-Error 'GHIDRA_INSTALL_DIR is not set' }
if (-not $env:JAVA_HOME) {
    # Ghidra's launcher wants it: the JDK of the java on the path
    $java = (Get-Command java -ErrorAction SilentlyContinue).Source
    if (-not $java) { Write-Error 'no JAVA_HOME and no java on the path' }
    $env:JAVA_HOME = Split-Path (Split-Path $java -Parent) -Parent
}
if (-not $Program) {
    $Program = (Get-ChildItem (Join-Path $env:LOCALAPPDATA 'CNF-Larp\cache\images\larp-image-*.dll') |
        Sort-Object Length -Descending | Select-Object -First 1).Name
}
$env:GHIDRA_HEADLESS_MAXMEM = $MaxMem
& (Join-Path $env:GHIDRA_INSTALL_DIR 'support\analyzeHeadless.bat') $Project gta6 -process $Program `
    -noanalysis -readOnly -scriptPath $PSScriptRoot -postScript $Script @ScriptArgs
exit $LASTEXITCODE
