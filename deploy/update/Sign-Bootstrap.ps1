# Run offline after independent review of the archive and its SHA-256.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Tool,
    [Parameter(Mandatory)][string]$Archive,
    [Parameter(Mandatory)][ValidatePattern('^[0-9a-fA-F]{64}$')][string]$ExpectedHash,
    [Parameter(Mandatory)][string]$Out,
    [string]$KeyDirectory = (Join-Path $env:LOCALAPPDATA 'QubitLabs\ReleaseKey')
)
$ErrorActionPreference = 'Stop'
$meta = Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot 'release.json') | ConvertFrom-Json
$pin = ((Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot 'release.sha256')) -split '\s+')[0]
$Tool = (Resolve-Path -LiteralPath $Tool).Path
$Archive = (Resolve-Path -LiteralPath $Archive).Path
$pub = Join-Path $KeyDirectory 'release.pub'
$seed = Join-Path $KeyDirectory 'release.seed'
if ((Get-FileHash -LiteralPath $pub -Algorithm SHA256).Hash -ne $pin) { throw 'Wrong release key' }
if ((Get-FileHash -LiteralPath $Archive -Algorithm SHA256).Hash -ne $ExpectedHash) { throw 'Wrong archive' }
if (Test-Path -LiteralPath $Out) { throw 'Choose a new export directory' }
$dir = (New-Item -ItemType Directory -Path $Out).FullName
$file = Join-Path $dir 'qubit-testnet-1-linux-x86_64.tar.gz'
Copy-Item -LiteralPath $Archive -Destination $file
if ((Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash -ne $ExpectedHash) { throw 'Copy mismatch' }
$sig = Join-Path $dir 'bootstrap.sig'
$sequence = [string]$meta.bootstrap_sequence
& $Tool sign-bundle $seed $sig $file $sequence
if ($LASTEXITCODE) { throw 'Signing failed. Do not publish.' }
& $Tool verify-bundle $pub $sig $file $sequence
if ($LASTEXITCODE) { throw 'Verification failed. Do not publish.' }
Copy-Item -LiteralPath $pub -Destination (Join-Path $dir 'release.pub')
Set-Content -LiteralPath (Join-Path $dir 'sequence.txt') -Value $sequence -Encoding ascii
Set-Content -LiteralPath (Join-Path $dir 'SHA256SUMS') -Value "$($ExpectedHash.ToLowerInvariant())  $(Split-Path -Leaf $file)" -Encoding ascii
Write-Output "Verified v$($meta.software_version) bootstrap sequence $sequence. Nothing uploaded."
