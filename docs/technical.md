# DeskLink 2.5 技术说明

## 新版直连

默认入口见[直连指南](direct.md)。`internal/direct.rs` 在可靠 TCP 上使用 Snow 的 Noise XX 与设备身份，认证后传输原有的 DeskLink/2 帧。设备授权与接管已有桌面是两个独立确认。文件通道独立认证，仍需要当前会话令牌。Windows 和 macOS 复用进程内回环中继。Linux 继续通过 systemd 用户单元隔离采集生命周期。使用 `DESKLINK_BIND` 可指定监听 IP。用 `make test-direct` 运行隔离桌面测试，需要 Xvfb、xauth 和 Python cryptography。以下 SSH 描述针对兼容模式。


下面主要说明 Linux 主机及 Mac 客户端。[Windows 双端与 Mac 主机](windows.md) 使用独立的桌面进程。

帧间隔调节、UDP 加速及逐帧日志见 [Mac 帧间隔与链路耗时](presentation.md)。

## 构建与安装

Linux 图形客户端、GPU 路径和验证命令见 [Linux 说明](linux.md)。

主机使用 x86-64 Linux、Rust 1.86 或更新版本、C++17、CMake、NASM、OpenMP、X11、Xext、Xdamage、Xtst、libyuv 静态库、FFmpeg 8、libva、Vulkan Video 头文件和 libdrm-amdgpu。打包使用 Bash、zsh、Python 3、zip 和 unzip。采集程序使用 -march=native，换 CPU 后请重新构建。开发依赖可用 DESKLINK_DEV_ROOT 指向解开的 usr 目录。可把该变量和 DESKLINK_BUILD_MAC 写入忽略的 local.mk。

运行时需要已有的 KDE X11 登录会话、SSH、systemd 用户管理器、xrandr 和 Python 3。剪贴板与选择器依赖 /usr/bin/python3 的 PyQt6。声音使用 pactl 和 parec。构建完成后，在本机用户目录安装主机端。

```sh
make host
base="$HOME/.local/opt/desklink-rs"
install -d -m 700 "$base"
install -m 700 dist/linux/desklink-* "$base/"
install -m 644 dist/linux/{LICENSE,NOTICE,ThirdPartyNotices.txt,x265-COPYING,libyuv-LICENSE} "$base/"
```

Mac 客户端针对 macOS 13 及以上 Apple Silicon。Linux 上先添加 aarch64-apple-darwin Rust 目标，再运行 make package DESKLINK_BUILD_MAC=your-mac。构建脚本把静态库经 SSH 送到指定 Mac 临时目录，使用 xcrun clang、系统 SDK 和 codesign，回收可执行文件并清理临时目录。需要已确认主机身份、支持非交互登录的 Mac。在 Mac 本地也可以直接运行 bash scripts/build-macos.sh。

在 Git 工作目录中运行 `make package DESKLINK_BUILD_MAC=your-mac` 会生成 `dist/DeskLink.zip` 和 `dist/desklink-source.zip`。源码包使用 Git 跟踪的文件列表，读取当前磁盘内容，包括尚未提交的修改。打包前请检查 `git status`，确保新文件已加入 Git，个人配置没有加入。解压源码包后无需 Git 就能运行 `make host` 或 `make client`。

在 Mac 空目录中解开 dist/DeskLink.zip，切换到包含 DeskLink 目录的上层目录，运行 bash /path/to/scripts/sign-macos.sh。得到的 DeskLink-signed.zip 带本地签名，未公证。依赖变更后，可用 Python 3.11、rust-docs 以及本地 Cargo 源码缓存运行 python3 scripts/notices.py 更新声明。

## 连接设置和版本兼容

在 Mac 上输入 `alice@desktop.local`，或使用 `./DeskLink.app/Contents/MacOS/DeskLink --host alice@desktop.local`。省略用户名时默认使用直连。文件传输使用相同的 SSH 目标。UDP 直接解析主机地址，不读取 SSH 的 HostName 或跳板设置。IPv6 可以写成 `alice@[2001:db8::10]`。

