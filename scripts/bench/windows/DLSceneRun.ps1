param([ValidateSet('baseline','candidate')][string]$Tag='baseline',[int]$Seconds=90,[ValidateSet('all','scroll','drag','video')][string]$Only='all',[string]$SourceRoot=$PSScriptRoot,[string]$OutputRoot=$PSScriptRoot)
$ErrorActionPreference='Stop'
$share=$SourceRoot
New-Item -ItemType Directory -Path $OutputRoot -Force|Out-Null
$dir=Join-Path $env:TEMP 'DeskLink-Scenes'
New-Item -ItemType Directory -Path $dir -Force|Out-Null
foreach($name in 'DLScene.html','DLScene-video.mp4','DLSceneDrag.ps1'){Copy-Item "$share\$name" $dir -Force}
$edge=Join-Path ${env:ProgramFiles(x86)} 'Microsoft\Edge\Application\msedge.exe'
if(!(Test-Path $edge)){$edge=Join-Path $env:ProgramFiles 'Microsoft\Edge\Application\msedge.exe'}
$profile=Join-Path $env:TEMP 'DeskLink-Console-Scroll\profile'
$rows=@()
Add-Type 'using System;using System.Runtime.InteropServices;public static class DLSceneVisible { [DllImport("user32.dll")] public static extern bool ShowWindowAsync(IntPtr hwnd,int how); [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hwnd); [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr hwnd,IntPtr after,int x,int y,int w,int h,uint flags); }'
function Record($phase,$title){
 $script:rows+=@{time=(Get-Date -Format o);phase=$phase;title=[string]$title}
 [IO.File]::WriteAllText("$OutputRoot\DLScene-$Tag.json",($script:rows|ConvertTo-Json),[Text.UTF8Encoding]::new($false))
}
Start-Sleep -Seconds 10
$phases=if($Only -eq 'all'){@('scroll','drag','video')}else{@($Only)}
foreach($phase in $phases){
 Record $phase 'starting'
 if($phase -eq 'drag'){
   $p=Start-Process powershell -WindowStyle Hidden -ArgumentList @('-NoProfile','-File',"$dir\DLSceneDrag.ps1",'-Seconds',"$Seconds") -PassThru
   try{for($i=0;$i -lt $Seconds;$i+=5){Start-Sleep -Seconds 5; $p.Refresh();Record $phase "running=$(!$p.HasExited) visible=$($p.MainWindowHandle -ne 0)";if($p.HasExited){throw 'Native window fixture exited before completing the phase'};if($i -ge 10 -and $p.MainWindowHandle -eq 0){throw 'Native window fixture is hidden'}}}
   finally{if(!$p.HasExited){$p.WaitForExit(4000)|Out-Null};if(!$p.HasExited){Stop-Process -Id $p.Id -Force}}
 }else{
   $url='file:///'+(Join-Path $dir 'DLScene.html').Replace('\','/')+'#'+$phase
   $p=Start-Process $edge -ArgumentList "--user-data-dir=`"$profile`" --no-first-run --start-fullscreen --app=`"$url`"" -PassThru
   try{for($i=0;$i -lt $Seconds;$i+=5){
     Start-Sleep -Seconds 5
     $web=Get-Process msedge -ErrorAction SilentlyContinue|Where-Object MainWindowTitle -Like "DLScene $phase *"|Select-Object -First 1
     if($web){
       [DLSceneVisible]::ShowWindowAsync($web.MainWindowHandle,5)|Out-Null
       [DLSceneVisible]::SetWindowPos($web.MainWindowHandle,[IntPtr](-1),0,0,0,0,0x43)|Out-Null
       [DLSceneVisible]::SetForegroundWindow($web.MainWindowHandle)|Out-Null
     }
     Record $phase $web.MainWindowTitle
     if($i -ge 10 -and (!$web -or $web.MainWindowTitle -match ' true$' -or ($phase -eq 'video' -and $web.MainWindowTitle -match ' 0x0 '))){throw 'Fixture did not become visible and ready'}
   }}
   finally{if($web){$web.CloseMainWindow()|Out-Null};Start-Sleep -Milliseconds 500}
 }
 Record $phase 'finished'
 Start-Sleep -Seconds 3
}
Copy-Item "$HOME\.desklink\video.log" "$OutputRoot\DLScene-$Tag-host.log" -Force
Record 'done' 'complete'
