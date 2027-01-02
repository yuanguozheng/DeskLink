# 从 Windows 操作 Mac

本页对应 Windows x64 客户端和 Apple Silicon 主机，目标为横屏 3840 × 2160、60 Hz。保留两边完整的解压目录。Mac 打开 DeskLink.app，按系统提示允许录屏和辅助功能，开启「共享本机」。Windows 打开 DeskLink.exe，输入 Mac 的 IP 或主机名。指定端口如 `studio.local:49215` 可直接走 [DeskLink 直连](direct.md)。已有授权和共享权限继续生效。

## 操作

- 用右 Ctrl 代替 ⌘，例如右 Ctrl+C 复制、右 Ctrl+V 粘贴。左 Ctrl 保持 Control。Ctrl+Alt+Enter 进入或退出全屏。
- 自动同步开启后，Windows 通过[剪贴板更新通知](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-addclipboardformatlistener)和[序号](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-getclipboardsequencenumber)跟踪文本。Mac 每约 40 毫秒检查一次 [NSPasteboard.changeCount](https://developer.apple.com/documentation/appkit/nspasteboard/changecount)，变化时再读取内容。若别的应用暂时占用 Windows 剪贴板，DeskLink 最多重试 300 毫秒，只保留最新一条待写文本。期间如果你在 Windows 本机重新复制、关闭同步或断开连接，待写文本会被丢弃。重新开启同步时以当前内容为起点。
- 滚轮按 Windows 的滚动行数或字符数换算，收到[系统设置变更](https://learn.microsoft.com/en-us/windows/win32/winmsg/wm-settingchange)后更新。垂直、水平各自保留不足一个单位的位移，支持高精度滚轮。拖动时一直捕获鼠标到最后一个按钮松开。双击通过 Mac 事件的点击次数传递。参考 [Windows 滚轮消息](https://learn.microsoft.com/en-us/windows/win32/inputdev/wm-mousewheel) 和 [Quartz 点击次数](https://developer.apple.com/documentation/coregraphics/cgeventfield/mouseeventclickstate)。
- 两端协商成功且允许控制时，Windows 直接移动本地指针。Mac 传递光标形状和热点。首次获取有效图形后，主机才会关闭视频内的光标。仅观看和不支持此功能的采集路径沿用视频内的光标。参考 [ScreenCaptureKit 光标开关](https://developer.apple.com/documentation/screencapturekit/scstreamconfiguration/showscursor) 和 [Windows 指针构造](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-createiconindirect)。

## 视频与网络

- Windows 发布包优先用进程内 FFmpeg D3D11VA 解码，在 GPU 上完成色彩转换和缩放。使用 [DXGI 可等待交换链](https://learn.microsoft.com/en-us/windows/uwp/gaming/reduce-latency-with-dxgi-1-3-swap-chains) 和 [DWM 合成时间](https://learn.microsoft.com/en-us/windows/win32/api/dwmapi/nf-dwmapi-dwmgetcompositiontiminginfo) 调整连续画面的提交时机。最小化时保留解码参考链。硬解失败会尝试软件解码，必要时回到附带的 FFmpeg 显示路径。
- 仅在接近 60 Hz 时启用短时对齐，空闲后的首帧立即处理。连续画面中，H.265 和软解先解码再对齐显示。H.264 硬解先对齐时间，随后连续执行解码和显示提交。两种方法共用一个时钟，不重复等待。交换链采用非阻塞[提交](https://learn.microsoft.com/en-us/windows/win32/api/dxgi/nf-dxgi-idxgiswapchain-present)，避免在显示队列中积压多个刷新周期。
- 4K60 硬解 H.265 时，接近刷新的画面会参考 [DXGI 帧统计](https://learn.microsoft.com/en-us/windows/win32/api/dxgi/nf-dxgi-idxgiswapchain-getframestatistics)。连续播放时 [PresentCount](https://learn.microsoft.com/en-us/windows/win32/api/dxgi/ns-dxgi-dxgi_frame_statistics) 反复跳变或停滞后紧接大跳变，才临时增加合成余量。保护持续约 6 秒，刚恢复就再次遇到同样抖动时延长至约 30 秒。这段时间仍然只调整靠近刷新边界的画面，最多主动等待 16 ms，部分情况下采样延迟会增加一个刷新周期。程序将计数当作调度信号，有效帧率仍由窗口中的不同源画面计算。统计不可用、空闲或切换视频格式时清除历史。
- 当解码就绪时刻从消隐附近逐渐漂到消隐前约 2–3 ms，已有保护仍有效且就绪时刻较稳定时，改为在下个消隐前 4.9 ms 提交。该策略只覆盖提前量不足 3.15 ms 的范围。紧贴边界时仍按原来的 3.65 ms 余量调度。中位时刻的目标等待小于 15 ms，单帧最多等待 16 ms。显示计数正常时继续使用短等待，避免为普通桌面增加一帧延迟。
- 复用现有的 32 帧解码就绪时间统计。去掉最早和最晚各 2 帧后，若相对预定节奏的偏差跨度仍超过 3.15 ms，暂停上述 4.9 ms 保护。连续 60 帧重新稳定后才重新允许它。抖动较大的窗口拖动避免额外排队，稳定视频保留合成余量。原有的紧贴消隐边界保护不受影响。空闲和切流时清空历史。
- 小幅漂移逐帧微调，调度目标相差至少 9.5 ms 时直接切换。交叉回放同一份 4K HEVC 码流、到帧时间和首帧刷新相位时，同时核对合成后读出的不同画面编号和收帧至取帧的时间。后者包含显示端排队与采样，不能当作输入到物理屏幕显示的完整延迟。
- Mac 使用 ScreenCaptureKit 和 VideoToolbox。快速 UDP 路径稳定时放宽连续运动画面的[关键帧间隔上限](https://developer.apple.com/documentation/videotoolbox/kvtcompressionpropertykey_maxkeyframeinterval)，避免定时大帧挤占视频和输入。丢包恢复仍可立即请求关键帧。静止时保留低频保活画面，重复帧不计入有效帧率。
- 协商 60 fps 且 Mac 主屏报告 59 至 60.01 Hz 时，[采集最小帧间隔](https://developer.apple.com/documentation/screencapturekit/scstreamconfiguration/minimumframeinterval)设为零，由系统跟随屏幕更新。其他刷新率和无法确定刷新率的屏幕仍按协商帧率限速。在主机进程设置 `DESKLINK_SCK_PACING=fixed` 可对照原来的 1/60 秒。设置 `DESKLINK_CAPTURE_METRICS=1` 可记录真实画面、静止心跳、编码帧和压缩器丢帧计数。
- 码率和传输自动调整。快速 UDP 支持交错校验、丢包修复和接收反馈。符合条件的双栈内网会校验额外的局域网媒体路径，切换只涉及媒体流。不会改系统路由。Windows 遵循系统的[路由选择](https://learn.microsoft.com/en-us/windows/win32/api/iphlpapi/nf-iphlpapi-getbestroute)，通过 [WSAPoll](https://learn.microsoft.com/en-us/windows/win32/api/winsock2/nf-winsock2-wsapoll) 等待可读数据。
- 通过 IPv6 ULA 建立会话时，若双方另有同一 /24 网段的直连私有 IPv4 地址，且主机的访问策略允许该来源，Windows 会提前登记备用路径。主机用独立的往返挑战确认该端点，快速模式下两路发送相同的加密视频分片。每个分片只采纳先到的一份。校验分片、输入和文件传输不会双发。备用路径在有视频时可单独请求验证。最近一次验证超过 700 ms，主机就停止复制，直至再次验证成功。旧端点不支持提前登记时，保留中断后再切换的流程。
- 备用路径答复挑战后的 12 ms 内，Windows 暂缓可合并的 UDP 进度通知，避免后发的主路消息抢先到达。控制、整帧 ACK 和视频收包仍继续。已验证的备路即使超时也继续监听新的挑战。主机明确回退 TCP 后，客户端停止因 UDP 静默而改换网卡，仍会探测 UDP 是否恢复。
- 双路的合计带宽可能超过视频码率的两倍。如果两路共用同一段拥塞链路，或其中一路按流量计费，可用下表的开关关闭快速扩展。
- 发送端按回执到达时已发出的帧数判断网络积压。Mac 向支持恢复的 Windows 客户端快速发送 UDP 时，持续拥塞造成的连续降档至少间隔一个 800 ms 反馈周期，实际整帧丢失仍立即触发恢复逻辑。Windows 在此类会话期间请求 [1 ms 计时精度](https://learn.microsoft.com/en-us/windows/win32/api/timeapi/nf-timeapi-timebeginperiod)，结束时释放。
- Mac 双路发送超过 512 KiB 的画面时，会尝试一次提交 8 个独立数据报。这里用了 Darwin 的可选私有接口 [sendmsg_x](https://github.com/apple-oss-distributions/xnu/blob/main/bsd/sys/socket_private.h)，实际行为取决于[系统内核实现](https://github.com/apple-oss-distributions/xnu/blob/main/bsd/kern/uipc_syscalls.c)。符号缺失或内核拒绝目的地址时自动逐包发送。只接受部分数据报时仅补发未提交的部分。其他画面和校验包维持原有的发送方式。
- 若普通探测丢失，50 ms 内的新整帧回执仍可证明视频链路有效。Windows 也向刚完成往返验证的备路发一份进度。主机只采纳主路或 700 ms 有效期内的同一备用端点发回的进度，收到相同帧号不会重复续期。备用端点的登记、挑战应答和不完整的帧都不能用作这项进度。可靠 ACK、会话超时和真实丢包后的退避规则不变。
- 收到可靠帧通知后，如果一个分片都没有到达，且一次补发请求能覆盖整帧，Windows 最早在 10 ms 后请求补发。切换到通过验证的备用路径时，仅对切换前未过期的待修复画面保留至多两个刷新周期的补发时间。

默认无需设置环境变量。诊断时可临时给 Windows 客户端设置以下变量，移除变量并重新启动即可恢复。

| 变量 | 用途 |
| --- | --- |
| `DESKLINK_WIN_VIDEO=cpu` | 用 CPU 解码，保留 D3D11 显示 |
| `DESKLINK_WIN_VIDEO=legacy` | 对比原有外部 FFmpeg 和 GDI 显示 |
| `DESKLINK_WIN_CURSOR=remote` | 强制使用视频内的光标 |
| `DESKLINK_BURST=0` | 关闭快速 UDP 扩展 |
| `DESKLINK_VIDEO_METRICS=1` | 记录每个视频帧的接收、解码提交和交换链时间。计时包含异步提交，不代表 GPU 结束时间 |

备用路径需要在最近 700 ms 内通过双向验证。曾经进入高速发送的路径在降速后，24 KiB 及以上画面最多再复制 700 ms。低于 24 KiB 的画面不计入高速链路资格，若持续验证成功且视频预算至少为 40 Mbps，仍按普通节奏复制到备路。小画面不会延长大帧宽限、提高发送速度或推迟会话超时。真实丢包、低预算和手动 TCP 设置仍按原规则处理。两路均尝试发送相同的加密分片，其中一路成功就不会因另一路的本地发送错误切回 TCP。只有校验包发送失败时保留已发送的画面，数据分片两路均失败时立即回退。启用诊断后 `media_send` 和 `media_parity` 会记录帧号、分片序号和系统错误码。

静止桌面上的相邻画面可能相隔 400 ms。已在使用快速 UDP 传输的 Mac 主机通过原有事件循环处理回包，目标检查间隔为 18 ms。逐帧收包会重置下次检查时间。Windows 客户端在现有收包等待超时时，也会尝试报告已经收齐的最后一帧。反馈和备用地址的验证窗口保持 50 ms 和 100 ms，静止时无需额外发送视频帧。每个编号最多报告一次，备用地址仍须完成双向验证。未收到有效回程时继续执行原有回退和会话超时规则。

大画面突然恢复时，低速 UDP 分批发送可能占满数个刷新周期。Mac 对最近 60 秒内启用过高速双路的连接单独处理。最近两秒至少有四张连续的 UDP 小画面、上一张已确认、平滑反馈延迟低于 5 ms、预算至少 40 Mbps、当前仍有双向验证有效的备路且降速保护期已结束时，首张达到 256 KiB 且按当前预算需要至少 20 ms 的画面可以使用已有可靠流。这项调整只涉及尚未重新取得高速额度时本可走普通 UDP 的一张画面，不改变会话传输模式。

Mac 可在解压目录执行以下命令，由系统启动这份应用并检查权限。`screen` 与 `input` 分别代表录屏和发送输入事件的权限，1 表示已允许。此命令不弹授权窗口、不读取钥匙串、不监听网络端口。

```sh
app="$PWD/DeskLink.app"
if [ -d "$PWD/DeskLink Dual.app" ]; then app="$PWD/DeskLink Dual.app"; fi
if [ -d "$PWD/DeskLink Dual 2.app" ]; then app="$PWD/DeskLink Dual 2.app"; fi
open -gnW --stdout "$PWD/permissions.log" "$app" --args --check-host-permissions
tail -1 permissions.log
```

### 并排验证 Mac 主机

本次 4K60 对照包里的 `DeskLink Dual 2.app` 使用独立的应用标识，便于在系统设置中与原版、第一版 `DeskLink Dual.app` 区分。首次运行时要为新标识确认录屏和控制权限，也可能遇到原有钥匙串项目的访问提示。各版本共用原来的设备配置，同一时间只启动一个共享进程。已使用对照包的机器无需执行下面的构建命令。

如需从源码复现该包，在 Mac 完成常规构建后，进入一份新复制的 `dist/DeskLink` 目录，执行以下命令并重新打包该目录。此操作只改变应用名称、标识和临时签名。

```sh
set -e
test ! -e "DeskLink Dual 2.app"
python3 - <<'PY'
import plistlib
from pathlib import Path
p = Path('DeskLink.app/Contents/Info.plist')
info = plistlib.loads(p.read_bytes())
assert info['CFBundleIdentifier'] == 'local.desklink.rust'
info.update(CFBundleIdentifier='local.desklink.rust.dual2',
            CFBundleName='DeskLink Dual 2', CFBundleDisplayName='DeskLink Dual 2')
p.write_bytes(plistlib.dumps(info, sort_keys=False))
PY
codesign --force --sign - --timestamp=none --identifier local.desklink.rust.dual2 DeskLink.app
codesign --verify --deep --strict DeskLink.app
mv DeskLink.app "DeskLink Dual 2.app"
```

### 显示器变化时的采集恢复

Dual 2 将等待连接的操作移到工作线程。共享主进程在主线程运行 [CFRunLoopRunInMode](https://developer.apple.com/documentation/corefoundation/cfrunloopruninmode(_:_:_:))，使显示器变化时系统有机会更新主屏信息。若新连接读到无效尺寸，依次等待 80、160、320、640 ms 重读。启用 `DESKLINK_CAPTURE_METRICS=1` 后可按 `capture_display` 核对屏幕编号、尺寸和本次等待时间。

采集中遇到 `SCStreamErrorNoCaptureSource` 时，采集进程释放上一张画面，保留 VideoToolbox 编码器及协商尺寸，按 140、280、560、900 ms 的间隔重新获取屏幕。恢复首帧请求关键帧。旧视频流的迟到回调会被忽略。用户主动停止、拒绝录屏等情况不走这条重试路径。核对 `capture_sck` 的停止、重试和恢复记录时，分别记录采集停顿和 UDP 状态。

在 Mac 仓库根目录执行下列测试。测试使用合成帧、真实硬编器和模拟的采集错误，不改变系统显示设置。它能验证旧帧清理和首帧恢复。实际切屏耗时需要另行观察。

```sh
xcrun clang -fobjc-arc -mmacosx-version-min=13.0 -O2 -Wall -Werror \
  scripts/bench/windows/capture-recovery-test.m -framework AppKit \
  -framework CoreGraphics -framework Foundation -framework ScreenCaptureKit \
  -framework CoreMedia -framework CoreVideo -framework VideoToolbox \
  -o /tmp/desklink-check-recovery
/tmp/desklink-check-recovery
```

## 如何复测

应用标题栏显示提交帧率。下面的专项测试独立采样测试窗口，按水印中的场景编号、源帧编号和校验字节去重。有效帧率的分母至少为源片长，首尾漏帧也计入。窗口 P99 使用 Windows Graphics Capture 的帧时间戳。另列回调间隔、跨场景停顿和最大间隔，合并多轮时对全部原始间隔求分位数。

`fallbacks` 包括全连接期内的 UDP 回退，覆盖准备时间和动态画面结束后的静止期。只有单次连接且 Windows 时钟及帧号可关联时，`fallback_timing` 才列出模式通知对应帧的到达时间。正的 `from_last_ms` 表示该帧晚于最后一个不同画面，`arrival_delta_ms` 是回退与恢复对应帧的到达时间之差。两项均为辅助判断，缺少一端的记录时保留空值。

测试使用合成页面快速滚动、窗口在图文背景上移动，以及 AVAssetReader 解码带编号的 4K60 测试视频。源帧从 Mac 编码器入口送入，复用实际的 VideoToolbox、加密媒体传输、Windows 解码和显示。采样器只读测试窗口的一行标记像素。它跳过真实桌面的采集、登录和键鼠操作，不能测量实体屏幕的光子延迟。两端用 24 次请求中 RTT 最短的一次估算时钟偏移，跨机延迟包含同步误差。

在源码根目录运行。用受信任的隔离局域网和专用测试端口，测试进程只接受指定来源。以下命令中的地址应换成两台测试机的实际地址。先编译两端，再启动监听和接收。

1. 生成测试视频，拷贝到 Mac 源码根目录。需要 FFmpeg 和 Python 3。

   ```sh
   python3 scripts/bench/windows/make-video.py --seconds 66 --output test.mp4 > video-build.log 2>&1
   ```

2. 在 Mac 上构建并运行单次测试发送端。每个场景 66 秒，测试默认从源码根目录读取 `test.mp4`。实时模式中的 `test-hevc.frames` 用来选择编码，换成 `test-avc.frames` 即可测试 H.264。

   ```sh
   xcrun clang -fobjc-arc -fblocks -O3 -arch arm64 -mmacosx-version-min=13.0 \
     -Ihost/portable scripts/bench/windows/view-pattern.m -framework Foundation \
     -framework AVFoundation -framework CoreVideo -framework CoreMedia \
     -framework VideoToolbox -framework CoreGraphics -framework ScreenCaptureKit \
     -o pattern > pattern-build.log 2>&1
   export RUSTFLAGS='--cfg aes_armv8 --cfg polyval_armv8'
   cargo test --locked --release --lib --no-run > test-build.log 2>&1
   export DESKLINK_VIEW_LISTEN='[fd00::1]:50481' DESKLINK_VIEW_PEER='fd00::2'
   export DESKLINK_VIEW_LIVE=1 DESKLINK_VIEW_SECONDS=66 DESKLINK_VIEW_CLOCK=1
   export DESKLINK_VIEW_FILE=test-hevc.frames
   cargo test --locked --release --lib -- --ignored --exact direct::view_lan::send_pattern --nocapture > playback.mac 2>&1
   ```

3. 在交叉编译机执行 `make check-windows-view > view-build.log 2>&1`。将日志末尾列出的测试 exe 和 `scripts/bench/windows/view-replay.ps1` 放到 Windows 的同一个目录。把测试 exe 改为 `view.exe` 后用 PowerShell 运行。保持测试窗口可见，测试过程中不移动窗口，不切换屏幕。

   ```powershell
   $env:DESKLINK_VIEW_LAN='[fd00::1]:50481'
   $env:DESKLINK_VIEW_TRANSPORT='burst'
   .\view-replay.ps1 -TestExe .\view.exe -Tag playback
   ```

4. 两端进程正常退出后，将 `playback.mac`、`playback.out` 和 `playback.log` 放入同一目录。在源码根目录执行 `python3 scripts/bench/windows/view-analyze.py --aggregate playback > playback.json 2> analysis.log`。可以在命令中追加多次同配置测试的文件名前缀。测试程序和窗口采样器不包含在发布包内。

### 已配对的真实桌面长测

此模式包含 Mac 桌面合成和采集、硬件编码、正常的直连协议、Windows 解码及窗口合成。Mac 上的独立测试窗口渲染图文滚动、窗口移动和带编号的视频。它会暂时覆盖主屏，不操作用户的应用。Windows 端只读取自身窗口的一行标记像素。显示间隔取自 [Windows Graphics Capture 的 SystemRelativeTime](https://learn.microsoft.com/en-us/uwp/api/windows.graphics.capture.direct3d11captureframe.systemrelativetime?view=winrt-26100)，测到 Windows 合成器为止。按键到实体屏幕发光的耗时需要额外仪器。

四种前台测试程序都会占用 Mac 主屏。编译时将 `live-panel.h` 放在对应的 `.m` 文件旁。**单击测试画面即可退出**，也可以切到其他窗口或空间。切换主屏、改变主屏尺寸、缩放或刷新率会结束当前轮次。首次启动 8 秒仍无画面进度，或开始后连续两次每秒检查都没有进度，程序会自动退出。中断的轮次保留诊断记录，单独标明中断，不并入完整长测。

三场景长测程序 `live-scene.m` 每秒检查一次测试窗口。连续三次不在当前空间、已隐藏或被完全遮挡时，程序退出并报告 `scene_cancel reason=hidden`。发生变化时，`panel` 行记录已完成的画面数、[窗口可见状态](https://developer.apple.com/documentation/appkit/nswindow/occlusionstate-swift.property)、[上层窗口边界](https://developer.apple.com/documentation/coregraphics/cgwindowlistcopywindowinfo%28_%3A_%3A%29)是否与中央编号带相交，以及查询是否成功。不保存其他窗口的内容或名称。边界相交只提示可能遮挡，查询失败或两次采样间的短暂遮挡都要结合编号记录判断。

1. 保持 Mac 的主屏和 Windows 本机输出为 3840 × 2160、60 Hz。两端先完成普通配对并开启 Mac 共享。用上文的视频生成命令生成至少 300 秒的 `demo.mp4`，放在 Mac 测试工作目录。每帧都有独立编号，不能用循环短片代替。Mac 测试工具需要 macOS 14.4 或更新版本。

   ```sh
   xcrun clang -O3 -fobjc-arc -fblocks -mmacosx-version-min=14.4 \
     scripts/bench/windows/live-scene.m -o live -framework Cocoa \
     -framework AVFoundation -framework CoreMedia -framework CoreVideo \
     -framework Metal -framework QuartzCore > live-build.log 2>&1
   ```

2. 用与发布包相同的工具链，在单独目录构建带采样器的客户端。

   ```sh
   DESKLINK_VIEW_BENCH=1 cargo build --locked --release --features windows-video \
     --target x86_64-pc-windows-gnu --bin desklink > view-client-build.log 2>&1
   ```

3. 在 Windows 的新命令提示符中启动测量客户端，将示例地址换成已配对的 Mac。保持窗口可见。以下命令将运行 935 秒，预留 35 秒供连接建立及两端启动。

   ```bat
   set DESKLINK_CLIPBOARD=0
   set DESKLINK_VIDEO_METRICS=1
   set DESKLINK_VIEW_LIVE=935
   set DESKLINK_UI_PROBE=5000000
   start "" /wait /b desklink.exe --host [fd00::1]:49215 keep > live.out 2> live.log
   ```

4. Windows 出现画面后立即在 Mac 的测试目录运行 `caffeinate -di ./live 300 1 3 > live.src 2> scene.log`。每个场景各运行 300 秒。两端均退出后，把 `live.src`、`live.log`、`live.out` 放在同一目录，运行 `python3 scripts/bench/windows/live-analyze.py --seconds 300 live > result.json 2> analysis.log`。可追加同样时长、窗口和刷新周期的其他轮次前缀。

分析器对每个场景的完整编号序列做检查，计入丢失的首尾帧。重复、倒序、校验失败的画面不增加有效帧数。窗口间隔统计保留跨场景停顿，独立轮次之间不连线。`overall` 的有效帧率按整段持续时间计算。`longest_missing_run` 表示最长连续缺失的源编号数。`fallback_spans` 记录 UDP 回退和恢复通知到达时的最新网络帧号，单个大帧经可靠流发送不计入回退。个别系统的 Metal 显示回调时间为零，源端绘制时钟只用于检查输入节奏和持续时间。

### WebKit 真滚动对照

将 `scripts/bench/windows/live-web.m` 和 `live-web.html` 放在 Mac 的同一测试目录，在该目录编译。使用独立的临时 WebKit 窗口。网页完全离线，每行有固定编号，每次浏览器绘制回调滚动 44 个 CSS 像素。未滚动到中心的行不能增加有效帧数。

```sh
xcrun clang -O3 -fobjc-arc -fblocks -mmacosx-version-min=14.4 live-web.m \
  -o web -framework Cocoa -framework WebKit > web-build.log 2>&1
```

按上节方法在 Windows 开启采样，输出用 `web.log`、`web.out`。将 `DESKLINK_VIEW_LIVE` 设为足以覆盖浏览器完成滚动所需的秒数。看到画面后在 Mac 运行 `caffeinate -di ./web 120 > web.src 2> web-source.log`。参数 120 对应 7,200 个滚动位置。回调不足 60 次/秒时会拉长测试。两端退出后运行 `python3 scripts/bench/windows/live-analyze.py --seconds 120 web > web.json 2> web-analysis.log`。将结果与 Metal 场景分开报告。

### 原生窗口移动和视频播放对照

下面两项也各自使用独立连接，沿用 WebKit 的采样方式，每项预留约 150 秒。Mac 在测试目录中放入相应源文件，编译并按需制作带中心编号的无声测试片。

```sh
xcrun clang -O3 -fobjc-arc -fblocks -mmacosx-version-min=14.4 live-window.m \
  -o window -framework Cocoa -framework QuartzCore > window-build.log 2>&1
xcrun clang -O3 -fobjc-arc -fblocks -mmacosx-version-min=14.4 live-player.m \
  -o player -framework Cocoa -framework QuartzCore -framework AVFoundation \
  -framework CoreMedia > player-build.log 2>&1
python3 make-video.py --seconds 120 --center-marker --output center.mp4 > movie.log 2>&1
```

- 在 Windows 端启动测量，保存为 `drag.out`、`drag.log`。Mac 运行 `caffeinate -di ./window 120 > drag.src 2> drag-source.log`。程序实际移动独立的 AppKit 窗口。每秒换一次预先标好的文档，窗口在 60 个位置间移动，使不同的行经过屏幕中心。它不产生鼠标事件。结束后运行 `python3 live-analyze.py --seconds 120 drag > drag.json 2> drag-analysis.log`。
- 要分辨窗口移动与内容更新，先按下方固定文档方法测一轮，再用相同轨迹运行 `caffeinate -di ./window 120 pages > pages.src 2> pages-source.log`。每页同时标出页号和 120 个往返位置。另存 `pages.out`、`pages.log`，运行 `python3 live-analyze.py --seconds 120 pages > pages.json 2> pages-analysis.log`。主结果只计页号和位置都正确的画面。`pages.position_fps` 单独描述位置变化，`behind_without_match` 记录只见到旧内容、没有等到正确页的位置数。换页与固定文档对照都把返程错开半行，避免去回程标记重叠。缺少第一页、轨迹不连续到无法确定周期或页号越界时拒绝推算。
- 重新连接，保存为 `play.out`、`play.log`。Mac 运行 `caffeinate -di ./player 120 > play.src 2> play-source.log`。AVPlayer 直接播放 `center.mp4`。程序检查每个压缩样本的显示时间戳，核对片长，播放到结尾再记录实际用时。分析器取标称片长、播放器用时和接收端可见区间中的最长值作为分母。结束后运行 `python3 live-analyze.py --seconds 120 play > play.json 2> play-analysis.log`。

窗口只移动、文档内容不变的对照使用 `caffeinate -di ./window 120 fixed > fixed.src 2> fixed-source.log`。固定图片上有 120 个不同的标记，窗口在返程时通过相邻位置之间的间隙。分析器逐个展开实测位置，重复位置不增加计数，间隔达到一秒或轨迹倒退时会拒绝含糊的采样。不能用纯移动结果代替同时变更窗口内容的结果。

需要分辨哪个环节出现了重复画面时，仅在启用 `DESKLINK_VIEW_BENCH=1` 编译的 Windows 采样程序中设置 `$env:DESKLINK_VIEW_MARKERS='1'`。D3D11 在 Present 前复制 4K 视频中心一行，四帧后尝试非阻塞读取。标准输出的 `render_marker` 每条只记录网络帧号、场景号、校验通过的画面编号。和合成后的 `window` 编号求差，另行检查 `marker_busy`、丢失的网络帧号和渲染队列积压。遇到这些情况不能把全部缺口归于合成器。测试结束后清除环境变量，正式程序不包含这一采样器。

单次、不循环的场景可在 `live-analyze.py` 输出的 `markers` 中核对两边同时出现的编号数 `both`、只在提交前读到的 `before_only`、只在合成后读到的 `after_only` 和两边都未读到的 `neither`。非阻塞采样可能有缺口。有效帧率的计算只用合成后的不同画面，不会把提交前的编号补进去。

同一 Windows 会话内，`window_latency` 用提交前的编号匹配每张合成画面。只有唯一对应一帧、提交成功且计时顺序有效的样本才算入耗时分布。记录 `matched` 和 `excluded` 两项数量。`arrival_to_acquire` 从客户端收齐媒体帧计起，`present_to_acquire` 从提交返回计起。两者都截止于 WGC 实际取到这张画面的 QPC 时刻，不使用可能指向未来刷新的 `SystemRelativeTime`。这个区间不包含网络传输、主机处理或面板发光时间。跨会话、重复编号无法唯一匹配、无有效时钟时不推算延迟。

### 单向回程停顿的对照

只在合成码流发送测试里同时设置 `DESKLINK_VIEW_RETURN_GAP=1`、`DESKLINK_VIEW_STALL_AT=155`、`DESKLINK_VIEW_SECONDS=16`。接收端不设置其他故障注入选项。Mac 在发出第 155 帧后连续 75 帧忽略主路径返回的 UDP 包，并在同一帧暂停读取可靠回执 1,250 ms。正向视频、备路回程、桌面服务和系统路由均不受测试代码修改。分别使用单路和双路返回进度的 Windows 客户端，比较 `fixture_progress`、`rx_mode` 和合成窗口中的不同编号。

另做两次双路停收对照。先清除上述回程故障和可靠回执延迟，设置 Windows 的 `DESKLINK_VIEW_PATH_CYCLE=both`。两路停收 650 ms 时，可靠通道有机会补齐缺失分片，未必触发模式切换。第二次保留双路停收，在 Mac 增加 `DESKLINK_VIEW_STALL_AT=258`，将可靠回执处理延后 128 ms。分别核对分片修复、是否切回 TCP 和恢复 UDP 的时刻。记录实际模式变化，不能只凭停收时长推断发生了回退。

### 丢失探测的对照

在 Mac 测试进程中设 `DESKLINK_VIEW_SECONDS=12`，在 Windows 测试进程中设 `$env:DESKLINK_VIEW_PROBE_GAPS='1'`。每 12 秒的第 4 至 6 秒，测试接收端跳过低频探测，保留媒体和控制流。检查 Windows 的 `fixture_probe`、Mac 的 `feed` 和 `media_path`。只有已选双向路径上的新鲜 UDP 整帧回执才能维持原路径。无回执、丢帧和重连仍沿用原有处理。这个测试只复现探测中断，无法模拟所有网络停顿。完成后运行 `Remove-Item Env:DESKLINK_VIEW_PROBE_GAPS`，并恢复 Mac 端测试时长。

### 备用路径超时后再次恢复

仅适用于在双栈内网通过 IPv6 ULA 连接且有可用直连 IPv4 地址的测试机。Mac 独立码流测试进程设 `DESKLINK_VIEW_SECONDS=16`，Windows 测试进程设 `$env:DESKLINK_VIEW_PATH_CYCLE='1'`。不要同时开启探测中断。接收端只在测试程序内丢弃自己的数据报。第 3 秒和第 18 秒分别停收 IPv6 200 ms，中间从第 10.5 秒停收 IPv4 1.6 秒。改为 `long` 可模拟四次 600 至 750 ms 的 IPv6 中断和一次 1.6 秒的 IPv4 中断。对照 `fixture_outage`、`media_path`、`rx_network` 和 `feedback`，确认两路恢复、丢帧及显示停顿。完成后运行 `Remove-Item Env:DESKLINK_VIEW_PATH_CYCLE` 并恢复测试时长。

用 `$env:DESKLINK_VIEW_PATH_CYCLE='both'` 可从第 5 秒开始同时停收两路 UDP 650 ms，保留可靠通道。检查发送端 `feed` 和接收端 `rx_mode` 的时序，确认是否回退以及中断后能否自动恢复。不把单独经可靠流发送的大关键帧算作回退。这些故障只注入独立码流测试程序，不影响系统网络。

验证降速和主路停收同时发生的情形时，使用 Windows 的 `DESKLINK_VIEW_PATH_CYCLE=long`，在 Mac 合成码流测试前设置 `DESKLINK_VIEW_PAUSE_BURST_AT=156`，第 156 帧起清空加速额度并暂停 150 ms。可再加 `DESKLINK_VIEW_STALL_AT=155`，让整帧反馈处理同时延后 128 ms。核对 `fixture_pause_burst`、`fixture_ack`、`rx_network`、`rx_repair` 和 `rx_mode`，确认这段时间确实处于主路停收区间。两个开关只在独立测试进程中生效。

#### 由大画面转为小更新

沿用上面的实时硬编测试，Mac 设置 `DESKLINK_VIEW_LIGHT=1`、`DESKLINK_VIEW_SECONDS=10`、`DESKLINK_VIEW_PAUSE_BURST_AT=96` 和 `DESKLINK_VIEW_STALL_AT=155`，Windows 设置 `DESKLINK_VIEW_PATH_CYCLE=long`。前 63 帧和最后 120 帧为滚动画面，期间只移动小矩形，每帧仍携带唯一编号。原来的三段标签在本轮只表示时间区间。对照中核对 `feed` 的 `bytes` 和 `fast`、`rx_network`、`rx_mode` 及 `feedback`，主路停收时应能从已验证的备路收到小帧。改用双路同时停收和第 258 帧延迟反馈可验证真实回退与恢复。

可用相同生成器预先编码同一份文件重放。预编码流无法响应临时关键帧请求，因此只用来比较相同输入下的传输行为。断流后的显示恢复时间应以实时硬编测试为准。

#### 大帧连续传输期间的回执延迟

Mac 主机在连续收到低延迟整帧回执后才进入局域网高速模式。如果可靠回执晚到，但已验证的双路连接仍在报告新的 UDP 整帧，允许短时维持当前速度。每个进度必须对应最近三帧中至少 24 KiB 的一帧，且发送结束不超过 50 ms。进度不增加带宽额度。超过 50 ms 没有新进度、收到修复请求或距上次有效可靠回执满 2 秒时，停止额外维持。会话超时和实际丢帧后的退避保持原样。

沿用上面的 HEVC 实时硬编测试，Mac 设置 `DESKLINK_VIEW_SECONDS=16`、`DESKLINK_VIEW_CLOCK=1`、`DESKLINK_VIEW_LONG_GOP=1`、`DESKLINK_VIEW_STALL_AT=2350`、`DESKLINK_VIEW_VIDEO_ACK=1` 和 `DESKLINK_VIEW_VIDEO_PEAK=1`，Windows 选择 `burst`，不注入断路。从第 2350 帧开始，测试程序暂停读取可靠通道 1580 ms，仍然处理视频和 UDP 回程。独立测试源在视频段第 300 帧将硬编码目标临时调到 215 Mbps，模拟桌面实测中每帧约 430–450 KB 的短时负载，第 620 帧恢复。若期间触发正常的码率调整，以调整后的值为准。该选项仅供测试程序使用。

先核对 `feed bytes` 和 `fixture_ack`，再比较故障前后 `fast`、`sent_us`、`late_us` 和 Windows 窗口中的不同编号。视频段第一帧包含播放器初始化，另列场景切换的间隔。

### 同一份码流的显示对照

在 Mac 另开终端，运行 `./pattern test.mp4 1320 hevc > test-hevc.frames 2> encode.log`。把这份带长度前缀的码流复制到 Windows 测试目录。将发布包里的 `ffmpeg.exe` 一起放到该目录。在 PowerShell 中执行以下命令，分别测硬解、旧版显示以及 59.94 fps 输入对 60 Hz 屏幕的节奏变化。

```powershell
Remove-Item Env:DESKLINK_VIEW_LAN -ErrorAction SilentlyContinue
$env:DESKLINK_VIEW_RATE='60'
.\view-replay.ps1 -TestExe .\view.exe -Frames .\test-hevc.frames -Tag gpu
.\view-replay.ps1 -TestExe .\view.exe -Frames .\test-hevc.frames -Tag old -Renderer legacy
$env:DESKLINK_VIEW_RATE='59.94'
.\view-replay.ps1 -TestExe .\view.exe -Frames .\test-hevc.frames -Tag drift
```

回放按生成时的顺序使用每一帧。单独分析每组输出。旧版可能因处理积压拉长总播放时间，计算有效帧率时包括这段时间。客户端回放结果不包含 Mac 采集、编码或跨机传输。

若不同轮次的拖动流畅度差异较大，可以固定首帧到达相对垂直刷新的位置。例如在 60 Hz 输出上，将 `$env:DESKLINK_VIEW_RATE='60'` 和 `$env:DESKLINK_VIEW_BLANK_US='4500'` 一起用于离线回放。测试程序按 DWM 报告的刷新周期，尽量在垂直刷新前 4.5 ms 送出第一帧。仍以实际送帧、提交、窗口采样时间统计。用 `Remove-Item Env:DESKLINK_VIEW_BLANK_US` 取消。此选项只影响离线测试，发布客户端不读取它。

### 复现局域网到帧抖动

离线回放还可以指定 `DESKLINK_VIEW_ARRIVAL_US`。文件内用空白分隔每帧相对首帧的到达时间，单位为微秒。首个值为 0，其余值按顺序递增，数量与输入码流帧数相同。回放仍按本次采样的真实窗口时间统计。分析器会拒绝将这种回放和匀速回放合并。

随发布版提供的测试结果中，`arrival_fixture` 保留一段 4K60 视频的 3,960 个相对时间和起始相位。另有一段拖动时序，测试时将下方的 `arrival_fixture` 换为 `drag_fixture`。可将其应用到上面的三场景码流，单独验证同一种到帧抖动对不同画面的影响。在 PowerShell 中将测试结果和码流放到当前目录后运行。

```powershell
$trace = (Get-Content -Raw DeskLink-Windows-Mac-results.json | ConvertFrom-Json).arrival_fixture
Set-Content -Encoding ascii -Path arrival-us.txt -Value ($trace.offset_us -join ' ')
$env:DESKLINK_VIEW_RATE = '60'
$env:DESKLINK_VIEW_BLANK_US = [string]$trace.first_lead_us
$env:DESKLINK_VIEW_ARRIVAL_US = (Resolve-Path .\arrival-us.txt).Path
try {
    .\view-replay.ps1 -TestExe .\view.exe -Frames .\test-hevc.frames -Tag recorded
} finally {
    Remove-Item Env:DESKLINK_VIEW_ARRIVAL_US, Env:DESKLINK_VIEW_BLANK_US
}
```
