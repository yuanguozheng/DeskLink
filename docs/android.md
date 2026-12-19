# DeskLink Android 客户端

支持 Android 8.0 及以上的 ARM64 手机、平板和 x86_64 模拟器。应用直接连接已经安装 DeskLink 和 SSH 服务的主机。Android 端仅提供客户端，每次连接一个桌面。

## 连接

1. 安装 `DeskLink.apk`。选择 Linux、Windows 或 macOS，分别输入主机 IP 或 DNS 名、SSH 端口和用户名。IPv6 可带方括号。不要在地址中加用户名或协议前缀。主机安装参见 [Linux](../README.md#linux) 和 [Windows / macOS](windows.md)。
2. 填写 SSH 密码，或用系统文件选择器选择这台设备专用的 OpenSSH 私钥。私钥已加密时填写口令。应用不保存密码和私钥文件，不读取桌面端的 SSH 配置或代理。
3. 首次连接先核对主机指纹。Linux 上可以在主机控制台运行 `ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub`，如协商的是其他主机密钥，则核对对应公钥。只在 SHA256 指纹一致时确认。应用记住上次的主机、端口、用户名、连接选项和已信任指纹。遇到指纹变化会拒绝连接。确认主机确已更换密钥后，可在 Android 设置中清除应用存储并重新核对。
4. 若桌面已占用，只有选择“接管”才会请求断开原连接。网络恢复时尝试自动重连原主机，不会自动接管。

## 操作

- 单指点按左键、拖动、长按右键。原始比例下双指上下滚动，双指分开可放大至 6 倍。放大后双指平移或捏合缩小。“控制”中可还原本地缩放。
- “输入”可输入中文或粘贴本机文本，发送时使用远端剪贴板粘贴。需要反向复制时先在远程桌面复制，再选“控制 → 复制远端剪贴板文本”。仅手动传输文本。暂不支持图片剪贴板、自动同步或文件传输。
- “按键”提供 Esc、Tab、方向键和常用组合键。支持外接鼠标和键盘，Android 系统保留按键可能被本机拦截。
- 默认保留主机布局，旋转手机只改变本地显示。Linux 单屏环境可用“控制”切换远端方向。声音默认关闭，可在“控制”中开启，依赖主机音频支持。
- 默认 H.265，带宽上限 35 Mbps。可切换 H.264、调整上限或只用 TCP。视频从 SSH 起步，UDP 可用时自动切换，沿用 Rust 客户端的补包、回退和重连逻辑。Android 接收标准 Annex B，不启用桌面客户端专用的滚动重排。MediaCodec 优先选硬件解码器，H.265 初始化失败会重试并尝试 H.264。实际帧率取决于硬解能力、主机负载及链路。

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
4. 用 `adb logcat -s DeskLink:I` 核对解码器名称、分辨率、首个输出和第 120 个输出。上述记录表示提交至 Surface 的进度，无法替代真机显示帧率和端到端延迟测量。
