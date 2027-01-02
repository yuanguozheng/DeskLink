# Windows 与 macOS 双端使用说明

新版直接运行 DeskLink.exe 或 DeskLink.app 即可。输入主机名或 IP 后优先使用已配置的 Linux SSH 密钥，无法使用时自动直连。Windows 和 Mac 均可点击「开启共享」。直连免 SSH，无需移动到用户目录。两端随包提供 FFmpeg，参见[直连指南](direct.md)。

## Windows 原生 AMD 采集

Windows x64 GNU 包默认先尝试原生 AMF H.265。单个未旋转的 Radeon 610M 输出（AMD 设备 13c0）、至少 24 个逻辑处理器、AVX-512 VNNI、横屏 3840×2160 和 59–60 Hz 同时满足时，优先使用 Windows Graphics Capture（WGC）。用显示器的更新事件驱动 D3D11 帧池，核心路径免去额外的整帧 BGRA 复制。视频处理器将桌面纹理转换到 NV12，硬编队列最多允许两个未取出的画面。WGC 初始化失败或 800 ms 仍没有可用首帧时尝试 DXGI Desktop Duplication。DXGI 开始采集时可能先收到光标通知。主机会保存最近的光标状态，等到第一次桌面更新才生成首帧。保留同目录的 ffmpeg.exe 供兼容路径使用，AMF 运行库来自显卡驱动。

在 `%USERPROFILE%\.desklink\video.log` 检查 `encoder=hevc_amf_native_dxgi` 和同代 `first`。原生编码器沿用旧名称，实际采集 API 看 `source=wgc` 或 `source=dxgi`。每 300 帧或 5 秒记录从采集到出包的时间和源更新次数。静止时每约 500 毫秒保活，保活帧不计入有效更新。

### 播放 4K 视频时的 CPU 分担

Radeon 610M 同时解码视频和编码桌面时可能出现排队。4K、至少 24 个逻辑处理器且支持 AVX2 时，主机检测持续的本地编码压力，且仅在自动选择编码器时主动分流。

- WGC 每组 6 个间隔耗时 111–156 ms，至少 5 个画面同时满足队列深度至少 2、编码链路耗时至少 34 ms。最近两组有明确合帧时，连续两组达标就启动分流。没有合帧证据时须连续四组达标。计时在发送节拍控制之前结束。
- DXGI 连续两组各 24 次更新耗时 480–600 ms。组内至少 13 帧超过 30 ms，至少五次独立合帧，估算更新需求至少 55 Hz。
- 还保留长窗口判定，连续两组各 60 帧，每组超过 1.1 秒且至少 32 帧超过 30 ms。

命中后原编码器继续送帧，后台启动 x264 H.264。仅收到新进程的首张独立关键帧才切换。预热失败或 1.5 秒超时时继续用原编码器。日志中的 `handoff` 分别记录启动、取消或切换，`gap_us` 是切换处的主机出包间隔。无需修改浏览器设置。CPU 路径会增加处理器占用和功耗。

在上述 4K60 高吞吐配置上，自动分流后连续 8 秒 NV12 像素不变，主机会在保活时尝试恢复 AMF H.265。运动画面或键鼠输入可取消尚未完成的回切。每段静止只尝试一次，两次回切尝试至少间隔 45 秒。静止通知落在冷却期内时会保留到期后重查的机会。在此期间收到画面变化、键鼠操作、保活中断或更换编码器时，旧请求失效。再次播放视频出现持续争用时可以立即重新分流。手动指定编码器或因硬编故障转入 x264 时不启用回切。日志中 `reason=local_contention` 表示启动 CPU 分流，`reason=desktop_idle` 表示尝试恢复硬编。

WGC 多切片路径用 D3D11 计算着色器将 BGRA 打包为 NV12，等 GPU 栅栏后让 x264 直接读取映射的暂存缓冲。该路径保留了 GPU 回读，省掉的是回读后的另一次整帧内存复制。用 `compute_frames`、`mapped_frames` 确认实际命中次数。CPU 备用转换在满足条件时使用 AVX-512 VNNI 字节点积及多线程分区，其他情况保留 AVX2。诊断行的 `conversion` 指可用的 CPU 实现。

高吞吐模式使用 12 个 x264 切片线程。Windows 在本机回环上合并视频包头、帧信息和载荷的写入，发送缓冲保留系统默认值。

4K 原生 H.264 自动码率会根据画面变化量和整帧回执调整。使用可靠流时，若常规预算达到 160 Mbps，连续两个约 800 ms 的测量窗口都有充足余量，可升至 176 Mbps。回执持续更快时可按原有规则升至 240 Mbps。手动码率、弱网和 UDP 不自动扩展上限。预算超过 160 Mbps 后，一个窗口内有两帧的回执达到 16.67 ms，或至少四分之一达到 12 ms，即撤销额外预算。严重拥塞和丢包仍可触发更大幅度的降码率。

高码率时 x264 的 VBV 从 40 ms 增至最多 90 ms，减少大幅滚动时的单帧失真，代价是允许更大的瞬时包。码率降至 50 Mbps 时恢复 40 ms。

Windows 作为直连主机时会另外检查桌面连接的突发流量。历史最低 RTT 不超过 1 ms、持续吞吐达到 100 Mbps 且连续两个采样窗口 RTT 升至 3 ms 以上时，主机会短暂拉开连续大块的提交间隔。小消息、独立文件连接和反向输入不等待。网络恢复、桌面变静或系统无法提供 TCP 统计时自动退出。详见[性能对照](windows-performance.md)。

