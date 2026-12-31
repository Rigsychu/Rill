<#
.SYNOPSIS
Builds the Rill release executables without build-machine paths or debug records.

.DESCRIPTION
Runs "cargo build --release --locked --bins" with standard options, then checks
the executables with tests\release_privacy.py.

  --remap-path-prefix     Panic locations keep the crate, file and line. The user
                          profile, checkout, Cargo home and toolchain folders
                          are replaced by short fixed names such as /cargo.
  -Clink-arg=/DEBUG:NONE  The MSVC linker writes no PDB and no reference to one.
  /pathmap                MSVC also replaces the Cargo home in native C
                          diagnostics emitted by BitTorrent dependencies.
  RILL_MINIFY_UI=1        build.rs embeds the compact desktop UI scripts made by
                          scripts\minify-ui.cjs.

Nothing is packed, encrypted or hidden. Source files, the Chrome extension,
messages, the version resource and the application manifest stay as they are.

Run it from the developer PowerShell described in README.md, after
"npm.cmd ci --ignore-scripts". The executables go to target\release, or to
CARGO_TARGET_DIR if that is set. Flags in RUSTFLAGS are kept. The
environment variables changed here are restored when the script ends.

The Rust flags differ from a plain "cargo build --release", so Cargo compiles
the dependencies again when you switch between the two.

.EXAMPLE
.\scripts\release.ps1

.EXAMPLE
.\scripts\release.ps1 -WhatIf
Shows the target folder and the Rust flags without building.

.EXAMPLE
.\scripts\release.ps1 -Http3
Includes the optional HTTP/3 transport. Use scripts/package.py --http3
for the matching dependency notices.
#>
[CmdletBinding(SupportsShouldProcess)]
param([switch]$Http3)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent $PSScriptRoot
$separator = [string][char]0x1f  # Cargo splits CARGO_ENCODED_RUSTFLAGS on this character.

function Resolve-Folder([string]$Path) {
    # Relative folders are relative to the checkout, where Cargo runs.
    [IO.Path]::GetFullPath([IO.Path]::Combine($root, $Path)).TrimEnd('\', '/')
}

foreach ($tool in 'cargo', 'rustc', 'node', 'python') {
    if (-not (Get-Command $tool -CommandType Application -ErrorAction SilentlyContinue)) {
        throw "$tool was not found on PATH. Use the developer PowerShell described in README.md."
    }
}
$triple = @(& rustc -vV) -match '^host: '
if ($LASTEXITCODE -ne 0 -or -not $triple -or $triple[0] -notmatch '-windows-msvc$') {
    throw 'This script needs the Rust MSVC toolchain for Windows. See README.md.'
}
$sysroot = @(& rustc --print sysroot)[0]

# build.rs runs the minifier in the middle of the build. Report a missing tool before that.
$pinned = (Get-Content -Raw -LiteralPath (Join-Path $root 'package.json') | ConvertFrom-Json).devDependencies.terser
$terser = Join-Path $root 'node_modules\terser\package.json'
if (-not (Test-Path -LiteralPath $terser) -or (Get-Content -Raw -LiteralPath $terser | ConvertFrom-Json).version -ne $pinned) {
    throw "Terser $pinned is not installed. Run: npm.cmd ci --ignore-scripts"
}

$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { 'target' }
$target = Resolve-Folder $target
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }

# The environment variable below replaces rustflags from Cargo configuration files.
# Stop instead of dropping such flags from a release without notice.
$configs = @((Join-Path $cargoHome 'config.toml'), (Join-Path $cargoHome 'config'))
for ($folder = $root; $folder; $folder = Split-Path -Parent $folder) {
    $configs += (Join-Path $folder '.cargo\config.toml'), (Join-Path $folder '.cargo\config')
}
foreach ($config in $configs) {
    if ((Test-Path -LiteralPath $config -PathType Leaf) -and
        (Select-String -LiteralPath $config -Pattern '^[^#]*\brustflags\b' -Quiet)) {
        throw "$config sets rustflags, which this script would replace. Put those flags in RUSTFLAGS for the release build."
    }
}

