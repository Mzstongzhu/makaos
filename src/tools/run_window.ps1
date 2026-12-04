# Run MAKAOS on top of Windows without rebooting.
#
# QEMU emulates the whole machine, so Windows keeps running. The guest gets a
# real display, reachable in a window or a browser, and a real keyboard.
#
# Display options, in order of reliability on this machine:
#
#   -Mode vnc      VNC on 127.0.0.1:5901. Open it with any VNC viewer, or with
#                  the browser URL printed below. This is the default because
#                  the SDL backend fails to start the guest here: with
#                  -display sdl the guest never reaches the kernel, while VNC
#                  boots normally.
#   -Mode sdl      Native SDL window. Try it if you install an SDL build that
#                  works on your setup; it is the nicer experience when it does.
#   -Mode none     No display. Useful together with -Serial to watch the log.
#
# Usage:
#   .\run_window.ps1                     boot the USB image over VNC
#   .\run_window.ps1 -Usb                boot the physical USB stick instead
#   .\run_window.ps1 -Mode sdl           try a native window
#   .\run_window.ps1 -Q35                use q35 (AHCI only; disk falls back to RAM)

param(
    [string]$Image = "D:\MAKAOS\boot\makaos-usb.img",
    [ValidateSet('vnc', 'sdl', 'none')][string]$Mode = 'vnc',
    [string]$Firmware = "D:\MAKAOS-DEV\run\ovmf.fd",
    [switch]$Usb,
    [int]$UsbDisk = 1,
    [int]$MemoryMB = 512,
    [switch]$Q35,
    [int]$VncPort = 5901,
    [switch]$Serial
)

$ErrorActionPreference = 'Stop'

$qemu = $null
foreach ($candidate in @(
        'C:\Program Files\qemu\qemu-system-x86_64.exe',
        'D:\Program Files\qemu\qemu-system-x86_64.exe')) {
    if (Test-Path $candidate) { $qemu = $candidate; break }
}
if (-not $qemu) {
    $cmd = Get-Command qemu-system-x86_64.exe -ErrorAction SilentlyContinue
    if ($cmd) { $qemu = $cmd.Source }
}
if (-not $qemu) {
    Write-Host "qemu-system-x86_64.exe not found." -ForegroundColor Red
    exit 1
}

if (-not (Test-Path $Firmware)) {
    Write-Host "UEFI firmware not found: $Firmware" -ForegroundColor Red
    Write-Host "Point -Firmware at an OVMF/edk2 image, such as share\edk2-x86_64-code.fd."
    exit 1
}

$logDir = Split-Path $Firmware -Parent
$serialLog = Join-Path $logDir 'makaos-run.log'
if (Test-Path $serialLog) { Remove-Item $serialLog -Force -ErrorAction SilentlyContinue }

$machine = if ($Q35) { 'q35' } else { 'pc' }

$qargs = @(
    '-m', "$MemoryMB" + 'M',
    '-machine', $machine,
    '-drive', "if=pflash,format=raw,unit=0,readonly=on,file=$Firmware",
    '-no-reboot'
)

switch ($Mode) {
    'vnc' {
        $displayNumber = $VncPort - 5900
        $qargs += @('-display', 'none', '-vnc', "127.0.0.1:$displayNumber")
    }
    'sdl' { $qargs += @('-display', 'sdl') }
    'none' { $qargs += @('-display', 'none') }
}

if ($Serial) {
    # `stdio` would fight the window for the console; a file works in both.
    $qargs += @('-serial', 'stdio', '-monitor', 'none')
} else {
    $qargs += @('-serial', "file:$serialLog")
}

if ($Usb) {
    Write-Host "Booting the physical USB stick (disk $UsbDisk)." -ForegroundColor Yellow
    Write-Host "Opening a physical drive needs an admin shell; otherwise use the image."
    $qargs += @('-drive', "if=ide,file=\\.\PhysicalDrive$UsbDisk,format=raw,cache=none")
} else {
    if (-not (Test-Path $Image)) {
        Write-Host "image not found: $Image" -ForegroundColor Red
        exit 1
    }
    $qargs += @('-drive', "if=ide,file=$Image,format=raw")
}

Write-Host ""
Write-Host "MAKAOS is starting under Windows. Nothing is lost; close the viewer" -ForegroundColor Green
Write-Host "and stop the process to return to what you were doing." -ForegroundColor Green
Write-Host ""
Write-Host "  source  : $(if ($Usb) { "physical USB disk $UsbDisk" } else { $Image })"
Write-Host "  machine : $machine"
Write-Host "  memory  : $MemoryMB MB"

if ($Mode -eq 'vnc') {
    Write-Host ""
    Write-Host "  Connect with a VNC viewer to 127.0.0.1:$VncPort" -ForegroundColor Cyan
    Write-Host "  or open in a browser (noVNC): http://127.0.0.1:$VncPort/vnc.html" -ForegroundColor Cyan
    Write-Host ""
    Write-Host "  Keyboard note: some remote viewers swallow the arrow and page keys."
    Write-Host "  If they do not arrive, run 'kbdlog' inside MAKAOS to see whether the"
    Write-Host "  guest received them at all."
}
if (-not $Serial) {
    Write-Host ""
    Write-Host "  serial log: $serialLog"
}

Write-Host ""

& $qemu @qargs
