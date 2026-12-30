$ErrorActionPreference = 'Stop'
$projectRoot = [System.IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$rustupHome = Join-Path $projectRoot '.rustup'
$cargoHome = Join-Path $projectRoot '.cargo'
$toolchainBin = Join-Path $rustupHome 'toolchains\stable-x86_64-pc-windows-msvc\bin'
$vsDevCmd = 'C:\Program Files\Microsoft Visual Studio\2022\Community\Common7\Tools\VsDevCmd.bat'
if (-not (Test-Path -LiteralPath (Join-Path $toolchainBin 'cargo.exe'))) { throw 'The isolated Rust toolchain is not installed in this folder.' }
if (-not (Test-Path -LiteralPath $vsDevCmd)) { throw 'Visual Studio C++ Build Tools were not found.' }
$env:RUSTUP_HOME = $rustupHome
$env:CARGO_HOME = $cargoHome
$env:PATH = "$toolchainBin;$env:PATH"
$signingKey = Join-Path $projectRoot '.local-secrets\updater.key'
if (Test-Path -LiteralPath $signingKey) {
    $env:TAURI_SIGNING_PRIVATE_KEY = $signingKey
    $keyPassword = Join-Path $projectRoot '.local-secrets\updater.key.password'
    $env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD = if (Test-Path -LiteralPath $keyPassword) { (Get-Content -Raw -LiteralPath $keyPassword).TrimEnd() } else { '' }
}
$command = '"' + $vsDevCmd + '" -arch=x64 -host_arch=x64 && npm run build'
& $env:ComSpec /d /s /c $command
exit $LASTEXITCODE
