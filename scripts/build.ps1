# Builds me-voice on Windows inside the Visual Studio build environment,
# which whisper.cpp's bindings generator needs to find the C headers.
#
#   .\scripts\build.ps1            debug build
#   .\scripts\build.ps1 -Release   optimised build (target\release\me-voice.exe)
#   .\scripts\build.ps1 -Test      run the unit tests
#   .\scripts\build.ps1 -Installer release build + installer (installer\output\me-voice-setup-<version>.exe)
param([switch]$Release, [switch]$Test, [switch]$Installer)

$ErrorActionPreference = 'Stop'
$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
$vs = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if (-not $vs) { throw 'Visual Studio C++ build tools not found.' }
$vcvars = Join-Path $vs 'VC\Auxiliary\Build\vcvars64.bat'

# Copy the variables vcvars64.bat sets into this PowerShell session.
cmd /c "`"$vcvars`" >nul 2>&1 && set" | ForEach-Object {
    if ($_ -match '^([^=]+)=(.*)$') { Set-Item -Path "env:$($Matches[1])" -Value $Matches[2] }
}
$env:Path += ";$env:USERPROFILE\.cargo\bin"

# libclang doesn't always detect new Visual Studio versions, so pass the header folders explicitly.
$clangInclude = Get-ChildItem 'C:\Program Files\LLVM\lib\clang' -Directory | Sort-Object Name | Select-Object -Last 1
$includes = @("$($clangInclude.FullName)\include") + ($env:INCLUDE -split ';' | Where-Object { $_ })
$env:BINDGEN_EXTRA_CLANG_ARGS = ($includes | ForEach-Object { "`"-isystem$($_.TrimEnd('\') -replace '\\', '/')`"" }) -join ' '

# whisper-rs-sys builds whisper.cpp with CMake's "Release" config, but the cmake crate
# replaces CMake's release compiler flags with its own, which on MSVC drop /O2.
# Building whisper.cpp with clang-cl + Ninja (when installed) and /fp:fast (with
# -fno-finite-math-only as ggml requires) produces faster SIMD code than MSVC cl.exe.
$ninjaDir = Join-Path $vs 'Common7\IDE\CommonExtensions\Microsoft\CMake\Ninja'
$clangCl = 'C:\Program Files\LLVM\bin\clang-cl.exe'
if ((Test-Path $clangCl) -and (Test-Path (Join-Path $ninjaDir 'ninja.exe'))) {
    $env:Path = "$ninjaDir;C:\Program Files\LLVM\bin;$env:Path"
    $env:CMAKE_GENERATOR = 'Ninja'
    $env:CMAKE_C_COMPILER = 'clang-cl'
    $env:CMAKE_CXX_COMPILER = 'clang-cl'
    $cFlags = '/MD /O2 /Ob2 /DNDEBUG /fp:fast -clang:-O3 -clang:-fno-finite-math-only'
    # A newer MSVC STL can require a newer Clang than the installed LLVM (GitHub runners:
    # VS 18 STL wants Clang 22, LLVM is 20) and stops with STL1000; allow the mismatch.
    $cxxFlags = '/MD /O2 /Ob2 /EHsc /DNDEBUG /fp:fast -clang:-O3 -clang:-fno-finite-math-only /D_ALLOW_COMPILER_AND_STL_VERSION_MISMATCH'
    # The Vulkan build compiles its shader generator as a separate CMake project, which
    # doesn't get the flags above; CMake does read CXXFLAGS from the environment there. That
    # project compiles with clang++, so the -D form (which clang-cl and cl accept too).
    $env:CXXFLAGS = (@($env:CXXFLAGS, '-D_ALLOW_COMPILER_AND_STL_VERSION_MISMATCH') | Where-Object { $_ }) -join ' '
    $env:GGML_LLAMAFILE = 'ON'
    # Not on CI: clang-cl with -march=native fails on runners with AVX-512 BF16 (ggml.c).
    if (-not $Installer -and -not $env:CI) {
        # Tune for the local CPU (e.g. AVX-VNNI on modern Intel/AMD) for faster Q8_0 matmul.
        $cFlags += ' -clang:-march=native'
        $cxxFlags += ' -clang:-march=native'
        $env:GGML_NATIVE = 'ON'
    }
    $env:CMAKE_C_FLAGS_RELEASE = $cFlags
    $env:CMAKE_CXX_FLAGS_RELEASE = $cxxFlags
    $env:CMAKE_C_FLAGS_RELWITHDEBINFO = $cFlags
    $env:CMAKE_CXX_FLAGS_RELWITHDEBINFO = $cxxFlags
} else {
    $env:GGML_LLAMAFILE = 'ON'
    $env:CMAKE_C_FLAGS_RELEASE = '/MD /O2 /Ob2 /DNDEBUG /fp:fast'
    $env:CMAKE_CXX_FLAGS_RELEASE = '/MD /O2 /Ob2 /DNDEBUG /fp:fast'
}

