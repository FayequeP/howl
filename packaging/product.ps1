# Returns packaging/product.ini as a flat hashtable of its keys.
$product = @{}
foreach ($line in Get-Content -LiteralPath (Join-Path $PSScriptRoot 'product.ini')) {
    if ($line -match '^\s*([A-Za-z]+)\s*=\s*(.*?)\s*$') {
        $product[$Matches[1]] = $Matches[2]
    }
}
foreach ($key in 'Name', 'Publisher', 'AppGuid', 'CliExe', 'TrayExe', 'DataDir', 'CredentialPrefix', 'TrayWindowClass') {
    if (!$product[$key]) {
        throw "packaging/product.ini has no value for $key."
    }
}
$product
