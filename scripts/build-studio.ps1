# Windows x64 portable desktop release. Run from a Rust MSVC build environment.
param([switch] $Test)
$ErrorActionPreference = 'Stop'
Push-Location (Join-Path $PSScriptRoot '..')
try {
    $out = Join-Path $PWD 'target\PulseDB-Studio'
    $zip = Join-Path $PWD 'target\PulseDB-Studio-win-x64.zip'
    npm ci --prefix ui/management --no-audit --no-fund
    if ($LASTEXITCODE) { throw 'Studio dependency restore failed.' }
    npm ci --prefix tools/postgresql --omit=dev --ignore-scripts --no-audit --no-fund
    if ($LASTEXITCODE) { throw 'PostgreSQL transfer dependency restore failed.' }
    npm run build --prefix ui/management
    if ($LASTEXITCODE) { throw 'Editor build failed.' }
    cargo build --locked --release --features ui --bin pulsedb --bin studio-migrations
    if ($LASTEXITCODE) { throw 'Server build failed.' }
    # Studio versions independently of the bundled Rust server.
    $target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { 'target' }
    $server = (Resolve-Path (Join-Path $target 'release/pulsedb.exe')).Path
    dotnet publish ui/desktop -c Release "-p:ServerBinary=$server" -o $out
    if ($LASTEXITCODE) { throw 'Desktop build failed.' }
    dotnet publish drivers/dotnet/StudioDiscovery -c Release -o (Join-Path $out 'EF')
    if ($LASTEXITCODE) { throw 'EF discovery worker build failed.' }
    $exe = Join-Path $out 'PulseDB Studio.exe'
    if ($Test) {
        dotnet run -c Release --project drivers/dotnet/StudioDiscoveryTests -- $out
        if ($LASTEXITCODE) { throw 'EF discovery and provider checks failed.' }
        node ui/desktop/migrations-smoke.mjs $out
        if ($LASTEXITCODE) { throw 'Migration Manager checks failed.' }
        $app = Start-Process -FilePath $exe -ArgumentList '--smoke-test' -PassThru -Wait -WindowStyle Hidden
        if ($app.ExitCode) { throw 'Studio desktop smoke test failed.' }
    }
    $notices = Join-Path $out 'Notices'
    $assets = Get-Content -Raw ui/desktop/obj/project.assets.json | ConvertFrom-Json -AsHashtable
    foreach ($pack in $assets.project.frameworks.Values.downloadDependencies) {
        if ($pack.name -notmatch '^Microsoft\.(WindowsDesktop|NETCore)\.App\.Runtime\.win-x64$') { continue }
        $runtime = $pack.version.TrimStart('[').Split(',')[0]
        foreach ($cache in $assets.packageFolders.Keys) {
            $folder = Join-Path $cache $pack.name.ToLowerInvariant() $runtime
            if (Test-Path -LiteralPath $folder) {
                foreach ($file in Get-ChildItem -LiteralPath $folder -File -Include 'LICENSE*','THIRD-PARTY-NOTICES*') {
                    if ($file.Name -match '^(LICENSE|THIRD-PARTY-NOTICES)') {
                        Copy-Item -LiteralPath $file.FullName -Destination (Join-Path $notices "$($pack.name)-$($file.Name)")
                    }
                }
                break
            }
        }
    }
    $deps = Get-Content -Raw ui/management/package-lock.json | ConvertFrom-Json -AsHashtable
    $licenses = foreach ($entry in $deps.packages.GetEnumerator()) {
        if (!$entry.Key -or $entry.Value.dev) { continue }
        $folder = Join-Path 'ui/management' $entry.Key
        foreach ($license in Get-ChildItem -LiteralPath $folder -File -Filter 'LICENSE*') {
            "$($entry.Key) $($entry.Value.version)"
            Get-Content -Raw -LiteralPath $license.FullName
        }
    }
    $licenses | Set-Content -LiteralPath (Join-Path $notices 'Editor.txt')
    Compress-Archive -LiteralPath $out -DestinationPath $zip -Force
    Write-Host "Built $exe"
    Write-Host "Packaged $zip"
} finally {
    Pop-Location
}
