@echo off
chcp 65001 >nul
echo ============================================================
echo  MAKAOS USB flasher
echo  Target : USB disk 1 (Generic Flash Disk, 16 GB)
echo  Image  : D:\MAKAOS\boot\makaos-usb.img  (1024 MiB)
echo  Warning: this ERASES disk 1. Check Get-Disk first.
echo ============================================================
echo.
echo Requesting administrator rights...
powershell -NoProfile -ExecutionPolicy Bypass -Command "Start-Process -FilePath powershell.exe -Verb RunAs -ArgumentList '-NoProfile','-ExecutionPolicy','Bypass','-File','D:\MAKAOS\src\tools\flash_usb.ps1','-DiskNumber','1'"
if errorlevel 1 (
  echo Elevation was cancelled or failed.
  pause
)
echo.
echo An elevated window should now ask for confirmation.
echo Type YES there to write the image.
