# Draws the Glasshaven logo (a doorway in a glass house, white on a glass tile) and writes
# assets\glasshaven.ico (all sizes) and assets\glasshaven.png (512 px).
#
#   powershell -ExecutionPolicy Bypass -File .\assets\make-logo.ps1

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing

function New-Color($a, $r, $g, $b) { [System.Drawing.Color]::FromArgb($a, $r, $g, $b) }
function New-Point($x, $y) { New-Object System.Drawing.PointF([single]$x, [single]$y) }

# A polygon with rounded corners: each corner is (x, y, radius).
function New-RoundedShape($corners) {
    $path = New-Object System.Drawing.Drawing2D.GraphicsPath
    $n = $corners.Count
    for ($i = 0; $i -lt $n; $i++) {
        $p = $corners[$i]; $a = $corners[($i + $n - 1) % $n]; $b = $corners[($i + 1) % $n]
        $da = [Math]::Sqrt([Math]::Pow($a[0] - $p[0], 2) + [Math]::Pow($a[1] - $p[1], 2))
        $db = [Math]::Sqrt([Math]::Pow($b[0] - $p[0], 2) + [Math]::Pow($b[1] - $p[1], 2))
        $r = $p[2]
        $in = New-Point ($p[0] + ($a[0] - $p[0]) * $r / $da) ($p[1] + ($a[1] - $p[1]) * $r / $da)
        $out = New-Point ($p[0] + ($b[0] - $p[0]) * $r / $db) ($p[1] + ($b[1] - $p[1]) * $r / $db)
        $mid = New-Point $p[0] $p[1]
        $path.AddBezier($in, $mid, $mid, $out)
    }
    $path.CloseFigure()
    $path
}