# whisper.cpp is tuned to the build machine's CPU by default. An installer runs on other
# computers: a GitHub build used AVX-512 and crashed with an illegal instruction on CPUs
# without it. So installers target AVX2 (Intel 2013+, AMD 2015+) instead. whisper-rs-sys
# passes GGML_* variables on to CMake but doesn't rebuild when they change, so its old
# build is cleaned first (below).
if ($Installer) {
    $env:GGML_NATIVE = 'OFF'
    $env:GGML_AVX = 'ON'
    $env:GGML_AVX2 = 'ON'
    $env:GGML_FMA = 'ON'
    $env:GGML_F16C = 'ON'
}

$root = Split-Path $PSScriptRoot
Set-Location $root
# ort-sys copies the ONNX Runtime DLLs into these folders when it can't symlink them (CI
# runners), and fails when a folder doesn't exist yet on a fresh checkout.
foreach ($p in 'debug', 'release') {
    foreach ($d in "$p\examples", "$p\deps", "$p\build\examples", "$p\build\deps") {
        New-Item -ItemType Directory -Force (Join-Path $root "target\$d") | Out-Null
    }
}
# Switching CMake from Visual Studio to Ninja fails if an old cache still records CMAKE_GENERATOR_INSTANCE.
if ($env:CMAKE_GENERATOR -eq 'Ninja') {
    Get-ChildItem (Join-Path $root 'target\*\build\whisper-rs-sys-*\out\build') -Directory -ErrorAction SilentlyContinue |
        Where-Object {
            # An interrupted build can leave this folder without a cache; skip it instead of failing.
            $cache = Join-Path $_.FullName 'CMakeCache.txt'
            (Test-Path $cache) -and (Select-String -Path $cache -Pattern 'CMAKE_GENERATOR_INSTANCE' -Quiet)
        } |
        Remove-Item -Recurse -Force -ErrorAction SilentlyContinue
}
$cargoFeatures = @()
if ($env:VULKAN_SDK -and (Test-Path (Join-Path $env:VULKAN_SDK 'Lib\vulkan-1.lib'))) {
    $cargoFeatures = @('--features', 'vulkan')
    # Delay-load vulkan-1.dll so the binary still runs (falling back to CPU) on PCs without Vulkan drivers.
    $delayFlags = '-C link-arg=/DELAYLOAD:vulkan-1.dll -C link-arg=delayimp.lib'
    $env:RUSTFLAGS = if ($env:RUSTFLAGS) { "$env:RUSTFLAGS $delayFlags" } else { $delayFlags }
}
if ($Test) { cargo test @cargoFeatures; exit $LASTEXITCODE }
if ($Installer) { cargo clean --release -p whisper-rs-sys }
if ($Release -or $Installer) { cargo build --release @cargoFeatures } else { cargo build @cargoFeatures }
if ($LASTEXITCODE -ne 0 -or -not $Installer) { exit $LASTEXITCODE }

# Installer: needs Inno Setup (winget install --id JRSoftware.InnoSetup -e).
$iscc = @("$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe", "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe") |
    Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $iscc) { throw 'Inno Setup not found. Install it with: winget install --id JRSoftware.InnoSetup -e' }
$version = (Select-String -Path Cargo.toml -Pattern '^version\s*=\s*"(.+)"').Matches[0].Groups[1].Value
New-Item -ItemType Directory -Force installer\build | Out-Null
# The release exe is a GUI app, so PowerShell would not wait for it without -Wait.
Start-Process .\target\release\me-voice.exe -ArgumentList 'write-icon', 'installer\build\me-voice.ico' -Wait
# Inno Setup stamps the icon into the setup exe right after writing it. Antivirus
# scanning that fresh 10 MB executable can hold it open just long enough to fail
# with "EndUpdateResource failed (110)", so give it a few tries.
$setup = "installer\output\me-voice-setup-$version.exe"
foreach ($attempt in 1..3) {
    & $iscc /Q "/DAppVersion=$version" installer\me-voice.iss
    if ($LASTEXITCODE -eq 0) { break }
    if ($attempt -eq 3) { exit $LASTEXITCODE }
    Write-Host "Inno Setup failed (attempt $attempt of 3), retrying..."
    Remove-Item $setup -Force -ErrorAction SilentlyContinue
    Start-Sleep -Seconds 2
}
exit $LASTEXITCODE
