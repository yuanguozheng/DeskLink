# DeskLink 直连

桌面端同一个程序可以连接远程桌面或共享当前桌面。直连不需要 SSH、系统账号或平台前缀。Android 仅作为控制端。

1. 在被控机运行 DeskLink。Linux 和 macOS 选「共享本机」，Windows 在提示符输入 `/share`。也可在终端执行 `desklink --pair`（Windows 用 `DeskLink.exe --pair`）。共享期间保持程序运行。
2. 客户端输入主机 IP 或名称，例如 `desktop.local`、`192.168.1.20:49215` 或 `[fd11::5]:49215`。Android 如开启了「兼容旧版 SSH」，先在高级设置中关闭。
3. 首次连接在两端核对同一组 10 位十六进制字符。仅在本人发起、两端一致时允许。新授权允许控制当前桌面、剪贴板和文件传输。只在可信网络开放共享。
4. 开启配对后的前 120 秒可添加设备，之后仅已授权设备可连接。再次运行 `desklink --server` 只接受已配对设备。`--server 50000` 或 `--pair 50000` 可指定 TCP 端口。客户端应填写相同端口。UDP 视频使用会话动态协商的端口，无法直达时使用加密 TCP。无需开放 SSH 端口。默认监听可用网络接口，可设置环境变量 `DESKLINK_BIND` 限制到指定的本机 IP。

直连通过 Noise XX 进行双向认证，TCP 使用 AES-GCM 加密。主机身份变化时拒绝连接，不自动降级为 SSH。桌面端在当前用户目录的 `.desklink/devices.json` 存放本机私钥、已信任主机和已授权客户端。不要分享或提交此文件。Android 存在应用私有目录。停止共享后执行 `desklink --forget-devices` 清除本机全部配对记录，保留本机身份。另一端仍有旧指纹时也需要清除记录再配对。Android 清除应用数据会同时删除 SSH 设置和设备密钥。

Linux 需要 X11、systemd 用户会话、Python 3、zenity 及原有采集和图形依赖。请保留 runtime 目录，其中 desklink-media 是指向同一程序的链接。Windows 和 macOS 已内置 FFmpeg，请保留与 DeskLink.exe 同目录的 ffmpeg.exe 或完整的 DeskLink.app。macOS 仍需允许录屏和辅助功能。关闭共享窗口或终止前台共享进程停止服务，未自动安装后台服务或修改防火墙。

旧 SSH 模式仍可用。桌面端明确填写 `user@host`、`win://user@host` 或 `mac://user@host`。SSH 模式继续使用旧版的主机安装路径。不要向直连地址填写 SSH 端口。


## 运行库与诊断

- Windows 和 macOS 先使用包内工具。仅在排障时用 DESKLINK_FFMPEG 指定可信的完整路径。显卡驱动和硬件编解码接口由系统提供。Mac 应用使用本地签名，未做 Apple 公证。
- Linux 包内附专用 FFmpeg 共享库、libx264、Qt 6、平台插件和 ICU。解压后运行 ./desklink，不要单独复制可执行文件。主机侧剪贴板和文件选择器依赖系统 Python 3 与 PyQt6，音频使用 pactl 和 parec。请保留系统的图形驱动和窗口系统。建议解压到新目录，停止旧版共享后再更新。
- 查看 FFmpeg.txt 或 runtime/licenses/components.txt 核对第三方组件来源。构建脚本及 DeskLink 源码不包含所有第三方二进制的完整对应源码。再次分发二进制包前，请备齐对应版本源码、许可和构建材料。
