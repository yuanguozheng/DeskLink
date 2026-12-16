# Windows 移植状态

共享部分已迁移到 Rust。地址解析、SSH 进程管理、TCP 与 UDP 收发、修复请求、媒体解析、显示节奏计算、文件读写与校验可在 Windows 目标上做类型检查。

```sh
rustup target add x86_64-pc-windows-gnu aarch64-pc-windows-msvc
make check-windows
```

这一步运行 cargo check，未链接或运行 Windows 应用。现有用户界面和硬件解码依赖 macOS 框架。Windows 还需要窗口与输入、Media Foundation 或 D3D11 视频解码、滚动区域还原、显示调度、WASAPI、剪贴板、文件选择器和 OpenSSH 路径适配。当前客户端默认 SSH 路径为 /usr/bin/ssh，接收目录取自 HOME。发行前还需验证 Windows 保留文件名、重解析点和下载目录的处理。
