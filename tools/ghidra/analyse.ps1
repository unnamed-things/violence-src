# Imports and analyses one game binary into the shared Ghidra project.
#
# Bedrock is a very large statically-linked C++ binary, so analysis is measured
# in hours and needs a heap far above Ghidra's default. Both are set here
# rather than left to whoever runs it.
#
#   .\analyse.ps1 -Exe "C:\...\Minecraft.Windows.exe" -Name mc_1_21_50
#   .\analyse.ps1 -Exe "C:\...\Minecraft.Windows.exe" -Name mc_1_1_5 -Names ...\names.txt
#
# `-Names` is optional and only applies to the program being used as the BSim
# source: it is what turns an anonymous binary into one worth matching against.
# `-Overwrite` replaces a program left behind by an attempt that did not finish.
#
# Every version of the game ships as `Minecraft.Windows.exe`, and Ghidra names
# a program after its file, so the binary is staged under `-Name` first. Two
# programs called the same thing in one project cannot both be referred to.

[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$Exe,
    [Parameter(Mandatory = $true)][string]$Name,
    [string]$Names,
    [string]$ProjectDir = "C:\tools\ghidra-projects",
    [string]$ProjectName = "bedrock",
    [string]$StageDir = "C:\tools\bins",
    [string]$Heap = "16G",
    [switch]$Overwrite
)

$ErrorActionPreference = "Stop"

$ghidra = (Get-Item "C:\tools\ghidra_*_PUBLIC" | Select-Object -First 1).FullName
$jdk = (Get-Item "C:\tools\jdk\jdk-*" | Select-Object -First 1).FullName
if (-not $ghidra) { throw "Ghidra not found under C:\tools" }
if (-not $jdk) { throw "JDK not found under C:\tools\jdk" }

$env:JAVA_HOME = $jdk
$env:PATH = "$jdk\bin;$env:PATH"

# `analyzeHeadless.bat` caps the heap at 2G unless told otherwise, which is far
# below what a 120 MB statically-linked binary needs: at the default the 1.21.50
# analysis died hours in with `OutOfMemoryError: Java heap space` inside the
# constant propagator. The batch file reads this variable before applying its
# own default, so setting it here is the whole fix.
#
# Editing `support\launch.properties` is not: that file has no MAXMEM key in
# Ghidra 12, so an earlier version of this script rewrote it to no effect and
# the analysis ran at 2G while claiming otherwise.
if ($Heap -notmatch '^\d+[gGmMkK]$') {
    throw "Heap must look like 16G or 4096m, got '$Heap'"
}
$env:GHIDRA_HEADLESS_MAXMEM = $Heap

New-Item -ItemType Directory -Force -Path $ProjectDir, $StageDir | Out-Null

$staged = Join-Path $StageDir "$Name.exe"
if (-not (Test-Path $staged)) {
    Write-Host "staging  : $staged"
    Copy-Item $Exe $staged
}

$arguments = @(
    $ProjectDir, $ProjectName,
    "-import", $staged,
    "-processor", "x86:LE:64:default",
    "-scriptPath", $PSScriptRoot
)

# A previous attempt that died mid-analysis leaves a half-analysed program in
# the project, and Ghidra will not import over it. Replacing it is the right
# move — a program the analyser gave up on is worse than no program, because
# every later step would quietly build on partial results.
if ($Overwrite) {
    $arguments += "-overwrite"
}

if ($Names) {
    $arguments += @("-postScript", "ApplyNames.java", $Names)
}

Write-Host "ghidra   : $ghidra"
Write-Host "jdk      : $jdk"
Write-Host "program  : $Name"
Write-Host "heap     : $Heap"
Write-Host "started  : $(Get-Date -Format HH:mm:ss)"

& (Join-Path $ghidra "support\analyzeHeadless.bat") @arguments
Write-Host "finished : $(Get-Date -Format HH:mm:ss)  exit=$LASTEXITCODE"
