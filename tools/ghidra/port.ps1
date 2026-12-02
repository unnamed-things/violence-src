# Builds a BSim database from a named program and carries its names onto another.
#
#   .\port.ps1 -Source mc_1_1_5 -Target mc_1_21_50
#
# Assumes both programs have already been imported and analysed by analyse.ps1,
# and that the source has had its names applied.
#
# BSim compares decompiled function bodies rather than bytes, which is why this
# can work across versions that share no addresses and little machine code. It
# is still only a similarity score: everything it produces lands in a report to
# be checked, and the client's own profile is only ever updated from findings
# that were verified against the binary afterwards.

[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$Source,
    [Parameter(Mandatory = $true)][string]$Target,
    [string]$ProjectDir = "C:\tools\ghidra-projects",
    [string]$ProjectName = "bedrock",
    [string]$DatabaseDir = "C:\tools\bsim",
    [double]$Similarity = 0.75,
    [double]$Margin = 0.05,
    [switch]$Rebuild
)

$ErrorActionPreference = "Stop"

$ghidra = (Get-Item "C:\tools\ghidra_*_PUBLIC" | Select-Object -First 1).FullName
$env:JAVA_HOME = (Get-Item "C:\tools\jdk\jdk-*" | Select-Object -First 1).FullName
$env:PATH = "$env:JAVA_HOME\bin;$env:PATH"

$bsim = Join-Path $ghidra "support\bsim.bat"
$headless = Join-Path $ghidra "support\analyzeHeadless.bat"

New-Item -ItemType Directory -Force -Path $DatabaseDir | Out-Null
$databaseUrl = "file:/$($DatabaseDir -replace '\\','/')/bedrock"
$signatureDir = Join-Path $DatabaseDir "sigs"

# Local project URLs address the project directory, then the program path.
$sourceUrl = "ghidra:/$($ProjectDir -replace '\\','/')/$ProjectName?/$Source"

if ($Rebuild -and (Test-Path "$DatabaseDir\bedrock.mv.db")) {
    Write-Host "removing the old database"
    Remove-Item "$DatabaseDir\bedrock*" -Force
    Remove-Item $signatureDir -Recurse -Force -ErrorAction SilentlyContinue
}

if (-not (Test-Path "$DatabaseDir\bedrock.mv.db")) {
    Write-Host "=== creating database ==="
    & $bsim createdatabase $databaseUrl medium_nosize --name "bedrock" --description "Bedrock name source"
    if ($LASTEXITCODE -ne 0) { throw "createdatabase failed" }

    Write-Host "=== generating and committing signatures for $Source ==="
    New-Item -ItemType Directory -Force -Path $signatureDir | Out-Null
    & $bsim generatesigs $sourceUrl $signatureDir --bsim $databaseUrl --commit --overwrite
    if ($LASTEXITCODE -ne 0) { throw "generatesigs failed" }
}

Write-Host "=== database contents ==="
& $bsim listexes $databaseUrl

$report = Join-Path $DatabaseDir "$Target-ported.tsv"

Write-Host "=== porting names onto $Target ==="
Write-Host "started : $(Get-Date -Format HH:mm:ss)"

& $headless $ProjectDir $ProjectName `
    -process "$Target.exe" `
    -noanalysis `
    -scriptPath $PSScriptRoot `
    -postScript PortNames.java $databaseUrl $report $Similarity $Margin

Write-Host "finished: $(Get-Date -Format HH:mm:ss)  exit=$LASTEXITCODE"
Write-Host "report  : $report"
