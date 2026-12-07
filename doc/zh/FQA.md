# 常见问题

## 1. 查找不到附近的设备

CrossPaste 使用 DNS-SD（DNS Service Discovery）进行服务发现，与局域网打印服务发现类似。如果你的局域网内服务发现没有正常工作，可能有以下几个原因：

1. 防火墙阻塞：路由器或主机防火墙可能会阻止 DNS-SD 所需的 UDP 端口 5353（mDNS 标准端口），也可能阻止组播流量。
2. 组播流量限制：某些路由器可能默认禁用或限制组播流量，或开启了 IGMP snooping 导致组播数据包无法正确转发。
3. 安全软件干扰：主机安全软件（如杀毒软件或第三方防火墙）可能会错误拦截 DNS-SD 流量。

你可以通过下面的方式验证 DNS-SD 是否正常工作：

1. 在各个设备上启动 CrossPaste。

2. 使用命令行工具检查服务是否可被发现：

在 Mac 设备上执行：
```sh
dns-sd -B _crosspasteService._tcp
```

在 Windows 设备上，先安装 Bonjour SDK（https://download.developer.apple.com/Developer_Tools/bonjour_sdk_for_windows_v3.0/bonjoursdksetup.exe），然后执行：
```cmd
dns-sd -B _crosspasteService._tcp
```

在 Linux 设备上，确保已安装 `avahi-utils` 包（以 Ubuntu 为例）：
```sh
sudo apt-get install avahi-utils
avahi-browse -r _crosspasteService._tcp
```

注意：已经添加到“我的设备”或已被屏蔽的设备不会再显示在附近设备列表中。
如果命令行工具能够发现服务，但 CrossPaste 无法发现，请提交 issue 供我们排查。

## 2. Linux：Wayland 应用中复制的内容没有被记录

在 Wayland 会话中，CrossPaste 通过 `ext-data-control-v1` / `wlr-data-control-unstable-v1` 协议直接读取合成器的剪贴板，因此原生 Wayland 应用中的复制（包括图片，例如 Spectacle 截图）都能被捕获。KDE Plasma、Sway、Hyprland、COSMIC、niri 以及其他基于 wlroots 的合成器都支持该协议。

GNOME（Mutter）没有实现这些协议。在 GNOME 上 CrossPaste 会退回到 XWayland 镜像的 X11 剪贴板，Mutter 会把所有类型的内容都同步到 X11，所以复制仍然可以被捕获。

如果在其他合成器上复制没有被捕获，可以运行 `crosspaste-linux --probe-session` 或查看日志（`~/.local/share/.crosspaste/logs/`），确认合成器是否提供 data-control 协议，还是 CrossPaste 回退到了 X11 路径（此时只能看到合成器镜像到 XWayland 的内容）。
