param([int]$Seconds=90)
$ErrorActionPreference='Stop'
Add-Type -ReferencedAssemblies System.Windows.Forms,System.Drawing -TypeDefinition @'
using System; using System.Drawing; using System.Windows.Forms; using System.Diagnostics; using System.Runtime.InteropServices; using System.Threading;
public class DLSceneBar:Control {
 public int Number; public DLSceneBar(){DoubleBuffered=true;Size=new Size(768,32);}
 protected override void OnPaint(PaintEventArgs e){int id=0x200000+Number;int check=(id^(id>>8)^(id>>16)^0xa5)&255;ulong bits=0xd35aUL|((ulong)id<<16)|((ulong)check<<40);e.Graphics.Clear(Color.Black);for(int b=0;b<48;b++)if(((bits>>b)&1)!=0)e.Graphics.FillRectangle(Brushes.White,b*16,0,16,32);}
}
public static class DLSceneMove {
 [DllImport("user32.dll")] static extern IntPtr SetThreadDpiAwarenessContext(IntPtr v);
 [DllImport("user32.dll")] static extern bool ShowWindow(IntPtr hwnd,int how);
 [DllImport("user32.dll")] static extern bool SetWindowPos(IntPtr h,IntPtr after,int x,int y,int w,int hgt,uint flags);
 [DllImport("winmm.dll")] static extern uint timeBeginPeriod(uint v);
 [DllImport("winmm.dll")] static extern uint timeEndPeriod(uint v);
 [DllImport("kernel32.dll",CharSet=CharSet.Unicode)] static extern IntPtr CreateWaitableTimerEx(IntPtr a,string name,uint flags,uint access);
 [DllImport("kernel32.dll")] static extern bool SetWaitableTimer(IntPtr h,ref long due,int period,IntPtr callback,IntPtr state,bool resume);
 [DllImport("kernel32.dll")] static extern uint WaitForSingleObject(IntPtr h,uint ms);
 [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr h);
 public static string Run(int seconds){
  SetThreadDpiAwarenessContext(new IntPtr(-4));
  Rectangle bounds=Screen.PrimaryScreen.Bounds;if(bounds.Width!=3840||bounds.Height!=2160)throw new Exception("Native display is not 3840x2160: "+bounds);
  Form back=new Form(){FormBorderStyle=FormBorderStyle.None,StartPosition=FormStartPosition.Manual,Bounds=bounds,BackColor=Color.FromArgb(25,38,65),AutoScaleMode=AutoScaleMode.None,TopMost=true};
  back.Paint+=(s,e)=>{for(int y=70;y<2160;y+=100)for(int x=40;x<3840;x+=160){e.Graphics.FillRectangle((x/160+y/100)%2==0?Brushes.SlateBlue:Brushes.CadetBlue,x,y,128,70);e.Graphics.DrawString("DeskLink native window",SystemFonts.DefaultFont,Brushes.White,x+3,y+20);}};
  DLSceneBar bar=new DLSceneBar();back.Controls.Add(bar);
  Form moving=new Form(){Text="DeskLink window move / resize test",StartPosition=FormStartPosition.Manual,Size=new Size(1000,650),BackColor=Color.White,AutoScaleMode=AutoScaleMode.None,TopMost=true};
  moving.Paint+=(s,e)=>{for(int y=50;y<1000;y+=70)e.Graphics.DrawString("Native HWND position and size change - source frame marker",SystemFonts.CaptionFont,Brushes.DarkSlateBlue,25,y);};
  back.Show();ShowWindow(back.Handle,5);back.Activate();moving.Show(back);ShowWindow(moving.Handle,5);moving.Activate();timeBeginPeriod(1);IntPtr timer=CreateWaitableTimerEx(IntPtr.Zero,null,2,0x1f0003);long start=Stopwatch.GetTimestamp(),freq=Stopwatch.Frequency,index=0;int frames=0;
  try{while(back.Visible && (Stopwatch.GetTimestamp()-start)<seconds*freq){
   long now=Stopwatch.GetTimestamp(),next=start+index*freq/60;
   if(now<next){long due=-(next-now)*10000000/freq;if(timer!=IntPtr.Zero && SetWaitableTimer(timer,ref due,0,IntPtr.Zero,IntPtr.Zero,false))WaitForSingleObject(timer,20);else Thread.Sleep(1);continue;}
   double t=(now-start)/(double)freq;int w=1000+(int)(340*Math.Sin(t*1.7)),h=650+(int)(220*Math.Cos(t*1.3));
   int x=100+(int)((bounds.Width-w-200)*(1+Math.Sin(t*1.05))/2),y=85+(int)((bounds.Height-h-170)*(1+Math.Cos(t*1.31))/2);
   SetWindowPos(moving.Handle,IntPtr.Zero,x,y,w,h,0x0014);bar.Number=++frames;bar.Invalidate();bar.Update();Application.DoEvents();
   index=Math.Max(index+1,(Stopwatch.GetTimestamp()-start)*60/freq);
  }}finally{long elapsed=Stopwatch.GetTimestamp()-start;moving.Dispose();back.Dispose();if(timer!=IntPtr.Zero)CloseHandle(timer);timeEndPeriod(1);}
  return "frames="+frames+" seconds="+((Stopwatch.GetTimestamp()-start)/(double)freq).ToString("F3");
 }
}
'@
[DLSceneMove]::Run($Seconds)
