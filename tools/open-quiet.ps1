param([Parameter(Mandatory=$true)][string]$Target)
# Тихий запуск GUI-приложения: отвязанный процесс, без активации окна.
$psi = New-Object System.Diagnostics.ProcessStartInfo
$psi.FileName = $Target
$psi.UseShellExecute = $true
$psi.WindowStyle = 'Minimized'
[void][System.Diagnostics.Process]::Start($psi)
Write-Output "launched: $Target"
