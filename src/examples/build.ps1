# Build the demo program for MAKAOS.
#
# Produces hello.elf, an ET_EXEC linked at 0x400000. The kernel copies it to
# that address and calls _start with a pointer to the service table.
#
# Usage:  .\build.ps1
$ErrorActionPreference = 'Stop'

$here = Split-Path -Parent $MyInvocation.MyCommand.Path
Push-Location $here
try {
    rustc --target x86_64-unknown-none -O -C panic=abort `
          -C relocation-model=static -C opt-level=z -C strip=symbols `
          -C link-arg=-Tlink.ld -C link-arg=--build-id=none -C link-arg=-no-pie `
          -o hello.elf progtest\main.rs
    if ($LASTEXITCODE -ne 0) { throw "rustc failed with exit code $LASTEXITCODE" }
    $size = (Get-Item hello.elf).Length
    Write-Host "built hello.elf ($size bytes)"
} finally {
    Pop-Location
}