客户端没有内置服务器地址。`--host` 优先于 `DESKLINK_HOSTS` 和 `DESKLINK_HOST`。未指定时，连接窗口从本地配对记录中预填最近认证的直连地址。启动窗口不会自动发起连接。

2.1 与 2.0 可以建立基本连接。接管确认和 4K H.265 五列并行编码要求两端都升级到 2.1。1.x 与 2.x 使用不同协议，不能互连。两个版本可以同时安装，切换前先退出正在使用的客户端。部分旧环境变量、会话锁和视频标记保留了早期的 `X870` 命名，以兼容旧版设置和协议。

## 启动和退出

客户端调用系统 SSH，远端 desklink-video-session 通过 systemd-run --user --pipe 启动 desklink-media。使用已有桌面，不新建登录会话，也不常驻监听 HTTP 端口。旧版共享的 x870-orientation 单元防止两个客户端同时切换方向。退出时 ExecStopPost 负责按记录恢复，若用户自行修改布局则不强制覆盖。只有一个活动输出时支持自动旋转。keep 跳过初始旋转。

主机端默认使用 CPU 编码。测试 AMD 显卡的 VA-API 多切片编码时，曾发生 VCN 超时，导致 X11 停止响应。`use-vaapi` 和 `use-vulkan` 是实验选项，默认关闭。H.265 采集器报告失败时尝试 H.264 fast。采集超时或无法继续时结束会话。

已有会话时，SSH 启动器检查用户级服务的主进程、套接字参数和本次 systemd InvocationID。新客户端显示来源 IP，旧服务可能没有地址。用户需在 55 秒内选择接管，默认取消。探测模式拒绝接管。确认后再次核对实例标识，通过一直持有的 pidfd 向原进程发送 SIGTERM。原连接变化、确认过期或无法核对时中止。原服务的退出清理与方向恢复结束后才可启动新服务。2.1 主机端会主动释放键鼠并通知原客户端。接管依赖 Linux pidfd 和 Python 3.9 及以上版本。

## 采集、编码及画质

XShm 将 X11 像素读入共享内存。采集、转换和编码分别运行，各阶段优先处理最新的未编码帧。XDamage 检测静止画面后可复用上一次的转换结果。libyuv 按 CPU 特性使用 SIMD，分八段直接生成 x265 要求的 I420 布局，避免一次整帧输入拷贝。用 AVBufferRef 保持输入有效，并校验步幅、填充、单参考帧和编码线程配置。X11 读屏本身仍有一次像素传输。4K 及以下的直接输入模式中，转换线程在首帧读屏期间申请并归还两个 I420 缓冲。每个 XShm 槽位首次参与滚动检测时才用八线程分行采样，后续检测使用原来的一条线程。启动目录下的 `copy-i420` 普通文件让编码器自拷贝输入，`no-damage` 关闭静态复用，删除对应文件并重连恢复默认。

CPU H.265 把编码器初始化、首个 I420 表面分配和首次 XShm 读屏并行执行。默认预算下，首帧保留 4×4 文字边缘搜索，亮度先比较所有预测方向，再对最优候选做最终编码。

CPU H.265 在 XDamage 可用时按屏幕变化通知安排读屏。每 18 次有效读屏检查一次耗时，反复慢读时微调等待窗口。没有通知也按截止时间唤醒，连续两次未发现变化后最多复用五帧。启动目录的 `no-event-clock` 文件可切回固定时钟，静态复用仍有效。日志 `capture_clock=damage` 或 `capture_clock=timer` 表示实际选择。

