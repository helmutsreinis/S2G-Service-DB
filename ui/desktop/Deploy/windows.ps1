$ErrorActionPreference = 'Stop'
function Fail-Deploy([string]$reason) { [Console]::WriteLine("PULSE_FAIL $reason"); exit 1 }
$principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
if (!$principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator) -or ![Environment]::Is64BitProcess) { Fail-Deploy platform }
$svc = "pulsedb-$db"
$app = Join-Path $env:ProgramFiles $svc
$data = Join-Path $app 'data'
$server = Join-Path $app 'pulsedb.exe'
$wrapper = Join-Path $app 'Service.exe'
if ((Test-Path -LiteralPath $app) -or (Get-Service -Name $svc -ErrorAction SilentlyContinue)) { Fail-Deploy exists }
$ports = [Net.NetworkInformation.IPGlobalProperties]::GetIPGlobalProperties().GetActiveTcpListeners().Port
if ($native -in $ports -or $http -in $ports) { Fail-Deploy port }
if (!(Get-Command Add-Type) -or !(Get-Command sc.exe)) { Fail-Deploy tools }
[Console]::WriteLine('PULSE_READY')
if (!$apply) { exit 0 }
$secret = [Console]::ReadLine()
New-Item -ItemType Directory -Path $app | Out-Null
$out = [IO.File]::Open($server,[IO.FileMode]::CreateNew,[IO.FileAccess]::Write)
try {
    while ($null -ne ($line = [Console]::ReadLine())) {
        $chunk = [Convert]::FromBase64String($line)
        $out.Write($chunk,0,$chunk.Length)
    }
} finally { $out.Dispose() }
if ((Get-FileHash -LiteralPath $server -Algorithm SHA256).Hash -ne $digest) { Fail-Deploy digest }
[Console]::WriteLine('PULSE_VERIFIED')
$source = @"
__SERVICE__
"@
Add-Type -TypeDefinition $source -ReferencedAssemblies System.dll,System.ServiceProcess.dll -OutputAssembly $wrapper -OutputType ConsoleApplication
New-Item -ItemType Directory -Path $data | Out-Null
icacls.exe $data /inheritance:r /grant:r '*S-1-5-18:(OI)(CI)F' '*S-1-5-32-544:(OI)(CI)F' | Out-Null
if ($LASTEXITCODE) { Fail-Deploy acl }
try {
    $env:PULSE_PASSWORD = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($secret))
    $result = & $server init (Join-Path $data store) --database $db
    if ($LASTEXITCODE) { Fail-Deploy init }
    if ($result -ne "Initialized database $db") { Fail-Deploy version }
} finally { $env:PULSE_PASSWORD = $null; $secret = $null }
[Console]::WriteLine('PULSE_INITIALIZED')
$account = "NT SERVICE\$svc"
$quoted = '\"' + $wrapper + '\"'
sc.exe create $svc binPath= $quoted start= demand obj= $account | Out-Null
if ($LASTEXITCODE) { Fail-Deploy service }
sc.exe sidtype $svc unrestricted | Out-Null
if ($LASTEXITCODE) { Fail-Deploy service }
icacls.exe $data /grant:r ("$account" + ':(OI)(CI)M') | Out-Null
if ($LASTEXITCODE) { Fail-Deploy acl }
sc.exe failure $svc reset= 86400 actions= restart/5000/restart/15000/restart/60000 | Out-Null
if ($LASTEXITCODE) { Fail-Deploy service }
Start-Service -Name $svc
for ($i=0; $i -lt 30; $i++) {
    try {
        $request = [Net.WebRequest]::Create("http://127.0.0.1:$http/health")
        $request.Proxy = $null
        $request.Timeout = 2000
        $response = $request.GetResponse()
        $response.Close()
        if ($response.StatusCode -eq 200 -and (Get-Service $svc).Status -eq 'Running') {
            Set-Service -Name $svc -StartupType Automatic
            [Console]::WriteLine('PULSE_HEALTHY')
            exit 0
        }
    } catch { }
    Start-Sleep -Seconds 1
}
Stop-Service $svc
Fail-Deploy health
