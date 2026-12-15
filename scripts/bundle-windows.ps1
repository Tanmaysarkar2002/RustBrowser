# Build Ferro for Windows and put it, with CEF, in one folder that runs.
#
# Run from "Developer PowerShell for VS 2022" at the repository root (it puts
# MSVC, CMake and Ninja on PATH; see docs/windows.md):
#
#   .\scripts\bundle-windows.ps1            # debug build, logs to a console
#   .\scripts\bundle-windows.ps1 -Release   # release build, no console
#
# Then run dist\ferro-windows\ferro.exe.
#
# Why this layout: the Chromium sandbox on Windows needs CEF's own host
# process. ferro.exe is CEF's bootstrap.exe (or bootstrapc.exe, which keeps a
# console for logs), renamed. It sets up the sandbox, then loads ferro.dll
# (named after the executable) and calls its RunWinMain or RunConsoleMain
# (apps/ferro/src/lib.rs). Every subprocess (renderer, GPU, utility) starts
# the same way. Ferro never runs without the sandbox (study §8.8).

param(
    [switch]$Release,
    # The console host. Default: on for debug builds, off for release.
    [Nullable[bool]]$Console = $null,
    [string]$Out = "dist\ferro-windows"
)

$ErrorActionPreference = "Stop"
$buildProfile = if ($Release) { "release" } else { "debug" }
if ($null -eq $Console) { $Console = -not $Release }

# ferro as a DLL. Only this build asks for a cdylib, so Linux builds do not
# link an unneeded shared library.
# Cargo's messages come back as JSON (errors still print as usual), to learn
# where cef-dll-sys unpacked CEF.
$cargoArgs = @("rustc", "-p", "ferro", "--lib", "--crate-type", "cdylib",
    "--message-format=json-render-diagnostics")
if ($Release) { $cargoArgs += "--release" }
$messages = & cargo @cargoArgs
if ($LASTEXITCODE -ne 0) { throw "cargo failed ($LASTEXITCODE)" }

$target = Join-Path "target" $buildProfile
if (-not (Test-Path (Join-Path $target "ferro.dll"))) { throw "no ferro.dll in $target" }
# CEF's runtime files, where cef-dll-sys unpacked them: in its build-script
# output folder, which Cargo reports. (It also copies them next to the build,
# but finds that folder by counting up from its output folder, and newer
# Cargo versions lay build folders out differently.)
$cef = $null
foreach ($m in $messages) {
    if (-not $m.StartsWith("{")) { continue }
    $msg = $m | ConvertFrom-Json
    if ($msg.reason -eq "build-script-executed" -and $msg.package_id -like "*cef-dll-sys*") {
        $cef = Get-ChildItem -Directory (Join-Path $msg.out_dir "cef_*") |
            Where-Object { Test-Path (Join-Path $_.FullName "libcef.dll") } |
            Select-Object -First 1 -ExpandProperty FullName
    }
}
if (-not $cef -or -not (Test-Path (Join-Path $cef "libcef.dll"))) { throw "no CEF files (CEF_DIR=$cef)" }

# Start clean, so files from an older CEF never linger.
if (Test-Path $Out) { Remove-Item -Recurse -Force $Out }
New-Item -ItemType Directory -Force $Out | Out-Null
# Chromium runs some utilities in an AppContainer (LPAC), which must be able
# to read and run ferro.exe, or it logs "Sandbox cannot access executable".
# An installer under Program Files gets this from the folder; a checkout
# elsewhere does not. Granted here so the copied files inherit it.
# S-1-15-2-1: ALL APPLICATION PACKAGES; S-1-15-2-2: ALL RESTRICTED APPLICATION PACKAGES.
& icacls $Out /grant "*S-1-15-2-1:(OI)(CI)(RX)" "*S-1-15-2-2:(OI)(CI)(RX)" | Out-Null
if ($LASTEXITCODE -ne 0) { throw "icacls failed ($LASTEXITCODE)" }

$cefFiles = @(
    "libcef.dll", "chrome_elf.dll", "d3dcompiler_47.dll", "dxcompiler.dll",
    "vk_swiftshader.dll", "vk_swiftshader_icd.json", "vulkan-1.dll",
    "v8_context_snapshot.bin", "icudtl.dat",
    "resources.pak", "chrome_100_percent.pak", "chrome_200_percent.pak"
)
foreach ($f in $cefFiles) {
    $src = Join-Path $cef $f
    # Not every CEF build has every optional file (dxcompiler.dll is recent).
    if (Test-Path $src) { Copy-Item $src $Out }
}
Copy-Item -Recurse (Join-Path $cef "locales") $Out
# Chromium's and CEF's licences, as CEF ships them.
$credits = Join-Path $cef "CREDITS.html"
if (Test-Path $credits) { Copy-Item $credits (Join-Path $Out "CREDITS-chromium.html") }

Copy-Item (Join-Path $target "ferro.dll") $Out
$pdb = Join-Path $target "ferro.pdb"
if (Test-Path $pdb) { Copy-Item $pdb $Out }

$hostExe = if ($Console) { "bootstrapc.exe" } else { "bootstrap.exe" }
Copy-Item (Join-Path $cef $hostExe) (Join-Path $Out "ferro.exe")

# Give the host Ferro's icon and name, in place of CEF's, for Explorer, the
# taskbar and Task Manager. Only its resources change, never its code.
& cargo run -q --release -p ferro-brand -- (Join-Path $Out "ferro.exe") "apps\ferro\assets\ferro.ico"
if ($LASTEXITCODE -ne 0) { throw "ferro-brand failed ($LASTEXITCODE)" }

Write-Host "Ferro is in $Out (host: $hostExe). Run $Out\ferro.exe"