# Everything is laid out on a 256 x 256 grid and scaled to the size asked for.
function New-Logo([int]$size) {
    $big = $size * 4   # draw large, shrink for smooth edges
    $bmp = New-Object System.Drawing.Bitmap($big, $big)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.SmoothingMode = 'AntiAlias'
    $g.PixelOffsetMode = 'HighQuality'
    $g.ScaleTransform($big / 256, $big / 256)
    $small = $size -le 32

    # Matches the dock's monotone icons: a white glyph on a glass tile,
    # outline crisp, inner detail solid, main fill faint.
    $top = New-Point 30 0; $bottom = New-Point 226 256
    $tile = New-RoundedShape @( @(8, 8, 64), @(248, 8, 64), @(248, 248, 64), @(8, 248, 64) )

    # Smoked glass body, lighter where the light falls
    $body = New-Object System.Drawing.Drawing2D.LinearGradientBrush($top, $bottom, (New-Color 178 128 138 156), (New-Color 205 30 34 46))
    $g.FillPath($body, $tile)

    $g.SetClip($tile)
    # Glossy reflection over the top, with a curved lower edge
    $gloss = New-Object System.Drawing.Drawing2D.GraphicsPath
    $gloss.AddLine(0, 0, 256, 0)
    $gloss.AddLine(256, 0, 256, 74)
    $gloss.AddBezier(256, 74, 180, 112, 80, 120, 0, 150)
    $gloss.CloseFigure()
    $shine = New-Object System.Drawing.Drawing2D.LinearGradientBrush((New-Point 0 0), (New-Point 0 156), (New-Color 100 255 255 255), (New-Color 14 255 255 255))
    $g.FillPath($shine, $gloss)

    # Light pooling along the bottom edge
    $pool = New-Object System.Drawing.Drawing2D.GraphicsPath
    $pool.AddEllipse(20, 196, 216, 108)
    $lift = New-Object System.Drawing.Drawing2D.PathGradientBrush($pool)
    $lift.CenterColor = New-Color 90 205 222 255
    $lift.SurroundColors = [System.Drawing.Color[]]@((New-Color 0 205 222 255))
    $g.FillPath($lift, $pool)
    $g.ResetClip()

    # Bevelled rim: bright where light enters and leaves, dim in between
    $rim = New-Object System.Drawing.Drawing2D.LinearGradientBrush($top, $bottom, [System.Drawing.Color]::White, [System.Drawing.Color]::White)
    $blend = New-Object System.Drawing.Drawing2D.ColorBlend(4)
    $blend.Colors = [System.Drawing.Color[]]@((New-Color 240 255 255 255), (New-Color 55 255 255 255), (New-Color 35 255 255 255), (New-Color 170 255 255 255))
    $blend.Positions = [single[]]@(0, 0.36, 0.68, 1)
    $rim.InterpolationColors = $blend
    $edge = New-Object System.Drawing.Pen($rim, [single]$(if ($small) { 256.0 / $size } else { 5 }))
    $g.DrawPath($edge, $tile)

    $corners = @( @(128, 52, 14), @(204, 118, 10), @(204, 200, 20), @(52, 200, 20), @(52, 118, 10) )
    $house = New-RoundedShape $corners
    $width = if ($small) { [Math]::Max(11.0, 256.0 / $size * 1.25) } else { 11 }

    # Arched door
    $door = New-Object System.Drawing.Drawing2D.GraphicsPath
    $door.AddArc(104, 126, 48, 48, 180, 180)
    $door.AddLine(152, 200, 104, 200)
    $door.CloseFigure()

    # Soft shadow, so the glyph floats above the glass
    if (-not $small) {
        foreach ($step in 1..4) {
            $shadow = New-Object System.Drawing.Pen((New-Color 14 8 10 20), [single](11 + $step * 3))
            $shadow.LineJoin = 'Round'
            $state = $g.Save()
            $g.TranslateTransform(0, 6)
            $g.DrawPath($shadow, $house)
            $g.Restore($state)
        }
    }

    $frost = New-Object System.Drawing.Drawing2D.LinearGradientBrush((New-Point 0 52), (New-Point 0 200), (New-Color 100 255 255 255), (New-Color 30 255 255 255))
    $g.FillPath($frost, $house)
    $white = New-Object System.Drawing.Drawing2D.LinearGradientBrush((New-Point 0 44), (New-Point 0 208), (New-Color 255 255 255 255), (New-Color 255 214 226 246))
    $line = New-Object System.Drawing.Pen($white, [single]$width)
    $line.LineJoin = 'Round'
    $g.DrawPath($line, $house)
    $g.FillPath($white, $door)

    $g.Dispose()
    $out = New-Object System.Drawing.Bitmap($size, $size)
    $g = [System.Drawing.Graphics]::FromImage($out)
    $g.InterpolationMode = 'HighQualityBicubic'
    $g.PixelOffsetMode = 'HighQuality'
    $g.DrawImage($bmp, 0, 0, $size, $size)
    $g.Dispose(); $bmp.Dispose()
    $out
}

$sizes = 16, 20, 24, 32, 40, 48, 64, 128, 256
$images = foreach ($s in $sizes) {
    $b = New-Logo $s
    $m = New-Object System.IO.MemoryStream
    $b.Save($m, [System.Drawing.Imaging.ImageFormat]::Png)
    $b.Dispose()
    , $m.ToArray()
}

# .ico: a header, one 16-byte entry per size, then the PNG images.
$ico = New-Object System.IO.MemoryStream
$w = New-Object System.IO.BinaryWriter($ico)
$w.Write([uint16]0); $w.Write([uint16]1); $w.Write([uint16]$sizes.Count)
$offset = 6 + 16 * $sizes.Count
for ($i = 0; $i -lt $sizes.Count; $i++) {
    $d = if ($sizes[$i] -ge 256) { 0 } else { $sizes[$i] }
    $w.Write([byte]$d); $w.Write([byte]$d); $w.Write([byte]0); $w.Write([byte]0)
    $w.Write([uint16]1); $w.Write([uint16]32)
    $w.Write([uint32]$images[$i].Length); $w.Write([uint32]$offset)
    $offset += $images[$i].Length
}
foreach ($img in $images) { $w.Write([byte[]]$img) }
$w.Flush()
[System.IO.File]::WriteAllBytes((Join-Path $PSScriptRoot 'glasshaven.ico'), $ico.ToArray())

$png = New-Logo 512
$png.Save((Join-Path $PSScriptRoot 'glasshaven.png'), [System.Drawing.Imaging.ImageFormat]::Png)
$png.Dispose()
'Logo written.'
