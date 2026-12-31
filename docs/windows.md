# Windows 与 macOS 双端使用说明

新版直接运行 DeskLink.exe 或 DeskLink.app 即可。输入主机名或 IP 后优先使用已配置的 Linux SSH 密钥，无法使用时自动直连。Windows 和 Mac 均可点击「开启共享」。直连免 SSH，无需移动到用户目录。两端随包提供 FFmpeg，参见[直连指南](direct.md)。

## Windows 原生 AMD 采集

Windows x64 GNU 构建在单个未旋转的 AMD 输出上优先使用 DXGI Desktop Duplication、D3D11 视频处理器和 AMF HEVC。大画面始终保留在 GPU 纹理中，鼠标图案按需上传。编码目标为 60 fps。通过控制管道在线调码率和请求 IDR。保留 ffmpeg.exe 供启动检查和其他硬件或驱动回退使用。AMF 运行库来自显卡驱动。

在 `%USERPROFILE%\.desklink\video.log` 确认 `encoder=hevc_amf_native_dxgi` 和同代 `first`。每 300 帧或 5 秒记录源画面到编码输出的时间以及 DXGI 桌面更新次数；静止时每约 500 毫秒保活，重复帧不计作动态更新。要对照旧版，可在启动主机前将环境变量 `DESKLINK_ENCODER` 设为 `hevc_amf_sized_dxgi`，取消变量恢复自动选择。

### 播放 4K 视频时的 CPU 分担

Windows x64 GNU 构建在 Radeon 610M（设备 ID 13c0）、至少 24 个逻辑处理器且支持 AVX2 的主机上检测 4K 编码压力。连续两组各 60 帧，每组输出超过 1.1 秒且至少 32 帧本地耗时超过 30 ms 时，自动切至 DXGI 回读、CPU 色彩转换和 x264 H.264。切换需要新的关键帧，每次连接最多主动切一次，减少反复重启。软件路径失败时可退回 AMF。无需修改浏览器配置。CPU 模式可能增加功耗，同等画质可能需要更多带宽。

日志中 `handoff` 代表触发，`h264_x264_native_dxgi` 和同代 `first` 代表开始输出。每 300 帧的 `fresh` 仅统计编码时拿到新采集结果的次数，包含指针更新。它不等于播放器解码帧数。CPU 路径逐字节比较编码前的 NV12 画面，跳过相同帧。静态保活和重复关键帧不计入有效更新。可在短期测试时设置 `DESKLINK_TRACE_UNIQUE=1` 记录每次有效更新的编码时间和字节数，默认关闭。启动前指定 `DESKLINK_ENCODER=h264_x264_native_dxgi` 可单独测试软件路径，指定 `hevc_amf_native_dxgi` 可保留硬编对照。

构建需要 Bash、GNU Make、tar、NASM 和 MinGW-w64。首次构建从 `third_party/x264` 附带的 GPL 源码编译静态库，无需下载编码器。

## Windows 客户端

