mod completion;
mod dependencies;
mod directory;
mod local;
mod panel;
mod profiles;
mod remote;
mod state;
mod transfer;
mod ui;

use local::Root;
use std::{env, fs, io, os::unix::fs::PermissionsExt, path::Path};

fn demo(dir: &Path) -> io::Result<[Root; 2]> {
    let left = dir.join("本机");
    let right = dir.join("服务器");
    fs::create_dir_all(left.join("Project_A/empty"))?;
    fs::write(left.join("Project_A/.hidden"), "hidden\n")?;
    fs::write(left.join("Project_A/readme.txt"), "q-scp\n")?;
    fs::write(left.join("input.toml"), "n = 42\n")?;
    fs::create_dir_all(right.join("archive"))?;
    fs::create_dir_all(right.join("data/jobs/01/02/03/04/05/06/07/08"))?;
    fs::write(right.join("output.log"), "done\n")?;
    Root::pair(&left, &right)
}

const USAGE: &str = "用法  q-scp [--demo [本机目录 服务器模拟目录] | --check | --version | --help]
  无参数     打开双栏文件管理器，手动连接 SSH
  --demo     使用临时样例。指定两个独立目录时，实际复制会保留
  --check    检查本机依赖和图形环境变量，不连接服务器
  --version  显示版本";

fn main() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("q-scp · {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    match args.as_slice() {
        [flag] if flag == "--help" || flag == "-h" => {
            println!("{USAGE}");
            return Ok(());
        }
        [flag] if flag == "--version" || flag == "-V" => {
            println!("q-scp {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        [flag] if flag == "--check" => {
            return if dependencies::check() {
                Ok(())
            } else {
                Err("远程功能需要 ssh".into())
            };
        }
        [] => {}
        [flag] | [flag, _, _] if flag == "--demo" => {}
        _ => return Err(USAGE.into()),
    }
    if !dependencies::display_available() {
        return Err(dependencies::DISPLAY_HINT.into());
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .worker_threads(2)
        .max_blocking_threads(8)
        .build()?;
    let handle = runtime.handle().clone();
    let scratch;
    let app = match args.as_slice() {
        [] => ui::Browser::desktop(env::home_dir().unwrap_or_else(|| "/".into()), handle)
            .with_state(state::Store::open())
            .with_profiles(profiles::config_dir()),
        [flag] if flag == "--demo" => {
            scratch = tempfile::Builder::new()
                .permissions(fs::Permissions::from_mode(0o700))
                .prefix("q-scp-demo-")
                .tempdir()?;
            ui::Browser::new(demo(scratch.path())?, "临时演示 · 退出清空", handle)
        }
        [flag, left, right] if flag == "--demo" => ui::Browser::new(
            Root::pair(Path::new(left), Path::new(right))?,
            "本机测试 · 更改将保留",
            handle,
        ),
        _ => unreachable!(),
    };
    let options = cpui::Options::new("q-scp  ·  双栏文件管理器")
        .app_id("q-scp")
        .fonts(app.fonts())
        .icon(cpui::Bitmap::from_png(include_bytes!(
            "../packaging/linux/q-scp.png"
        ))?)
        .themes(
            cpui::Theme::light().with_accent(cpui::Color::hex(0x126a74)),
            cpui::Theme::dark().with_accent(cpui::Color::hex(0x62d4cb)),
        )
        .size(1100, 680)
        .min_size(760, 460);
    cpui::run(options, app)
        .map_err(|e| format!("无法打开窗口，请检查 Wayland/X11 会话、键盘库和系统字体。{e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "../tests/support/mod.rs"]
mod support;
