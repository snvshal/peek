$ErrorActionPreference = "Stop"

$Repo = "snvshal/peek"
$Target = "x86_64-pc-windows-msvc"
$BinaryName = "peek.exe"
$InstallDir = Join-Path $env:LOCALAPPDATA "Programs\peek"

function Write-Info([string]$Message) {
    Write-Host "==> " -ForegroundColor Cyan -NoNewline
    Write-Host $Message
}

function Write-Ok([string]$Message) {
    Write-Host "✓ " -ForegroundColor Green -NoNewline
    Write-Host $Message
}

function Write-Fail([string]$Message) {
    Write-Host "Error: " -ForegroundColor Red -NoNewline
    Write-Host $Message
    exit 1
}

if ($env:PROCESSOR_ARCHITECTURE -ne "AMD64" -and $env:PROCESSOR_ARCHITEW6432 -ne "AMD64") {
    Write-Fail "Unsupported Windows architecture ($env:PROCESSOR_ARCHITECTURE). Prebuilt Windows binaries currently target x86_64 only."
}

$TempDir = Join-Path ([System.IO.Path]::GetTempPath()) ("peek-install-" + [System.Guid]::NewGuid().ToString("N"))

try {
    New-Item -ItemType Directory -Force -Path $TempDir | Out-Null

    Write-Info "Fetching latest release..."
    $Release = Invoke-RestMethod -Uri "https://api.github.com/repos/$Repo/releases/latest" -Headers @{ "User-Agent" = "peek-installer" }
    $RawTag = [string]$Release.tag_name
    $Version = $RawTag -replace '^v', ''
    if ([string]::IsNullOrWhiteSpace($Version) -or $Version -notmatch '^[0-9A-Za-z._-]+$') {
        Write-Fail "Could not parse latest release tag."
    }

    $ArchiveName = "peek-v$Version-$Target.zip"
    $BaseUrl = "https://github.com/$Repo/releases/download/v$Version"
    $ArchivePath = Join-Path $TempDir $ArchiveName
    $ChecksumPath = Join-Path $TempDir "$ArchiveName.sha256"

    Write-Info "Downloading $ArchiveName..."
    Invoke-WebRequest -Uri "$BaseUrl/$ArchiveName" -OutFile $ArchivePath -UseBasicParsing
    Invoke-WebRequest -Uri "$BaseUrl/$ArchiveName.sha256" -OutFile $ChecksumPath -UseBasicParsing

    if (-not (Test-Path $ArchivePath) -or (Get-Item $ArchivePath).Length -eq 0) {
        Write-Fail "Download failed (empty archive)."
    }

    $ExpectedHash = ((Get-Content -Path $ChecksumPath -Raw).Trim() -split '\s+')[0].ToLowerInvariant()
    if ($ExpectedHash -notmatch '^[0-9a-f]{64}$') {
        Write-Fail "Invalid checksum format."
    }
    $ActualHash = (Get-FileHash -Path $ArchivePath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($ActualHash -ne $ExpectedHash) {
        Write-Fail "Checksum verification failed (expected $ExpectedHash, got $ActualHash)."
    }

    Write-Info "Extracting..."
    $ExtractDir = Join-Path $TempDir "extracted"
    Expand-Archive -Path $ArchivePath -DestinationPath $ExtractDir -Force

    $SourceBinary = Join-Path $ExtractDir $BinaryName
    if (-not (Test-Path $SourceBinary)) {
        $Found = Get-ChildItem -Path $ExtractDir -Filter $BinaryName -Recurse -File | Select-Object -First 1
        if ($null -eq $Found) {
            Write-Fail "Could not find $BinaryName in archive."
        }
        $SourceBinary = $Found.FullName
    }

    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    $DestBinary = Join-Path $InstallDir $BinaryName
    try {
        Move-Item -Path $SourceBinary -Destination $DestBinary -Force
    } catch {
        Write-Fail "Could not install to $DestBinary (if peek.exe is running, close it and retry): $($_.Exception.Message)"
    }
    Write-Ok "Installed to: $DestBinary"

    $UserPath = [Environment]::GetEnvironmentVariable("Path", "User")
    $PathParts = @()
    if (-not [string]::IsNullOrEmpty($UserPath)) {
        $PathParts = $UserPath -split ';' | ForEach-Object { $_.Trim().TrimEnd('\') }
    }
    $NormalizedInstall = $InstallDir.Trim().TrimEnd('\')
    if ($PathParts -notcontains $NormalizedInstall) {
        $NewUserPath = if ([string]::IsNullOrEmpty($UserPath)) {
            $InstallDir
        } else {
            "$UserPath;$InstallDir"
        }
        [Environment]::SetEnvironmentVariable("Path", $NewUserPath, "User")
        if (($env:Path -split ';' | ForEach-Object { $_.Trim().TrimEnd('\') }) -notcontains $NormalizedInstall) {
            $env:Path = "$env:Path;$InstallDir"
        }
        Write-Ok "Added $InstallDir to your user PATH (open a new terminal if needed)."
    }

    Write-Host ""
    Write-Ok "Done! Run 'peek' to explore files."
} finally {
    if (Test-Path $TempDir) {
        Remove-Item -Recurse -Force $TempDir -ErrorAction SilentlyContinue
    }
}
