# BHOJANTRA Graphical Splash Window (WinForms - zero external dependencies)
# Displays the real bhojantra-logo.png with a live emerald-to-gold progress bar
# synced to a status file written by INSTALL_BHOJANTRA.cmd / INSTALL_ALL.cmd.
param(
    [string]$StatusFile = "",
    [string]$LogoPath = "",
    [string]$Version = "1.1.1",
    [string]$Subtitle = "Hospitality Suite Installer"
)

try {
    Add-Type -AssemblyName System.Windows.Forms
    Add-Type -AssemblyName System.Drawing
    [System.Windows.Forms.Application]::EnableVisualStyles()

    $bgColor     = [System.Drawing.Color]::FromArgb(14, 26, 22)
    $borderOuter = [System.Drawing.Color]::FromArgb(30, 138, 88)
    $borderGold  = [System.Drawing.Color]::FromArgb(217, 149, 79)
    $trackColor  = [System.Drawing.Color]::FromArgb(29, 48, 41)
    $creamColor  = [System.Drawing.Color]::FromArgb(245, 237, 224)
    $mutedColor  = [System.Drawing.Color]::FromArgb(163, 184, 174)
    $accentGreen = [System.Drawing.Color]::FromArgb(62, 207, 142)
    $accentGold  = [System.Drawing.Color]::FromArgb(230, 159, 60)
    $errorRed    = [System.Drawing.Color]::FromArgb(235, 87, 87)

    $form = New-Object System.Windows.Forms.Form
    $form.Text = "BHOJANTRA v$Version Installer"
    $form.Size = New-Object System.Drawing.Size(548, 286)
    $form.StartPosition = [System.Windows.Forms.FormStartPosition]::CenterScreen
    $form.FormBorderStyle = [System.Windows.Forms.FormBorderStyle]::None
    $form.BackColor = $bgColor
    $form.TopMost = $true
    $form.ShowInTaskbar = $true
    $form.Opacity = 0.0

    # Rounded window corners via pure GDI+ GraphicsPath (no P/Invoke needed)
    $path = New-Object System.Drawing.Drawing2D.GraphicsPath
    $rad = 18
    $d = $rad * 2
    $w = $form.Width
    $h = $form.Height
    $path.AddArc(0, 0, $d, $d, 180, 90)
    $path.AddArc($w - $d, 0, $d, $d, 270, 90)
    $path.AddArc($w - $d, $h - $d, $d, $d, 0, 90)
    $path.AddArc(0, $h - $d, $d, $d, 90, 90)
    $path.CloseFigure()
    $form.Region = New-Object System.Drawing.Region($path)

    # Enable DoubleBuffered on the form via reflection to prevent flicker
    $prop = $form.GetType().GetProperty("DoubleBuffered", [System.Reflection.BindingFlags]"Instance,NonPublic")
    if ($prop) { $prop.SetValue($form, $true, $null) }

    # Subtle close button (closes splash card only; does not interrupt install)
    $btnClose = New-Object System.Windows.Forms.Label
    $btnClose.Text = "X"
    $btnClose.Font = New-Object System.Drawing.Font("Segoe UI", 9, [System.Drawing.FontStyle]::Bold)
    $btnClose.ForeColor = $mutedColor
    $btnClose.BackColor = [System.Drawing.Color]::Transparent
    $btnClose.Size = New-Object System.Drawing.Size(28, 24)
    $btnClose.Location = New-Object System.Drawing.Point(508, 10)
    $btnClose.TextAlign = [System.Drawing.ContentAlignment]::MiddleCenter
    $btnClose.Cursor = [System.Windows.Forms.Cursors]::Hand
    $btnClose.Add_Click({ $form.Close() })
    $btnClose.Add_MouseEnter({ $btnClose.ForeColor = $creamColor })
    $btnClose.Add_MouseLeave({ $btnClose.ForeColor = $mutedColor })
    $form.Controls.Add($btnClose)

    # Real BHOJANTRA logo PNG
    $script:logoImg = $null
    if ($LogoPath -and (Test-Path -LiteralPath $LogoPath)) {
        try {
            $fs = [System.IO.File]::OpenRead($LogoPath)
            $raw = [System.Drawing.Image]::FromStream($fs)
            $script:logoImg = New-Object System.Drawing.Bitmap($raw)
            $raw.Dispose()
            $fs.Dispose()
            $pic = New-Object System.Windows.Forms.PictureBox
            $pic.Image = $script:logoImg
            $pic.SizeMode = [System.Windows.Forms.PictureBoxSizeMode]::Zoom
            $pic.BackColor = [System.Drawing.Color]::Transparent
            $pic.Location = New-Object System.Drawing.Point(44, 24)
            $pic.Size = New-Object System.Drawing.Size(460, 128)
            $form.Controls.Add($pic)
        } catch {
            $script:logoImg = $null
        }
    }

    if (-not $script:logoImg) {
        $lblFallback = New-Object System.Windows.Forms.Label
        $lblFallback.Text = "BHOJANTRA"
        $lblFallback.Font = New-Object System.Drawing.Font("Segoe UI", 28, [System.Drawing.FontStyle]::Bold)
        $lblFallback.ForeColor = $accentGreen
        $lblFallback.BackColor = [System.Drawing.Color]::Transparent
        $lblFallback.Location = New-Object System.Drawing.Point(44, 52)
        $lblFallback.Size = New-Object System.Drawing.Size(460, 64)
        $lblFallback.TextAlign = [System.Drawing.ContentAlignment]::MiddleCenter
        $form.Controls.Add($lblFallback)
    }

    # Subtitle & version
    $lblTitle = New-Object System.Windows.Forms.Label
    $lblTitle.Text = "$Subtitle   |   v$Version"
    $lblTitle.Font = New-Object System.Drawing.Font("Segoe UI", 9.5, [System.Drawing.FontStyle]::Bold)
    $lblTitle.ForeColor = $accentGold
    $lblTitle.BackColor = [System.Drawing.Color]::Transparent
    $lblTitle.Location = New-Object System.Drawing.Point(44, 158)
    $lblTitle.Size = New-Object System.Drawing.Size(460, 22)
    $lblTitle.TextAlign = [System.Drawing.ContentAlignment]::MiddleCenter
    $form.Controls.Add($lblTitle)

    # Live stage caption
    $lblStage = New-Object System.Windows.Forms.Label
    $lblStage.Text = "Preparing BHOJANTRA installation..."
    $lblStage.Font = New-Object System.Drawing.Font("Segoe UI", 9.5, [System.Drawing.FontStyle]::Regular)
    $lblStage.ForeColor = $creamColor
    $lblStage.BackColor = [System.Drawing.Color]::Transparent
    $lblStage.Location = New-Object System.Drawing.Point(44, 186)
    $lblStage.Size = New-Object System.Drawing.Size(392, 22)
    $lblStage.TextAlign = [System.Drawing.ContentAlignment]::MiddleLeft
    $form.Controls.Add($lblStage)

    # Percentage label
    $lblPct = New-Object System.Windows.Forms.Label
    $lblPct.Text = "0%"
    $lblPct.Font = New-Object System.Drawing.Font("Segoe UI", 9.5, [System.Drawing.FontStyle]::Bold)
    $lblPct.ForeColor = $accentGreen
    $lblPct.BackColor = [System.Drawing.Color]::Transparent
    $lblPct.Location = New-Object System.Drawing.Point(440, 186)
    $lblPct.Size = New-Object System.Drawing.Size(64, 22)
    $lblPct.TextAlign = [System.Drawing.ContentAlignment]::MiddleRight
    $form.Controls.Add($lblPct)

    # Footer
    $lblFoot = New-Object System.Windows.Forms.Label
    $lblFoot.Text = "restr.agrigence.in   |   Existing %APPDATA% user data is preserved"
    $lblFoot.Font = New-Object System.Drawing.Font("Segoe UI", 8.2, [System.Drawing.FontStyle]::Regular)
    $lblFoot.ForeColor = $mutedColor
    $lblFoot.BackColor = [System.Drawing.Color]::Transparent
    $lblFoot.Location = New-Object System.Drawing.Point(44, 240)
    $lblFoot.Size = New-Object System.Drawing.Size(460, 20)
    $lblFoot.TextAlign = [System.Drawing.ContentAlignment]::MiddleCenter
    $form.Controls.Add($lblFoot)

    # State variables
    $script:targetPct = 4
    $script:shownPct  = 0.0
    $script:closing   = $false
    $script:closeAt   = $null
    $script:isError   = $false
    $script:startTime = [DateTime]::UtcNow

    # Custom paint for double emerald/gold border + rounded gradient progress bar
    $form.Add_Paint({
        param($sender, $e)
        $g = $e.Graphics
        $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias

        # Outer border + inner subtle gold trim
        $outerPen = New-Object System.Drawing.Pen($borderOuter, 2)
        $g.DrawRectangle($outerPen, 1, 1, $form.Width - 3, $form.Height - 3)
        $outerPen.Dispose()

        $innerPen = New-Object System.Drawing.Pen([System.Drawing.Color]::FromArgb(80, $borderGold.R, $borderGold.G, $borderGold.B), 1)
        $g.DrawLine($innerPen, 44, 154, $form.Width - 44, 154)
        $innerPen.Dispose()

        # Progress bar track
        $bx = 44; $by = 216; $bw = 460; $bh = 12
        $trackBrush = New-Object System.Drawing.SolidBrush($trackColor)
        $g.FillRectangle($trackBrush, $bx, $by, $bw, $bh)
        $trackBrush.Dispose()

        # Progress bar gradient fill
        $fillW = [int][Math]::Round(($bw * [Math]::Min(100.0, [Math]::Max(0.0, $script:shownPct))) / 100.0)
        if ($fillW -gt 1) {
            $rect = New-Object System.Drawing.Rectangle($bx, $by, $fillW, $bh)
            if ($script:isError) {
                $errBrush = New-Object System.Drawing.SolidBrush($errorRed)
                $g.FillRectangle($errBrush, $rect)
                $errBrush.Dispose()
            } else {
                $grad = New-Object System.Drawing.Drawing2D.LinearGradientBrush(
                    (New-Object System.Drawing.Point($bx, $by)),
                    (New-Object System.Drawing.Point($bx + $bw, $by)),
                    $accentGreen,
                    $accentGold
                )
                $g.FillRectangle($grad, $rect)
                $grad.Dispose()
            }
        }
    })

    # Allow dragging splash card
    $script:dragStart = $null
    $form.Add_MouseDown({
        param($s, $e)
        if ($e.Button -eq [System.Windows.Forms.MouseButtons]::Left) {
            $script:dragStart = $e.Location
        }
    })
    $form.Add_MouseMove({
        param($s, $e)
        if ($script:dragStart -ne $null) {
            $form.Location = New-Object System.Drawing.Point(
                $form.Left + ($e.X - $script:dragStart.X),
                $form.Top  + ($e.Y - $script:dragStart.Y)
            )
        }
    })
    $form.Add_MouseUp({ $script:dragStart = $null })

    # Polling + smooth progress animation timer
    $timer = New-Object System.Windows.Forms.Timer
    $timer.Interval = 80
    $timer.Add_Tick({
        # Fade in smoothly
        if ($form.Opacity -lt 1.0) {
            $form.Opacity = [Math]::Min(1.0, $form.Opacity + 0.14)
        }

        # Safety timeout (5 minutes max)
        if (([DateTime]::UtcNow - $script:startTime).TotalSeconds -gt 300) {
            $timer.Stop()
            $form.Close()
            return
        }

        # Poll status file
        if ($StatusFile -and (Test-Path -LiteralPath $StatusFile)) {
            try {
                $raw = ([System.IO.File]::ReadAllText($StatusFile)).Trim()
                if ($raw) {
                    $parts = $raw.Split("|", 2)
                    $head = $parts[0].Trim().ToUpperInvariant()
                    $msg  = if ($parts.Length -gt 1) { $parts[1].Trim() } else { "" }

                    if ($head -eq "DONE") {
                        $script:targetPct = 100
                        $lblStage.Text = if ($msg) { $msg } else { "Installation complete! Launching BHOJANTRA..." }
                        $lblPct.ForeColor = $accentGreen
                        if (-not $script:closing) {
                            $script:closing = $true
                            $script:closeAt = [DateTime]::UtcNow.AddSeconds(2.0)
                        }
                    } elseif ($head -eq "ERROR") {
                        $script:isError = $true
                        $lblStage.Text = if ($msg) { $msg } else { "Installation encountered an error. Check console window." }
                        $lblStage.ForeColor = $errorRed
                        $lblPct.ForeColor = $errorRed
                        if (-not $script:closing) {
                            $script:closing = $true
                            $script:closeAt = [DateTime]::UtcNow.AddSeconds(4.0)
                        }
                    } else {
                        $parsed = 0
                        if ([int]::TryParse($head, [ref]$parsed)) {
                            if ($parsed -ge 0 -and $parsed -le 100) {
                                $script:targetPct = $parsed
                            }
                        }
                        if ($msg) { $lblStage.Text = $msg }
                    }
                }
            } catch {
                # File may be briefly locked while cmd writes - retry next tick
            }
        }

        # Ease bar smoothly toward target
        $diff = $script:targetPct - $script:shownPct
        if ([Math]::Abs($diff) -lt 0.35) {
            $script:shownPct = $script:targetPct
        } else {
            $script:shownPct += $diff * 0.18
        }
        $lblPct.Text = "{0}%" -f ([int][Math]::Round($script:shownPct))
        $form.Invalidate()

        if ($script:closing -and [DateTime]::UtcNow -ge $script:closeAt) {
            $timer.Stop()
            $form.Close()
        }
    })

    $form.Add_FormClosed({
        if ($script:logoImg) { $script:logoImg.Dispose() }
        if ($StatusFile -and (Test-Path -LiteralPath $StatusFile)) {
            Remove-Item -LiteralPath $StatusFile -Force -ErrorAction SilentlyContinue
        }
    })

    $timer.Start()
    [System.Windows.Forms.Application]::Run($form)
} catch {
    exit 0
}
