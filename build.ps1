# Builds the program into .\app. The .NET SDK (10.0) and the package cache are on D:.
$env:NUGET_PACKAGES = 'D:\tools\nuget-cache'; $env:DOTNET_CLI_TELEMETRY_OPTOUT = 1; $env:DOTNET_NOLOGO = 1
& 'D:\apps\quick-record\app\QuickRecord.exe' --quit 2>$null; Start-Sleep 1
& 'D:\tools\dotnet-sdk\dotnet.exe' publish "$PSScriptRoot\src" -c Release -o "$PSScriptRoot\app"
