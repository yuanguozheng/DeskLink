#requires -Version 5.1
[CmdletBinding()]
param([ValidateSet('Install','Update','Remove','Authorize','Start','Stop','Status')][string]$Action='Install')
$ErrorActionPreference='Stop'
$base=Join-Path ([Environment]::GetFolderPath('ProgramFiles')) 'DeskLink'
$exe=Join-Path $base 'DeskLink.exe'
$service='DeskLink'
$firewall='DeskLink-Desktop-Private'
$mediaFirewall='DeskLink-Media-Private'
$me=[Security.Principal.WindowsIdentity]::GetCurrent()
if($Action -eq 'Status'){
    Get-Service $service
    Get-CimInstance Win32_Service -Filter "Name='DeskLink'" | Select-Object StartName,State,ProcessId,PathName
    Get-NetTCPConnection -LocalPort 49215 -State Listen -ErrorAction SilentlyContinue
    return
}
if(!([Security.Principal.WindowsPrincipal]$me).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)){
    $child=Start-Process -FilePath "$PSHOME\powershell.exe" -ArgumentList "-NoProfile -File `"$PSCommandPath`" -Action $Action" -Wait -PassThru -Verb RunAs
    exit $child.ExitCode
}
if(![Environment]::Is64BitProcess){throw 'Use 64-bit Windows PowerShell.'}
function Check-Result {if($LASTEXITCODE -ne 0){throw "Windows command failed ($LASTEXITCODE)"}}
function Protect-Directory($dir){
    if(Test-Path -LiteralPath $dir){
        if((Get-Item -LiteralPath $dir -Force).Attributes -band [IO.FileAttributes]::ReparsePoint){throw 'Invalid installation directory.'}
    }
    $acl=[Security.AccessControl.DirectorySecurity]::new()
    $acl.SetAccessRuleProtection($true,$false)
    $acl.SetOwner([Security.Principal.SecurityIdentifier]'S-1-5-32-544')
    foreach($sid in 'S-1-5-18','S-1-5-32-544'){
        $acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new([Security.Principal.SecurityIdentifier]$sid,'FullControl','ContainerInherit,ObjectInherit','None','Allow'))
    }
    if($dir -eq $base){
        $acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new([Security.Principal.SecurityIdentifier]'S-1-5-32-545','ReadAndExecute','ContainerInherit,ObjectInherit','None','Allow'))
    }
    [IO.Directory]::CreateDirectory($dir,$acl)|Out-Null
    Set-Acl -LiteralPath $dir -AclObject $acl
}
function Set-Approvals([bool]$Import){
    $arg=if($Import){'--service-import'}else{'--service-approve'}
    $p=Start-Process -FilePath $exe -ArgumentList $arg -WorkingDirectory $base -Wait -PassThru
    if($p.ExitCode -ne 0){throw 'No paired devices imported. Use the same administrator account that paired DeskLink.'}
}
$files=@('DeskLink.exe','ffmpeg.exe','LICENSE','NOTICE','ThirdPartyNotices.txt','FFmpeg.txt','x264-COPYING','windows-service.ps1','windows.md','direct.md','ai.md')
$svc=Get-CimInstance Win32_Service -Filter "Name='DeskLink'"
$bin='"'+$exe+'" --windows-service'
if($Action -notin @('Install','Update')){
    if(!$svc -or $svc.PathName -ne $bin){throw 'No matching DeskLink installation.'}
    switch($Action){
        Start {Start-Service $service}
        Stop {Stop-Service $service}
        Authorize {Set-Approvals $false;Restart-Service $service}
        Remove {
            Stop-Service $service
            & "$env:SystemRoot\System32\sc.exe" delete $service|Out-Null
            Check-Result
            Remove-NetFirewallRule -Name $firewall,$mediaFirewall -ErrorAction SilentlyContinue
            # 只移除本安装程序管理的文件，未知文件保留。
            foreach($name in $files+@('state\devices.vault','state\devices.lock','state\access.log','state\console','state\video.log','state\video.old','state\service.log','state\service.old')){
                $p=Join-Path $base $name
                if(Test-Path -LiteralPath $p){Remove-Item -LiteralPath $p -Force}
            }
            foreach($dir in @("$base\state",$base)){
                if((Test-Path -LiteralPath $dir) -and !(Get-ChildItem -LiteralPath $dir -Force)){[IO.Directory]::Delete($dir)}
            }
        }
    }
    return
}
if($Action -eq 'Update'){
    if(!$svc -or $svc.PathName -ne $bin){throw 'No matching DeskLink installation.'}
    if($PSScriptRoot -eq $base){throw 'Run Update from the unpacked new release.'}
    Stop-Service $service
}else{
    if($svc -or (Test-Path $base) -or (Get-NetFirewallRule -Name $firewall -ErrorAction SilentlyContinue)){throw 'Existing installation. Use Update.'}
    if(Get-NetTCPConnection -State Listen -LocalPort 49215 -ErrorAction SilentlyContinue){throw 'Stop foreground sharing before installing the service.'}
}
Protect-Directory $base
Protect-Directory "$base\state"
try{
    foreach($name in $files){Copy-Item -LiteralPath (Join-Path $PSScriptRoot $name) -Destination $base -Force}
    if($Action -eq 'Install'){
        & "$env:SystemRoot\System32\sc.exe" create $service binPath= ('\"'+$exe+'\" --windows-service') start= auto obj= LocalSystem DisplayName= 'DeskLink'
        Check-Result
        if((Get-CimInstance Win32_Service -Filter "Name='DeskLink'").PathName -ne $bin){throw 'Unexpected service path'}
        Set-Approvals $true
        New-NetFirewallRule -Name $firewall -DisplayName 'DeskLink (LAN / VPN)' -Service $service -Program $exe -Profile Any -Direction Inbound -Protocol TCP -LocalPort 49215 -Action Allow -RemoteAddress '10.0.0.0/8','172.16.0.0/12','192.168.0.0/16','fc00::/7'|Out-Null
    }
    if(!(Get-NetFirewallRule -Name $mediaFirewall -ErrorAction SilentlyContinue)){
        New-NetFirewallRule -Name $mediaFirewall -DisplayName 'DeskLink Media (LAN / VPN)' -Program $exe -Profile Any -Direction Inbound -Protocol UDP -Action Allow -RemoteAddress '10.0.0.0/8','172.16.0.0/12','192.168.0.0/16','fc00::/7'|Out-Null
    }
    if($Action -eq 'Update' -and (Test-Path (Join-Path $env:USERPROFILE '.desklink\devices.vault'))){
        $sync=Start-Process -FilePath $exe -ArgumentList '--service-password' -WorkingDirectory $base -Wait -PassThru
        if($sync.ExitCode -ne 0){Write-Warning 'Shared password was not synchronized. Existing paired devices remain authorized; use the original installation account to configure pairing.'}
    }
    Start-Service $service
    Start-Sleep -Seconds 2
    $proc=(Get-CimInstance Win32_Service -Filter "Name='DeskLink'").ProcessId
    if(!$proc -or !(Get-NetTCPConnection -OwningProcess $proc -LocalPort 49215 -State Listen -ErrorAction SilentlyContinue)){throw 'Service did not start. Inspect state\service.log.'}
    Write-Output "DeskLink service ready ($proc)"
}catch{
    if($Action -eq 'Install'){
        Stop-Service $service -ErrorAction SilentlyContinue
        & "$env:SystemRoot\System32\sc.exe" delete $service|Out-Null
        Remove-NetFirewallRule -Name $firewall -ErrorAction SilentlyContinue
    }
    throw
}
