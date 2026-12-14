<#
  VAYNEX release: builds both installers and, with -Publish, puts the public one on GitHub.

    .\scripts\release.ps1                  # build + check, nothing uploaded
    .\scripts\release.ps1 -Publish -NotesFile notes.md

  - Private installer (chart history packed in): target\installer\VAYNEX-Setup-<v>-private.exe
    Its SHA-256 sidecar enables the local private updater in the installer folder beside VAYNEX.
    For your own PCs only; never uploaded (Yahoo / Dukascopy data may not be handed on).
  - Public installer (history downloaded on the user's PC): target\installer\VAYNEX-Setup-<v>.exe
    plus VAYNEX-Setup-<v>.exe.sha256, which VAYNEX's updater checks before installing.
  - -Publish runs `gh release create v<version>` on vaynex-terminal/VAYNEX with both files.
    It needs the GitHub CLI logged in by you (`gh auth login`); this script never handles tokens.
#>
param(
    [switch]$Publish,
    [string]$NotesFile = "",
    [string]$Repo = "vaynex-terminal/VAYNEX",
    [string]$PreviousPublicBinary,
    [string]$PreviousPrivateBinary
)
$ErrorActionPreference = "Stop"
Set-Location (Join-Path $PSScriptRoot "..")

$version = (Select-String -Path Cargo.toml -Pattern '^version = "([^"]+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
$iss = Get-Content scripts\installer\vaynex.iss -Raw
if ($iss -notmatch "#define AppVersion `"$([regex]::Escape($version))`"") {
    throw "scripts\installer\vaynex.iss AppVersion is not ${version}: bump both first"
}
$env:RUSTUP_HOME = "D:\VAYNEX_Terminal\toolchain\rustup"
$env:CARGO_HOME = "D:\VAYNEX_Terminal\toolchain\cargo"
$env:PATH = "D:\VAYNEX_Terminal\toolchain\cargo\bin;$env:PATH"
$iscc = "C:\Users\USER\AppData\Local\Programs\Inno Setup 6\ISCC.exe"

Write-Host "== VAYNEX ${version}: tests"
cargo test --release --offline --workspace --features private
if ($LASTEXITCODE -ne 0) { throw "tests failed" }

Write-Host "== private build (history packed)"
cargo build --release --offline --features private
if ($LASTEXITCODE -ne 0) { throw "private build failed" }
& $iscc /Q scripts\installer\vaynex.iss
if ($LASTEXITCODE -ne 0) { throw "private installer failed" }

Write-Host "== public build (history downloaded)"
$env:CARGO_TARGET_DIR = (Join-Path (Get-Location) "target-public")
cargo build --release --offline
$code = $LASTEXITCODE
Remove-Item Env:CARGO_TARGET_DIR
if ($code -ne 0) { throw "public build failed" }
& $iscc /Q /DPUBLIC scripts\installer\vaynex.iss
if ($LASTEXITCODE -ne 0) { throw "public installer failed" }

$setup = "target\installer\VAYNEX-Setup-$version.exe"
$privateSetup = "target\installer\VAYNEX-Setup-$version-private.exe"
foreach ($channel in 'Private', 'Public') {
    $defines = @('/DSMOKE_TEST')
    $previous = $PreviousPrivateBinary
    $name = "VAYNEX-Setup-$version-private-smoke.exe"
    if ($channel -eq 'Public') {
        $defines += '/DPUBLIC'
        $previous = $PreviousPublicBinary
        $name = "VAYNEX-Setup-$version-smoke.exe"
    }
    & $iscc /Q @defines scripts\installer\vaynex.iss
    if ($LASTEXITCODE -ne 0) { throw "$channel test installer failed to build" }
    & .\scripts\installer\smoke.ps1 -Installer "target\installer\$name" -Channel $channel -Version $version -PreviousBinary $previous
}
foreach ($artifact in @($setup, $privateSetup)) {
    $hash = (Get-FileHash -LiteralPath $artifact -Algorithm SHA256).Hash.ToLowerInvariant()
    $name = Split-Path -Leaf $artifact
    Set-Content -LiteralPath "$artifact.sha256" -Value "$hash  $name" -Encoding ascii -NoNewline
}
Write-Host "== built"
Get-ChildItem target\installer\VAYNEX-Setup-$version* | Format-Table Name, Length, LastWriteTime

if ($Publish) {
    if (-not (Get-Command gh -ErrorAction SilentlyContinue)) { throw "GitHub CLI (gh) is not installed" }
    gh auth status
    if ($LASTEXITCODE -ne 0) { throw "log in first: gh auth login" }
    $notes = if ($NotesFile) { @("--notes-file", $NotesFile) } else { @("--generate-notes") }
    gh release create "v$version" $setup "$setup.sha256" --repo $Repo --title "VAYNEX $version" @notes
    if ($LASTEXITCODE -ne 0) { throw "gh release create failed" }
    Write-Host "== published v$version on $Repo"
}
