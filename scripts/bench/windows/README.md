# Windows 4K60 场景测试

这些是开发测试夹具，不是 DeskLink 使用时需要选择的画质设置。应在已解锁的原生控制台运行，测试期间不连接 RDP。主显示输出必须为横屏 3840×2160、60Hz；无显示器时先配置虚拟显示输出。

`make-video.py` 默认生成 12 秒、720 帧的合成视频，也可用 `--input` 接收同样规格的已有片段。长测时建议用 `--seconds 150` 生成比每段测试更长的视频，避免循环跳转干扰测量，分析时对应传 `--video-seconds 150`。视频标记直接编码在每个原始画面内，不使用补帧、放大或重复帧提高名义帧率。视频、HTML 和 PowerShell 文件放在同一目录。

Windows 上运行 `DLSceneRun.ps1 -Tag candidate -Seconds 90`，依次执行网页滚动、真实 HWND 移动/缩放和视频播放。可用 `-Only scroll`、`drag` 或 `video` 单独测量。`-SourceRoot` 和 `-OutputRoot` 可分别指定素材与结果目录。夹具仅置顶自己的测试窗口，并在结束时关闭；未获得可见且已开始解码的视频时终止该段测试。

Linux 原生客户端使用环境变量 `DESKLINK_SCENE_TRACE=1` 连接，将标准错误保存到文件。例如：

```sh
DESKLINK_SCENE_TRACE=1 ./desklink --host windows-host:49215 keep 2>client.log
python3 analyze.py client.log
```

客户端异步读取已绘制画面中的一行标记，并按对应帧原始的交换完成时刻统计；使用 PBO 和非阻塞 fence 避免诊断回读强制同步 GPU。只在标记回读完成后报告结果，但不使用延后的读取时刻计算帧间隔。校验字段包括 16 位前缀、24 位源编号和 8 位校验值；普通桌面不记录画面内容。仅当源编号变化时记录交换完成时间，重复编码帧、重复显示和空闲保活不计数。该诊断默认关闭。

分析器剔除每段开始 5 秒和结束 1 秒，报告有效帧率、帧间隔分位值及源编号跳过数。`all_effective_fps`、`all_p99_ms` 和 `all_max_ms` 同时保留整段结果，包含启动及自动切换期间的间隔；不把不同场景之间的主动等待计入卡顿。它测量 Qt 交换完成时刻，不是光学扫描输出或端到端输入延迟。网页和窗口的标记作为保守计数；窗口位移与独立标记窗口的合成可能分属不同 DWM 更新。视频标记与视频画面属于同一编码帧。

`display_us` 是客户端开始解码至交换完成的时间，用于检查是否以过长缓冲换取帧间隔。它不包括主机采集、编码和网络延迟。

## macOS 显示画面去重

macOS 14.4 及以上的客户端可显式设置 `DESKLINK_SCENE_TRACE=1`。诊断使用本应用的 `AVSampleBufferVideoRenderer.copyDisplayedPixelBuffer`，在 DisplayLink 回调中取得当前显示画面的引用，再由 Metal 异步读取 48 个标记样本。诊断时钟跟随主显示器，前台验收时需将窗口完整移至该屏幕。四个共享缓冲区只保存整数，不截取系统屏幕或传回整幅 4K 图像。诊断默认关闭。

只在识别到校验正确的 4K 拖动夹具后，Metal 才从 87 行采样中识别白色测试窗口。位置或尺寸变化时输出 `scene_motion`，不写入窗口坐标。报告中的 `drag_motion` 统计轮廓变化，`drag` 单列标记层。窗口被遮挡、白色区域无法识别时，检查终止日志里的 `missing_shape`。存在缺失时不要把每个长间隔都归因于采集或传输。

`p99_ms` 依据去重画面的实际采样时间，包含回调抖动。`refresh_p99_ms` 使用同批样本对应的 DisplayLink 输出时间，只体现跨越了几个刷新周期。仅在时间戳完整且递增时报告后者。两种口径均不代表物理屏幕光学延迟。运行 `python3 analyze_test.py` 验证计时、重复帧、乱序回调与视频循环。

将客户端的标准错误保存为日志，再运行同一个分析器：

```sh
python3 analyze.py mac-client.log
```

`scene_display` 记录有效源编号变化，`scene_hold` 和 `scene_motion_hold` 记录仍能识别画面或轮廓、内容却没有变化的采样。分析器按整个可观察区间计算有效帧率，首个采样作为基线。持续到结尾的冻结计入分母和 `longest_unchanged_ms`，不会虚构一帧来计算 P99。`observed_holds` 为稳定区间内的重复采样数。旧日志只有画面变化时间，无法据此判断尾段是否冻结。

