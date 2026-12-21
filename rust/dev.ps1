# Compila/testa o workspace com o CMake e o LLVM do Visual Studio Build Tools no PATH
# (o BoringSSL do wreq precisa dos dois). Uso: .\dev.ps1 build --release -p ventude-explorer
$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
$vs = if (Test-Path $vswhere) { & $vswhere -products * -latest -property installationPath } else { $null }
if ($vs) {
    $cmake = Join-Path $vs "Common7\IDE\CommonExtensions\Microsoft\CMake\CMake\bin"
    $llvm = Join-Path $vs "VC\Tools\Llvm\x64\bin"
    if (Test-Path $cmake) { $env:PATH = "$cmake;$env:PATH" }
    if (Test-Path $llvm) { $env:PATH = "$llvm;$env:PATH"; if (-not $env:LIBCLANG_PATH) { $env:LIBCLANG_PATH = $llvm } }
}
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
Push-Location $PSScriptRoot
try { cargo @args } finally { Pop-Location }
exit $LASTEXITCODE
