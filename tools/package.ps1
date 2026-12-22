# Builds dist\Spectrum-Setup-<version>.exe: the installer with the app files appended.
# Usage (PowerShell, from the repository root):  powershell -NoProfile -File tools\package.ps1
$ErrorActionPreference = 'Stop'
Set-Location (Split-Path $PSScriptRoot -Parent)

cargo build --release
if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }

$version = (Select-String -Path Cargo.toml -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
$rel = 'target\release'

# name inside the installer -> file on disk
$files = [ordered]@{
    'spectrum.exe'      = "$rel\spectrum.exe"
    'LICENSE'           = 'LICENSE'
}

$body = New-Object System.IO.MemoryStream
$w = New-Object System.IO.BinaryWriter($body)
foreach ($name in $files.Keys) {
    $nameBytes = [System.Text.Encoding]::UTF8.GetBytes($name)
    $data = [System.IO.File]::ReadAllBytes((Resolve-Path $files[$name]))
    $w.Write([uint16]$nameBytes.Length); $w.Write($nameBytes)
    $w.Write([uint32]$data.Length);      $w.Write($data)
}
$w.Flush()

New-Item -ItemType Directory -Force dist | Out-Null
$out = "dist\Spectrum-Setup-$version.exe"
$exe = New-Object System.IO.FileStream((Join-Path (Get-Location) $out), 'Create')
$bytes = [System.IO.File]::ReadAllBytes((Resolve-Path "$rel\spectrum-setup.exe"))
$exe.Write($bytes, 0, $bytes.Length)
$exe.Write($body.ToArray(), 0, [int]$body.Length)
$exe.Write([System.BitConverter]::GetBytes([uint64]$body.Length), 0, 8)
$exe.Write([System.Text.Encoding]::ASCII.GetBytes('SPECSETP'), 0, 8)
$exe.Close()

$mb = [math]::Round((Get-Item $out).Length / 1MB, 1)
"Built $out ($mb MB, $($files.Count) files)"
(Get-FileHash $out -Algorithm SHA256).Hash + "  " + (Split-Path $out -Leaf)
