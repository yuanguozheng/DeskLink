param([int]$Seconds=90)
$ErrorActionPreference='Stop'
$edge=Join-Path ${env:ProgramFiles(x86)} 'Microsoft\Edge\Application\msedge.exe'
if(!(Test-Path $edge)){$edge=Join-Path $env:ProgramFiles 'Microsoft\Edge\Application\msedge.exe'}
$profile=Join-Path $env:TEMP 'DeskLink-Scene-Browser\profile'
$url='file:///'+(Join-Path $PSScriptRoot 'DLScene.html').Replace('\','/')+'#browser'
$process=Start-Process $edge -ArgumentList "--user-data-dir=`"$profile`" --no-first-run --window-position=150,120 --window-size=1400,900 --app=`"$url`"" -PassThru
$web=$null
try{
 for($i=0;$i -lt 100;$i++){
  $matches=@(Get-Process msedge -ErrorAction SilentlyContinue|Where-Object MainWindowTitle -Like 'DLScene browser *')
  if($matches.Count -gt 1){throw 'More than one browser fixture window'}
  if($matches.Count -eq 1){$web=$matches[0];break}
  Start-Sleep -Milliseconds 100
 }
 if(!$web){throw 'Browser fixture window did not open'}
 Add-Type -ReferencedAssemblies System.Windows.Forms,System.Drawing -TypeDefinition @'
using System;using System.Drawing;using System.Windows.Forms;using System.Diagnostics;using System.Runtime.InteropServices;using System.Threading;
public sealed class DLBrowserBar:Form {
 public int Number;
 public DLBrowserBar(){DoubleBuffered=true;FormBorderStyle=FormBorderStyle.None;StartPosition=FormStartPosition.Manual;Bounds=new Rectangle(0,0,768,32);AutoScaleMode=AutoScaleMode.None;TopMost=true;ShowInTaskbar=true;}
 protected override bool ShowWithoutActivation{get{return true;}}
 protected override void OnPaint(PaintEventArgs e){int id=0x400000+Number,check=(id^(id>>8)^(id>>16)^0xa5)&255;ulong bits=0xd35aUL|((ulong)id<<16)|((ulong)check<<40);e.Graphics.Clear(Color.Black);for(int i=0;i<48;i++)if(((bits>>i)&1)!=0)e.Graphics.FillRectangle(Brushes.White,i*16,0,16,32);}
}
public static class DLBrowserCycle {
 [DllImport("user32.dll")]static extern IntPtr SetThreadDpiAwarenessContext(IntPtr v);
 [DllImport("user32.dll")]static extern bool ShowWindow(IntPtr hwnd,int how);
 [DllImport("user32.dll")]static extern bool IsWindow(IntPtr hwnd);
 [DllImport("winmm.dll")]static extern uint timeBeginPeriod(uint v);
 [DllImport("winmm.dll")]static extern uint timeEndPeriod(uint v);
 [DllImport("kernel32.dll",CharSet=CharSet.Unicode)]static extern IntPtr CreateWaitableTimerEx(IntPtr a,string name,uint flags,uint access);
 [DllImport("kernel32.dll")]static extern bool SetWaitableTimer(IntPtr h,ref long due,int period,IntPtr callback,IntPtr state,bool resume);
 [DllImport("kernel32.dll")]static extern uint WaitForSingleObject(IntPtr h,uint ms);
 [DllImport("kernel32.dll")]static extern bool CloseHandle(IntPtr h);
 public static string Run(int seconds,IntPtr browser){
  SetThreadDpiAwarenessContext(new IntPtr(-4));
  Rectangle b=Screen.PrimaryScreen.Bounds;if(b.Width!=3840||b.Height!=2160)throw new Exception("Native display is not 3840x2160: "+b);
  DLBrowserBar bar=new DLBrowserBar();bar.Show();timeBeginPeriod(1);
  IntPtr timer=CreateWaitableTimerEx(IntPtr.Zero,null,2,0x1f0003);
  long start=Stopwatch.GetTimestamp(),freq=Stopwatch.Frequency,index=0,lastCycle=-1;int frames=0,toggles=0;
  try{while(bar.Visible && Stopwatch.GetTimestamp()-start<seconds*freq){
   long now=Stopwatch.GetTimestamp(),next=start+index*freq/60;
   if(now<next){long due=-(next-now)*10000000/freq;if(timer!=IntPtr.Zero && SetWaitableTimer(timer,ref due,0,IntPtr.Zero,IntPtr.Zero,false))WaitForSingleObject(timer,20);else Thread.Sleep(1);continue;}
   long cycle=(now-start)*2/freq;
   if(cycle!=lastCycle){if(!IsWindow(browser))throw new Exception("Owned browser window disappeared");ShowWindow(browser,cycle%2==0?9:6);lastCycle=cycle;toggles++;}
   bar.Number=++frames;bar.Invalidate();bar.Update();Application.DoEvents();
   index=Math.Max(index+1,(Stopwatch.GetTimestamp()-start)*60/freq);
  }}finally{bar.Dispose();if(timer!=IntPtr.Zero)CloseHandle(timer);timeEndPeriod(1);ShowWindow(browser,9);}
  return "frames="+frames+" toggles="+toggles+" seconds="+((Stopwatch.GetTimestamp()-start)/(double)freq).ToString("F3");
 }
}
'@
 [DLBrowserCycle]::Run($Seconds,$web.MainWindowHandle)
}finally{if($web){$web.CloseMainWindow()|Out-Null}}