横向 4K x264 桌面会话优先由现有管道读取线程控制发送节拍。创建高精度计时器成功后，编码子进程记录 `reader_paces=1`，写出一帧即可继续处理下一帧。读取线程以 QPC 跟踪短时出包抖动，计划等待最多 5 ms。新会话、空闲后恢复和明显迟到的帧不补等。未能创建计时器或独立运行采集程序时保留原来的编码端调度。该改动没有新增视频队列。

上述高吞吐设备只提升独立采集进程的普通优先级到 Above Normal。WGC 硬编与高吞吐 x264 的周期关键帧间隔上限为 300 帧。首次出图和丢包修复仍可显式请求 IDR。连续运动时，收到刷新请求可等到距上次提交约 18 ms 的期限，尽量用下一幅新画面做 IDR。空闲时已有画面可直接重发。

macOS 直连客户端对桌面 TCP 流申请系统交互音视频服务类型 `NET_SERVICE_TYPE_RV`。系统不接受时继续使用默认服务类型。该设置不改变路由、SSH 或独立的文件连接。

`fresh` 包含指针更新。CPU 逐字节比较编码前的 NV12 画面，跳过相同帧。可在短期测试中设置 `DESKLINK_TRACE_UNIQUE=1` 记录每次更新的时间和字节数。用 `DESKLINK_ENCODER=h264_x264_native_dxgi` 单测软件路径，或用 `hevc_amf_native_dxgi` 固定硬编，移除变量恢复自动选择。验收有效帧率应另外核对画面标记或窗口位置。

构建需要 Bash、GNU Make、tar、NASM 和 MinGW-w64。首次构建从 `third_party/x264` 附带的 GPL 源码编译静态库，无需下载编码器。

## Windows 客户端

- 在「连接」中选择「新建连接」可以同时控制多台主机。按 Ctrl+Alt+Enter 进入或退出全屏。
- Linux 主机的「方向」默认跟随窗口比例，调整大小后等待 350 毫秒再切换横竖屏。也可固定方向或保持主机方向。码率和传输方式自动调整。标题栏显示窗口提交帧率、分辨率、编码和传输方式。
- [从 Windows 操作 Mac](windows-mac-performance.md) 时，右 Ctrl 对应 ⌘，左 Ctrl 保持 Control。新版两端可协商本地指针和精细滚动。Windows x64 发布包自动尝试 D3D11 解码和显示。
- 2.8.6 起，Windows 可作为控制端和被控端，与资源管理器、Finder 和 Linux X11 Dolphin 之间支持[文件和文件夹双向拖放](direct.md#文件拖放)。请先打开目标文件夹再拖到空白处。进度和结果在画面底部显示。

## 旧版 SSH 模式

DeskLink 2.5 的 Windows x64 和 Apple Silicon 包都可以当主机或客户端。远程控制的是已登录用户的主屏。请先将包里的 DeskLink 目录放到主机登录账号的个人目录，路径为 Windows 的 `%USERPROFILE%\DeskLink` 或 macOS 的 `~/DeskLink`。只用客户端时可以放在其他目录。

## 启动主机

1. 主机需要系统 SSH 服务。Windows 使用 OpenSSH Server，Mac 使用系统设置中的「远程登录」。只允许受信任账号访问。先从客户端终端验证 `ssh alice@desktop.local` 并核对主机指纹。建议使用 SSH 密钥。安装包不会更改 SSH、防火墙或开机启动项。
2. Windows 保留与主程序同目录的 ffmpeg.exe。单个未经旋转的显示器（包括原生竖屏 RDP 桌面）按上文规则使用 WGC 或 DXGI 和硬件编码，兼容路径使用 GDI，支持 libx264 软件回退。原生 AMD H.265 和 x264 优先使用 TCP，在自动模式下持续出现确认延迟或积压时尝试 UDP。主机每 5 秒把帧率、编码器、管道帧间隔、队列、发送与 ACK 延迟摘要写入 `%USERPROFILE%\.desklink\video.log`，不记录画面。无需运行安装脚本。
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

- Windows 使用 Win32、D3D11、SendInput 和 FFmpeg。原生路径不可用时尝试兼容的 NVENC、QSV、AMF 或 libx264。若硬件探测较慢，可在主机终端设置 `set DESKLINK_ENCODER=libx264` 后执行 `DeskLink.exe --server`。客户端请求普通完整帧，使用 FFmpeg 自动尝试硬件解码。驱动不支持时可能回退至 CPU。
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

使用 Mac 连接 Windows 时，客户端根据当前窗口所在屏幕的刷新时刻安排送帧。横屏 3840×2160、目标 60 fps、固定 59.94 或 60 Hz 时，如果 1.25 秒内两次遇到正常调度无法错开的帧，就短暂扩大错峰范围。连续冲突时，部分画面会晚一个刷新周期显示。解码恢复平稳后约一秒回到原策略。切换屏幕、视频中断和刷新时钟失效都会清空历史。无需设置固定缓冲或手选码率。

### DXGI 局部更新

AMF 和 CPU 采集使用 DXGI 的脏矩形与移动目标区域，从最新的完整桌面纹理复制覆盖这些区域的外接矩形。第一次采集、元数据读取失败或矩形无效时复制整屏。CPU 回读纹理与 NV12 缓冲槽分别累计各自尚未同步的区域。每个槽上次画入的指针区域从桌面单独恢复。局部转换与全屏转换均保持原始输出尺寸、色度采样和编码参数。大范围滚动仍可能覆盖整屏。
