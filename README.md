# q-scp

Linux 双栏文件管理器，采用 Rust、CPUI 和 Tokio。当前可运行 **M1 本机原型**。右侧以另一份本机目录模拟服务器，窗口不会发起 SSH 连接。

## 运行

在有图形会话、中文字体和 Rust 工具链的 Linux 上执行以下 fish 命令。原型使用 Linux 的 openat2、renameat2 和 /proc/self/fd。

```fish
cargo run --locked
```

默认在私有临时目录生成样例，正常退出后清空。可以按以下步骤试用。

1. 左栏按 Ctrl+A 选中 Project_A 和 input.toml。
2. 按 Tab 切到右栏，再按 Ctrl+L，粘贴 `/data/jobs/01/02/03/04/05/06/07/08` 后按 Enter。
3. 点击「上传 →」，或按 Tab 返回左栏后按 F5。右栏会出现整个 Project_A 和 input.toml。进入 Project_A 后按 Ctrl+H 可见 .hidden。
4. 右栏按 Ctrl+L 输入 `/` 后回车，选中 output.log，点击「← 下载」。文件复制到左栏当前目录。

如需检查落盘结果，可使用两个已有的独立本机测试目录。下面的示例创建一对新目录，**退出后保留文件**。

```fish
set demo (mktemp -d)
mkdir "$demo/local" "$demo/server"
echo example > "$demo/local/input.toml"
cargo run --locked -- --demo "$demo/local" "$demo/server"
ls -la "$demo/server"
```

两栏的 `/` 分别表示各自的测试根目录。支持相对路径、双击或 Enter 进入、Backspace 上级、Alt+左右箭头、Ctrl+R 刷新、Ctrl/Shift 多选。未提交的路径会阻止复制，可按 Esc 恢复。方向按钮只取对侧已加载的当前目录，对侧选中的子目录不改变目标。

## 边界

- 测试目录应由当前用户独占，避免重叠、绑定挂载及外部并发修改。使用独立目录句柄，禁止沿符号链接或跨挂载点浏览。暂不支持链接或特殊文件复制，遇到时该顶层项失败。目录递归深度上限为 128。
- 一次处理一个批次。每个顶层项先写到目标目录内的临时目录，再禁止覆盖地提交。同名项保留，其他项继续。普通文件和目录以私有权限创建，未实现时间戳及权限保留。原型没有取消、恢复和冲突选择，拷贝时请等待完成后关闭窗口。
- 文件名以原始字节传递。列表中的转义文本仅供显示。非 UTF-8 或含控制字符的路径请通过列表进入。
- 真实 SSH 浏览、SFTP 传输队列和跨栏文件拖放分别属于 M2、M3 和 M4。

参见[开发计划](DEVELOPMENT_PLAN.md)和[验证记录](docs/validation.md)。
