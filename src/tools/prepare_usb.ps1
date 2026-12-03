# Prepare the MAKAOS USB stick: system partition plus data partition.
#
# Run this in an ADMINISTRATOR PowerShell. Creating and formatting partitions
# needs elevation, which the normal session that built the image does not have.
#
# What it does:
#   1. Checks that disk <N> really is the USB stick, and refuses anything else.
#   2. Writes the MAKAOS image to the start of the disk (system partition).
#   3. Creates a FAT32 partition for the remaining space and mounts it.
#
# The data partition is FAT32 on purpose: MAKAOS can read and write it, and so
# can Windows, which makes it the natural place to drop programs.
#
# Usage:
#   .\prepare_usb.ps1 -DiskNumber 1
#   .\prepare_usb.ps1 -DiskNumber 1 -SkipImage      (keep the existing system partition)

param(
    [Parameter(Mandatory = $true)][int]$DiskNumber,
    [string]$Image = "D:\MAKAOS\boot\makaos.img",
    [switch]$SkipImage
)

$ErrorActionPreference = 'Stop'

function Fail($msg) {
    Write-Host ""
    Write-Host "ABORT: $msg" -ForegroundColor Red
    exit 1
}

# --- verify the target ---------------------------------------------------
if (-not (Test-Path $Image)) { Fail "image not found: $Image" }

$disk = Get-Disk -Number $DiskNumber
Write-Host "=== target disk ==="
Write-Host "  number : $($disk.Number)"
Write-Host "  name   : $($disk.FriendlyName)"
Write-Host "  size   : $([math]::Round($disk.Size / 1GB, 2)) GB"
Write-Host "  bus    : $($disk.BusType)"

if ($disk.BusType -ne 'USB') {
    Fail "disk $DiskNumber is a $($disk.BusType) disk, not USB. Refusing to touch it."
}

$confirm = Read-Host "This ERASES disk $DiskNumber. Type YES to continue"
if ($confirm -ne 'YES') { Fail "not confirmed" }

# --- write the image -----------------------------------------------------
if (-not $SkipImage) {
    $imgSize = (Get-Item $Image).Length
    if ($imgSize -gt $disk.Size) { Fail "image is larger than the disk" }

    Write-Host ""
    Write-Host "=== writing $([math]::Round($imgSize/1MB,1)) MB image ==="

    # Every volume on the disk must let go before the raw write can proceed.
    Get-Partition -DiskNumber $DiskNumber -ErrorAction SilentlyContinue |
        ForEach-Object { Remove-Partition -DiskNumber $DiskNumber -PartitionNumber $_.PartitionNumber -Confirm:$false }

    $fs = [System.IO.File]::Open("\\.\PhysicalDrive$DiskNumber", 'Open', 'Write', 'Write')
    try {
        $src = [System.IO.File]::OpenRead($Image)
        try {
            $buf = New-Object byte[] (4MB)
            $total = 0
            while (($n = $src.Read($buf, 0, $buf.Length)) -gt 0) {
                $fs.Write($buf, 0, $n)
                $total += $n
                Write-Progress -Activity "Writing image" `
                    -PercentComplete ($total * 100 / $imgSize)
            }
            $fs.Flush()
        } finally { $src.Close() }
    } finally { $fs.Close() }
    Write-Progress -Activity "Writing image" -Completed
    Write-Host "  wrote $([math]::Round($total / 1MB, 1)) MB"
}

# --- data partition ------------------------------------------------------
Write-Host ""
Write-Host "=== creating the data partition ==="

Update-HostStorageCache
$disk = Get-Disk -Number $DiskNumber
$parts = Get-Partition -DiskNumber $DiskNumber | Sort-Object Offset
if (-not $parts) { Fail "no partition table found after writing the image" }

$sys = $parts[0]
$sysEnd = $sys.Offset + $sys.Size
# Start on a 1 MiB boundary: FAT likes aligned partitions, and it keeps the
# data partition clear of the system partition's last sector.
$dataOffset = [math]::Ceiling($sysEnd / 1MB) * 1MB
$dataSize = $disk.Size - $dataOffset

Write-Host "  system partition : offset $([math]::Round($sys.Offset/1MB,1)) MB, $([math]::Round($sys.Size/1MB,1)) MB"
Write-Host "  data partition   : offset $([math]::Round($dataOffset/1MB,1)) MB, $([math]::Round($dataSize/1GB,2)) GB"

if ($parts.Count -gt 1) {
    Write-Host "  a data partition already exists; leaving it alone"
} else {
    $dp = New-Partition -DiskNumber $DiskNumber -Offset $dataOffset -Size $dataSize -AssignDriveLetter
    Write-Host "  created partition $($dp.PartitionNumber) -> $($dp.DriveLetter):"
    Start-Sleep -Seconds 2
    Format-Volume -Partition $dp -FileSystem FAT32 -NewFileSystemLabel 'MAKAOS-DATA' -Confirm:$false | Out-Null
    Write-Host "  formatted as FAT32, label MAKAOS-DATA"
}

Write-Host ""
Write-Host "=== result ==="
Get-Partition -DiskNumber $DiskNumber |
    Select-Object PartitionNumber, DriveLetter,
        @{N = 'SizeMB'; E = { [math]::Round($_.Size / 1MB, 1) } }, Type |
    Format-Table -AutoSize

Write-Host "The system partition holds MAKAOS; the data partition is FAT32 and"
Write-Host "will appear in Explorer with the label MAKAOS-DATA."
