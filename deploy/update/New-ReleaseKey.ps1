# Run locally, outside cloud sync. Only release.pub leaves this account.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Tool,
    [string]$KeyDirectory = (Join-Path $env:LOCALAPPDATA 'QubitLabs\ReleaseKey')
)
$ErrorActionPreference = 'Stop'
$Tool = (Resolve-Path -LiteralPath $Tool).Path
if (Test-Path -LiteralPath $KeyDirectory) { throw 'Use a new private directory. Never overwrite the release key.' }
$dir = New-Item -ItemType Directory -Path $KeyDirectory
$identity = [Security.Principal.WindowsIdentity]::GetCurrent().User
$acl = New-Object Security.AccessControl.DirectorySecurity
$acl.SetOwner($identity)
$acl.SetAccessRuleProtection($true, $false)
$acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new(
    $identity, 'FullControl', 'ContainerInherit,ObjectInherit', 'None', 'Allow'))
Set-Acl -LiteralPath $dir.FullName -AclObject $acl
$seed = Join-Path $dir.FullName 'release.seed'
$public = Join-Path $dir.FullName 'release.pub'
& $Tool keygen $seed $public
if ($LASTEXITCODE -ne 0) { throw 'Key generation failed. Inspect the directory before retrying.' }
if ((Get-Item -LiteralPath $seed).Length -ne 32 -or (Get-Item -LiteralPath $public).Length -ne 1952) {
    throw 'Unexpected release key lengths'
}
Write-Output "Back up the private directory offline. Only share $public"
Get-FileHash -Algorithm SHA256 -LiteralPath $public
