# Sets up Rizzy Deck on Windows: installs what it needs, builds it and installs it for you.
# Not run on Windows yet. On Linux and macOS, use scripts/setup.sh.
#
#   powershell -ExecutionPolicy Bypass -File scripts\setup.ps1
#
# Steps. With any of these, only the named ones are done; without one, all are:
#   -Deps        the tools that the build needs, with winget
#   -Build       build the program
#   -Install     install the built program, for your user only
#   -Optional    offer the optional steps one by one: ffmpeg, tesseract, virtual cable, camera
#
# Options:
#   -Installer   build the installer (Inno Setup) and run it, in place of copying the program. It
#                installs for all users, needs an administrator, and registers the virtual camera of
#                Windows 11.
#   -Yes         ask nothing and take the answer in capitals: [Y/n] is yes, [y/N] is no. So drivers
#                are never set up this way. Windows still asks for an administrator where one is needed.
#   -DryRun      ask nothing and print every command instead of running it
#   -Debug       a debug build: built faster, runs slower
#   -Binary FILE install this ready rizzy-deck.exe and build nothing, so no tools and no Rust are installed
#   -Uninstall   remove what -Install put in place; your settings and content stay
#   -Help        this text
#
# Every command is shown before it runs. Do not run this as an administrator: the installers of the
# tools ask for one themselves. Running the script again does only what is still missing.
#
# Environment: CARGO_TARGET_DIR is where the build goes (%LOCALAPPDATA%\rizzy-deck\build).

# For Windows PowerShell 5.1: only ASCII in this file. Without [Parameter()] or [CmdletBinding()], which
# would bring a -Debug of their own. Without them, unknown options end up in $args.
param(
    [switch]$Deps, [switch]$Build, [switch]$Install, [switch]$Optional,
    [switch]$Installer, [switch]$Yes, [switch]$DryRun, [switch]$Debug, [switch]$Uninstall, [switch]$Help,
    [string]$Binary
)
$ErrorActionPreference = "Stop"

if ($Help) {
    foreach ($line in Get-Content $PSCommandPath) {
        if (-not $line.StartsWith("#")) { break }
        Write-Host ($line -replace '^# ?', '')
    }
    exit 0
}
if ($args.Count -gt 0) {
    Write-Host "error: unknown option $($args -join ' '); see -Help"
    exit 2
}
if ($env:OS -ne "Windows_NT") {
    Write-Host "error: this script is for Windows; on Linux and macOS, run scripts/setup.sh"
    exit 1
}
if ($Uninstall -and ($Deps -or $Build -or $Install -or $Optional -or $Installer)) {
    Write-Host "error: -Uninstall goes alone"
    exit 2
}
if ($PSBoundParameters.ContainsKey("Binary")) {
    if ($Build -or $Debug -or $Installer -or $Uninstall) {
        Write-Host "error: -Binary goes without -Build, -Debug, -Installer and -Uninstall"
        exit 2
    }
    # A word without a name in front of it ends up here, too.
    if (-not $Binary -or -not (Test-Path -LiteralPath $Binary -PathType Leaf)) {
        Write-Host "error: there is no file ""$Binary""; see -Help"
        exit 2
    }
    if ([IO.Path]::GetExtension($Binary) -ne ".exe") {
        Write-Host "error: $Binary is not an .exe file"
        exit 2
    }
    $Binary = (Resolve-Path -LiteralPath $Binary).ProviderPath
}
if (-not ($Deps -or $Build -or $Install -or $Optional)) {
    $Deps = $Install = $Optional = $true
    $Build = -not $Binary
}

$root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$self = "powershell -ExecutionPolicy Bypass -File scripts\setup.ps1"
$programFiles86 = ${env:ProgramFiles(x86)}
if (-not $programFiles86) { $programFiles86 = $env:ProgramFiles }
$windowsBuild = [Environment]::OSVersion.Version.Build
$isArm = ($env:PROCESSOR_ARCHITECTURE -eq "ARM64") -or ($env:PROCESSOR_ARCHITEW6432 -eq "ARM64")
$channel = [regex]::Match((Get-Content (Join-Path $root "rust-toolchain.toml") -Raw), '(?m)^channel\s*=\s*"([^"]+)"').Groups[1].Value
$kind = if ($Debug) { "debug" } else { "release" }

$target = $env:CARGO_TARGET_DIR
if (-not $target) { $target = Join-Path $env:LOCALAPPDATA "rizzy-deck\build" }
if (-not [IO.Path]::IsPathRooted($target)) { $target = Join-Path $root $target }
$built = Join-Path $target $kind

# Where -Install puts things.
$folder = Join-Path $env:LOCALAPPDATA "Programs\rizzy-deck"
$program = Join-Path $folder "rizzy-deck.exe"
$shortcut = Join-Path ([Environment]::GetFolderPath("Programs")) "Rizzy Deck.lnk"
# Where Windows remembers the one of the installer; the name is AppId of rizzy-deck.iss.
$installerKey = "HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{6E1B8C52-0C0B-4C0E-9A3B-5E0B7C0D3F41}_is1"

