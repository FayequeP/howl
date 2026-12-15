param([Parameter(Mandatory)][string] $Evidence)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName PresentationFramework
$window = New-Object Windows.Window
$window.Title = 'Zipline low-spec fixture'
[Windows.Automation.AutomationProperties]::SetName($window, $window.Title)
$window.Width = 520
$window.Height = 220
$button = New-Object Windows.Controls.Button
$button.Content = 'Apply'
$button.Add_Click({ Add-Content -LiteralPath $Evidence -Value 'clicked:apply' })
$window.Content = $button
$window.Add_ContentRendered({ Add-Content -LiteralPath $Evidence -Value "ready:$PID" })
$window.ShowDialog() | Out-Null