通知晚于截止时间到达时，上一帧的 XShm 读取可能已经包含这次更新。按独占采集连接上的 X11 请求序号，过滤早于上一次 XDamageSubtract 的本对象通知，保留序号相等、后续更新和其他事件。没有额外的同步往返。每 120 帧的 `hevc_detail` 包含累计过滤数 `damage_covered_total` 和以帧周期百分比表示的等待窗口参数 `clock_lead_pct`。固定时钟为 0，默认通知模式从 135 开始。实际采集延迟需结合源帧时间测量。

默认无 B 帧、无前瞻、单帧编码、同一 4K 帧并行处理五个切片，CTU 32、最小 CU 8。4K 主机的 `hevc_cpu` 日志可核对 `slices=5 direct=1 avx512=1`。目标达到 35 Mbps 时使用 24 ms VBV，低于 35 Mbps 时使用 30 ms VBV。目标不超过 18 Mbps 时平滑相邻 P 帧的初始 QP，复杂度突增时允许迅速提高 QP。热切码率时按比例保留缓冲占用，按每帧当时的码率计算累计预算，减少升降档后实际码率长时间偏低的情况。每帧校验包的 PTS，可随时请求关键帧。私有构建的源代码、变更及许可证见 `host/x265`。进程对大块内存使用透明大页提示，无需更改内核配置。

对即将编码的亮度平面取 64×36 个点。平均绝对变化至少 42 且 16 档亮度直方图的总变差距离至少 25% 时，考虑生成一个独立关键帧。启动、外部关键帧以及大面积变化后保留 24 帧冷却，连续闪烁会延长冷却期。只有主机收到的编码预算至少为 35 Mbps、滚动调整后目标至少为 20 Mbps 时才会主动切换。这个关键帧临时缩短 4 ms VBV，后续普通帧恢复原窗口。可查 `hevc_cut` 的帧号、目标、大小、提交耗时和关键帧标记。主机启动目录下的 `no-scene-cut` 文件会关闭主动识别，不阻止丢包恢复、转向或外部关键帧请求。

私有 x265 使用 RD 3。非滚动帧对 8×8 的变换块额外评估 4×4，滚动时省去这一步。检测到 16 个物理核心、每核两条相隔 16 的 SMT 线程且当前进程可用全部 32 条线程时，16 个编码工作线程各使用一个核心的两个逻辑 CPU，继承启动进程的一般调度优先级。日志 `hevc_cpu_affinity smt_pairs=16` 表示拓扑匹配。启动目录下建立 `no-pin` 后重连可关闭绑定。其他拓扑或绑定失败会退回原有的工作线程调度。没有改系统策略或保留独占 CPU。

自动滚动对齐只用于双方协商成功的 H.265。主机逐列采样确定矩形内的垂直位移，先核对相邻列间的细节能否随位移对齐，排除窗口拖动和缩放中的重复底纹，再用 120 条稀疏横线校准正文和工具栏边界，在色度采样边界上循环移动像素行，固定栏留在原位。需要还原的帧附带位移 SEI。Mac 解码完成后用 Metal 复制 IOSurface 的亮度和色度平面，重排后的图像只用于显示，不会改变解码器的参考帧。主机确认持续滚动后，将目标平滑调到约 78%，低于 24 Mbps 时不再额外压低。连续 15 帧未确认移动后逐帧恢复。网络降档仍立即生效。桌面起步预算 75 Mbps 对应一般目标 45 Mbps、滚动目标 35 Mbps，实际净码率取决于内容。

新版在双方协商后，对 4K 及以上且宽高都是 10 的倍数的 CPU H.265 图像，将每列的像素行按整屏高度的 0、1/5、2/5、3/5、4/5 循环错开。新增行可以由不同分片同时编码。转换时合并两次位移，客户端根据 shift02 后缀直接从解码表面复制至最终表面。每帧使用相同列布局，零行位移时也保留后缀。DESKLINK_BANDS=0 可单独关闭。未协商时保持 shift01。编码器在滚动的 P 帧保留 16×16 和 8×8 搜索，当 32×32 根块已有合并候选时省略另一次整块搜索。