$script:step = "the start"
$script:skipped = @()
$script:notes = @()
$script:undo = @()

# ---------------------------------------------------------------- talking and running

function Say($text) { Write-Host $text }
function Write-Title($text) { Write-Host ""; Write-Host "== $text" }

function Format-Command($command, $arguments) {
    $words = @($command) + @($arguments) | ForEach-Object {
        if ("$_" -match '[\s;&|()]') { "`"$_`"" } else { "$_" }
    }
    $words -join " "
}

# Runs a program and leaves its exit code in $script:code. It must not be a result: PowerShell would then
# hold back what the program prints, and a question of winget would not be seen.
function Invoke-Shown($command, $arguments) {
    Say "  > $(Format-Command $command $arguments)"
    $script:code = 0
    if ($DryRun) { return }
    & $command @arguments
    $script:code = $LASTEXITCODE
}

function Invoke-Checked($command, $arguments) {
    Invoke-Shown $command $arguments
    if ($script:code -ne 0) { throw "This command ended with $($script:code): $(Format-Command $command $arguments)" }
}

# Asks a question. $default is the answer to just Enter.
function Read-Answer($question, [bool]$default) {
    $hint = if ($default) { "[Y/n]" } else { "[y/N]" }
    if ($DryRun) {
        Say "  ? $question $hint (dry run: goes on as if yes)"
        return $true
    }
    if ($Yes) {
        $taken = if ($default) { "yes" } else { "no" }
        Say "  ? $question $hint (-Yes: $taken)"
        return $default
    }
    $answer = Read-Host "  ? $question $hint"
    if (-not $answer) { return $default }
    return $answer -match '^\s*y'
}

function Get-RestOfSteps {
    $flags = ""
    if ($Deps) { $flags += " -Deps" }
    if ($Build) { $flags += " -Build" }
    if ($Install) { $flags += " -Install" }
    if ($Optional) { $flags += " -Optional" }
    if ($Installer) { $flags += " -Installer" }
    if ($Debug) { $flags += " -Debug" }
    if ($Binary) { $flags += " -Binary ""$Binary""" }
    "$self$flags"
}

function Write-Lists {
    if ($script:skipped) { Say ""; Say "Skipped:"; $script:skipped | ForEach-Object { Say "  - $_" } }
    if ($script:notes) { Say ""; Say "Good to know:"; $script:notes | ForEach-Object { Say "  - $_" } }
    if ($script:undo) { Say ""; Say "To undo the optional steps:"; $script:undo | ForEach-Object { Say "  - $_" } }
}

# ---------------------------------------------------------------- finding things

function Get-ProgramPath($name) {
    Get-Command $name -CommandType Application -ErrorAction SilentlyContinue |
        Select-Object -First 1 -ExpandProperty Source
}

# A program that was just installed is in the PATH of new windows, but not of this one.
function Update-Path {
    $known = $env:Path -split ";"
    $cargo = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE ".cargo" }
    $new = @(Join-Path $cargo "bin")
    foreach ($scope in "Machine", "User") {
        $new += [Environment]::GetEnvironmentVariable("Path", $scope) -split ";"
    }
    foreach ($entry in $new) {
        if ($entry -and ($known -notcontains $entry)) {
            $env:Path += ";$entry"
            $known += $entry
        }
    }
}

function Find-VisualStudio($arguments) {
    $vswhere = Join-Path $programFiles86 "Microsoft Visual Studio\Installer\vswhere.exe"
    if (Test-Path $vswhere) { & $vswhere @arguments -latest -property installationPath }
}

function Test-CppTools {
    $component = if ($isArm) { "Microsoft.VisualStudio.Component.VC.Tools.ARM64" } else { "Microsoft.VisualStudio.Component.VC.Tools.x86.x64" }
    [bool](Find-VisualStudio @("-products", "*", "-requires", $component))
}

# The shader compiler of the Windows SDK, which GPUI needs for a release build.
function Test-WindowsSdk {
    [bool](Get-ChildItem (Join-Path $programFiles86 "Windows Kits\10\bin\*\x64\fxc.exe") -ErrorAction SilentlyContinue)
}

function Test-Libclang {
    $places = @(Join-Path $env:ProgramFiles "LLVM\bin")
    # As build.ps1 has it: the variable goes first, and then nothing else is tried.
    if ($env:LIBCLANG_PATH) { $places = @($env:LIBCLANG_PATH) }
    $found = @($places | Where-Object { Test-Path (Join-Path $_ "libclang.dll") })
    if (-not $found) { return $false }
    # On ARM the build also runs clang itself; see build.ps1.
    (-not $isArm) -or [bool](Get-ProgramPath "clang") -or (Test-Path (Join-Path $found[0] "clang.exe"))
}

# As build.ps1 has it. The "python" that Windows has by itself only opens the Store.
function Test-Python {
    foreach ($found in Get-Command py, python, python3 -CommandType Application -All -ErrorAction SilentlyContinue) {
        $before = $ErrorActionPreference
        $ErrorActionPreference = "Continue"
        $answer = & $found.Source -c "import sys; print(sys.version_info >= (3, 8))" 2>$null
        $ErrorActionPreference = $before
        if ("$answer".Trim() -eq "True") { return $true }
    }
    $false
}

function Find-InnoSetup {
    if (Get-ProgramPath "iscc") { return $true }
    $places = $programFiles86, $env:ProgramFiles, (Join-Path $env:LOCALAPPDATA "Programs")
    [bool]($places | ForEach-Object { Get-ChildItem (Join-Path $_ "Inno Setup *\ISCC.exe") -ErrorAction SilentlyContinue })
}

# rizzy-deck.iss needs 6.3. The version is taken from the list of installed programs; one that is not in
# there, such as a portable one, is believed to be new enough.
function Test-InnoSetup {
    if (-not (Find-InnoSetup)) { return $false }
    $versions = @()
    foreach ($place in "HKLM:\Software", "HKLM:\Software\WOW6432Node", "HKCU:\Software") {
        Get-ItemProperty "$place\Microsoft\Windows\CurrentVersion\Uninstall\Inno Setup *_is1" -ErrorAction SilentlyContinue |
            ForEach-Object {
                $number = [regex]::Match("$($_.DisplayVersion)", '^\d+\.\d+')
                if ($number.Success) { $versions += [version]$number.Value }
            }
    }
    ($versions.Count -eq 0) -or [bool]($versions | Where-Object { $_ -ge [version]"6.3" })
}

function Test-Toolchain {
    if (-not (Get-ProgramPath "rustup")) { return $false }
    [bool](& rustup toolchain list | Where-Object { $_ -like "$channel-*-msvc*" })
}

# The project is built with Microsoft's tools; the GNU ones cannot link it. With the GNU ones as rustup's
# default, the build would take them even if the others are installed, too.
# "rustup show" would tell, but older versions install the toolchain on the way.
function Assert-MsvcHost {
    $rustupHome = if ($env:RUSTUP_HOME) { $env:RUSTUP_HOME } else { Join-Path $env:USERPROFILE ".rustup" }
    $settings = Join-Path $rustupHome "settings.toml"
    if ((Test-Path $settings) -and (Select-String -Quiet -Path $settings -Pattern 'default_host_triple.*-gnu')) {
        $machine = if ($isArm) { "aarch64" } else { "x86_64" }
        throw "Your rustup makes programs for the GNU tools, and this project needs those of Microsoft. Change it with: rustup set default-host $machine-pc-windows-msvc"
    }
}

# ---------------------------------------------------------------- the tools of the build

$tools = @(
    @{
        Name = "Rustup, which brings Rust"; Id = "Rustlang.Rustup"; Admin = $false
        Test = { [bool](Get-ProgramPath "rustup") }
    },
    @{
        Name = "Visual Studio Build Tools with C++ and the Windows SDK (several GB)"
        Id = "Microsoft.VisualStudio.2022.BuildTools"; Admin = $true
        Test = { (Test-CppTools) -and (Test-WindowsSdk) }
    },
    @{
        Name = "LLVM, for libclang"; Id = "LLVM.LLVM"; Admin = $true
        Test = { Test-Libclang }
    },
    @{
        Name = "Python, which collects the notices of others"; Id = "Python.Python.3.13"; Admin = $false
        More = @("--scope", "user")
        Test = { Test-Python }
    }
)
if ($Installer) {
    # For this user only, unless there is an old one to update, which can be for all users.
    $oldInno = Find-InnoSetup
    $tools += @{
        Name = "Inno Setup 6.3 or later, which makes the installer"; Id = "JRSoftware.InnoSetup"; Admin = $oldInno
        More = if ($oldInno) { @() } else { @("--scope", "user") }
        Test = { Test-InnoSetup }
    }
}

function Install-WithWinget($id, $more) {
    if (-not $DryRun -and -not (Get-ProgramPath "winget")) {
        throw "winget is missing. Install ""App Installer"" from the Microsoft Store (https://aka.ms/getwinget), or install $id yourself."
    }
    $arguments = @("install", "--id", $id, "--exact", "--source", "winget") + @($more | Where-Object { $_ })
    if ($Yes) { $arguments += "--accept-package-agreements", "--accept-source-agreements" }
    # Installers also end with other codes than 0 when all went well, such as for "restart later". So the
    # callers look for the program instead, and only show the code.
    Invoke-Shown "winget" $arguments
    if (-not $DryRun) { Update-Path }
    if ($script:code -ne 0) { Say "  winget ended with code $($script:code)." }
}

function Invoke-Deps($missing) {
    $script:step = "installing what the build needs"
    Write-Title "Tools and Rust"
    foreach ($tool in $missing) {
        $why = if ($tool.Admin) { " Its installer asks for an administrator, because it installs for all users." } else { "" }
        if (-not (Read-Answer "Install $($tool.Name)?$why" $true)) { throw "The build needs $($tool.Name)." }
        $more = @($tool.More | Where-Object { $_ })
        if ($tool.Id -like "*BuildTools") {
            if (Find-VisualStudio @("-products", "Microsoft.VisualStudio.Product.BuildTools")) {
                throw "The Build Tools are installed, but without C++ or the Windows SDK. Open ""Visual Studio Installer"" from the Start menu, choose Modify, and tick ""Desktop development with C++""."
            }
            $workload = "--wait --passive --norestart --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
            if ($isArm) { $workload += " --add Microsoft.VisualStudio.Component.VC.Tools.ARM64" }
            $more = "--override", $workload
        }
        Install-WithWinget $tool.Id $more
        if (-not $DryRun -and -not (& $tool.Test)) {
            throw "$($tool.Name) is still not found. If its installer asked for a restart, restart first."
        }
    }
    if (-not $missing) { Say "  Nothing to install; the tools are there." }

    Assert-MsvcHost
    if (Test-Toolchain) {
        Say "  Nothing to install; Rust $channel is there."
    } else {
        Invoke-Checked "rustup" @("toolchain", "install", $channel, "--profile", "minimal", "-c", "rustfmt", "-c", "clippy")
    }
    $script:Deps = $false
}

# ---------------------------------------------------------------- building and installing

function Invoke-Build {
    $script:step = "building"
    Write-Title "Build"
    if (-not $DryRun) {
        Update-Path
        if (-not (Get-ProgramPath "cargo")) { throw "cargo is missing. $self -Deps installs it." }
        Assert-MsvcHost
        if (-not (Test-CppTools)) { throw "The C++ tools of Microsoft are missing. $self -Deps installs them." }
    }
    $env:CARGO_TARGET_DIR = $target
    # In a PowerShell of its own, because it changes RUSTFLAGS.
    $arguments = @("-NoProfile", "-ExecutionPolicy", "Bypass", "-File", (Join-Path $root "packaging\windows\build.ps1"))
    if (-not $Installer) { $arguments += "-SkipInstaller" }
    if ($Debug) { $arguments += "-Debug" }
    Invoke-Checked "powershell" $arguments
    $script:Build = $false
}

# Asks the running program to quit, because Windows does not replace the file of a running one.
function Stop-RizzyDeck($path) {
    if ($DryRun) { return }
    $running = Get-Process "rizzy-deck" -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $path }
    if (-not $running) { return }
    Say "  Rizzy Deck is running and has to quit first."
    Say "  > $(Format-Command $path @('quit'))"
    Start-Process $path -ArgumentList "quit" -Wait
    $running | Wait-Process -Timeout 15 -ErrorAction SilentlyContinue
    if ($running | Where-Object { -not $_.HasExited }) { throw "Rizzy Deck still runs. Quit it from its tray icon." }
}

# A ready program can be for another processor or a newer Windows. Better known before it takes the place of
# one that works. A program with a window does not make PowerShell wait, hence Start-Process.
function Test-Binary {
    if ($DryRun) { return }
    $code = "none"
    try {
        $process = Start-Process $Binary -ArgumentList "--version" -Wait -PassThru -WindowStyle Hidden
        $code = $process.ExitCode
    } catch {
        Say "  $($_.Exception.Message)"
    }
    if ($code -eq 0) { Say "  The program starts here."; return }
    Say "  This program does not start on this system (exit code $code): $Binary"
    if (-not (Read-Answer "Install it anyway?" $false)) {
        throw "The program does not start on this system, so it was not installed."
    }
    $script:notes += "The installed program does not start on this system; see above."
}

# Whether it had to be copied.
function Copy-Changed($from, $to) {
    if (-not $DryRun -and (Test-Path $to) -and (Get-FileHash -LiteralPath $from).Hash -eq (Get-FileHash $to).Hash) { return $false }
    Say "  > Copy-Item ""$from"" ""$to"""
    if (-not $DryRun) { Copy-Item -LiteralPath $from -Destination $to -Force }
    return $true
}

# Runs an installer or uninstaller of Inno Setup. With -Yes it only shows its progress.
function Start-Setup($path) {
    $options = @{}
    $shown = ""
    if ($Yes) {
        $options.ArgumentList = "/SILENT /NORESTART"
        $shown = " -ArgumentList ""/SILENT /NORESTART"""
    }
    Say "  > Start-Process ""$path""$shown -Wait"
    if (-not $DryRun) { Start-Process $path -Wait -PassThru @options }
}

function Invoke-InstallerProgram {
    # Without a build there is no name yet.
    $setup = Get-ChildItem (Join-Path $built "rizzy-deck-*-setup.exe") -ErrorAction SilentlyContinue |
        Sort-Object LastWriteTime | Select-Object -Last 1 -ExpandProperty FullName
    if (-not $setup) {
        if (-not $DryRun) { throw "There is no installer in $built. $self -Build -Installer makes it." }
        $setup = Join-Path $built "rizzy-deck-<version>-setup.exe"
    }
    Say "  It installs to $env:ProgramFiles and registers the camera, for which it needs an administrator."
    Say "  It is not signed, so Windows warns about it."
    if (-not (Read-Answer "Run the installer now?" $true)) { throw "The installer is at $setup" }
    $process = Start-Setup $setup
    if ($DryRun) { return }
    if ($process.ExitCode -ne 0) { throw "The installer ended with code $($process.ExitCode)." }
}

# The notices of others for the program at $from: file, name in the folder "licenses". build.ps1 puts them beside
# the program, and the zip file has them there, too.
function Get-Notices($from) {
    $beside = Join-Path (Split-Path -Parent $from) "licenses"
    if (Test-Path -LiteralPath (Join-Path $beside "third-party.txt")) {
        Get-ChildItem -LiteralPath $beside -File | ForEach-Object { , @($_.FullName, $_.Name) }
        return
    }
    # Of a program that was copied by hand. Those of an older one would be wrong. What this project has of its own
    # can still come along.
    foreach ($name in "third-party.txt", "rust-standard-library.html") {
        $old = Join-Path $folder "licenses\$name"
        if (Test-Path -LiteralPath $old) {
            Say "  > Remove-Item ""$old"""
            if (-not $DryRun) { Remove-Item -LiteralPath $old -Force }
        }
    }
    foreach ($line in Get-Content (Join-Path $root "packaging\licenses\files.txt")) {
        $name, $file = -split ($line -replace '#.*', '')
        if ($name) { , @((Join-Path $root ($file -replace '/', '\')), $name) }
    }
    if (-not $DryRun) {
        $script:notes += "The notices about the software in the program are not in $beside. Without them, do not pass the program on to others."
    }
}

# Only what this script put there. The folder goes if nothing else is in it.
function Remove-UserCopy {
    Stop-RizzyDeck $program
    $notices = Get-ChildItem (Join-Path $folder "licenses\*") -Include "*.txt", "*.html" -ErrorAction SilentlyContinue
    $files = @($program) + @($notices | ForEach-Object { $_.FullName }) + @($shortcut)
    foreach ($file in $files) {
        Say "  > Remove-Item ""$file"""
        if (-not $DryRun -and (Test-Path $file)) { Remove-Item $file -Force }
    }
    Remove-OpenWith
    foreach ($empty in (Join-Path $folder "licenses"), $folder) {
        if (-not $DryRun -and (Test-Path $empty) -and -not (Get-ChildItem $empty -Force)) { Remove-Item $empty }
    }
}

# What packaging\windows\associations.iss has for all users, for this one: Rizzy Deck is listed under "Open with"
# and becomes the default for nothing. The same extensions, which a test compares.
$extensions = @(
    "png", "apng", "jpg", "jpeg", "jpe", "jfif", "webp", "gif", "bmp", "dib", "tiff", "tif", "svg", "heic",
    "heif", "avif", "jxl", "mp4", "m4v", "3gp", "mov", "qt", "mkv", "webm", "avi", "ts", "m2ts", "mts",
    "mpg", "mpeg", "vob", "ogv", "wmv", "flv", "mp3", "wav", "flac", "ogg", "oga", "opus", "m4a", "m4b",
    "aac", "aiff", "aif", "wma"
)
$progId = "RizzyDeck.Media"
$classes = "HKCU:\Software\Classes"
$ownKey = "HKCU:\Software\rizzy-deck"
$registered = "HKCU:\Software\RegisteredApplications"

# Writes a value unless it is there. The name "" is the value of the key itself.
function Set-RegistryText($key, $name, $text) {
    $item = Get-Item -LiteralPath $key -ErrorAction SilentlyContinue
    if ($item -and "$($item.GetValue($name))" -ceq $text -and $null -ne $item.GetValue($name)) { return $false }
    if (-not $DryRun) {
        if (-not $item) { $item = New-Item -Path $key -Force }
        $shown = if ($name) { $name } else { "(default)" }
        Set-ItemProperty -LiteralPath $key -Name $shown -Value $text -Type String
    }
    return $true
}

function Add-OpenWith {
    $texts = @(
        @("$classes\$progId", "", "Media File"),
        @("$classes\$progId\DefaultIcon", "", "$program,0"),
        @("$classes\$progId\shell\open", "FriendlyAppName", "Rizzy Deck"),
        @("$classes\$progId\shell\open\command", "", """$program"" open ""%1"""),
        @("$ownKey\Capabilities", "ApplicationName", "Rizzy Deck"),
        @("$ownKey\Capabilities", "ApplicationDescription", "Shows pictures, videos and sounds")
    )
    foreach ($extension in $extensions) {
        $texts += , @("$classes\.$extension\OpenWithProgids", $progId, "")
        $texts += , @("$ownKey\Capabilities\FileAssociations", ".$extension", $progId)
    }
    # The last one, as it makes the others count.
    $texts += , @($registered, "Rizzy Deck", "Software\rizzy-deck\Capabilities")
    $changed = $false
    foreach ($text in $texts) { $changed = (Set-RegistryText $text[0] $text[1] $text[2]) -or $changed }
    if ($changed) {
        Say "  > list Rizzy Deck under ""Open with"" for $($extensions.Count) kinds of files (in $classes)"
        Send-AssociationsChanged
    }
    return $changed
}

function Remove-OpenWith {
    Say "  > remove Rizzy Deck from ""Open with"" (in $classes)"
    if ($DryRun) { return }
    Remove-ItemProperty -LiteralPath $registered -Name "Rizzy Deck" -ErrorAction SilentlyContinue
    foreach ($extension in $extensions) {
        $key = "$classes\.$extension\OpenWithProgids"
        Remove-ItemProperty -LiteralPath $key -Name $progId -ErrorAction SilentlyContinue
        # Those that this script made, if nobody else has put something there.
        foreach ($empty in $key, "$classes\.$extension") {
            $item = Get-Item -LiteralPath $empty -ErrorAction SilentlyContinue
            if ($item -and $item.ValueCount -eq 0 -and $item.SubKeyCount -eq 0) { Remove-Item -LiteralPath $empty }
        }
    }
    foreach ($key in "$classes\$progId", $ownKey) {
        if (Test-Path -LiteralPath $key) { Remove-Item -LiteralPath $key -Recurse -Force }
    }
    Send-AssociationsChanged
}

# Tells the Explorer. Without it, it finds out after the next login.
function Send-AssociationsChanged {
    if ($DryRun) { return }
    try {
        $shell = Add-Type -PassThru -Namespace RizzyDeck -Name Shell -MemberDefinition @"
[System.Runtime.InteropServices.DllImport("shell32.dll")]
public static extern void SHChangeNotify(int eventId, uint flags, System.IntPtr item1, System.IntPtr item2);
"@
        # SHCNE_ASSOCCHANGED
        $shell::SHChangeNotify(0x08000000, 0, [IntPtr]::Zero, [IntPtr]::Zero)
    } catch {
        Say "  The Explorer shows the change after the next login: $($_.Exception.Message)"
    }
}

$loginKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run"
function Get-LoginEntry {
    Get-ItemProperty $loginKey -Name "rizzy-deck" -ErrorAction SilentlyContinue |
        Select-Object -ExpandProperty "rizzy-deck"
}

function Invoke-Install {
    $script:step = "installing"
    Write-Title "Install"
    if ($Installer) {
        Invoke-InstallerProgram
        if ((Test-Path $program) -or (Test-Path $shortcut)) {
            Say "  The copy that this script installed for you alone is still there. Both are called Rizzy Deck in"
            Say "  the Start menu."
            if (Read-Answer "Remove the copy in $folder? Your settings and content stay." $true) {
                Remove-UserCopy
                if ("$(Get-LoginEntry)" -like "*$program*") {
                    $script:notes += "The removed copy was started at login. Turn that off and on again in the settings of the app."
                }
            } else {
                $script:notes += "There are two copies of Rizzy Deck: $program and the one in $env:ProgramFiles."
            }
        }
        $script:Install = $false
        return
    }
    $from = if ($Binary) { $Binary } else { Join-Path $built "rizzy-deck.exe" }
    if ($Binary) { Test-Binary }
    if (-not $DryRun) {
        if (-not (Test-Path -LiteralPath $from)) { throw "There is no program at $from. $self -Build makes it." }
        Stop-RizzyDeck $program
        New-Item -ItemType Directory -Force (Join-Path $folder "licenses") | Out-Null
    }
    $changed = Copy-Changed $from $program
    foreach ($notice in @(Get-Notices $from)) {
        $changed = (Copy-Changed $notice[0] (Join-Path $folder "licenses\$($notice[1])")) -or $changed
    }
    if ($DryRun -or -not (Test-Path $shortcut)) {
        Say "  > create the shortcut ""$shortcut"""
        if (-not $DryRun) {
            $link = (New-Object -ComObject WScript.Shell).CreateShortcut($shortcut)
            $link.TargetPath = $program
            $link.WorkingDirectory = $folder
            $link.Save()
        }
        $changed = $true
    }
    $changed = (Add-OpenWith) -or $changed
    if (-not $changed) { Say "  This build was already installed; nothing was changed." }
    if (Test-Path $installerKey) {
        $script:notes += "The installer's copy of Rizzy Deck is there, too. Use -Installer to update that one, or remove one of them in Settings > Apps."
    }
    $script:Install = $false
}

function Write-DataPlaces {
    Say ""
    Say "Your settings and content are still there:"
    if ($env:RIZZY_DECK_HOME) {
        Say "  $env:RIZZY_DECK_HOME (RIZZY_DECK_HOME)"
        return
    }
    Say "  $env:APPDATA\rizzy-deck              settings"
    Say "  $env:LOCALAPPDATA\rizzy-deck\data    macros, sounds, scenes, clipboard history"
    Say "  $env:LOCALAPPDATA\rizzy-deck\state   log"
    Say "  $env:LOCALAPPDATA\rizzy-deck\cache   can be deleted at any time"
    if (Test-Path $target) { Say "The build is in $target and can be deleted." }
}

function Invoke-Uninstall {
    $script:step = "removing"
    Write-Title "Remove Rizzy Deck"
    $found = $false
    if ($DryRun -or (Test-Path $program) -or (Test-Path $shortcut)) {
        $found = $true
        if (Read-Answer "Remove $folder and the Start menu entry?" $true) {
            Remove-UserCopy
        }
    }
    if (Test-Path $installerKey) {
        $found = $true
        $remover = (Get-ItemProperty $installerKey).UninstallString.Trim('"')
        if (Read-Answer "Run the uninstaller of the copy for all users? It needs an administrator, because that copy is in $env:ProgramFiles." $true) {
            Start-Setup $remover | Out-Null
        }
    }
    if (-not $found) { Say "  Rizzy Deck is not installed; nothing to remove." }
    if (Get-LoginEntry) {
        $script:notes += "The app added itself to the login. Remove that with: Remove-ItemProperty $loginKey rizzy-deck"
    }
    Write-DataPlaces
    Write-Lists
}

# ---------------------------------------------------------------- optional steps

function Invoke-Ffmpeg {
    $script:step = "installing ffmpeg"
    Write-Title "ffmpeg, for recording and instant replay"
    if (Get-ProgramPath "ffmpeg") {
        $first = & ffmpeg -version | Select-Object -First 1
        $found = [regex]::Match("$first", '^ffmpeg version \D?(\d{1,3}\.\d+)')
        if ($found.Success -and [version]$found.Groups[1].Value -lt [version]"5.1") {
            Say "  Yours is older than 5.1, which recording needs: $first"
            $script:notes += "ffmpeg is older than 5.1, so recording does not work. Update or remove that one."
        } else {
            Say "  It is there already."
        }
        return
    }
    Say "  Everything else works without it."
    if (Read-Answer "Install ffmpeg?" $true) {
        Install-WithWinget "Gyan.FFmpeg" @()
        if (-not $DryRun -and -not (Get-ProgramPath "ffmpeg")) { throw "ffmpeg is still not found." }
        $script:undo += "ffmpeg: winget uninstall --id Gyan.FFmpeg --exact"
    } else {
        $script:skipped += "ffmpeg: nothing can be recorded without it"
    }
}

function Invoke-Tesseract {
    $script:step = "installing tesseract"
    Write-Title "tesseract, for reading text on the screen"
    $place = Join-Path $env:ProgramFiles "Tesseract-OCR\tesseract.exe"
    if ((Get-ProgramPath "tesseract") -or (Test-Path $place)) {
        Say "  It is there already."
        return
    }
    $language = (Get-UICulture).ThreeLetterISOLanguageName
    if ($language -eq "zho") { $language = "chi_sim or chi_tra" }
    Say "  This version of Rizzy Deck reads text on Linux only; on Windows it is for a coming one. The installer"
    Say "  opens and asks for an administrator, because it installs for all users. It always brings English. For"
    Say "  your language ($language), tick it under ""Additional language data""."
    if (Read-Answer "Install tesseract now?" $false) {
        Install-WithWinget "tesseract-ocr.tesseract" @("--interactive")
        $script:undo += "tesseract: winget uninstall --id tesseract-ocr.tesseract --exact"
    } else {
        $script:skipped += "tesseract: not needed yet"
    }
}

function Invoke-Cable {
    $script:step = "the virtual audio cable"
    Write-Title "VB-CABLE, a virtual audio cable"
    $settings = "VB-CABLE: set both of its ends to 48000 Hz, and lower its buffer for less delay. How: docs\windows.md, ""Virtual cables""."
    $names = @(Get-CimInstance Win32_SoundDevice -ErrorAction SilentlyContinue | ForEach-Object Name)
    $cables = @($names | Where-Object { $_ -match "VB-Audio|VB-CABLE|Virtual Audio Cable" -and $_ -notmatch "VoiceMeeter" })
    if ($cables) {
        Say "  There is one already: $($cables -join ', ')"
        Say "  App Router, Apps, says whether there are enough, and when a driver is old."
        if ($cables -match "VB-Audio Virtual Cable") { $script:notes += $settings }
        return
    }
    if ($names -match "VoiceMeeter") {
        Say "  VoiceMeeter is there. Its devices carry sound only while it runs, as you set it up, so they are"
        Say "  used after you say so: App Router, Apps, Virtual cables. A cable needs nothing else."
    }
    Say "  Calls hear effects and sounds through this audio driver, and programs are moved to channels of"
    Say "  the mixer with it. winget does not have it: download the pack with the highest number (46 or later,"
    Say "  not 43 from 2015) from its page, unpack it, run the setup as an administrator, because it is a driver,"
    Say "  and restart. Its uninstaller is the same program. It is one cable; its packs A+B and C+D add two each."
    Say "  Any other product does as well: mark its output and its input as a cable under App Router, Apps."
    if (Read-Answer "Open https://vb-audio.com/Cable/ in the browser?" $false) {
        Say "  > Start-Process https://vb-audio.com/Cable/"
        if (-not $DryRun) { Start-Process "https://vb-audio.com/Cable/" }
        $script:undo += "VB-CABLE, if you installed it: run its setup as an administrator again and choose Remove Driver"
        $script:notes += $settings
    } else {
        $script:skipped += "VB-CABLE: other programs do not hear the mixer"
    }
}

function Invoke-Camera {
    $script:step = "the virtual camera"
    Write-Title "The virtual camera"
    if ($windowsBuild -ge 22000) {
        if (Test-Path $installerKey) {
            Say "  The installer registered it."
        } else {
            Say "  Windows only loads it from a folder that all users can read, so it comes with the installer:"
            Say "  $self -Deps -Build -Install -Installer"
            $script:skipped += "the virtual camera: needs -Installer"
        }
        return
    }
    if (Test-Path (Join-Path $env:ProgramFiles "obs-studio")) {
        Say "  OBS Studio is there, and its camera is used on Windows 10."
        return
    }
    Say "  On Windows 10 it uses the camera of OBS Studio, whose installer asks for an administrator, because"
    Say "  it installs a camera for all users. OBS Studio need not run."
    if (Read-Answer "Install OBS Studio?" $false) {
        Install-WithWinget "OBSProject.OBSStudio" @()
        $script:undo += "OBS Studio: winget uninstall --id OBSProject.OBSStudio --exact"
    } else {
        $script:skipped += "the virtual camera: needs OBS Studio on Windows 10"
    }
}

function Invoke-Optional {
    Say ""
    Say "The optional steps follow. Each is asked about on its own, and Rizzy Deck starts without them."
    Invoke-Ffmpeg
    Invoke-Tesseract
    Invoke-Cable
    Invoke-Camera
    $edition = (Get-ItemProperty "HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion").EditionID
    if ($edition -cmatch 'N$') {
        $script:notes += "This is an N edition of Windows. Cameras need the Media Feature Pack: Settings > System > Optional features."
    }
    $script:notes += "If cameras or microphones stay silent, allow desktop apps to use them: Settings > Privacy & security."
    $script:Optional = $false
}

# ---------------------------------------------------------------- the whole

try {
    if ($windowsBuild -lt 19041) { throw "Rizzy Deck needs Windows 10 2004 (build 19041) or later, and this is build $windowsBuild." }
    Update-Path
    Say "Rizzy Deck setup on Windows, build $windowsBuild"
    if ($DryRun) { Say "Dry run: nothing is changed. Commands are printed after a >." }
    if ($Uninstall) {
        Invoke-Uninstall
        exit 0
    }
    $installs = $Install

    Say ""
    Say "Plan"
    $missing = @()
    if ($Binary) {
        # build.ps1 links the C runtime into it.
        if ($Deps) { Say "  Tools      none: a ready program needs nothing else to run" }
        Say "  Build      none: the ready program $Binary is taken"
        $Deps = $false
    }
    if ($Deps) {
        $missing = @($tools | Where-Object { -not (& $_.Test) })
        if ($missing) {
            Say "  Tools      with winget:"
            foreach ($tool in $missing) { Say "               $($tool.Name)" }
        } else {
            Say "  Tools      everything that the build needs is installed"
        }
        if (Test-Toolchain) { Say "  Rust       $channel is installed" } else { Say "  Rust       $channel, for your user only" }
    }
    if ($Build) {
        Say "  Build      a $kind build in $built"
        Say "             This takes several minutes and several GB of disk."
    }
    if ($Install) {
        if ($Installer) {
            Say "  Install    with the installer, for all users"
        } else {
            Say "  Install    $folder and an entry in the Start menu, for your user only"
        }
    }
    if ($Optional) { Say "  Optional   extra programs, asked one by one" }
    Say ""
    if (-not (Read-Answer "Go on?" $true)) { exit 0 }

    if ($Deps) { Invoke-Deps $missing }
    if ($Build) { Invoke-Build }
    if ($Install) { Invoke-Install }
    if ($Optional) { Invoke-Optional }

    if ($DryRun) { Write-Title "End of the dry run; nothing was changed" } else { Write-Title "Done" }
    if ($installs) {
        Say "Start ""Rizzy Deck"" from the Start menu."
        if (-not $Installer) { Say "Or run: $program" }
        Say "Its Diagnostics page shows what works on this computer and what is missing."
        Say "To remove it: $self -Uninstall"
    }
    Write-Lists
} catch {
    Write-Lists
    Write-Host ""
    Write-Host "Stopped at: $($script:step)"
    Write-Host $_.Exception.Message
    if (-not $Uninstall) { Write-Host "To go on from here: $(Get-RestOfSteps)" }
    exit 1
}
