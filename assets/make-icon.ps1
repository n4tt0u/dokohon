# dokohon icon generator.
# Builds the multi-size icon (assets/dokohon.ico) from the master art in
# assets/icon.png (user-approved artwork; full-bleed square PNG).
# Each ICO entry is a PNG-compressed resize of the master.
# Run: powershell -NoProfile -ExecutionPolicy Bypass -File assets\make-icon.ps1
param(
    [string]$AssetsDir = $PSScriptRoot
)
$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Drawing

$masterPath = Join-Path $AssetsDir "icon.png"
if (-not (Test-Path $masterPath)) { throw "master art not found: $masterPath" }
$master = [System.Drawing.Image]::FromFile($masterPath)
Write-Output "master: $($master.Width)x$($master.Height)"

function Render-ResizedPng([int]$size) {
    $bmp = New-Object System.Drawing.Bitmap($size, $size, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::HighQuality
    $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
    $g.DrawImage($master, 0, 0, $size, $size)
    $g.Dispose()
    $ms = New-Object System.IO.MemoryStream
    $bmp.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
    $bytes = $ms.ToArray()
    $ms.Dispose()
    $bmp.Dispose()
    return ,$bytes
}

# Multi-size ICO with PNG-compressed entries.
$sizes = @(16, 24, 32, 48, 64, 128, 256)
$images = New-Object System.Collections.ArrayList
foreach ($s in $sizes) {
    $png = Render-ResizedPng $s
    Write-Output "size $s png bytes: $($png.Length)"
    $null = $images.Add($png)
}
$master.Dispose()

$icoPath = Join-Path $AssetsDir "dokohon.ico"
$fs = [System.IO.File]::Create($icoPath)
$bw = New-Object System.IO.BinaryWriter($fs)
$bw.Write([UInt16]0)          # reserved
$bw.Write([UInt16]1)          # type: icon
$bw.Write([UInt16]$sizes.Count)
$offset = 6 + 16 * $sizes.Count
for ($i = 0; $i -lt $sizes.Count; $i++) {
    $s = $sizes[$i]
    $data = $images[$i]
    $bw.Write([byte]($(if ($s -ge 256) { 0 } else { $s })))  # width (0 = 256)
    $bw.Write([byte]($(if ($s -ge 256) { 0 } else { $s })))  # height
    $bw.Write([byte]0)        # palette colors
    $bw.Write([byte]0)        # reserved
    $bw.Write([UInt16]1)      # planes
    $bw.Write([UInt16]32)     # bits per pixel
    $bw.Write([UInt32]$data.Length)
    $bw.Write([UInt32]$offset)
    $offset += $data.Length
}
foreach ($data in $images) { $bw.Write([byte[]]$data) }
$bw.Flush(); $bw.Close(); $fs.Close()
Write-Output "wrote $icoPath"