统计使用 DisplayLink 采样时刻。`probe_us` 记录异步 GPU 诊断耗时。`scene_probe` 中 `missed` 是结果缓冲区占满，`callback_missed` 是显示时钟回调缺失。应同时检查 `empty` 与 `errors`，不能把取不到画面或诊断丢样当作真实掉帧。没有有效标记时分析器返回零样本，不从提交计数推算有效帧率。

显示层采样仍不等于光学扫描完成或输入至光学画面的端到端延迟；时间间隔也会受到客户端显示刷新周期的量化。测试期间需保持客户端解锁、测试窗口可见且位于被采样的主显示器。

## 浏览器窗口展开与收起

`DLSceneRun.ps1 -Only browser -Seconds 120` 额外运行独立 Edge 测试窗口，每半秒在还原与最小化间切换，不修改浏览器加速设置。桌面左上方的独立编号窗口持续更新，源编号前缀为 4。此段是持续的显示链路压力测试；独立编号和浏览器窗口可能分属不同 DWM 更新，不能将编号数量解释为浏览器内部新内容的帧数。

此测试复用同一个浏览器进程和窗口，统计展开与收起，不包含反复启动浏览器进程的冷启动时间。默认 `-Only all` 仍只运行原有的滚动、拖动和视频三段；浏览器切换段需显式指定。

## Windows CPU 色彩转换回归

在支持 AVX2 的 x86-64 Linux 主机上，从仓库根目录执行以下命令。输出中的 VNNI=1 表示本机可测试加速分支。测试逐字节比较 AVX2 与自动选择的路径，覆盖 4K 横竖屏、光标边缘裁剪、非对齐地址及行填充。

```sh
gcc -O3 -Wall -Werror -fsanitize=address,undefined scripts/bench/windows/nv12_test.c -o /tmp/desklink-nv12-test
/tmp/desklink-nv12-test
```

## CPU 编码子进程统计

在 Windows 上单独运行 `DeskLink.exe --capture-cpu 3840 2160 160`，设置 `DESKLINK_TRACE_UNIQUE=1`。父进程保持标准输入管道打开，持续排空标准输出并将标准错误保存为独立日志。结束时关闭输入管道。该模式仅测本机，输出包含桌面视频，请直接丢弃标准输出。比较时使用相同视频和显示设置，交替运行两个版本。

```sh
python3 compare-cpu.py old1.log old2.log
python3 compare-cpu.py new1.log new2.log
```

每个文件只含一次采集。按每次采集启动后第 1 秒以后的有效 NV12 变化统计出包间隔，不计重复帧，不跨进程计算间隔。`cost` 从 WGC 或 DXGI 获取帧后算到编码子进程准备出包。`conv_ms` 是包括预热期在内的所有完整 300 次转换分组的均值。此结果不代表网络接收或显示端帧率。

开启 `DESKLINK_SCENE_TRACE=1` 后会额外生成 x264 重建图像，存在测量开销。用 `python3 compare-cpu.py --scene marker cpu.log` 统计源编号变化，`--scene recon` 只计重建编号与源编号一致的画面，并列出 `mismatches`。`--scene window` 按 4K 拖动夹具的白色窗口轮廓去重。上述标记不属于业务协议。

## 定位长帧

常规 Windows 会话的五秒汇总保留 `pipe_gap_us`、`pipe_p99_us`、`worst`（读到完整编码包的相邻间隔），以及 `queue_max_us` 和 `send_max_us`。后两项分别覆盖从完整包到开始发送的等待时间，以及发送函数耗时。单个窗口的各项最大值可能来自不同帧，不能相加。

需要进一步定位时，只在测试进程中开启以下诊断并将标准错误重定向到文件。按采集代和同一进程内的帧序号关联记录。

- `DESKLINK_TRACE_PRESENT=1` 输出 `amf present`。采集至写出结束达到 30 ms 或编码完成后的步骤达到 8 ms 时，`amf stages` 记录准备、提交、等待首次查询、最长一次查询、最长一次定时等待、出包节拍、日志和写管道耗时。查询和定时等待是最大单次耗时，不能当作重试总时间。
- 同一开关下，WGC 获取间隔大于 25 ms 时输出 `amf wgc_gap`。用 `gap_us` 对照图像时间戳间隔 `source_us`、通知间隔 `notice_us` 和最近一次通知到取帧的 `wake_us`。负值表示采样不可用。通知和图像可能合并或错开。`textures` 包含本次取出的旧纹理。WGC 的取帧序号与编码包号可能不同，应通过 `qpc`、时钟起点与频率对齐。
- `DESKLINK_TRACE_UNIQUE=1` 或 `DESKLINK_SCENE_TRACE=1` 输出 CPU 编码慢帧的 `amf cpu_stages`。若 `encode_us` 正常，继续检查 `post_us`、`header_us` 和 `payload_us`，分别对应编码后处理、写入帧头和写入码流。

静止、测试切换或无画面更新同样会产生较长的取帧间隔。只有在已知内容持续运动的区间，结合接收端可识别的内容变化，才能评估掉帧。

