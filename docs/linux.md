# DeskLink Linux 图形客户端

在已登录的 Linux 图形桌面上运行。需要 libsecret-1.so.0 和已解锁的 Secret Service 密钥环。同一个程序可连接或共享桌面。输入 IP 或主机名直连，默认 TCP 49215。被控机选「开启共享」，设置共享密码，首次在客户端输入。详见[直连指南](direct.md)。

## 使用

解压后进入 DeskLink，执行 `./desklink` 即可使用。也可运行 `./install-client.sh` 安装到当前用户的应用菜单和 `~/.local/bin/desklink`。下表为兼容旧版 SSH 的地址语法。

| 远程主机 | 输入示例 |
| --- | --- |
| Linux KDE X11 | `alice@workstation.local` |
| Windows x64 | `win://alice@pc.local` |
| Apple Silicon Mac | `mac://alice@macbook.local` |

可输入 IP 或域名，同一台主机的多个地址用逗号分隔。先在被控机点击「开启共享」。已占用的连接会询问是否接管。Linux 多屏或虚拟屏无法安全旋转时，保留当前布局继续采集。

```sh
./desklink --host alice@workstation.local
./desklink --host win://alice@pc.local keep
./desklink --host mac://alice@macbook.local keep
DESKLINK_CLIPBOARD=0 ./desklink --host alice@workstation.local tcp fast keep
```

- 默认请求 H.265，网络允许时切到加密 UDP。码率和传输方式自动调整。「画面」菜单提供全屏、方向和刷新操作。
- Linux 主机单屏时可跟随窗口比例旋转，或手动选方向。多屏请选择“保持主机方向”或命令行加 `keep`。Windows 和 Mac 主机保持主屏方向。
- 剪贴板默认同步连接后的新内容。Linux 主机支持文字和 PNG，新主机支持文字。传输菜单可随时关闭同步、发送或取回文件、取消传输。菜单传输默认保存在接收端的 ~/Downloads/DeskLink。
- 2.8.6 起，KDE X11 Dolphin 可与 Windows 资源管理器、Finder 及另一台 Dolphin [双向拖放文件和文件夹](direct.md#文件拖放)。
- Linux 主机可在传输菜单开启远端声音，默认静音。需要主机上的 pactl、parec 和客户端的 pacat。
- 窗口失焦时释放远端键鼠，重连期间暂停输入。桌面环境拦截的全局快捷键仍在本机执行。

## 运行环境与加速

本次预编译包适用于 x86-64 Linux，构建环境为 Ubuntu 26.04、Qt 6.10、FFmpeg 8。包内提供 Qt 6、平台插件、ICU、libavcodec.so.62、libavutil.so.60 和 libx264。需要兼容的系统运行库、桌面 OpenGL 3.3、EGL 和显卡驱动。只有旧模式需要 SSH 客户端。可用 `ldd ./desklink` 检查缺少的库。其他发行版建议用源码构建。已测试 X11，原生 Wayland 仍需实机验证。

1. FFmpeg 通常通过 VA-API 解码 H.264/H.265。支持 EGL DMA-BUF 的驱动可直接采样 NV12 表面。OpenGL 着色器同时完成滚动行还原、五列复原、颜色转换和等比例缩放。
2. 无法直接导入时在保留硬解的情况下上传 NV12，硬解不可用时改为软件解码。窗口只保留最新待显示的帧。标题栏 fps 统计客户端绘制提交，不能代表显示器扫描或输入延迟。
3. 终端出现 `backend=vaapi` 表示已获得硬解帧。`path=dmabuf` 表示直接导入，`path=vaapi-upload` 表示硬解后上传，`path=yuv-upload` 表示软件解码后上传。核对 `linux_gl renderer` 是否为目标 GPU。
4. 用 `DESKLINK_VA_DEVICE=/dev/dri/renderD128` 选择解码设备，`DESKLINK_DMABUF=0` 关闭直接导入，`DESKLINK_HWDEC=0` 强制软解。X11 默认优先 EGL，若驱动无法建立 EGL 上下文可尝试 `QT_XCB_GL_INTEGRATION=xcb_glx`。

在 Mesa 报告 `raphael_mendocino`、至少 24 个逻辑处理器且有 AVX-512 VNNI 的机器上，自动模式还检查 3840×2160 H.264 的 IDR。只有收到至少 8 个 IDR 切片时才优先使用 8 线程并行解码和 GPU YUV 绘制，以减少这台核显上等待解码表面的时间。HEVC 保留 VA-API 优先。设置 `DESKLINK_HWDEC` 或指定 `DESKLINK_VA_DEVICE` 会关闭自动选择切片解码。

## 源码构建与验证

生成 Linux 发行包还需要 NASM、x264、VA-API 和 Vulkan 开发文件、Qt 6 XCB / Wayland 插件与 dpkg-query。首次构建会下载校验过的 FFmpeg 8.0.1 源码，可预放到 dist/media-cache/ffmpeg-8.0.1.tar.xz。使用 Rust 1.86+、C++17、pkg-config、Qt6OpenGLWidgets、libavcodec、libavutil、gl、egl 和 libdrm 的开发包。在本项目源码根目录运行。

```sh
make linux-client
dist/linux-client/DeskLink/desklink
```

`make linux` 另外编译 Linux 主机。`make test-linux-client` 在两个隔离 Xvfb 桌面验证真实窗口、键鼠、剪贴板与退出，需要 Python 3 的 Xlib、PyQt6、xauth 和主机构建依赖。测试用进程管道替代 SSH 登录。`make test-linux-gpu` 需要带 libx265 的 ffmpeg 和支持 EGL 无窗口绘制的驱动，生成 120 帧 4K 测试片，逐像素检查分列滚动还原。报告去掉首帧后的解码和 GPU 绘制完成耗时，不计入网络、采集、编码和窗口合成。
