# Builds the program into .\app-new and swaps it in once nothing is being recorded. The .NET SDK (10.0) and the package cache are on D:.
param([switch]$Swap)
$env:NUGET_PACKAGES = 'D:\tools\nuget-cache'; $env:DOTNET_CLI_TELEMETRY_OPTOUT = 1; $env:DOTNET_NOLOGO = 1
& 'D:\tools\dotnet-sdk\dotnet.exe' publish "$PSScriptRoot\src" -c Release -o "$PSScriptRoot\app-new" -v q
if ($LASTEXITCODE -ne 0) { throw 'build failed' }
if (-not $Swap) { return }
$app = "$PSScriptRoot\app"
if (Test-Path "$app\QuickRecord.exe") { & "$app\QuickRecord.exe" --quit }   # saves a running recording first
for ($i = 0; $i -lt 60 -and (Get-Process QuickRecord -ErrorAction SilentlyContinue | Where-Object Path -like "$app\*"); $i++) { Start-Sleep -Milliseconds 250 }
if (Get-Process QuickRecord -ErrorAction SilentlyContinue | Where-Object Path -like "$app\*") { throw 'still running' }
robocopy "$PSScriptRoot\app-new" $app /MIR /XF settings.json quick-record.log /NFL /NDL /NJH /NJS | Out-Null
Start-Process "$app\QuickRecord.exe" --tray
