# Windows 与 macOS 双端使用说明

新版直接运行 DeskLink.exe 或 DeskLink.app 即可。输入主机名或 IP 直连。Windows 输入 `/share` 开启共享，Mac 点击「共享本机」。直连免 SSH，无需移动到用户目录。两端仍需 FFmpeg，参见下方依赖说明和[直连指南](direct.md)。

## 旧版 SSH 模式

DeskLink 2.5 的 Windows x64 和 Apple Silicon 包都可以当主机或客户端。远程控制的是已登录用户的主屏。请先将包里的 DeskLink 目录放到主机登录账号的个人目录，路径为 Windows 的 `%USERPROFILE%\DeskLink` 或 macOS 的 `~/DeskLink`。只用客户端时可以放在其他目录。

## 启动主机

1. 主机需要系统 SSH 服务。Windows 使用 OpenSSH Server，Mac 使用系统设置中的「远程登录」。只允许受信任账号访问。先从客户端终端验证 `ssh alice@desktop.local` 并核对主机指纹。建议使用 SSH 密钥。安装包不会更改 SSH、防火墙或开机启动项。
2. Windows 主机和客户端都需要 FFmpeg。已有可用的 `ffmpeg.exe` 时将它放在 DeskLink.exe 旁，或者放入 PATH。也可以运行包内 `Install-FFmpeg.cmd`。这个脚本从 PyPI 下载固定版本的 imageio-ffmpeg Windows x64 包，核对 SHA-256 后只解出 FFmpeg，无需 Python。脚本不会覆盖已有的 ffmpeg.exe。主机需要 gdigrab 和 libx264，客户端需要 H.264 和 HEVC 解码器。
3. Mac 主机需要带 AVFoundation 和 VideoToolbox 的 FFmpeg，可运行 `brew install ffmpeg` 安装。Mac 客户端不需要 FFmpeg。可用 DESKLINK_FFMPEG 指定绝对路径。
4. 在本机图形桌面使用 `DeskLink.exe --server` 或 `./DeskLink.app/Contents/MacOS/DeskLink --server`。Mac 按系统提示允许屏幕录制和辅助功能，按要求重新启动主机程序。保留终端窗口，关闭即停止共享。只在需要共享时启动。不可操作 Windows 的 UAC 安全桌面、登录界面或高权限程序。

## 连接

在 Windows 或 Mac 打开 DeskLink 输入地址。Windows 客户端默认使用系统 OpenSSH Client。桌面所属账号和 SSH 登录账号需要相同。

| 被控端 | 地址示例 | 远程启动的程序 |
| --- | --- | --- |
| Linux | `alice@desktop.local` | 原有 Linux SSH 启动器 |
| Windows | `win://alice@desktop.local` | 用户目录下的 DeskLink.exe 中继 |
| macOS | `mac://alice@desktop.local` | 用户目录下的 DeskLink.app 中继 |

支持 SSH 别名、IP 和逗号分隔的候选主机。前缀只在 DeskLink 中使用，直接调用 ssh 时省略前缀。远程 shell 需使用默认的用户目录。Windows 客户端可用 `DeskLink.exe --host win://alice@desktop.local` 跳过输入提示。

Mac 客户端同时连接 Linux 和 Windows 时，在第一个远程窗口中按 `⌘N`，在新连接框输入第二台主机的地址。用逗号分隔的地址是一个连接中的候选地址，按顺序尝试。

## 功能范围

- Windows 使用 Win32、GDI 采集与显示、SendInput 和 FFmpeg。默认依次尝试 NVENC、QSV、AMF，先 HEVC 再 H.264，最后软件 libx264。若硬件探测较慢，可在主机终端设置 `set DESKLINK_ENCODER=libx264` 后执行 `DeskLink.exe --server`。客户端请求普通完整帧，使用 FFmpeg 自动尝试硬件解码。驱动不支持时可能回退至 CPU。
- Mac 主机通过 AVFoundation 采集主屏，优先 VideoToolbox，使用 Quartz 模拟键鼠。输出长边最多 3840 像素。两种新主机均以 60 fps 为目标，保持原主屏方向。实际帧率取决于桌面、驱动、编码器和网络。
- 两种新主机都通过本机回环中继接入当前桌面。每次启动生成本机认证凭据，保存在用户目录的 .desklink 中。请勿共享此目录。中继与主机双向验证后才转发 SSH 字节流。视频优先通过加密 UDP 传递，IPv6 或无法直达时走 SSH。占用中的会话需要显式确认接管，自动重连不会接管。
- 涉及新端的连接支持文本剪贴板和双向文件传输。文件保存至登录用户的 Downloads/DeskLink。新主机每次通过对话框选一个要传出的文件。剪贴板会在连接期间同步新文本，可关闭同步。Windows 菜单提供上传、下载、取消、切换编码和传输方式。
- Linux 和 Mac 客户端连接 Linux 主机支持图片剪贴板、声音、跟随窗口自动旋转。新端没有实现系统音频。Windows 客户端没有 Mac 的 Metal 还原和显示调度。
- Mac 从后台恢复时会检查视频提交进度，必要时请求关键帧、刷新解码器并重建显示层。命令行可查 video_resume、video_key_retry、video_flush、video_rebuild 和 video_timeout。

## 构建

Windows 原生环境可在仓库根目录执行 `cargo build --release --locked --bin desklink`，配合 client/windows 中的启动脚本运行。Linux 安装 MinGW-w64、Rust 的 x86_64-pc-windows-gnu 目标、Python 3 和 Bash 后执行 `make windows`。Windows 压缩包为 dist/DeskLink-Windows.zip。FFmpeg 作为单独程序提供，未嵌入压缩包。Mac 的正常构建与签名见 docs/technical.md。
