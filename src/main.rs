#[macro_use]
mod language;
mod completion;
mod dependencies;
mod directory;
mod local;
mod panel;
mod paths;
mod platform;
mod profiles;
mod remote;
mod state;
mod transfer;
mod ui;

use local::Root;
use std::{env, fs, io, path::Path};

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
    #[cfg(target_os = "linux")]
    platform::clipboard::align_window_and_clipboard()?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .worker_threads(2)
        .max_blocking_threads(8)
        .build()?;
    let handle = runtime.handle().clone();
    // Demo windows share the UI preference without opening the navigation
    // store, migrating profiles or starting an SSH connection.
    if !args.is_empty()
        && let Some(dir) = profiles::config_dir()
        && let Ok(prefs) = profiles::load(&dir)
    {
        prefs.language.activate();
    }
    let scratch;
    let app = match args.as_slice() {
        [] => ui::Browser::desktop(platform::local_home()?, handle)
            .with_profiles(profiles::config_dir())
            .with_state(state::Store::open()),
        [flag] if flag == "--demo" => {
            scratch = platform::demo::scratch()?;
            ui::Browser::new(
                demo(scratch.path())?,
                tr!("临时演示 · 退出清空", "Temporary demo · cleared on exit"),
                handle,
            )
        }
        [flag, left, right] if flag == "--demo" => ui::Browser::new(
            Root::pair(Path::new(left), Path::new(right))?,
            tr!("本机测试 · 更改将保留", "Local test · changes persist"),
            handle,
        ),
        _ => unreachable!(),
    };
    let options = window_options(app.fonts())?;
    cpui::run(options, app).map_err(|e| {
        trf!(
            "无法打开窗口，请检查桌面会话和系统字体。{e}",
            "Cannot open window. Check your desktop session and fonts. {e}"
        )
    })?;
    Ok(())
}

fn window_title() -> &'static str {
    tr!(
        "q-scp  ·  双栏文件管理器",
        "q-scp  ·  Dual-pane file manager"
    )
}

fn window_options(fonts: cpui::FontSet) -> Result<cpui::Options, Box<dyn std::error::Error>> {
    Ok(cpui::Options::new(window_title())
        .locale(language::Language::current().locale())
        .app_id("q-scp")
        .fonts(fonts)
        .icon(cpui::Bitmap::from_png(include_bytes!(
            "../packaging/linux/q-scp.png"
        ))?)
        .themes(
            cpui::Theme::light().with_accent(cpui::Color::hex(0x126a74)),
            cpui::Theme::dark().with_accent(cpui::Color::hex(0x62d4cb)),
        )
        .size(1100, 680)
        .min_size(760, 460))
}

#[cfg(all(test, unix))]
mod tests;

#[cfg(all(test, target_os = "linux"))]
#[path = "../tests/support/mod.rs"]
mod support;
