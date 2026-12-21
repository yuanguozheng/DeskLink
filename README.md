# DeskLink

DeskLink 远程操作已登录的桌面，保留当前打开的窗口。Linux、Windows 和 macOS 均可作为主机或客户端。桌面客户端输入 IP 或主机名，优先使用已有 SSH 密钥连接 Linux，无法使用时自动[直连](docs/direct.md)。视频可自动切换到加密 UDP。
支持[桌面 AI 和 MCP](docs/ai.md)，包括窗口辅助功能、按需截图、局部放大和基于截图的输入。

| 平台 | 主机 | 客户端 |
| --- | --- | --- |
| Linux x86-64 | KDE X11、systemd 用户服务 | Qt 6、VA-API、EGL / DMA-BUF、OpenGL |
| macOS 13+ Apple Silicon | AVFoundation、FFmpeg、Quartz | AppKit、VideoToolbox、Metal |
| Windows x64 | Win32、FFmpeg、SendInput | Win32、FFmpeg |
| [Android 15+](docs/android.md) | — | ARM64、x86_64，MediaCodec、SurfaceView、AudioTrack、双向文件传输和剪贴板同步 |

主机点击「共享本机」，首次设置 DeskLink 共享密码。客户端输入主机 IP 或名称，首次直连按提示输入共享密码。显式指定端口（默认 TCP 49215）可跳过 SSH。已授权设备自动重连，无需 SSH 或在主机确认。首次密码登录需双方使用 2.7 或更新版。

Windows 和 Mac 随包提供 FFmpeg，Linux 内置精简编解码库、Qt 6 及相关插件。驱动和系统权限仍需由本机提供。

构建统一桌面包可分别运行 `make linux-client`、`make windows`、`make client`。Android 使用 `make android`。下方分离部署命令保留给旧版 SSH 使用。

## 从源码安装

