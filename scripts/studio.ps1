# Start the embedded Studio on a free loopback port. A named store must already exist.
param(
    [string] $Store,
    [switch] $NoBrowser
)
$ErrorActionPreference = 'Stop'
$server = Join-Path $PSScriptRoot '..\target\release\pulsedb.exe'
if (-not (Test-Path -LiteralPath $server -PathType Leaf)) {
    throw 'Build PulseDB with the ui feature first. See README.md.'
}
$demo = -not $Store
if ($demo) {
    $folder = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'PulseDB\Studio'
    New-Item -ItemType Directory -Force -Path $folder | Out-Null
    $Store = Join-Path $folder 'demo.db'
} elseif (-not (Test-Path -LiteralPath $Store -PathType Container)) {
    throw 'Supply an existing PulseDB store or omit -Store to use the Studio demo.'
}

$original = $env:PULSE_PASSWORD
try {
    if ($demo -and -not (Test-Path -LiteralPath $Store)) {
        Write-Host "Creating a local sample store in $Store"
        $secret = Read-Host 'Choose a new demo admin password (12-256 bytes)' -AsSecureString
        try {
            $env:PULSE_PASSWORD = [Net.NetworkCredential]::new('', $secret).Password
            & $server init $Store
            if ($LASTEXITCODE) { throw 'Initialization failed.' }
            & $server seed $Store
            if ($LASTEXITCODE) { throw 'The store was created but seeding failed.' }
        } finally {
            $secret.Dispose()
        }
    }
    $env:PULSE_PASSWORD = $null
    Write-Host "Opening $Store"
    & $server serve $Store | ForEach-Object {
        $address = ($_ | ConvertFrom-Json).http
        if ($address -notmatch '^127\.0\.0\.1:\d+$') { throw 'Unexpected Studio address.' }
        $url = "http://$address/"
        $page = Invoke-WebRequest -UseBasicParsing -Uri $url -MaximumRedirection 0
        if ($page.Content -notmatch 'PulseDB Studio') { throw 'Rebuild with the ui feature.' }
        Write-Host "PulseDB Studio is ready at $url"
        if ($demo) { Write-Host 'Sign in as admin with your demo password.' }
        Write-Host 'Keep this terminal open. Press Ctrl+C to stop the server.'
        if (-not $NoBrowser) { Start-Process -FilePath $url }
    }
    if ($LASTEXITCODE) { throw 'The PulseDB server stopped with an error.' }
} finally {
    $env:PULSE_PASSWORD = $original
}
