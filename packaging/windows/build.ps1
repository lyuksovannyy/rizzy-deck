# Builds the program, its camera component and the installer. Run it in PowerShell on Windows:
#
#   packaging\windows\build.ps1
#
# Needs Rust with the MSVC tools, LLVM (libclang), Python 3.8 or later for the notices of others, and Inno
# Setup 6.3 or later for the installer:
#
#   winget install Rustlang.Rustup LLVM.LLVM Python.Python.3.13 JRSoftware.InnoSetup
#
# -SkipInstaller only builds and checks the files. -Debug makes a debug build. scripts\setup.ps1 installs
# all of this and then runs this script.
#
# Without [Parameter()] or [CmdletBinding()], which would bring a -Debug of their own.
param([switch]$SkipInstaller, [switch]$Debug)
$ErrorActionPreference = "Stop"

$root = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
if (-not $env:CARGO_TARGET_DIR) {
    $env:CARGO_TARGET_DIR = Join-Path $env:LOCALAPPDATA "rizzy-deck\build"
}
$arm = ($env:PROCESSOR_ARCHITECTURE -eq "ARM64") -or ($env:PROCESSOR_ARCHITEW6432 -eq "ARM64")
if (-not $env:LIBCLANG_PATH) {
    $llvm = Join-Path $env:ProgramFiles "LLVM\bin"
    if (-not (Test-Path (Join-Path $llvm "libclang.dll"))) {
        throw "libclang.dll was not found. Install LLVM (winget install LLVM.LLVM), or set LIBCLANG_PATH to its folder."
    }
    $env:LIBCLANG_PATH = $llvm
}
# On ARM the crate "ring" compiles its C code with a program called clang, and the installer of LLVM does
# not add it to the PATH.
if ($arm -and -not (Get-Command clang -CommandType Application -ErrorAction SilentlyContinue)) {
    if (-not (Test-Path (Join-Path $env:LIBCLANG_PATH "clang.exe"))) {
        throw "clang.exe was not found, which a build on ARM needs. Install LLVM (winget install LLVM.LLVM)."
    }
    $env:Path += ";$env:LIBCLANG_PATH"
}
# Better known before the long build than after it. The "python" that Windows has by itself only opens the
# Store, so the version is asked for.
$python = $null
foreach ($found in Get-Command py, python, python3 -CommandType Application -All -ErrorAction SilentlyContinue) {
    if ($python) { break }
    # Windows PowerShell makes an error of what a program writes to stderr, and that would stop here.
    $ErrorActionPreference = "Continue"
    $answer = & $found.Source -c "import sys; print(sys.version_info >= (3, 8))" 2>$null
    $ErrorActionPreference = "Stop"
    if ("$answer".Trim() -eq "True") { $python = $found.Source }
}
if (-not $python) {
    throw "Python 3.8 or later was not found. It collects the notices of others. Install it (winget install Python.Python.3.13)."
}
# Without this the program needs the Visual C++ runtime, which a new Windows does not have, and
# neither does the camera service that loads the component.
$env:RUSTFLAGS = "$env:RUSTFLAGS -C target-feature=+crt-static".Trim()

function Invoke-Cargo {
    & cargo @args
    if ($LASTEXITCODE -ne 0) { throw "cargo $args failed" }
}
Push-Location $root
try {
    $options = @("build", "--locked")
    if (-not $Debug) { $options += "--release" }
    Invoke-Cargo @options -p rizzy-deck
    Invoke-Cargo @options -p deck-vcam --features camera-source --example rizzy_deck_camera_source
} finally {
    Pop-Location
}

$folder = if ($Debug) { "debug" } else { "release" }
$release = Join-Path $env:CARGO_TARGET_DIR $folder
$program = Join-Path $release "rizzy-deck.exe"
$camera = Join-Path $release "examples\rizzy_deck_camera_source.dll"
foreach ($file in $program, $camera) {
    if (-not (Test-Path $file)) { throw "$file was not built" }
}

# The names of imported libraries are the only ones stored as single bytes: those that the program
# loads itself are UTF-16. With an import of Media Foundation it would not start on Windows N.
$text = [Text.Encoding]::GetEncoding(28591).GetString([IO.File]::ReadAllBytes($program))
$imported = [regex]::Matches($text, "(?i)\0(mf|mfplat|mfreadwrite|mfsensorgroup)\.dll\0")
if ($imported.Count -gt 0) {
    $names = ($imported | ForEach-Object { $_.Value.Trim([char]0) } | Sort-Object -Unique) -join ", "
    throw "rizzy-deck.exe imports $names, so it does not start on the N editions of Windows"
}
# The notices of others, for the installer, the zip file and setup.ps1.
$licenses = Join-Path $release "licenses"
& $python (Join-Path $root "scripts\make-notices.py") $licenses
if ($LASTEXITCODE -ne 0) { throw "the notices of others were not collected" }
Write-Host "Built $program"
Write-Host "Built $camera"
if ($SkipInstaller) { return }

$iscc = Get-Command iscc -ErrorAction SilentlyContinue | ForEach-Object Source
if (-not $iscc) {
    $iscc = ${env:ProgramFiles(x86)}, $env:ProgramFiles, (Join-Path $env:LOCALAPPDATA "Programs") |
        ForEach-Object { Get-ChildItem (Join-Path $_ "Inno Setup *\ISCC.exe") -ErrorAction SilentlyContinue } |
        Select-Object -Last 1 -ExpandProperty FullName
}
if (-not $iscc) {
    throw "Inno Setup was not found. Install it with: winget install JRSoftware.InnoSetup"
}
$version = [regex]::Match((Get-Content (Join-Path $root "Cargo.toml") -Raw), '(?m)^version = "([^"]+)"').Groups[1].Value
$options = "/DVersion=$version", "/DProgram=$program", "/DCamera=$camera", "/DLicenses=$licenses", "/O$release"
if ($arm) { $options += "/DArm64" }
& $iscc @options (Join-Path $PSScriptRoot "rizzy-deck.iss")
if ($LASTEXITCODE -ne 0) { throw "Inno Setup failed" }
