# M6 · Linux 发布候选验证

本地候选版本为 **0.3.0-rc.4**，Arch 软件包版本为 **0.3.0rc4-1**。本次范围为本地构建、安装和回归验证。未上传软件包、创建外部 Release 或修改系统安装。面向使用者的说明见[用户指南](user-guide.md)和[问题清单](known-issues.md)。

## 交付物

运行打包命令后在仓库的 `target/dist/0.3.0-rc.4/` 中取得下列文件。该目录属于构建输出，执行 `cargo clean` 前请另存需要保留的文件。

| 文件 | 用途 |
|---|---|
| `q-scp-0.3.0-rc.4-linux-x86_64.tar.gz` | 解压运行或使用 install.py 安装到当前用户，含安装说明 |
| `q-scp-0.3.0rc4-1-x86_64.pkg.tar.zst` | Arch/CachyOS 本机包，含桌面入口、图标、文档和第三方声明 |
| `PKGBUILD` | 供 makepkg 使用，引用同一目录的压缩包并锁定其摘要 |
| `SHA256SUMS` | 对比三项产物的完整性，不提供发布者身份认证 |

两种包包含同一份 Release 程序。使用 [Desktop Entry 规范](https://specifications.freedesktop.org/desktop-entry/latest/exec-variables.html)的 Exec 参数规则处理用户安装路径，程序的 Wayland app_id、X11 WM_CLASS 和桌面文件基名均为 `q-scp`。菜单还提供本机演示操作。

## RC.4 增量

- 本机和服务器地址栏均可一键清空、输入或粘贴路径。提交普通文件路径后自动打开父目录、滚动并选中文件。按 F5 可上传或下载。
- 在「主页 → 设置 / Settings」切换简体中文与英文，保存后立即生效并记住选择。安装包内提供中英文 README。
- Linux 混合桌面在本机 XWayland 可用时优先使用它，减少窗口与剪贴板读取不同步的问题。

## 历史验证环境

| 组件 | 实测组合 |
|---|---|
| 系统 | CachyOS x86_64，Linux 7.4.0-4-cachyos，glibc 2.44，libgcc 16.2.1 |
| 工具链 | rustc 1.100.0，Cargo 1.100.0，锁定依赖，Release 优化，x86-64 基线指令集，移除符号和构建路径 |
| UI | CPUI 0.4.3，独立 KWin 虚拟 Wayland 会话，XWayland 26.1，中文字体 |
| 传输 | OpenSSH 10.6p2，openssh-sftp-client 0.15.12 |
| 打包 | makepkg 与 pacman 7.1，fakeroot 1.37.2，desktop-file-utils 0.29，Python 3.14 |

ELF 动态链接项为 libgcc_s、libm、libc 及系统加载器。readelf 显示 atan2f 和 acosf 引用 GLIBC_2.43，因而此二进制包要求 glibc 2.43 或更高版本。图形相关库还会在运行时加载。只实测了上述系统，未在更老的 glibc、其他 CPU 架构或其他发行版上验证。

## RC.3 增量

Linux 客户端仅使用 SFTP。安装包和启动检查只要求系统 SSH 客户端提供远程连接能力。旧版实验数据仅归档在源码仓库。macOS ARM64 和 Windows 11 x64 仍处于规划阶段。

## RC.2 增量

新增服务器配置主页、可选 SSH 别名导入、多连接标签、本地与远端初始目录和字体偏好。打包输出按版本分目录，保留 RC.1 旧包。详细变更及测试见[验证记录](validation.md)。

## RC.1 验收证据

| 检查 | 结果及边界 |
|---|---|
| 全套回归 | Release 构建启用全部测试，主程序 57 项、CLI 2 项、CPUI 2 项、SFTP 集成 1 项。共 62 项通过，0 失败，0 跳过。包含 T01–T17 对应的组件、交互及真实传输检查，分阶段边界见[验证记录](validation.md)。 |
| 包内容 | 桌面文件通过 desktop-file-validate。对照 SHA-256 清单及包内逐文件摘要，比较两种安装方式的程序、文档、图标及第三方声明。ldd 未发现缺失的直接依赖。 |
| Arch 安装 | makepkg 检查构建机依赖，pacman -T 只读核对已声明的运行依赖。使用 fakeroot、临时根目录、空数据库及独立配置完成安装和卸载。空库事务使用 -Udd 跳过已单独检查的依赖，不运行宿主系统钩子。未模拟真实用户在全新 Arch 系统联网解析依赖。 |
| 用户安装 | 使用含空格的临时 HOME、单独的 XDG 目录和最小环境。验证无管理记录的同名文件保护、安装、重复安装、桌面文件、已修改文件保护、卸载和保留个人状态。没有创建操作系统账号或改变现有用户配置。 |
| 图形及功能降级 | 清空测试 PATH，确认 SSH 缺失提示及非零退出码。只有 ssh 时检查成功。无显示环境时给出启动提示。缺少 SSH 的原生 Wayland 测试观察到应用标识及首帧，随后由测试进程停止。 |
| 安装后的往返 | 从用户安装的 .desktop 入口经 GIO 启动，核对实际进程文件和窗口类。独立 XWayland 窗口中通过键鼠输入别名，登录强制 SFTP 的一次性 sshd。用 F5 上传带空目录、隐藏文件和 393472 字节中文文件名样本的目录，核对 SHA-256，再用 F5 下载文件并比较字节。检查源保留、任务记录清理、正常关闭和重新打开。 |
| 隔离边界 | 测试用 ssh 包装器只追加临时配置文件，避免 OpenSSH 读取登录账号的个人配置。服务端使用临时密钥和管道模式 sshd -i。完整套件另含回环 TCP、临时 Agent和故障注入。未访问生产服务器。 |

首次在 KWin 管理的 XWayland 上注入输入时，测试没有成功填入别名，登录检查超时。改用同一虚拟会话内独立的 XWayland 和私有认证 cookie 后，安装包键鼠往返复验通过。原生 Wayland 的窗口验证和 XWayland 的实际文件操作分开记录。

## 复现命令

使用普通账号，在仓库根目录运行。构建工具需要 Rust、Python 3.12 及以上、binutils、desktop-file-utils、makepkg、pacman、fakeroot、bsdtar 和 zstd。全套测试还需要前述 SSH 组件、/usr/lib/ssh/sftp-server 和可用的回环端口及 Unix 套接字。图形检查另需 KWin、XWayland、xprop、libX11、libXtst、D-Bus、GIO、PyGObject、GTK 3 和中文字体。首次在空 Cargo 缓存中构建时先获取锁定依赖。

```fish
cargo fetch --locked --target x86_64-unknown-linux-gnu
cargo fmt --check
cargo clippy --locked --offline --all-targets -- -D warnings
cargo test --release --locked --offline --all-targets -- --include-ignored
env SOURCE_DATE_EPOCH=1798465755 python3 scripts/package.py --arch
python3 scripts/verify-release.py --desktop
```

打包脚本固定 Linux x86-64 目标，使用本地缓存，未指定 --arch 时只生成压缩包和 SHA256SUMS-portable。源码图标及其 PNG 栅格版本均已纳入仓库。脚本收集 Linux 依赖解析中的许可与 NOTICE，含构建和测试依赖。若需要更改图标，使用 `rsvg-convert -w 128 -h 128 packaging/linux/q-scp.svg -o packaging/linux/q-scp.png` 同步后重新构建。

原生包使用 [PKGBUILD](https://man.archlinux.org/man/PKGBUILD.5.en) 和 makepkg 生成。脚本随后将 .BUILDINFO 中的本机目录替换为通用构建路径，仅保留声明依赖和相关工具信息，并更新 .MTREE 内对应的摘要及大小。包内不包含开发机完整软件清单。单独运行 makepkg 不执行这一整理步骤，因此整包摘要会不同。仓库未声明项目自身的分发许可，包中使用 LicenseRef-Unspecified 作为待确认标记。对外发布、签名与许可决定均不包含在此次本地验证中。