两台电脑使用同一版本的源码。先按[构建说明](docs/technical.md#构建与安装)安装依赖。以下命令都在源码根目录运行。

### Linux

只作为客户端时运行 `make linux-client`，然后运行 `dist/linux-client/DeskLink/desklink`。安装到应用菜单可执行 `dist/linux-client/DeskLink/install-client.sh`。依赖和硬件加速选项见 [Linux 客户端说明](docs/linux.md)。同时构建主机和客户端请运行 `make linux`。

#### Linux 主机

登录 KDE X11 桌面，运行完整包中的 `./desklink`，点击「共享本机」并设置密码。已设置密码后也可通过 `./desklink --server` 启动。详见[直连指南](docs/direct.md)。

#### 可选的 Linux SSH 主机

桌面客户端输入 `user@host`、`user@host:2222` 或 `ssh://别名` 即可使用系统 SSH。只有 SSH 模式需要以下安装步骤。Android 自动使用本应用旧版保存的 SSH 设备密钥，缺少配置或 SSH 不可用时自动直连。

```sh
make host
base="$HOME/.local/opt/desklink-rs"
install -d -m 700 "$base"
install -m 700 dist/linux/desklink-* "$base/"
install -m 644 dist/linux/LICENSE dist/linux/NOTICE dist/linux/*.txt dist/linux/*-COPYING dist/linux/*-LICENSE "$base/"
```

用当前账号登录 KDE X11 桌面。SSH 登录成功后，客户端会按需启动采集进程。

### Mac

安装 Rust 和 Xcode 命令行工具后，在 Mac 上运行以下命令。

```sh
rustup target add aarch64-apple-darwin
make client
```

也可以[从 Linux 调用 Mac 构建和打包](docs/technical.md#构建与安装)。应用使用本地签名，未经 Apple 公证。

## 从 Mac 第一次连接 Linux

1. 在 Linux 主机上打开「共享本机」，保持共享窗口开启。
2. 打开 Mac 的 DeskLink，输入 Linux 的 IP 或主机名，例如 `desktop.local`。首次连接时输入主机设置的 DeskLink 共享密码。
3. 确认是否同步剪贴板，再点击“连接”。如果已有其他客户端连接，选择“断开并接管”会停止对方的操作和文件传输。点击“取消”或 55 秒内不做选择，原连接不受影响。

桌面启动窗口会预填最近认证的直连地址，Android 支持点按最近连接。无需维护地址文件。

## 从 Mac 同时操作多台电脑

连接第一台主机后，按 `⌘N` 或选择“连接 → 新建连接…”，输入另一台的地址。例如先连 `linux-host`，再连 `windows-host`。两台电脑的桌面可并排显示。点击对应窗口后，菜单、键盘和自动剪贴板跟随该窗口。切换时已有的剪贴板内容不会自动转发。按 `⌘W` 关闭当前连接，按 `⌘Q` 退出所有连接。

## Mac 连接 Linux 的常用操作

| 操作 | 方法 |
| --- | --- |
| 复制文字和图片 | 默认自动同步。在 Linux 中按 `Ctrl+C`，切到 Mac 应用按 `⌘V`。反向复制用 `⌘C` 和 `Ctrl+V`。处理敏感内容前，在“传输”菜单里关闭“自动同步剪贴板”。 |
| 拖入远端 | 从 Finder、资源管理器或 Dolphin 拖到远端已打开的本地文件夹空白处，松手直接复制。 |
| 拖回本机 | 从远端文件管理器按住左键拖出窗口，出现拖放光标后松到本地目标文件夹空白处。两端使用 2.8.6 或更新版，Linux 需要 KDE X11。 |
| 发送或接收文件 | 在“传输”菜单里选择文件。两端都保存到 `~/Downloads/DeskLink`。文件夹可直接[双向拖放](docs/direct.md#文件拖放)。 |
| 听到 Linux 的声音 | 在“桌面”菜单里选择“开启或关闭声音”。声音默认关闭。 |
| 切换横竖屏 | 在“桌面”菜单里选择方向或“跟随窗口比例”。自动旋转只支持一个启用的显示器。多屏请用 `./DeskLink.app/Contents/MacOS/DeskLink keep` 启动。 |

刚连接时标题栏显示 TCP，视频通过 SSH 传输。UDP 可用时客户端会自动切换，网络不稳时会暂时改用 SSH。只有 SSH 能解析的别名可能一直使用 TCP。

连接失败时，从终端运行 `./DeskLink.app/Contents/MacOS/DeskLink` 查看报错。更多选项见 [Mac 使用说明](client/macos/使用说明.txt)。

## 开发与测试

- [client](client/) 包含 Rust 客户端。连接和文件传输在 [session.rs](client/session.rs)，平台窗口、硬件解码和输入在 [linux](client/linux/)、[mac](client/mac/)、[windows](client/windows/) 和 [android](client/android/)。
- [host](host/) 包含 [Rust 服务端](host/server/)、[C++ 桌面采集和编码](host/capture/)、[Python 桌面会话脚本](host/session/)。
- [internal](internal/) 包含两端共用的通信协议、加密、视频解析和文件校验代码。

在 Linux 上运行 `rustup target add aarch64-apple-darwin` 和 `make test`，执行 Rust 单元测试并检查 Mac 代码。画质、采集、接管和文件传输的测试方法见[技术说明](docs/technical.md#共享与测试)。

## 许可证

DeskLink 的源码、构建脚本和文档采用 [GPL-3.0-or-later](LICENSE)。分发二进制时，请保留许可和版权声明，并按许可证要求提供对应源码。

第三方组件保留各自的许可证，详见 [NOTICE](NOTICE) 和 [Rust 依赖声明](ThirdPartyNotices.txt)。Linux 采集程序静态链接 [x265](host/x265/COPYING) 和 [libyuv](host/capture/libyuv-LICENSE)。仓库包含 [x265 原始源码、补丁和构建说明](host/x265/README.md)。