- 在「连接」中选择「新建连接」可以同时控制多台主机。按 Ctrl+Alt+Enter 进入或退出全屏。
- 「方向」默认跟随窗口比例，调整大小后等待 350 毫秒再切换横竖屏。也可固定方向或保持主机方向。码率和传输方式自动调整。标题栏显示窗口提交帧率、分辨率、编码和传输方式。
- 2.8.6 起，Windows 可作为控制端和被控端，与资源管理器、Finder 和 Linux X11 Dolphin 之间支持[文件和文件夹双向拖放](direct.md#文件拖放)。请先打开目标文件夹再拖到空白处。进度和结果在画面底部显示。

## 旧版 SSH 模式

DeskLink 2.5 的 Windows x64 和 Apple Silicon 包都可以当主机或客户端。远程控制的是已登录用户的主屏。请先将包里的 DeskLink 目录放到主机登录账号的个人目录，路径为 Windows 的 `%USERPROFILE%\DeskLink` 或 macOS 的 `~/DeskLink`。只用客户端时可以放在其他目录。

## 启动主机

1. 主机需要系统 SSH 服务。Windows 使用 OpenSSH Server，Mac 使用系统设置中的「远程登录」。只允许受信任账号访问。先从客户端终端验证 `ssh alice@desktop.local` 并核对主机指纹。建议使用 SSH 密钥。安装包不会更改 SSH、防火墙或开机启动项。
2. Windows 保留与主程序同目录的 ffmpeg.exe。单个未经旋转的显示器（包括原生竖屏 RDP 桌面）优先使用 DXGI Desktop Duplication 和硬件编码，兼容路径使用 GDI，支持 libx264 软件回退。DXGI 配合 AMD H.265 时优先使用 TCP，在自动模式下持续出现确认延迟或积压时尝试 UDP。主机每 5 秒把帧率、编码器、管道帧间隔、队列、发送与 ACK 延迟摘要写入 `%USERPROFILE%\.desklink\video.log`，不记录画面。无需运行安装脚本。
3. Mac 主机首选 ScreenCaptureKit 和 VideoToolbox，客户端使用系统 VideoToolbox。FFmpeg 用作后备。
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
- Mac 主机通过 ScreenCaptureKit 采集主屏，使用 VideoToolbox 在线调整码率并请求关键帧，使用 Quartz 模拟键鼠。输出长边最多 3840 像素。两种新主机均以 60 fps 为目标，保持原主屏方向。实际帧率取决于桌面、驱动、编码器和网络。
- 两种新主机都通过本机回环中继接入当前桌面。每次启动生成本机认证凭据，保存在用户目录的 .desklink 中。请勿共享此目录。中继与主机双向验证后才转发 SSH 字节流。视频优先通过加密 UDP 传递，IPv6 或无法直达时走 SSH。占用中的会话需要显式确认接管，自动重连不会接管。
- 涉及新端的连接支持文本剪贴板和双向文件传输。文件保存至登录用户的 Downloads/DeskLink。新主机每次通过对话框选一个要传出的文件。剪贴板会在连接期间同步新文本，可关闭同步。Windows 菜单提供上传、下载、取消和刷新画面。
- Linux 和 Mac 客户端连接 Linux 主机支持图片剪贴板、声音、跟随窗口自动旋转。新端没有实现系统音频。Windows 客户端没有 Mac 的 Metal 还原和显示调度。
- Mac 从后台恢复时会检查视频提交进度，必要时请求关键帧、刷新解码器并重建显示层。命令行可查 video_resume、video_key_retry、video_flush、video_rebuild 和 video_timeout。

## 构建

Windows 原生环境可在仓库根目录执行 `cargo build --release --locked --bin desklink`，配合 client/windows 中的启动脚本运行。Linux 安装 MinGW-w64、Rust 的 x86_64-pc-windows-gnu 目标、Python 3 和 Bash 后执行 `make windows`。Windows 压缩包为 dist/DeskLink-Windows.zip。FFmpeg 以独立程序随包提供。Mac 的正常构建与签名见 docs/technical.md。

## Windows 物理控制台服务

无显示器时，需要一个真实的虚拟显示输出供 DWM 和 DXGI 使用。Windows 安装包附带 Virtual Display Driver 26.12.3 的原始签名驱动包。管理员运行 `windows-display.ps1 -Action Install` 可创建同一控制台中的一个 3840×2160、60Hz SDR 输出。该操作只需安装时执行一次；不会创建新的远程桌面会话。`-Action Status` 查看本软件创建的设备，`-Action Remove` 仅移除 `ROOT\DESKLINKVDD` 设备。脚本校验固定归档摘要及 Windows 目录签名，不导入证书或修改驱动签名策略。驱动保留独立的 MIT 许可证。

采集会话按原生显示模式确定尺寸，并使用每个显示器的 DPI 上下文。虚拟输出不会再因为 DPI 缩放误判为低分辨率并退回 GDI。AMD 原生路径按主显示器选择已连接的 DXGI 输出，避免固定使用已断开的输出 0。取包线程独立于桌面等待，只提交新更新，静止时仅保留少量保活帧。开发场景测试与唯一源帧统计见 `scripts/bench/windows`。

服务可在开机、锁屏及用户注销后保持监听，由 Windows 原生登录界面验证用户手动输入的密码。服务选择 WTS 报告的物理控制台，不使用 RDP 会话。锁屏工作进程只开放画面与键鼠，关闭剪贴板及文件通道。登录后启动对应用户的工作进程，恢复 D3D11 + AMF、H.265、用户剪贴板和文件传输。桌面切换期间客户端会自动重连，超出恢复期限则重新连接。UAC 使用实际输入桌面变化触发切换，确认后回到用户进程。

默认不开启。在同一管理员账号的普通共享中完成设备配对，停止前台共享后，从解压目录使用 64 位 Windows PowerShell 5.1 运行以下命令，按 Windows 提示确认管理员安装。

```powershell
.\windows-service.ps1 -Action Install
.\windows-service.ps1 -Action Status
```

系统服务使用 LocalSystem，安装到 Program Files 下的 DeskLink。可执行文件仅管理员可修改，服务状态与密钥库仅管理员和 SYSTEM 可访问。防火墙仅允许内网和 VPN 来源的 TCP 49215 及 DeskLink 视频 UDP。服务沿用主机身份及现有已配对设备，并通过机器 DPAPI 和管理员 ACL 保护原账号已配置的 DeskLink 共享密码记录。新设备首次输入共享密码完成配对，后续使用设备密钥；不保存 Windows 登录密码。

服务使用独立的设备授权快照，普通共享中撤销设备不会自动更新服务授权。通过安装目录脚本的 `-Action Authorize` 重新选择全部允许设备并重启服务。取消或未选中设备会保留原授权。需要撤销全部时使用 `-Action Remove` 移除服务和防火墙规则。`-Action Stop` 停止本次运行，系统重启后仍会自动启动。`-Action Start` 手动恢复运行。从新解压目录执行 `-Action Update` 更新已安装版本；使用原安装账号更新时会同步共享密码，保留服务内已有设备及权限。也可由管理员在安装目录执行 `DeskLink.exe --service-password` 单独同步。

若系统策略要求先按 Ctrl+Alt+Delete，软件安全注意序列需要额外的 Windows 策略支持。本版本不会修改该策略。BitLocker 开机解锁发生在 Windows 服务启动之前，不在软件共享范围内。


### 物理控制台验证

Windows 测试机已完成锁屏画面、通过原生密码框解锁、同一客户端自动恢复 3840×2160 H.265，以及 UAC 安全桌面确认后返回用户桌面的检查。解锁后剪贴板粘贴已验证。测试客户端为 Linux，使用 VA-API 解码。Windows ARM64 仅完成编译检查。

采集和输入线程需具备 DESKTOP_JOURNALPLAYBACK 权限。已绑定正确桌面的线程保留 Windows 继承的桌面句柄，避免缩减权限导致剪贴板消息窗口和 OLE 行为失败。锁屏进程不开放文件和剪贴板通道。

主动锁屏再解锁时，测试机的 WTS 锁定标记出现过滞后。服务以受管理工作进程实际观察的输入桌面修正模式，同时继续核对物理控制台会话。工作进程异常退出或物理会话变化会清除修正；输入桌面再次进入锁屏或 UAC 时重新切换安全进程。文件通道跟随服务实际发布的模式，避免解锁后仍被滞后的 WTS 标记阻止。

4K 60fps 为采集目标。动态场景应同时检查源画面更新、编码输出及客户端呈现计数。静态桌面的重复帧不能作为动态帧率验收依据。复现步骤见 [场景测试](../scripts/bench/windows/README.md)，本轮数据与边界见 [4K60 实测](windows-performance.md)。
