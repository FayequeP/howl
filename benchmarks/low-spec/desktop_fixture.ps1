param([string] $Evidence, [switch] $SystemButtons)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
$form = New-Object Windows.Forms.Form
$form.Text = 'Zipline low-spec fixture'
$form.ClientSize = New-Object Drawing.Size(520, 220)
$form.StartPosition = 'Manual'
$form.Location = New-Object Drawing.Point(60, 60)
$form.TopMost = $true
$form.Font = New-Object Drawing.Font('Segoe UI', 15)
$label = New-Object Windows.Forms.Label
$label.Text = 'Zipline OCR Sample'
$label.Location = New-Object Drawing.Point(10, 12)
$label.AutoSize = $true
$form.Controls.Add($label)
$edit = New-Object Windows.Forms.TextBox
$edit.AccessibleName = 'Query'
$edit.SetBounds(10, 65, 360, 35)
$edit.Add_TextChanged({ Add-Content -LiteralPath $Evidence -Value "query:$($edit.Text)" })
$form.Controls.Add($edit)
$search = New-Object Windows.Forms.Button
$search.Text = 'Search'
if ($SystemButtons) { $search.FlatStyle = 'System' }
$search.SetBounds(10, 115, 115, 45)
$script:searchCount = 0
$search.Add_Click({
    Add-Content -LiteralPath $Evidence -Value "search:$($edit.Text)"
    $script:searchCount++
    $form.Text = "Zipline results $script:searchCount"
})
$form.Controls.Add($search)
$apply = New-Object Windows.Forms.Button
$apply.Text = 'Apply'
if ($SystemButtons) { $apply.FlatStyle = 'System' }
$apply.SetBounds(145, 115, 115, 45)
$script:applyCount = 0
$apply.Add_Click({
    Add-Content -LiteralPath $Evidence -Value 'clicked:apply'
    $script:applyCount++
    $form.Text = "Zipline applied $script:applyCount"
})
$form.Controls.Add($apply)
$form.Add_Shown({
    Add-Content -LiteralPath $Evidence -Value "ready:$PID"
    $form.Activate()
})
[Windows.Forms.Application]::Run($form)
