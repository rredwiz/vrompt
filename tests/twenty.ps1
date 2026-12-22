# 20 recordings in a row through a test tray, the way someone would press the key. No clipboard, my own region, a wav as microphone.
param($Out, $Wav, $Exe = 'D:\apps\quick-record\app-new\QuickRecord.exe')
$env:QR_TEST = "--folder|$Out|--wav|$Wav|--no-clipboard|--pill-at|-3000,0,-2000,600|--crop|1200,760,700,200|--computer-sound|off"
Start-Process $Exe --tray; Start-Sleep 1.5
1..20 | % { Start-Process $Exe; Start-Sleep -m 1500; Start-Process $Exe; Start-Sleep -m 900 }
Start-Sleep 3; $n = @(Get-Process QuickRecord | ? Path -eq $Exe)
"after 20: $($n.Count) processes, private MB: " + (($n | % { [int]($_.PrivateMemorySize64/1MB) }) -join ' + ')
Start-Process $Exe --quit; Start-Sleep 1.5; "after quit: " + @(Get-Process QuickRecord -ea 0 | ? Path -eq $Exe).Count
