# DeskLink 直连

桌面端同一个程序可以连接远程桌面或共享当前桌面。直连不需要 SSH、系统账号或平台前缀。Android 仅作为控制端。

1. 在被控机运行 DeskLink。点击「共享本机」。也可在终端执行 `desklink --pair`（Windows 用 `DeskLink.exe --pair`）。共享期间保持程序运行。
2. 客户端输入主机 IP 或名称，例如 `desktop.local`、`192.168.1.20:49215` 或 `[fd11::5]:49215`。桌面端预填最近通过认证的主机。Android 仅支持直连，首页可点按最近连接的地址。
3. 首次连接在两端核对同一组 10 位十六进制字符。仅在本人发起、两端一致时允许。新授权允许控制当前桌面、剪贴板和文件传输。只在可信网络开放共享。
4. 开启配对后的前 120 秒可添加设备，之后仅已授权设备可连接。再次运行 `desklink --server` 只接受已配对设备。`--server 50000` 或 `--pair 50000` 可指定 TCP 端口。客户端应填写相同端口。UDP 视频使用会话动态协商的端口，无法直达时使用加密 TCP。无需开放 SSH 端口。默认监听可用网络接口，可设置环境变量 `DESKLINK_BIND` 限制到指定的本机 IP。

## 设备与权限

在主机的启动窗口打开「设备授权」，按最近地址、设备指纹和现有权限选择设备。指纹取自设备公钥，地址仅用于辨认。可选仅观看、键鼠控制、剪贴板、文件传输、全部权限或撤销。修改生效时会断开该设备的现有会话，仍有权限的客户端可自动重连。关闭原有共享窗口后再打开启动窗口，或另开一个进程管理。主机每秒检查一次授权变更。

命令行使用同一份设备库。Mac 的程序位于 DeskLink.app/Contents/MacOS/DeskLink，Windows 使用 DeskLink.exe。先执行 `desklink --devices` 查看设备指纹，再用完整指纹替换下面的 ID。

```sh
desklink --allow ID view
desklink --allow ID control,clipboard
desklink --allow ID control,files,audio
desklink --revoke ID
```

主机启动时用 `DESKLINK_GRANT=view` 将新授权限制为仅观看。默认 `full` 包括键鼠、剪贴板、文件和支持的音频。权限以 `control` 或 `view` 开头，可追加 `clipboard`、`files`、`audio`。限制只作用于 DeskLink 直连通道。允许键鼠控制意味着对方能以桌面当前用户操作本机应用，关闭文件传输或剪贴板不能防止对方通过其他应用读写内容。只向可信设备提供控制权限。停止共享后可用 `--forget-devices` 清空所有授权及已信任主机，保留本机身份。

## 网络和密钥

- 默认只接受回环、IPv4 私网、IPv6 ULA 及链路本地地址，包含 172.16.0.0/12 和 fc00::/7。私网地址不证明设备可信，仍要配对。可用 `DESKLINK_ALLOW` 指定更窄的来源范围，值为逗号分隔的 CIDR，替换默认列表。示例为 `DESKLINK_ALLOW=192.168.1.0/24,fd11::/64 desklink --server`。非私网地址的 VPN 需明确加入对应网段。此设置限制直连入口，不会修改系统防火墙。
- 直连使用 Noise XX 和 AES-GCM。主机身份变化时拒绝连接，不自动降级为 SSH。桌面端首次使用时把旧的 `.desklink/devices.json` 转为同目录的加密 `devices.vault`，成功后删除旧文件。请停止旧版再升级，勿同时运行旧版。旧备份中的明文不会随之删除。不能仅复制密文跨设备恢复身份。
- Windows 使用当前用户 DPAPI。Mac 使用登录钥匙串，本地签名更新后可能需要重新确认访问。Linux 需要 libsecret-1.so.0、已解锁的 Secret Service 及当前用户的 D-Bus 会话。Android 使用 Android Keystore 封装设备库密钥。系统密钥不可用时不会降级为明文。密钥保护针对静态文件，不防止已控制登录账号或进程的攻击者。
- 主机端 `.desklink/access.log` 记录 Unix 时间、事件、设备指纹和来源地址，约 512 KiB 后轮换一份。记录已完成握手的授权、拒绝、会话开关和权限变更，不记录剪贴板、按键、文件名、密钥或配对码。网络范围外及握手前失败的连接不写入。该日志是本地排障记录，不能作为防篡改审计。
- 连接被拒绝时，先确认被控机已打开新版 DeskLink 并启动共享。旧版 SSH 会话不会监听直连端口。显式 SSH、Apple 屏幕共享等独立服务不受 DeskLink 直连授权限制。

Linux 需要 X11、systemd 用户会话、Python 3、zenity 及原有采集和图形依赖。请保留 runtime 目录，其中 desklink-media 是指向同一程序的链接。Windows 和 macOS 已内置 FFmpeg，请保留与 DeskLink.exe 同目录的 ffmpeg.exe 或完整的 DeskLink.app。macOS 仍需允许录屏和辅助功能。关闭共享窗口或终止前台共享进程停止服务，未自动安装后台服务或修改防火墙。

桌面端仍保留显式 SSH 入口。桌面端明确填写 `user@host`、`win://user@host` 或 `mac://user@host`。SSH 模式继续使用旧版的主机安装路径。不要向直连地址填写 SSH 端口。


## 运行库与诊断

- Windows 使用包内工具。Mac 2.6.1 首选 ScreenCaptureKit 和 VideoToolbox，使用 FFmpeg 作为后备。仅在排障时用 DESKLINK_FFMPEG 指定可信的完整路径。显卡驱动和硬件编解码接口由系统提供。Mac 应用使用本地签名，未做 Apple 公证。
- Linux 包内附专用 FFmpeg 共享库、libx264、Qt 6、平台插件和 ICU。解压后运行 ./desklink，不要单独复制可执行文件。主机侧剪贴板和文件选择器依赖系统 Python 3 与 PyQt6，音频使用 pactl 和 parec。请保留系统的图形驱动和窗口系统。建议解压到新目录，停止旧版共享后再更新。
- 查看 FFmpeg.txt 或 runtime/licenses/components.txt 核对第三方组件来源。构建脚本及 DeskLink 源码不包含所有第三方二进制的完整对应源码。再次分发二进制包前，请备齐对应版本源码、许可和构建材料。

## Mac 主机 2.6.1

更新主机即可使用原生采集，原有 2.6.0 客户端可以继续连接。签名更新后系统可能要求重新允许录屏、辅助功能和登录钥匙串访问。已配对的设备使用 `--server` 即可。升级前先停止旧共享。

主机每五秒记录一行 `capture_stats`。同一连接内，原生路径的码率更新、丢包与关键帧请求应保持相同的 `generation`。手动更改编码格式、采集退出或连续五秒没有有效输出时才切换编码会话。后备 FFmpeg 路径依赖定期关键帧恢复，不根据网络波动反复重启。静止桌面仅发送低频心跳，帧数不代表动态画面帧率。
