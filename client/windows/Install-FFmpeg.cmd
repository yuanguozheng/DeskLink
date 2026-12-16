@echo off
setlocal
cd /d "%~dp0"
if exist ffmpeg.exe (
  echo ffmpeg.exe already exists. Keeping it.
  exit /b 0
)
echo This downloads imageio-ffmpeg 0.8.2 from PyPI and extracts only the Windows x64 FFmpeg binary.
powershell.exe -NoProfile -NonInteractive -Command "$ErrorActionPreference='Stop'; $f=[IO.Path]::GetTempFileName(); try { Invoke-WebRequest -UseBasicParsing -Uri 'https://files.pythonhosted.org/packages/d9/07/73b19acba7237928a8199c5526d9370b842bf51db457c4cbe835d7d2b9cd/imageio_ffmpeg-0.8.2-py3-none-win_amd64.whl' -OutFile $f; if ((Get-FileHash -LiteralPath $f -Algorithm SHA256).Hash -ne 'c5d528e1daa9c17c71d7a600c31e1a0983ca739a20dd014159b2b7431b0b1ea7') { throw 'Checksum mismatch' }; Add-Type -AssemblyName System.IO.Compression.FileSystem; $z=[IO.Compression.ZipFile]::OpenRead($f); try { $e=$z.GetEntry('imageio_ffmpeg/binaries/ffmpeg-win-x86_64-v9.0.2.exe'); [IO.Compression.ZipFileExtensions]::ExtractToFile($e,(Join-Path (Get-Location) 'ffmpeg.exe'),$false) } finally { $z.Dispose() } } finally { Remove-Item -LiteralPath $f }"
if errorlevel 1 (
  pause
  exit /b 1
)
echo FFmpeg installed in this directory.
pause
