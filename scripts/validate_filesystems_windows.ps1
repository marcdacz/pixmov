# Validate pixmov behavior on real FAT32 and exFAT volumes on Windows.
#
# For each filesystem this script creates a 128 MB expandable VHD under
# $env:RUNNER_TEMP with diskpart, attaches it, creates a primary partition,
# formats it (FAT32 or exFAT), assigns a free drive letter, runs the
# scripts/validate_filesystems.py scenario suite against the mounted volume,
# and always detaches the VHD again in a finally block. Any failure exits
# with a nonzero code so the CI step fails.

[CmdletBinding()]
param(
    [string]$Binary = "target/release/pixmov",
    [string]$OutputPrefix = "target/filesystem-validation"
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$ValidationScript = Join-Path $PSScriptRoot "validate_filesystems.py"

function Get-TempRoot {
    $runnerTemp = Get-Item -Path Env:RUNNER_TEMP -ErrorAction SilentlyContinue
    if ($runnerTemp -and -not [string]::IsNullOrWhiteSpace($runnerTemp.Value)) {
        return $runnerTemp.Value
    }
    return [System.IO.Path]::GetTempPath()
}

function Resolve-PythonCommand {
    foreach ($candidate in @("python3", "python")) {
        $command = Get-Command $candidate -ErrorAction SilentlyContinue
        if (-not $command) {
            continue
        }
        & $candidate --version *> $null
        if ($LASTEXITCODE -eq 0) {
            return $candidate
        }
    }
    throw "no working python interpreter found on PATH (tried python3 and python)"
}

function Invoke-Diskpart {
    param(
        [Parameter(Mandatory = $true)][string[]]$Lines,
        [Parameter(Mandatory = $true)][string]$Description,
        [Parameter(Mandatory = $true)][string]$ScriptPath
    )
    Set-Content -LiteralPath $ScriptPath -Value $Lines -Encoding ascii
    try {
        Write-Host "diskpart: $Description"
        $arguments = '/s "{0}"' -f $ScriptPath
        $proc = Start-Process -FilePath "diskpart" -ArgumentList $arguments -Wait -PassThru -NoNewWindow
        if ($proc.ExitCode -ne 0) {
            throw "diskpart failed during '$Description' with exit code $($proc.ExitCode)"
        }
    }
    finally {
        Remove-Item -LiteralPath $ScriptPath -Force -ErrorAction SilentlyContinue
    }
}

function Find-FreeDriveLetter {
    # Scan Z down to D for the first letter that is not already in use.
    foreach ($code in 90..68) {
        $letter = [string][char]$code
        if (-not (Test-Path -LiteralPath "$letter`:\")) {
            return $letter
        }
    }
    throw "no free drive letter found scanning Z down to D"
}

function Wait-ForVolume {
    param(
        [Parameter(Mandatory = $true)][string]$Letter,
        [int]$TimeoutSeconds = 30
    )
    $volumeRoot = "$Letter`:\"
    $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
    while ((Get-Date) -lt $deadline) {
        $ready = $false
        if (Test-Path -LiteralPath $volumeRoot) {
            try {
                $null = Get-ChildItem -LiteralPath $volumeRoot -ErrorAction Stop
                $ready = $true
            }
            catch {
                $ready = $false
            }
        }
        if ($ready) {
            Write-Host "volume $volumeRoot is mounted and readable"
            return
        }
        Start-Sleep -Milliseconds 500
    }
    throw "volume $volumeRoot did not become usable within $TimeoutSeconds seconds"
}

function Remove-FileWithRetry {
    param(
        [Parameter(Mandatory = $true)][string]$Path,
        [int]$Attempts = 5
    )
    for ($attempt = 1; $attempt -le $Attempts; $attempt++) {
        if (-not (Test-Path -LiteralPath $Path)) {
            return
        }
        try {
            Remove-Item -LiteralPath $Path -Force -ErrorAction Stop
            Write-Host "removed $Path"
            return
        }
        catch {
            Write-Host "retry $attempt of $Attempts removing ${Path}: $($_.Exception.Message)"
            Start-Sleep -Seconds 2
        }
    }
    if (Test-Path -LiteralPath $Path) {
        Write-Warning "could not remove $Path after $Attempts attempts"
    }
}

function Test-FilesystemVolume {
    param(
        [Parameter(Mandatory = $true)][string]$Label,
        [Parameter(Mandatory = $true)][string]$FileSystem,
        [Parameter(Mandatory = $true)][string]$VolumeLabel,
        [Parameter(Mandatory = $true)][string]$Python,
        [Parameter(Mandatory = $true)][string]$TempRoot
    )
    $vhdPath = Join-Path $TempRoot "pixmov-${Label}.vhd"
    if (Test-Path -LiteralPath $vhdPath) {
        Write-Host "filesystem ${Label}: removing existing vdisk $vhdPath"
        Remove-Item -LiteralPath $vhdPath -Force
    }
    $letter = Find-FreeDriveLetter
    Write-Host "filesystem ${Label}: creating a 128 MB vdisk at ${letter}: with diskpart"
    try {
        $createLines = @(
            "create vdisk file=`"$vhdPath`" maximum=128 type=expandable",
            "select vdisk file=`"$vhdPath`"",
            "attach vdisk",
            "create partition primary",
            "format fs=$FileSystem quick label=$VolumeLabel",
            "assign letter=$letter",
            "exit"
        )
        Invoke-Diskpart -Lines $createLines `
            -Description "create, attach and format the $Label vdisk" `
            -ScriptPath (Join-Path $TempRoot "pixmov-diskpart-create.txt")
        Wait-ForVolume -Letter $letter
        $outputPath = "$OutputPrefix-${Label}.txt"
        Write-Host "filesystem ${Label}: running validation scenarios on ${letter}:\"
        & $Python $ValidationScript --binary $Binary --mounted-dir "$letter`:\" --filesystem $Label --output $outputPath
        if ($LASTEXITCODE -ne 0) {
            throw "filesystem ${Label} validation exited with code $LASTEXITCODE"
        }
        Write-Host "filesystem ${Label}: validation passed"
    }
    finally {
        try {
            $detachLines = @(
                "select vdisk file=`"$vhdPath`"",
                "detach vdisk",
                "exit"
            )
            Invoke-Diskpart -Lines $detachLines `
                -Description "detach the $Label vdisk" `
                -ScriptPath (Join-Path $TempRoot "pixmov-diskpart-detach.txt")
        }
        catch {
            Write-Warning "failed to detach the $Label vdisk: $($_.Exception.Message)"
        }
        Remove-FileWithRetry -Path $vhdPath
    }
}

try {
    if (-not (Test-Path -LiteralPath $ValidationScript)) {
        throw "validation script not found: $ValidationScript"
    }
    $TempRoot = Get-TempRoot
    $Python = Resolve-PythonCommand
    Write-Host "using python command: $Python"
    $volumes = @(
        [pscustomobject]@{ Label = "fat32"; FileSystem = "fat32"; VolumeLabel = "PIXFAT32" },
        [pscustomobject]@{ Label = "exfat"; FileSystem = "exfat"; VolumeLabel = "PIXEXFAT" }
    )
    foreach ($volume in $volumes) {
        Test-FilesystemVolume -Label $volume.Label -FileSystem $volume.FileSystem `
            -VolumeLabel $volume.VolumeLabel -Python $Python -TempRoot $TempRoot
    }
    Write-Host "Windows filesystem validation passed"
    exit 0
}
catch {
    Write-Host "ERROR: $($_.Exception.Message)"
    exit 1
}
