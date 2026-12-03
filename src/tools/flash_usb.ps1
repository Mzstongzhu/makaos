# Write the MAKAOS dual-partition image to a USB stick.
#
# Run in an ADMINISTRATOR PowerShell: writing to a physical drive needs it.
#
# The image already contains both partitions (FAT16 system + FAT32 data), so a
# single raw write produces a stick that boots, and whose data partition shows
# up in Explorer as MAKAOS-DATA.
#
# Usage:
#   .\flash_usb.ps1 -DiskNumber 1
#   .\flash_usb.ps1 -DiskNumber 1 -Image D:\MAKAOS\boot\makaos-usb.img

param(
    [Parameter(Mandatory = $true)][int]$DiskNumber,
    [string]$Image = "D:\MAKAOS\boot\makaos-usb.img"
)

$ErrorActionPreference = 'Stop'

if (-not (Test-Path $Image)) {
    Write-Host "image not found: $Image" -ForegroundColor Red
    exit 1
}

$disk = Get-Disk -Number $DiskNumber
$imgSize = (Get-Item $Image).Length

Write-Host "=== target ==="
Write-Host "  disk   : $DiskNumber  ($($disk.FriendlyName))"
Write-Host "  size   : $([math]::Round($disk.Size / 1GB, 2)) GB"
Write-Host "  bus    : $($disk.BusType)"
Write-Host "  image  : $([math]::Round($imgSize / 1MB, 1)) MB"
Write-Host ""

if ($disk.BusType -ne 'USB') {
    Write-Host "ABORT: disk $DiskNumber is $($disk.BusType), not USB." -ForegroundColor Red
    exit 1
}
if ($imgSize -gt $disk.Size) {
    Write-Host "ABORT: image is larger than the disk." -ForegroundColor Red
    exit 1
}

$ok = Read-Host "This ERASES disk $DiskNumber. Type YES to continue"
if ($ok -ne 'YES') {
    Write-Host "cancelled"
    exit 1
}

Write-Host ""
Write-Host "=== releasing the volumes ==="
Get-Partition -DiskNumber $DiskNumber -ErrorAction SilentlyContinue | ForEach-Object {
    try {
        Remove-Partition -DiskNumber $DiskNumber -PartitionNumber $_.PartitionNumber -Confirm:$false
        Write-Host "  removed partition $($_.PartitionNumber)"
    } catch {
        Write-Host "  could not remove partition $($_.PartitionNumber): $($_.Exception.Message)"
    }
}
Start-Sleep -Seconds 2
Update-HostStorageCache

Write-Host ""
Write-Host "=== writing ==="
$fs = [System.IO.File]::Open("\\.\PhysicalDrive$DiskNumber", 'Open', 'Write', 'Write')
try {
    $src = [System.IO.File]::OpenRead($Image)
    try {
        $buf = New-Object byte[] (4MB)
        $total = 0
        while (($n = $src.Read($buf, 0, $buf.Length)) -gt 0) {
            $fs.Write($buf, 0, $n)
            $total += $n
            Write-Progress -Activity "Writing MAKAOS" `
                -Status "$([math]::Round($total/1MB,1)) / $([math]::Round($imgSize/1MB,1)) MB" `
                -PercentComplete ([math]::Min(100, $total * 100 / $imgSize))
        }
        $fs.Flush()
    } finally { $src.Close() }
} finally { $fs.Close() }
Write-Progress -Activity "Writing MAKAOS" -Completed

Write-Host ""
Write-Host "=== done ===" -ForegroundColor Green
Start-Sleep -Seconds 2
Update-HostStorageCache
Start-Sleep -Seconds 1

Get-Partition -DiskNumber $DiskNumber -ErrorAction SilentlyContinue |
    Select-Object PartitionNumber, DriveLetter, @{N='SizeMB';E={[math]::Round($_.Size/1MB,1)}}, MbrType |
    Format-Table -AutoSize

Write-Host "The system partition holds MAKAOS; the data partition will appear"
Write-Host "in Explorer with the label MAKAOS-DATA once Windows assigns a letter."
