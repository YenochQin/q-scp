# 分阶段验证记录

## M0 · Linux 技术验证

测试平台为 CachyOS x86_64，内核 7.4.0-4-cachyos。实测组合为 rustc 1.100.0、Cargo 1.100.0、CPUI 0.4.3、Tokio 1.55.0、openssh-sftp-client 0.15.12 和系统 OpenSSH 10.6p2。依赖由 Cargo.lock 固定。

在仓库根目录运行以下命令。第二项需要非 root 用户、ssh、ssh-keygen 和 /usr/bin/sshd。

```fish
cargo test --locked
cargo test --locked --test sftp -- --ignored --nocapture
```

| 检查 | 本机结果 | 仍需验证 |
|---|---|---|
| CPUI Offscreen | 10 万行表格首屏和滚动后每次构建少于 40 行，点击及 Shift+↓ 多选有效，控件间拖放得到原始载荷 | 桌面事件分发、持续传输期间帧耗时、文件行的投放语义 |
| 中文输入与唤醒 | 注入预编辑文本后内容不变，提交中文成功。工作线程触发 Waker 回调 | 真实输入法、剪贴板、窗口唤醒 |
| SSH 子系统 | 临时密钥、公钥认证、严格主机校验，通过 ssh -s 直接请求 SFTP，普通和 ForceCommand internal-sftp 配置均能取得起始目录并列举条目 | 目标服务器、Agent、跳板及其错误分类 |
| 提交语义 | 禁用 posix-rename 时同名重命名失败且旧内容保留，空闲名成功。启用时库的 rename 会替换旧内容。两种配置下 hard_link 同名失败，空闲名成功 | 其他服务端、文件系统、断线及并发提交 |

选择 CPUI 的虚拟表格和系统 OpenSSH 子系统管道。表格行号只在当前列表内使用，刷新时按原始文件名重建选择。M3 未授权覆盖时不能直接使用库的 rename。硬链接可作为支持该扩展的普通文件提交候选，仍需核对文件系统支持和临时名清理。

SSH 用例通过管道运行一次性的 sshd -i，不监听端口。主机与客户端密钥、信任记录、配置及数据均在私有临时目录。仅测试 sshd 因父目录为 /tmp 关闭 StrictModes。用例只访问合成数据，未连接外部服务器。
