# Install a freshly packaged build for the current user. No administrator rights.
# -WhatIf checks the package and destination without extracting or registering.
[CmdletBinding(SupportsShouldProcess)]
param(
    [switch]$Core,
    [switch]$NoBridge,
    [switch]$NoShortcut,
    [switch]$UseStagedExtension
)
$ErrorActionPreference = 'Stop'
$Dist = Join-Path (Split-Path -Parent $PSScriptRoot) 'dist'
$Package = if ($Core) { 'Rill-Core-Windows-x64.zip' } else { 'Rill-Windows-x64.zip' }
$Archive = Join-Path $Dist $Package
$Expected = Get-Content -LiteralPath (Join-Path $Dist 'SHA256SUMS.txt') |
    Where-Object { $_.EndsWith("  $Package", [StringComparison]::Ordinal) }
if (@($Expected).Count -ne 1 -or $Expected -notmatch '^([0-9a-f]{64})  ') {
    throw "No checksum for $Package"
}
$Digest = $Matches[1]
$Programs = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'Programs'
$Target = Join-Path $Programs 'Rill'
$Extension = Join-Path $Target 'extension'
$Executable = Join-Path $Target 'Rill.exe'
$Work = Join-Path $Programs ('.Rill-' + [guid]::NewGuid().ToString('N'))
$Stage = Join-Path $Work 'Rill'
$Shortcuts = @{}
if (!$NoShortcut) {
    $Menu = [Environment]::GetFolderPath('Programs')
    $Shortcuts[(Join-Path $Menu 'Rill.lnk')] = ''
    if (!$NoBridge) { $Shortcuts[(Join-Path $Menu 'Set up Rill for Chrome.lnk')] = '--setup-chrome' }
}
$Hashes = @{}
$Created = [Collections.Generic.List[object]]::new()
$Installed = $false