## D3D11 着色器逐字节回归

在仓库根目录交叉构建，再将生成的 `nv12_gpu_test.exe` 放到测试 Windows 机器运行。测试只构造 BGRA 纹理，无需开启桌面共享。

```sh
mkdir -p dist/gpu-test
python3 -c 'from pathlib import Path;import json;print(json.dumps(Path("host/portable/nv12.hlsl").read_text()))' > dist/gpu-test/nv12_shader.inc
x86_64-w64-mingw32-gcc-posix -O3 -static -Wall -Werror -Idist/gpu-test scripts/bench/windows/nv12_gpu_test.c -ld3d11 -ldxgi -ldxguid -o dist/gpu-test/nv12_gpu_test.exe
```

每次验证 12 张 3840×2160 纹理。前三张覆盖全部 24 位 RGB 取值，余下九张测试交错极值及随机颜色。比较 GPU 和 CPU 的每个 NV12 字节，以及光标区域原始 BGRA。通过后输出 40 次 D3D11 时间戳差值 `gpu_us`，包含转换和复制到暂存缓冲，不含桌面取帧、CPU 映射或编码。时钟不连续时退出并丢弃本轮计时。

## DXGI 局部更新回归

在 x86-64 Linux 上执行以下测试，模拟每帧变化区域不同、三张回读纹理轮换和编码缓冲槽复用顺序不同的情况。测试用移动目标、奇数边界、越界矩形及元数据错误验证整图回退。逐帧比较 BGRA 和 NV12，不能替代显卡驱动实测。

```sh
gcc -O2 -Wall -Werror -fsanitize=address,undefined scripts/bench/windows/damage_test.c -o /tmp/desklink-damage-test
/tmp/desklink-damage-test
```

## H.265 桌面更新时序

设置 `DESKLINK_TRACE_PRESENT=1`，以相同的管道方式运行 `DeskLink.exe --capture-amf 3840 2160 160`，将各次运行的标准错误分别保存。执行 `python3 compare-cpu.py --present run1.log run2.log`。只计算 WGC 或 DXGI 有新桌面呈现的编码输出，排除仅指针和保活，不能等同于像素去重或显示帧率。时间从取包线程启动算起，第一秒默认不参与帧间隔汇总。若分析首次切换，应查看 `amf contention sustained` 前的最后一条 `end_us`，它不含客户端解码或等待新编码器启动的时间。

`source_gap_p99_ms` 按出包时间减去处理耗时估算。CPU 路径与 WGC 硬编路径从实际取帧时刻开始，DXGI 硬编优先使用桌面呈现时间。请分开统计。快速分流条件可通过以下命令验证。

```sh
gcc -Wall -Werror -fsanitize=undefined pressure_test.c -o /tmp/desklink-pressure-test
/tmp/desklink-pressure-test
```

## 比较 4K x264 的画质和单帧大小

`quality.c` 从标准输入读取完整的 3840×2160 NV12 帧，复用高吞吐路径的 VBV 计算，并设置 12 个切片线程、300 帧最大关键帧间隔。它向标准输出写出 H.264 Annex B 码流。用 `quality.py` 独立解码，比较对应的亮度样本。CSV 每行记录帧序号、编码字节数、PSNR、SSIM 和 XPSNR。不能用离线程序耗时推断实时性能。

在有 FFmpeg、x264 开发库和 pkg-config 的 Linux 环境，从仓库根目录执行。FFmpeg 要包含 psnr、ssim 和 xpsnr 滤镜。以下示例使用 make-video.py 生成的 4K60 测试片段。输入应为帧数已知的恒定 60 fps 8 位 yuv420p MP4。

```sh
cc -O3 -Wall scripts/bench/windows/quality.c -o /tmp/desklink-quality $(pkg-config --cflags --libs x264)
ffmpeg -v error -i DLScene-video.mp4 -an -fps_mode passthrough -pix_fmt nv12 -f rawvideo - | /tmp/desklink-quality 160 > /tmp/desklink-160.h264 2> /tmp/desklink-160.log
python3 scripts/bench/windows/quality.py DLScene-video.mp4 /tmp/desklink-160.h264 > /tmp/desklink-160.csv
```

将码率及文件名中的 160 替换为 176、192 或 240 后重复。使用同一份输入和 x264 版本，多线程码率控制结果仍可能有小幅差异。对照程序按帧号对齐解码画面，统一标记颜色矩阵并禁止隐式滤镜。若帧数不符或有解码错误会停止。比较每次运行各项指标的均值和帧字节数 P99，并用实际接收端检查流畅度和网络负载。

如需单独比较切片线程和 P 帧分块搜索，在上述编码命令的码率之后加 `--16-threads`、`--psub16` 或同时加这两个参数。省略参数可复现原有的 12 线程基准。四种条件要使用同一输入、码率、x264 版本，并分别保存码流和 CSV。参数只供离线测试使用。
