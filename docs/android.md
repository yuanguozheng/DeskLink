# DeskLink Android 客户端

支持 Android 15（API 35） 及以上的 ARM64 手机、平板和 x86_64 模拟器。应用直接连接已经安装 DeskLink 和 SSH 服务的主机。Android 端仅提供客户端，每次连接一个桌面。

## 连接

1. 安装 `DeskLink.apk`。选择 Linux、Windows 或 macOS，分别输入主机 IP 或 DNS 名、SSH 端口和用户名。IPv6 可带方括号。不要在地址中加用户名或协议前缀。主机安装参见 [Linux](../README.md#linux) 和 [Windows / macOS](windows.md)。
2. 填写 SSH 密码，或用系统文件选择器选择这台设备专用的 OpenSSH 私钥。私钥已加密时填写口令。应用不保存密码和私钥文件，不读取桌面端的 SSH 配置或代理。
3. 首次连接先核对主机指纹。Linux 上可以在主机控制台运行 `ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub`，如协商的是其他主机密钥，则核对对应公钥。只在 SHA256 指纹一致时确认。应用记住上次的主机、端口、用户名、连接选项和已信任指纹。遇到指纹变化会拒绝连接。确认主机确已更换密钥后，可在 Android 设置中清除应用存储并重新核对。
4. 若桌面已占用，只有选择“接管”才会请求断开原连接。网络恢复时尝试自动重连原主机，不会自动接管。

## 操作

- 单指点按左键、拖动、长按右键。原始比例下双指上下滚动，双指分开可放大至 6 倍。放大后双指平移或捏合缩小。“控制”中可还原本地缩放。
- “输入”可输入中文或粘贴本机文本，发送时使用远端剪贴板粘贴。需要反向复制时先在远程桌面复制，再选“控制 → 复制远端剪贴板”。
- “按键”提供 Esc、Tab、方向键和常用组合键。支持外接鼠标和键盘，Android 系统保留按键可能被本机拦截。
- 默认保留主机布局，旋转手机只改变本地显示。Linux 单屏环境可用“控制”切换远端方向。声音默认关闭，可在“控制”中开启，依赖主机音频支持。
- 默认 H.265，带宽上限 35 Mbps。可切换 H.264、调整上限或只用 TCP。视频从 SSH 起步，UDP 可用时自动切换，沿用 Rust 客户端的补包、回退和重连逻辑。Android 接收标准 Annex B，不启用桌面客户端专用的滚动重排。MediaCodec 优先选硬件解码器，H.265 初始化失败会重试并尝试 H.264。实际帧率取决于硬解能力、主机负载及链路。

## 剪贴板与文件

- 每次连接前可勾选“自动同步剪贴板”，也可在会话中通过“控制 → 开启自动剪贴板同步”切换。默认关闭。开启后在远端复制文本即可在手机粘贴，反向同理。仅对可信主机开启，未标为敏感的内容可能包括密码或验证码。
- 只同步会话中新复制的内容。Android 端忽略系统标为敏感的剪贴板项。应用切到后台时暂停读写，返回 DeskLink 并获得焦点后处理最新变更。Linux 主机支持文本和 PNG，Windows 和 macOS 主机支持文本。文本上限为 15 万个 UTF-16 代码单元，PNG 上限为 8 MiB 和 3200 万像素。
- 点底栏“文件 → 发送本机文件到远端”，通过系统文件选择器选择文件，写入主机用户的 `Downloads/DeskLink`。若云端文件没有大小信息，请先下载到本机。每批最多 256 个文件，目录请先压缩。
- 点“文件 → 从远程桌面接收文件”，在远程桌面的选择框中选文件。接收目录为 Android 的 `Download/DeskLink`。不需要授予全部文件访问权限。文件使用单独的 SSH 连接，限速 80 Mbps，按文件校验 SHA-256。同名文件自动编号。点进度条可取消，已保存的文件会保留，传输中断后需重新选择未完成的文件。

## 视频与性能

客户端优先选择支持当前分辨率、60 fps 和低延迟模式的硬件解码器。通过 JNI 直接缓冲区将压缩帧复制到 MediaCodec 输入，解码输出直达 SurfaceView。输出线程异步提交画面，积压时按刷新信号只提交最新待显示帧。应用向系统请求 60 Hz，实际显示速度还受解码器、屏幕和系统调度限制。

## 构建

已验证 Linux x86_64、OpenJDK 24、Android SDK Platform 35、Build Tools 36.0.0、NDK 25.1.8937393 和 Rust 1.86。设置 ANDROID_HOME，确保 JAVA_HOME 与 PATH 中的 JDK 一致。需要 curl、sha256sum、zip 和 unzip。在仓库根目录运行

```sh
rustup target add aarch64-linux-android x86_64-linux-android
make android
adb install -r dist/android/DeskLink.apk
```

脚本用 SDK 的 aapt2、D8、zipalign 和 apksigner 直接打包，支持通过 ANDROID_NDK_HOME 和 BUILD_TOOLS 覆盖工具版本。默认本地调试签名。独立签名时通过 DESKLINK_KEYSTORE 指定只有一项的密钥库，通过 DESKLINK_STOREPASS 环境变量提供口令。保留原签名密钥以便覆盖升级。

首次构建会下载 [JSch 2.27.7](https://github.com/mwiede/jsch) 和 [Bouncy Castle 1.84](https://github.com/bcgit/bc-java)，SHA256 固定在 [构建脚本](../client/android/build.sh)。依赖缓存、APK 和中间文件均位于 dist/android。许可证随 APK 放在 assets 下。

## 验证

先执行 `make test` 验证共享协议。Android 设备上使用独立的测试主机验证以下路径，避免接管正在使用的桌面。

1. 首次连接取消指纹确认，再次连接核对通过。验证密码、Ed25519 私钥和占用确认的取消分支。
2. 在桌面四角摆放可点击的测试窗口，核对屏幕边缘、放大平移后的点击和拖动，再切换手机方向。进入后台并返回，确认新的 Surface 获得连续画面。
3. 在“控制”里切换两种编码和传输方式。中断测试主机的 SSH 连接后恢复，核对重连后仍保持原有编码和传输偏好。
4. 用 `adb logcat -s DeskLink:I` 核对解码器和分辨率。`hw`、`supports60` 表示设备报告的能力，`lowLatency` 表示是否请求低延迟模式。每约 3 秒记录送入帧数 `queued`、渲染回调数 `rendered`、输入等待超时 `inputTimeout` 和合并丢弃的输出数 `coalesced`。
5. 保持视频可见，播放相同的 4K 滚动或视频样本，运行 `python3 client/android/measure.py -s 设备序列号 --seconds 20`，连续比较多轮帧率及帧间隔分位数。脚本读取 SurfaceFlinger 呈现时间戳，要求设备支持该查询，期间请勿旋转屏幕或更换图层。此数据不含输入到画面的端到端延迟。
6. 双向复制中文和 PNG，核对没有回传循环，关闭同步后再复制验证隔离。双向发送空文件、同名文件和大文件，比较 SHA-256，在传输中取消并检查没有发布半成品。
