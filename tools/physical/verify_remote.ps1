param(
    [Parameter(Mandatory = $true)]
    [string]$AppName,
    [string]$RemoteHost = 'test-env',
    [string]$RemoteRoot = '',
    [string]$RemoteTargetDirectory = '',
    [string[]]$Phases = @('core'),
    [string]$EvidenceDirectory = '',
    [string]$CheckScript = 'scripts/check-remote.sh',
    [switch]$Kindle,
    [switch]$CheckOnly,
    [ValidateRange(1, 2147483647)]
    [int]$CargoBuildJobs = 12
)

$ErrorActionPreference = 'Stop'
$connectionOptions = @('-o', 'BatchMode=yes', '-o', 'ConnectTimeout=15', '-o', 'ServerAliveInterval=20', '-o', 'ServerAliveCountMax=3')
if ($CheckOnly -and $Kindle) {
    throw 'CheckOnly cannot be combined with Kindle.'
}
if ($AppName -notmatch '^[A-Za-z0-9_-]+$') {
    throw 'AppName must contain only ASCII letters, digits, hyphens, or underscores.'
}
if ([string]::IsNullOrWhiteSpace($RemoteRoot)) {
    $runIdentity = [DateTime]::UtcNow.ToString('yyyyMMddTHHmmssZ') + '-' + [guid]::NewGuid().ToString('N').Substring(0, 8)
    $RemoteRoot = "/root/$AppName-verification-$runIdentity"
}
if ($RemoteRoot -notmatch '^/[A-Za-z0-9_./-]+$' -or $RemoteRoot.Contains('..') -or $RemoteRoot -eq '/') {
    throw 'RemoteRoot must be a simple absolute path without parent traversal.'
}
if ($RemoteTargetDirectory -and ($RemoteTargetDirectory -notmatch '^/[A-Za-z0-9_./-]+$' -or $RemoteTargetDirectory.Contains('..') -or $RemoteTargetDirectory -eq '/')) {
    throw 'RemoteTargetDirectory must be a simple absolute path without parent traversal.'
}
$projectRoot = (Get-Location).Path
$runName = ($RemoteRoot.TrimEnd('/') -split '/')[-1]
if ([string]::IsNullOrWhiteSpace($EvidenceDirectory)) {
    $EvidenceDirectory = Join-Path $projectRoot ("artifacts\verification\remote-runs\$runName")
}
$EvidenceDirectory = [System.IO.Path]::GetFullPath($EvidenceDirectory)
if (Test-Path -LiteralPath $EvidenceDirectory) {
    throw 'The local evidence directory already exists; choose a fresh directory.'
}
$archivePath = Join-Path ([System.IO.Path]::GetTempPath()) ("$AppName-source-" + [guid]::NewGuid().ToString('N') + '.tar.gz')
$remotePrepared = $false
try {
    & tar -czf $archivePath -C $projectRoot --exclude=.git --exclude=target --exclude=dist --exclude=artifacts --exclude=.secrets --exclude=.design-reference --exclude=.remote-staging --exclude=data --exclude=demo-data --exclude=__pycache__ --exclude='*.pyc' .
    if ($LASTEXITCODE -ne 0) { throw 'Source archive creation failed.' }
    & ssh @connectionOptions $RemoteHost "test ! -e '$RemoteRoot' && mkdir -m 700 -p '$RemoteRoot/app'"
    if ($LASTEXITCODE -ne 0) { throw 'The remote environment is unavailable or RemoteRoot already exists.' }
    $remotePrepared = $true
    & scp @connectionOptions $archivePath "${RemoteHost}:$RemoteRoot/source.tar.gz"
    if ($LASTEXITCODE -ne 0) { throw 'Source transfer failed.' }
    & ssh @connectionOptions $RemoteHost "tar -xzf '$RemoteRoot/source.tar.gz' -C '$RemoteRoot/app'"
    if ($LASTEXITCODE -ne 0) { throw 'Remote source extraction failed.' }
    $kindleFlag = if ($Kindle) { '1' } else { '0' }
    $checkFlag = if ($CheckOnly) { '1' } else { '0' }
    $phaseList = ($Phases | Select-Object -Unique) -join ','
    $targetAssignment = if ($RemoteTargetDirectory) { "CARGO_TARGET_DIR='$RemoteTargetDirectory' " } else { '' }
    & ssh @connectionOptions $RemoteHost "CARGO_BUILD_JOBS=$CargoBuildJobs ${targetAssignment}sh '$RemoteRoot/app/$CheckScript' '$RemoteRoot' '$kindleFlag' '$checkFlag' '$phaseList'"
    $verificationExit = $LASTEXITCODE
    New-Item -ItemType Directory -Force -Path $EvidenceDirectory | Out-Null
    & scp @connectionOptions -r "${RemoteHost}:$RemoteRoot/evidence" $EvidenceDirectory
    if ($LASTEXITCODE -ne 0) { throw 'Remote evidence retrieval failed; preserve the remote workspace for diagnosis.' }
    if ($verificationExit -ne 0) { throw "Remote verification failed; inspect $EvidenceDirectory and $RemoteRoot." }
    Write-Output "Remote verification evidence: $EvidenceDirectory"
} finally {
    if (Test-Path -LiteralPath $archivePath) { Remove-Item -LiteralPath $archivePath -Force }
    if ($remotePrepared) { Write-Output "Preserved remote workspace: $RemoteRoot" }
}