DESKLINK_SCROLL=0 关闭行对齐与分列。若带行位移的帧还原失败，客户端请求停止该优化。

## 传输与恢复

收到首个可提交的关键帧后，SSH 意外断开或连续 12 秒无完整视频帧会进入重连。重试间隔依次为 1、2、3、4 秒，此后保持 4 秒，90 秒内可发起新尝试。只重试已连接的 SSH 目标，启用 BatchMode，遇到 Busy 仅等待。主机明确报告接管或错误时停止，用户关窗也会退出。命令行 --probe 不重连。

每次重连创建新的 SSH 进程、密钥和分片队列，等待关键帧，重新探测 UDP。保留方向、编码、码率策略、传输方式、声音和同步设置。断网期间不重放键鼠、粘贴或文件操作。日志 video_timeout 记录最后帧号和未完成分片统计，reconnect 记录重试、占用等待与新关键帧。

DeskLink/2 以 SSH 标准输入输出为可靠通道。SSH 传送控制消息、密钥、帧边界、补包、音频、剪贴板以及 TCP 模式下的视频。与 1.x 的 WebRTC 传输不兼容。客户端按顺序尝试候选主机，不聚合多个地址的带宽。

主机在会话期间绑定临时 UDP 端口。双方通过 SSH 交换每次会话独立的随机密钥，UDP 数据报使用 AES-256-GCM、方向标识和序号。首帧先走 SSH。收到三次有效探测回包后，客户端通过 SSH 确认 UDP 可用。仅能由 SSH 解析的别名、跳板或防火墙可能令 UDP 无法直达，SSH 通道继续可用。

每片最多 1180 字节，超过 512 KiB 的帧直接走 SSH。主机保留最近八帧。客户端收到帧描述后等待约 3 ms，再按索引请求缺片。超过 35 ms 仍不完整时请求恢复参考链并回退。退避从 2 秒递增到最多 30 秒，自动模式持续探测。固定 TCP 时停止主动探测。

客户端逐帧确认。2.8.8 起双方默认启用动态预算，桌面端从 75 Mbps 起步，Android 从 35 Mbps 起步。Linux H.265 的编码目标约为预算的 60%。每约 800 ms 检查一次已确认的视频量，限制单个大帧的权重。连续稳定至少 2 秒、平均确认延迟低于 30 ms、每秒确认至少 55 帧且消耗达到目标的 70% 时上调约 1/8。预算低于起步值且平均确认延迟低于 15 ms 时，恢复到起步值只需达到目标的 25% 且至少 2 Mbps，仍需满足稳定时间与帧率要求。低流量桌面连续稳定 6 秒、确认延迟低于 8 ms 且帧率达标后也可恢复到起步值，不产生探测流量。单帧与平滑确认延迟都超过 45 ms，或确认落后至少 4 帧时暂停升档，持续至少 100 ms 才降档。丢帧反馈仍直接触发回退，单次下调约 1/4，间隔至少 220 ms。补包会暂停上探。协议和编码器仍限制预算在 8–160 Mbps，瞬时流量可能更高。Windows 主机通过重启编码器应用显著的预算变化，可能短暂停顿。

旧客户端及显式设置 DESKLINK_MBPS 的桌面客户端保留指定上限。旧主机忽略 dynamic 字段，仍将起步值作为上限。每次重连重新估算。

media_tx_mbps 和 media_rx_mbps 每约五秒报告最近各窗口的峰值。按毫秒分桶，统计应用层视频数据、分片、帧描述及补包，排除音频、剪贴板、文件和底层网络开销。发送端按发送时间记账，接收端按组帧线程读取时间记账。SSH 整帧集中计入一次，短窗口数值可能明显高于物理链路速率。

## 显示与音频