$flags = @()
if ($env:CARGO_ENCODED_RUSTFLAGS) {
    $flags += $env:CARGO_ENCODED_RUSTFLAGS.Split($separator)
} elseif ($env:RUSTFLAGS) {
    $flags += $env:RUSTFLAGS -split '\s+' | Where-Object { $_ }
}

# When several prefixes match a path, rustc applies the last one. Sorting by length
# puts a folder after the folders that contain it, so the most specific name wins.
$names = @(
    @($env:USERPROFILE, '~'),
    @($root, '.'),
    @($target, 'target'),
    @($cargoHome, '/cargo'),
    @($sysroot, '/toolchain')
)
$remaps = foreach ($entry in $names) {
    $folder, $name = $entry
    if (-not $folder) { continue }
    # Cargo passes paths as they are spelled in the environment, so map that spelling too.
    foreach ($spelling in @($folder.TrimEnd('\', '/'), (Resolve-Folder $folder)) | Select-Object -Unique) {
        if ($spelling.Length -gt 3) { [pscustomobject]@{ From = $spelling; To = $name } }
    }
}
$flags += $remaps | Sort-Object { $_.From.Length } | ForEach-Object { "--remap-path-prefix=$($_.From)=$($_.To)" }
$flags += '-Clink-arg=/DEBUG:NONE'
$features = @()
if ($Http3) {
    $flags += '--cfg=reqwest_unstable'
    $features = @('--features', 'http3')
}

Write-Host "Target folder: $target"
Write-Host 'Rust flags:'
$flags | ForEach-Object { Write-Host "  $_" }

$oldFlags = $env:CARGO_ENCODED_RUSTFLAGS
$oldMinify = $env:RILL_MINIFY_UI
$oldNativeFlags = $env:CFLAGS_x86_64_pc_windows_msvc
$oldEscapedFlags = $env:CC_SHELL_ESCAPED_FLAGS
Push-Location -LiteralPath $root
try {
    if ($PSCmdlet.ShouldProcess((Join-Path $target 'release'), 'Build the Rill release executables')) {
        $env:CARGO_ENCODED_RUSTFLAGS = $flags -join $separator
        $env:RILL_MINIFY_UI = '1'
        # Rust's remap flags don't apply to C __FILE__ values. Keep the
        # crate-relative filename in diagnostics with MSVC's equivalent.
        $nativePrefix = Resolve-Folder $cargoHome
        $nativeMap = "/pathmap:$nativePrefix=/cargo"
        if ($nativePrefix -match '\s' -or $oldEscapedFlags) {
            $env:CC_SHELL_ESCAPED_FLAGS = '1'
            $nativeMap = '"' + $nativeMap.Replace('\', '\\') + '"'
        }
        $env:CFLAGS_x86_64_pc_windows_msvc = "$oldNativeFlags /experimental:deterministic $nativeMap".Trim()
        & cargo build --release --locked --bins --target-dir $target @features
        if ($LASTEXITCODE -ne 0) { throw "cargo build failed with exit code $LASTEXITCODE." }
        & python -B tests\release_privacy.py --target-dir $target
        if ($LASTEXITCODE -ne 0) { throw 'The executables failed the privacy check. See the list above.' }
        Write-Host "Release executables are ready in $(Join-Path $target 'release')."
    }
} finally {
    # Assigning $null removes a variable that was not set before.
    $env:CARGO_ENCODED_RUSTFLAGS = $oldFlags
    $env:RILL_MINIFY_UI = $oldMinify
    $env:CFLAGS_x86_64_pc_windows_msvc = $oldNativeFlags
    $env:CC_SHELL_ESCAPED_FLAGS = $oldEscapedFlags
    Pop-Location
}
