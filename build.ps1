$ErrorActionPreference = 'Stop'
Push-Location -LiteralPath $PSScriptRoot
try {
    $target = Join-Path $PSScriptRoot 'src-tauri/target'
    foreach ($profile in 'release', 'debug') {
        $options = @()
        if ($profile -eq 'debug') { $options += '--debug' }
        yarn tauri build @options
        if ($LASTEXITCODE -ne 0) { throw "Tauri $profile build failed" }

        # The Windows Tauri configuration already sets the product name.
        # Keep each installer and its updater signature under the same stem.
        foreach ($format in 'msi', 'nsis') {
            $bundle = Join-Path $target "$profile/bundle/$format"
            foreach ($file in Get-ChildItem -LiteralPath $bundle -File -Filter 'bili-shadowreplay-cpu_*') {
                if ($file.Name -notmatch '\.(exe|msi)(\.sig)?$') { continue }
                $name = $file.Name
                if ($profile -eq 'debug') { $name = $name -replace '(\.(exe|msi)(\.sig)?)$', '-debug$1' }
                Move-Item -LiteralPath $file.FullName -Destination (Join-Path $target $name)
            }
        }
    }
} finally {
    Pop-Location
}