客户端在 SSH 建连期间用合成参数集和私有测试表面预热硬解服务及 Metal，不显示预热画面。render_start 和 render_skip 分别提供启动与跳过提交的耗时数据。client/mac 使用 Rust 调用 AppKit、VideoToolbox、CoreVideo、Metal 和 AVFoundation。视频接收与显示间的通道容量为五帧。队列满时等待新的关键帧。渲染线程维护解码参考，必要时跳过迟到的画面提交。可用 DESKLINK_PACING=0 对照关闭节奏控制。render fps 统计向显示层提交的速率，无法反映实际面板扫描或输入到显示的延迟。音频默认关闭，开启后从 Linux 默认输出的 monitor 读取 48 kHz 双声道 16 位 PCM，经 SSH 发送给 Mac。

## 共享与测试

剪贴板双向同步可用 DESKLINK_CLIPBOARD=0 关闭。纯文本上限 4 MiB，PNG 上限 24 MiB 和 3200 万像素。文件使用单独的 SSH 连接和当前会话的临时授权，最多一次 256 个普通文件，逐文件 SHA-256 验证后以不覆盖方式保存。DESKLINK_FILE_MBPS 默认 870，0 表示不限速，最高可配置 2500。

Linux 主机通过非阻塞管道发送视频。输出连续 6 秒无法写入时退出会话，释放按键和采集进程，由 systemd 执行屏幕恢复。确认接管后先通知旧会话正常退出，3 秒仍未退出时核对原进程和服务实例，只强制终止已确认的旧会话。自动重连不会主动接管。

三种桌面主机从有未确认视频帧时开始计时。连续 8 秒没有更高且有效的完整帧确认时释放会话。重复确认、未来帧号和 UDP 探测不会续期。全部帧均已确认时暂停计时，静止画面无需额外心跳。Linux 上等待启动命令期间也能响应接管，旧客户端若在确认前正常退出则继续连接。

make test-takeover 使用 Xvfb :187 和独立的临时 systemd 用户单元检查拒绝探测、取消、确认接管、过期确认、视频管道阻塞时接管及无人接管时自动释放。make test-quality 用相同合成图样比较两种布局的解码亮度、色度和新露出区域的 PSNR。make test 运行 Rust 单元测试并检查 Apple Silicon 代码。make test-session 使用 Xvfb :186、临时 HOME、模拟 SSH 启动器和模拟文件选择，验证两端程序、实际采集、UDP 与 TCP 切换、输入、中文剪贴板和双向文件。make test-cpu 和 make test-x11 检查 C++ 采集、时钟、滚动、编码与 XDamage。上述测试不接管真实桌面。

在已获授权的测试主机上可运行 ./DeskLink.app/Contents/MacOS/DeskLink --host HOST --probe 120 keep 检查媒体会话。该命令会占用目标的桌面锁。DESKLINK_UI_PROBE=180 ./DeskLink.app/Contents/MacOS/DeskLink --host HOST keep 使用隐藏窗口和独立剪贴板，输出帧提交间隔统计。测试不测物理屏幕刷新。

### Mac 多窗口

连接后使用 ⌘N 或“连接 → 新建连接…”打开下一台主机。每个窗口各自持有 Client、解码器、显示层、音频、文件传输和重连状态。⌘W 或关闭按钮结束一个会话，⌘Q 结束整个应用。同一主机的多个地址仍表示顺序尝试，已有桌面的接管确认不变。

鼠标移入后台画面不会激活或置顶窗口。首次按下通过 acceptsFirstMouse: 直接交给远端，无需重复点击。

主线程按视图查找事件接收者，原生主菜单按当前窗口分发。最后获得焦点的远程窗口负责自动剪贴板，切换到普通 Mac 应用时保留该目标。换到另一台主机时更新剪贴板变更计数，忽略原有内容。新建连接对话框内的复制粘贴仅用于本地文本编辑。

### Mac 菜单诊断

