param(
    [switch]$SkipTests,
    [string]$OutputDirectory = (Join-Path $PSScriptRoot 'dist')
)
$ErrorActionPreference = 'Stop'
Push-Location $PSScriptRoot
try {
    if (-not $SkipTests) {
        & cargo test --locked
        if ($LASTEXITCODE -ne 0) { throw 'Tests failed.' }
    }
    & cargo build --release --locked
    if ($LASTEXITCODE -ne 0) { throw 'Build failed.' }
    New-Item -ItemType Directory -Path $outputDirectory -Force | Out-Null
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'target/release/darmoshark-monitor.exe') -Destination $outputDirectory
    @('README.md', 'LICENSE', 'THIRD-PARTY-NOTICES.txt') | ForEach-Object {
        Copy-Item -LiteralPath (Join-Path $PSScriptRoot $_) -Destination $outputDirectory
    }
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'docs') -Destination $outputDirectory -Recurse -Force
    Write-Output (Join-Path $outputDirectory 'darmoshark-monitor.exe')
} finally {
    Pop-Location
}
