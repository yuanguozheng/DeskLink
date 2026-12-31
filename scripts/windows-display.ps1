[CmdletBinding()]
param([ValidateSet('Install','Status','Remove')][string]$Action='Install',[string]$PackageRoot=(Join-Path $PSScriptRoot 'display-driver'))
$ErrorActionPreference='Stop'
$devices=@(Get-PnpDevice -Class Display -ErrorAction SilentlyContinue | Where-Object {$_.InstanceId -like 'ROOT\DESKLINKVDD\*'})
if($Action -eq 'Status'){$devices|Select-Object Status,FriendlyName,InstanceId;return}
$principal=[Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
if(!$principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)){throw 'Run this installer as administrator.'}
if($Action -eq 'Remove'){
 foreach($device in $devices){ & "$env:SystemRoot\System32\pnputil.exe" /remove-device $device.InstanceId; if($LASTEXITCODE -ne 0){throw 'Cannot remove the DeskLink virtual display.'} }
 return
}
$stage=Join-Path $env:ProgramFiles 'DeskLinkDisplayDriver\26.12.3'
$result=@{time=(Get-Date -Format o);state='preparing'}
function Save-Result {Write-Verbose $script:result.state}
try{
 New-Item -ItemType Directory -Path $stage -Force|Out-Null
 $zip=Join-Path $stage 'driver.zip'
 Copy-Item "$PackageRoot\driver.zip" $zip -Force
 if((Get-FileHash $zip -Algorithm SHA256).Hash -ne '9238068C6288E05445381E7BFB111D71E1A554D44F5F9293D5156D181C83C066'){throw 'Driver archive hash mismatch'}
 Expand-Archive $zip -DestinationPath $stage -Force
 $sig=Get-AuthenticodeSignature "$stage\MttVDD.cat"
 $result.signature=[string]$sig.Status;$result.publisher=$sig.SignerCertificate.Subject
 if($sig.Status -ne 'Valid'){throw 'Windows cannot validate the driver catalog signature'}
 $config='C:\VirtualDisplayDriver'
 New-Item -ItemType Directory -Path $config -Force|Out-Null
 if(Test-Path "$config\vdd_settings.xml"){Copy-Item "$config\vdd_settings.xml" "$stage\settings.before.xml" -Force}
 Copy-Item "$PackageRoot\vdd_settings.xml" "$config\vdd_settings.xml" -Force
 & "$env:SystemRoot\System32\icacls.exe" $config /inheritance:r /grant:r '*S-1-5-18:(OI)(CI)F' '*S-1-5-32-544:(OI)(CI)F' '*S-1-5-11:(OI)(CI)RX' |Out-Null
 if($LASTEXITCODE -ne 0){throw 'Cannot protect virtual display settings.'}
 $result.state='installing-signed-driver';Save-Result
 Add-Type -TypeDefinition @'
using System;using System.Runtime.InteropServices;using System.Text;using System.ComponentModel;
public static class DeskLinkDisplayDevice {
 [StructLayout(LayoutKind.Sequential)] struct Info {public int size;public Guid cls;public uint dev;public IntPtr reserved;}
 [DllImport("setupapi.dll",SetLastError=true)] static extern IntPtr SetupDiCreateDeviceInfoList(ref Guid g,IntPtr window);
 [DllImport("setupapi.dll",CharSet=CharSet.Unicode,SetLastError=true)] static extern bool SetupDiCreateDeviceInfo(IntPtr set,string name,ref Guid cls,string description,IntPtr parent,uint flags,ref Info data);
 [DllImport("setupapi.dll",CharSet=CharSet.Unicode,SetLastError=true)] static extern bool SetupDiSetDeviceRegistryProperty(IntPtr set,ref Info data,uint property,byte[] value,uint bytes);
 [DllImport("setupapi.dll",SetLastError=true)] static extern bool SetupDiCallClassInstaller(uint code,IntPtr set,ref Info data);
 [DllImport("setupapi.dll",CharSet=CharSet.Unicode,SetLastError=true)] static extern bool SetupDiGetDeviceInstanceId(IntPtr set,ref Info data,StringBuilder id,int length,out int needed);
 [DllImport("setupapi.dll")] static extern bool SetupDiDestroyDeviceInfoList(IntPtr set);
 [DllImport("newdev.dll",CharSet=CharSet.Unicode,SetLastError=true)] static extern bool UpdateDriverForPlugAndPlayDevices(IntPtr parent,string hardware,string inf,uint flags,out bool restart);
 static void Check(bool ok){if(!ok)throw new Win32Exception(Marshal.GetLastWin32Error());}
 public static string Install(string inf){
  Guid cls=new Guid("4d36e968-e325-11ce-bfc1-08002be10318");IntPtr set=SetupDiCreateDeviceInfoList(ref cls,IntPtr.Zero);if(set==new IntPtr(-1))throw new Win32Exception(Marshal.GetLastWin32Error());
  Info data=new Info(){size=Marshal.SizeOf(typeof(Info))};bool registered=false,success=false;
  try{
   Check(SetupDiCreateDeviceInfo(set,"DeskLinkVDD",ref cls,"DeskLink 4K 60Hz virtual output",IntPtr.Zero,1,ref data));
   byte[] hardware=Encoding.Unicode.GetBytes("Root\\MttVDD\0\0");Check(SetupDiSetDeviceRegistryProperty(set,ref data,1,hardware,(uint)hardware.Length));
   Check(SetupDiCallClassInstaller(0x19,set,ref data));registered=true;
   bool restart;Check(UpdateDriverForPlugAndPlayDevices(IntPtr.Zero,"Root\\MttVDD",inf,0,out restart));
   StringBuilder id=new StringBuilder(512);int needed;Check(SetupDiGetDeviceInstanceId(set,ref data,id,id.Capacity,out needed));success=true;return id+";restart="+restart;
  }finally{if(registered&&!success)SetupDiCallClassInstaller(5,set,ref data);SetupDiDestroyDeviceInfoList(set);}
 }
}
'@
 $existing=@(Get-PnpDevice -PresentOnly -Class Display | Where-Object {$_.InstanceId -like 'ROOT\DESKLINKVDD\*'})
 if($existing.Count){$result.device=$existing[0].InstanceId}else{$result.device=[DeskLinkDisplayDevice]::Install("$stage\MttVDD.inf")}
 Start-Sleep -Seconds 3
 $result.devices=@(Get-PnpDevice -Class Display | Select-Object Status,FriendlyName,InstanceId)
 $result.state='installed';Save-Result; $result
}catch{$result.state='failed';$result.error=($_|Out-String);Save-Result;throw}
