# BHOJANTRA Console Brand Banner (Win32 console colors - safe on cmd.exe & Windows Terminal)
param(
    [string]$Version = "1.1.1",
    [string]$Subtitle = "Windows Installer"
)

try {
    $border = "========================================================================="
    $thin   = "-------------------------------------------------------------------------"

    Write-Host ""
    Write-Host "  $border" -ForegroundColor DarkGreen

    $rows = @(
        @("     ____  _   _  ___      _    _    _   _ ", " _____ ____     _    "),
        @("    | __ )| | | |/ _ \    | |  / \  | \ | |", "|_   _|  _ \   / \   "),
        @("    |  _ \| |_| | | | |_  | | / _ \ |  \| |", "  | | | |_) | / _ \  "),
        @("    | |_) |  _  | |_| | |_| |/ ___ \| |\  |", "  | | |  _ < / ___ \ "),
        @("    |____/|_| |_|\___/ \___//_/   \_\_| \_|", "  |_| |_| \_\_/   \_\")
    )

    # Row-by-row split: emerald BHOJAN + gold/amber TRA (matches bhojantra-logo.png)
    $rows[0][1] = "  _____  ____     _    "
    $rows[1][1] = " |_   _||  _ \   / \   "
    $rows[2][1] = "   | |  | |_) | / _ \  "
    $rows[3][1] = "   | |  |  _ < / ___ \ "
    $rows[4][1] = "   |_|  |_| \_\_/   \_\"

    foreach ($r in $rows) {
        Write-Host -NoNewline $r[0] -ForegroundColor Green
        Write-Host $r[1] -ForegroundColor Yellow
    }

    Write-Host ""
    Write-Host -NoNewline "    Campus wali coffee  " -ForegroundColor White
    Write-Host -NoNewline "|  " -ForegroundColor DarkGray
    Write-Host -NoNewline "by Agrigence" -ForegroundColor Yellow
    Write-Host -NoNewline "  |  " -ForegroundColor DarkGray
    Write-Host "v$Version" -ForegroundColor Green

    Write-Host -NoNewline "    $Subtitle  " -ForegroundColor Cyan
    Write-Host -NoNewline "|  " -ForegroundColor DarkGray
    Write-Host "restr.agrigence.in  |  info@agrigence.in" -ForegroundColor Gray
    Write-Host "  $thin" -ForegroundColor DarkYellow
    Write-Host "  User data in %APPDATA% is ALWAYS preserved on updates and reinstalls." -ForegroundColor DarkGray
    Write-Host "  $border" -ForegroundColor DarkGreen
    Write-Host ""
} catch {
    exit 0
}
