# Returns packaging/product.ini as a flat hashtable of its keys. Keys of the
# [Zipline] section, the product's former names, are prefixed: ZiplineDataDir.
$product = @{}
$prefix = ''
foreach ($line in Get-Content -LiteralPath (Join-Path $PSScriptRoot 'product.ini')) {
    if ($line -match '^\s*\[([A-Za-z]+)\]\s*$') {
        $prefix = if ($Matches[1] -eq 'Zipline') { 'Zipline' } else { '' }
    }
    elseif ($line -match '^\s*([A-Za-z]+)\s*=\s*(.*?)\s*$') {
        $product[$prefix + $Matches[1]] = $Matches[2]
    }
}
foreach ($key in 'Name', 'Id', 'Publisher', 'AppGuid', 'CliExe', 'TrayExe', 'DataDir', 'CredentialPrefix', 'TrayWindowClass',
    'ZiplineName', 'ZiplineCliExe', 'ZiplineTrayExe', 'ZiplineDataDir', 'ZiplineCredentialPrefix', 'ZiplineTrayWindowClass') {
    if (!$product[$key]) {
        throw "packaging/product.ini has no value for $key."
    }
}
$product
