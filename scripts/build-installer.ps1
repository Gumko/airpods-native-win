param([string]$Compiler)
$ErrorActionPreference='Stop'
Push-Location (Split-Path $PSScriptRoot -Parent)
try {
    if (!$Compiler) {
        $Compiler = @(
            "$PWD\target\inno\compiler\ISCC.exe",
            "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe",
            "$([Environment]::GetFolderPath('ProgramFilesX86'))\Inno Setup 6\ISCC.exe"
        ) | Where-Object {Test-Path -LiteralPath $_ -PathType Leaf} | Select-Object -First 1
    }
    if (!$Compiler) {throw 'Install Inno Setup 6.7.3 or pass -Compiler with the full path to ISCC.exe.'}
    # GitHub already builds release binaries into target\release. A second
    # target\next tree forces a full LTO rebuild of the same two binaries.
    $targetDir = if ($env:GITHUB_ACTIONS -eq 'true') { 'target' } else { 'target/next' }
    $binDir = Join-Path $PWD "$targetDir\release"
    cargo build --locked --release --target-dir $targetDir -p airpods-app -p airpods-hci-service
    if ($LASTEXITCODE) {throw 'Release build failed.'}
    if ((Get-Content Cargo.toml -Raw) -notmatch '(?m)^version = "(\d+\.\d+\.\d+)"') { throw 'Missing workspace version' }
    & $Compiler "/DAppBuildVersion=$($Matches[1])" "/DAppBinDir=$binDir" (Join-Path $PSScriptRoot 'airpods.iss')
    if ($LASTEXITCODE) {throw 'Installer compilation failed.'}
    Get-FileHash -LiteralPath 'target\installer\AirPods-Setup.exe'
} finally { Pop-Location }
