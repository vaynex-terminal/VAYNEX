param(
    [Parameter(Mandatory)][string]$Installer,
    [Parameter(Mandatory)][ValidateSet('Public', 'Private')][string]$Channel,
    [Parameter(Mandatory)][string]$Version,
    [string]$PreviousBinary
)

$ErrorActionPreference = 'Stop'
$installerPath = (Resolve-Path -LiteralPath $Installer).Path
if ((Split-Path $installerPath -Leaf) -notlike '*-smoke.exe') {
    throw 'Use the isolated installer compiled with /DSMOKE_TEST.'
}
$install = Join-Path ([IO.Path]::GetTempPath()) ("vaynex-release-$Channel-" + [guid]::NewGuid())
$cache = Join-Path $install 'cache'
$candles = Join-Path $cache 'kline_cache'
[IO.Directory]::CreateDirectory($candles) | Out-Null
$fixture = Join-Path $candles 'BinanceLinear_QA-CACHE_M1.bin'
$exe = Join-Path $install 'vaynex.exe'
if ($PreviousBinary) {
    Copy-Item -LiteralPath $PreviousBinary -Destination $exe
    $previousVersion = (Get-Item -LiteralPath $exe).VersionInfo.FileVersion
    if (!$previousVersion -or [version]$previousVersion -ge [version]$Version) {
        throw 'The supplied baseline must be an earlier VAYNEX version.'
    }
} else {
    # Exercise same-path replacement even when an earlier build isn't available.
    [IO.File]::WriteAllText($exe, 'replace this executable')
}
$oldHash = (Get-FileHash -LiteralPath $exe).Hash
$writer = [IO.BinaryWriter]::new([IO.File]::Create($fixture))
try {
    $writer.Write([byte[]][Text.Encoding]::ASCII.GetBytes('VXK1'))
    $writer.Write([double]0)
    $writer.Write([uint32]1)
    $writer.Write([uint64]60000)
    foreach ($price in 100, 100, 100, 100) { $writer.Write([double]$price) }
    $writer.Write([byte]0)
    $writer.Write([double]1)
} finally {
    $writer.Dispose()
}
$original = [IO.File]::ReadAllBytes($fixture)
New-Item -ItemType File -Path (Join-Path $cache 'installer-smoke-request') | Out-Null
$previousProfile = [Environment]::GetEnvironmentVariable('VAYNEX_DATA_PATH', 'Process')
try {
    $env:VAYNEX_DATA_PATH = $cache
    $arguments = @('/SILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/CLOSEAPPLICATIONS',
        '/RELAUNCH', "/DIR=`"$install`"", "/LOG=`"$install\installer.log`"")
    $process = Start-Process -FilePath $installerPath -ArgumentList $arguments -PassThru
    if (!$process.WaitForExit(120000)) { throw "Installer timed out. Inspect $install" }
    if ($process.ExitCode) { throw "Installer exited with $($process.ExitCode). Inspect $install" }
    $result = Join-Path $cache 'installer-smoke-result'
    $deadline = [DateTime]::UtcNow.AddSeconds(25)
    while (!(Test-Path -LiteralPath $result) -and [DateTime]::UtcNow -lt $deadline) {
        Start-Sleep -Milliseconds 200
    }
    if (!(Test-Path -LiteralPath $result)) { throw "Relaunch did not verify the cache. Inspect $install" }
    $receipt = Get-Content -LiteralPath $result
    $updated = [IO.File]::ReadAllBytes($fixture)
    $retained = [BitConverter]::ToString($updated[16..64]) -eq [BitConverter]::ToString($original[16..64])
    if ($receipt[0] -ne $Channel -or $receipt[1] -ne $Version -or $receipt[2] -ine $exe -or
        (Get-FileHash -LiteralPath $exe).Hash -eq $oldHash -or
        $updated.Length -ne 114 -or [BitConverter]::ToUInt32($updated, 12) -ne 2 -or !$retained) {
        throw "Installed app or cache verification failed. Inspect $install"
    }
    [pscustomobject]@{Channel = $Channel; FromVersion = $previousVersion; Version = $Version; Installed = $exe; Cache = $fixture; Relaunched = $true; PreservedBars = 1; NewBars = 1}
} finally {
    [Environment]::SetEnvironmentVariable('VAYNEX_DATA_PATH', $previousProfile, 'Process')
}
