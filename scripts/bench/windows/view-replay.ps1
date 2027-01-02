# SPDX-License-Identifier: GPL-3.0-or-later
param(
  [Parameter(Mandatory)][string] $TestExe,
  [string] $Frames,
  [ValidateSet('auto','legacy','cpu')][string] $Renderer='auto',
  [ValidateRange(0,100000)][int] $Limit=0,
  [ValidatePattern('^[A-Za-z0-9_-]+$')][string] $Tag='playback'
)
$ErrorActionPreference='Stop'
$exe=(Resolve-Path -LiteralPath $TestExe).Path
if (!$env:DESKLINK_VIEW_LAN -and !$Frames) {
    throw 'Supply -Frames for offline playback or set DESKLINK_VIEW_LAN for the network test.'
}
$data=if (!$env:DESKLINK_VIEW_LAN) { (Resolve-Path -LiteralPath $Frames).Path } else { $null }
$dir=Split-Path -Parent $exe
$old=@{}
foreach ($key in @('DESKLINK_VIDEO_METRICS','DESKLINK_WIN_VIDEO','DESKLINK_VIEW_FILE','DESKLINK_VIEW_LIMIT')) {
    $old[$key]=[Environment]::GetEnvironmentVariable($key)
}
try {
    $env:DESKLINK_VIDEO_METRICS='1'
    $env:DESKLINK_WIN_VIDEO=$Renderer
    $env:DESKLINK_VIEW_FILE=$data
    $env:DESKLINK_VIEW_LIMIT=if ($Limit) { "$Limit" } else { $null }
    $out=Join-Path $dir "$Tag.out"
    $log=Join-Path $dir "$Tag.log"
    $p=Start-Process -FilePath $exe -WorkingDirectory $dir -PassThru -NoNewWindow `
        -ArgumentList '--exact windows::view_test::replay --ignored --nocapture' `
        -RedirectStandardOutput $out -RedirectStandardError $log
    $null=$p.Handle
    if (!$p.WaitForExit(240000)) {
        $p.Kill()
        throw "Test timeout at $Tag"
    }
    $p.WaitForExit()
    if (($null -ne $p.ExitCode -and $p.ExitCode -ne 0) -or
        !(Select-String -LiteralPath $out -SimpleMatch 'test result: ok. 1 passed' -Quiet)) {
        throw "Test failed at $Tag ($($p.ExitCode))"
    }
} finally {
    foreach ($key in $old.Keys) { [Environment]::SetEnvironmentVariable($key,$old[$key]) }
}