连接对话框和桌面共用一个主菜单。客户端先注册应用代理并进入 NSApplication.run，在 applicationDidFinishLaunching: 返回后的默认事件循环中创建连接框或直连窗口。远程会话由本次连接创建，对话框和桌面窗口都关闭了系统窗口恢复。窗口标题栏“控制”仍可手动打开，与原生菜单共用 deskAction:。菜单跟踪期间只记录诊断，不取消菜单或自动弹出面板。

主线程通过有界队列输出界面日志，终端阻塞时允许丢弃日志。mac_menu 记录菜单和窗口生命周期，mac_ui 记录定时器长间隔与慢剪贴板读取。这两类消息还经独立的有界队列写入 ~/Library/Logs/DeskLink/menu.log，达到约 256 KiB 后清空重写。

检查首次启动时，按 pid 筛选同一次运行。phase=restored 表示收到系统窗口恢复完成通知。phase=launched 必须早于 phase=chooser 和 phase=desktop，直连时没有 chooser。分别点击“桌面”“连接”等顶栏菜单并保持展开。phase=windows 对照 AppKit 的可见高层窗口与 WindowServer 的屏上窗口编号，不读取画面或其他应用的窗口标题。系统可能用多个窗口组合一个菜单，正常时可看到至少一个 space=true 且 listed=true 的窗口。若主窗口在前台、没有模态框，且连续两次间隔约 60 ms 的检查都找不到 AppKit 报告可见的菜单窗口，记录 decision=Missing。仅有 decision=Keep 不足以证明上屏。

隐藏窗口测试中另外设置 DESKLINK_MENU_PROBE=1，会检查标题栏控制面板的按钮绑定，在一半帧数时从定时器内通过按钮派发一次“锁定当前方向”，再通过菜单触发一次“刷新关键帧”，检查嵌套回调是否进入 handled。再设置 DESKLINK_MENU_POPUP_PROBE=1 会短暂弹出“连接”菜单并自动收起。它测试 AppKit 菜单跟踪，不模拟系统菜单栏鼠标点击。


### 视频诊断

Linux 主机可通过 `journalctl --user -t desklink-video` 查看每五秒的视频帧率、平均净码率、当前预算、预算变更次数、平滑确认延迟、缓存内峰值确认延迟、最大落后帧数、持续拥塞降档次数、补包请求、丢帧反馈和关键帧数量。Mac 的 `~/Library/Logs/DeskLink/menu.log` 记录模式、视频渲染统计及解码异常。预算和实际流量分别记录，日志不含图像和剪贴板内容。

## Mac 客户端自动高刷

窗口所在 NSScreen 支持至少 120Hz 时，客户端请求 120fps。切换屏幕约一秒后才更新请求，避免拖动窗口经过屏幕边界时反复重启采集。Mac 主机使用 ScreenCaptureKit 和 VideoToolbox，静止画面保留低频心跳。固定刷新率低于 119Hz 的主机和 FFmpeg 备用路径保留 60fps。可变刷新率模式若报告 0Hz，允许请求高刷，实际帧率取决于系统提供的画面。Linux 检查 XRandR 当前带星号的模式，所有活动输出均达到 119Hz 时才开启。不会改动物理显示器模式。

Hello.refresh_switch 表示支持动态切换。Start.high_refresh 和 HighRefresh 请求只影响当前连接。视频头第 12 字节的位 2 标记该帧采用的时基，未设置表示 60fps。Mac 的 presentation target_fps 日志记录目标节奏，实际显示需另测。频繁丢包或拥塞导致码率预算减半时退回 60fps，连续稳定 15 秒、预算恢复至初始值的 75% 且 ACK 平滑延迟低于 30ms 后允许恢复。采集器退出时先按 60fps 重试。

运行 make host 后使用 bash scripts/test-session.sh --high-refresh 验证会话内切换。隔离测试在 Xvfb 内模拟 120Hz 模式查询，统计实际收到的编码帧，不代表真机屏幕刷新或端到端延迟。
