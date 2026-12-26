param(
    [switch]$Offline,
    [switch]$Test,
    [switch]$ZipOnly
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true

Push-Location $PSScriptRoot
try {
    $localToolchain = Join-Path $PSScriptRoot '.rust-local'
    $localCargo = Join-Path $localToolchain 'cargo/bin/cargo.exe'
    if (Test-Path -LiteralPath $localCargo) {
        $env:CARGO_HOME = Join-Path $localToolchain 'cargo'
        $env:RUSTUP_HOME = Join-Path $localToolchain 'rustup'
        $env:PATH = "$(Split-Path $localCargo);$env:PATH"
        $llvmHome = Join-Path $localToolchain 'llvm'
        $linker = Get-ChildItem -LiteralPath $llvmHome -Recurse -Filter 'x86_64-w64-mingw32-clang.exe' -ErrorAction SilentlyContinue |
            Select-Object -First 1
        if ($linker) {
            $env:PATH = "$($linker.DirectoryName);$env:PATH"
            $env:CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER = $linker.FullName
            $env:CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUSTFLAGS = '-C dlltool=llvm-dlltool.exe -C link-self-contained=yes'
            $env:CC_x86_64_pc_windows_gnu = $linker.FullName
            $env:AR_x86_64_pc_windows_gnu = Join-Path $linker.DirectoryName 'llvm-ar.exe'
        }
    }

    $cargoOptions = @('--locked')
    if ($Offline) { $cargoOptions += '--offline' }
    if ($Test) {
        $originalTemp = $env:TEMP
        $originalTmp = $env:TMP
        try {
            $testTemp = Join-Path $PSScriptRoot 'target/test-temp'
            New-Item -ItemType Directory -Force -Path $testTemp | Out-Null
            $env:TEMP = $testTemp
            $env:TMP = $testTemp
            & cargo test --release @cargoOptions
        }
        finally {
            $env:TEMP = $originalTemp
            $env:TMP = $originalTmp
        }
    }
    & cargo build --release @cargoOptions

    $packageVersion = [regex]::Match((Get-Content -LiteralPath 'Cargo.toml' -Raw), '(?m)^version = "([^"]+)"').Groups[1].Value
    if (!$packageVersion) { throw 'Cannot determine the application version' }
    # Keep release tag v0.5 and archive folder 0.5 identical; Cargo requires three components.
    $version = $packageVersion -replace '^(\d+\.\d+)\.0$', '$1'
    $dist = Join-Path $PSScriptRoot "dist/DocumentMailer-$version"
    New-Item -ItemType Directory -Force -Path $dist | Out-Null
    Copy-Item -LiteralPath 'target/release/document-mailer.exe' -Destination $dist -Force
    Copy-Item -LiteralPath 'README.md' -Destination $dist -Force
    Set-Content -LiteralPath (Join-Path $dist 'VERSION.txt') -Value $version -Encoding utf8NoBOM

    $gridSource = Join-Path $env:ProgramFiles 'ArtCraft/GridCraft'
    if (!(Test-Path -LiteralPath (Join-Path $gridSource 'gridcraft-cli.exe'))) {
        throw "Cannot find gridcraft-cli.exe in $gridSource"
    }
    $gridDir = Join-Path $dist 'engines/GridCraft'
    New-Item -ItemType Directory -Force -Path $gridDir | Out-Null
    Get-ChildItem -LiteralPath $gridSource -File | Where-Object {
        $_.Name -eq 'gridcraft-cli.exe' -or $_.Name -in @('NOTICE', 'ATTRIBUTION.md') -or
            $_.Name -like 'LICENSE*' -or $_.Name -like 'OFL-*.txt' -or $_.Extension -eq '.dll'
    } | Copy-Item -Destination $gridDir -Force
    Get-ChildItem -LiteralPath (Join-Path $PSScriptRoot 'licenses/GridCraft') -File |
        Copy-Item -Destination $gridDir -Force
    $wordLicenses = Join-Path $dist 'licenses/WordCraft'
    New-Item -ItemType Directory -Force -Path $wordLicenses | Out-Null
    Get-ChildItem -LiteralPath (Join-Path $PSScriptRoot 'licenses/WordCraft') -File |
        Copy-Item -Destination $wordLicenses -Force

    $pdfLicenses = Join-Path $dist 'licenses/PdfPreview'
    New-Item -ItemType Directory -Force -Path $pdfLicenses | Out-Null
    Get-ChildItem -LiteralPath (Join-Path $PSScriptRoot 'licenses/PdfPreview') -File |
        Copy-Item -Destination $pdfLicenses -Force

    $zip = Join-Path $PSScriptRoot 'dist/DocumentMailer-win-x64.zip'
    Compress-Archive -LiteralPath $dist -DestinationPath $zip -Force
    Write-Output $zip

    if (!$ZipOnly) {
        $nsis = Get-Command makensis.exe -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source
        if (!$nsis) {
            $nsis = Get-ChildItem -LiteralPath (Join-Path $localToolchain 'nsis') -Recurse -Filter 'makensis.exe' -ErrorAction SilentlyContinue |
                Select-Object -First 1 -ExpandProperty FullName
        }
        if (!$nsis) { throw 'NSIS is required for the installer. Install NSIS or build with -ZipOnly.' }
        $setup = Join-Path $PSScriptRoot 'dist/DocumentMailer-Setup-win-x64.exe'
        & $nsis '/INPUTCHARSET' 'UTF8' "/DAPP_VERSION=$version" "/DPACKAGE_DIR=$dist" "/DSETUP_FILE=$setup" 'installer.nsi'
        Write-Output $setup
    }
}
finally {
    Pop-Location
}