function Assert-RillFolder([string]$Path) {
    $Info = Get-Item -LiteralPath $Path -Force
    if (!$Info.PSIsContainer -or ($Info.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "Expected an ordinary directory at $Path"
    }
}

function Assert-RillDestination {
    if (Test-Path -LiteralPath $Programs) { Assert-RillFolder $Programs }
    if ($Shortcuts.Count) { Assert-RillFolder $Menu }
    foreach ($Path in $Shortcuts.Keys) {
        if (Test-Path -LiteralPath $Path) { throw "Existing shortcut left untouched at $Path" }
    }
    if (!$UseStagedExtension) {
        if (Test-Path -LiteralPath $Target) { throw "An application folder already exists at $Target" }
        return
    }
    Assert-RillFolder $Target
    Assert-RillFolder $Extension
    if (@(Get-ChildItem -LiteralPath $Target -Force).Count -ne 1) {
        throw 'Only a staged extension folder can be reused.'
    }
    foreach ($Item in Get-ChildItem -LiteralPath $Extension -Force) {
        if ($Item.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "Unexpected link at $Item" }
        if ($Item.Name -eq '_metadata' -and $Item.PSIsContainer) { continue } # Chrome-owned
        if ($Item.PSIsContainer -or !$Hashes.ContainsKey("extension\$($Item.Name)")) {
            throw "Unexpected staged extension item at $($Item.FullName)"
        }
    }
    foreach ($Name in $Hashes.Keys) {
        if (!$Name.StartsWith('extension\')) { continue }
        $Path = Join-Path $Target $Name
        if ((Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash -ne $Hashes[$Name]) {
            throw "The staged extension differs from the package at $Path"
        }
    }
}

# Record only new items. Update the journal on a non-replacing rename, so
# rollback also works partway through filling an extension-only directory.
function New-RillItem([string]$Path, [switch]$Folder) {
    if ($Folder) { $null = New-Item -Path $Path -ItemType Directory -Confirm:$false }
    $Item = [pscustomobject]@{ Path = $Path; Directory = $Folder.IsPresent; Hash = $null }
    $Created.Add($Item)
    return $Item
}

function Move-RillItem([string]$From, [string]$To, [bool]$Directory) {
    if ($Directory) { [IO.Directory]::Move($From, $To) }
    else { [IO.File]::Move($From, $To) }
    foreach ($Item in $Created) {
        if ($Item.Path -eq $From -or $Item.Path.StartsWith($From + '\', [StringComparison]::OrdinalIgnoreCase)) {
            $Item.Path = $To + $Item.Path.Substring($From.Length)
        }
    }
}

function Clear-RillInstallItems {
    for ($i = $Created.Count - 1; $i -ge 0; $i--) {
        $Item = $Created[$i]
        $Path = [IO.Path]::GetFullPath($Item.Path)
        $Temporary = $Path -eq $Work -or $Path.StartsWith($Work + '\', [StringComparison]::OrdinalIgnoreCase)
        if ($Installed -and !$Temporary) { continue }
        try {
            if ($Shortcuts.ContainsKey($Path)) { Assert-RillFolder $Menu }
            else {
                if (!$Temporary -and $Path -ne $Target -and
                    !$Path.StartsWith($Target + '\', [StringComparison]::OrdinalIgnoreCase)) {
                    throw 'Outside the installation'
                }
                for ($Dir = Split-Path -Parent $Path; $Dir -ne $Programs; $Dir = Split-Path -Parent $Dir) {
                    Assert-RillFolder $Dir
                }
                Assert-RillFolder $Programs
            }
            if (!(Test-Path -LiteralPath $Path)) { continue }
            if ($Item.Directory) {
                Assert-RillFolder $Path
                [IO.Directory]::Delete($Path, $false) # Never remove untracked children.
            } else {
                $Info = Get-Item -LiteralPath $Path -Force
                if ($Info.PSIsContainer -or ($Info.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
                    ($Item.Hash -and (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash -ne $Item.Hash)) {
                    throw 'File changed after installation'
                }
                [IO.File]::Delete($Path)
            }
        } catch { Write-Warning "Could not clean up $Path. $($_.Exception.Message)" }
    }
}

Add-Type -AssemblyName System.IO.Compression.FileSystem
$Zip = [IO.Compression.ZipFile]::OpenRead($Archive)
try {
    # Keep the archive open across verification and extraction.
    if ((Get-FileHash -LiteralPath $Archive -Algorithm SHA256).Hash -ne $Digest) {
        throw "The package doesn't match its SHA256 checksum."
    }
    foreach ($Entry in $Zip.Entries) {
        # package.py emits regular files in these directories only.
        if ($Entry.FullName -cnotmatch '^Rill/(?:Rill\.exe|rill-bridge\.exe|README\.md|THIRD-PARTY-NOTICES\.txt|(?:extension|media|media-notices)/[A-Za-z0-9_-][A-Za-z0-9_.-]*(?<!\.))\z' -or
            $Entry.Name -match '^(?:CON|PRN|AUX|NUL|COM[0-9]|LPT[0-9])(?:\.|$)') {
            throw "Unexpected package entry: $($Entry.FullName)"
        }
        $Name = $Entry.FullName.Substring(5).Replace('/', '\')
        if ($Hashes.ContainsKey($Name)) { throw "Duplicate package entry: $Name" }
        $Stream = $Entry.Open()
        try { $Hashes[$Name] = (Get-FileHash -Algorithm SHA256 -InputStream $Stream).Hash }
        finally { $Stream.Dispose() }
    }
    $Required = @('Rill.exe', 'rill-bridge.exe', 'extension\manifest.json', 'extension\worker.js')
    if (!$Core) { $Required += 'media\yt-dlp.exe', 'media\ffmpeg.exe', 'media\ffprobe.exe', 'media\deno.exe' }
    foreach ($Name in $Required) {
        if (!$Hashes.ContainsKey($Name)) { throw "Missing package entry: $Name" }
    }
    Assert-RillDestination
    if (!$PSCmdlet.ShouldProcess($Target, "Install $Package for this user")) { return }

    $null = [IO.Directory]::CreateDirectory($Programs)
    $null = New-RillItem $Work -Folder
    $null = New-RillItem $Stage -Folder
    foreach ($Name in $Hashes.Keys) {
        if ($UseStagedExtension -and $Name.StartsWith('extension\')) { continue }
        $Path = Join-Path $Stage $Name
        $Dir = Split-Path -Parent $Path
        if (!(Test-Path -LiteralPath $Dir)) { $null = New-RillItem $Dir -Folder }
        Assert-RillFolder $Dir
        $Entry = $Zip.GetEntry('Rill/' + $Name.Replace('\', '/'))
        # Journal only after exclusive creation, including any partially written file.
        $Output = [IO.File]::Open($Path, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write)
        try {
            $Item = New-RillItem $Path
            $Stream = $Entry.Open()
            try { $Stream.CopyTo($Output) } finally { $Stream.Dispose() }
        } finally { $Output.Dispose() }
        $Item.Hash = (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash
        if ($Item.Hash -ne $Hashes[$Name] -or (Get-Item -LiteralPath $Path).Length -ne $Entry.Length) {
            throw "Extraction verification failed for $Name"
        }
    }

    # Save links privately first. A COM error cannot replace an existing shortcut.
    if ($Shortcuts.Count) { $Shell = New-Object -ComObject WScript.Shell }
    foreach ($Path in $Shortcuts.Keys) {
        $TempLink = Join-Path $Work ([IO.Path]::GetFileName($Path))
        if (Test-Path -LiteralPath $TempLink) { throw "Unexpected file at $TempLink" }
        $Item = New-RillItem $TempLink
        $Link = $Shell.CreateShortcut($Item.Path)
        $Link.TargetPath = $Executable
        $Link.WorkingDirectory = $Target
        $Link.Arguments = $Shortcuts[$Path]
        $Link.IconLocation = "$Executable,0"
        $Link.Description = if ($Link.Arguments) { 'Select the Rill extension folder and copy the Chrome extensions page address' } else { 'Rill download manager' }
        $Link.Save()
        $Item.Hash = (Get-FileHash -LiteralPath $Item.Path -Algorithm SHA256).Hash
    }

    Assert-RillDestination
    if ($UseStagedExtension) {
        foreach ($Child in $Created) {
            if ([IO.Path]::GetDirectoryName($Child.Path) -eq $Stage) {
                Move-RillItem $Child.Path (Join-Path $Target ([IO.Path]::GetFileName($Child.Path))) $Child.Directory
            }
        }
    } else { Move-RillItem $Stage $Target $true }
    foreach ($Path in $Shortcuts.Keys) {
        Move-RillItem (Join-Path $Work ([IO.Path]::GetFileName($Path))) $Path $false
    }
    # Register last. Rill rolls back new keys on failure and preserves older registrations.
    if (!$NoBridge) {
        $Process = Start-Process -FilePath $Executable -ArgumentList '--enable-browser' -WindowStyle Hidden -PassThru -Wait
        if ($Process.ExitCode -ne 0) { throw 'The browser bridge could not be registered.' }
    }
    $Installed = $true
} finally {
    $Zip.Dispose()
    Clear-RillInstallItems
}
Write-Output "Installed $Executable"
Write-Output "Extension folder $Extension"
