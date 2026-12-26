mod completion;
mod directory;
mod local;
mod panel;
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

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .worker_threads(2)
        .max_blocking_threads(8)
        .build()?;
    let handle = runtime.handle().clone();
    let scratch;
    let app = match args.as_slice() {
        [] => ui::Browser::desktop(env::home_dir().unwrap_or_else(|| "/".into()), handle)
            .with_state(state::Store::open()),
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
        _ => return Err("用法  q-scp [--demo [本机测试目录 服务器测试目录]]".into()),
    };
    let options = cpui::Options::new("q-scp  ·  双栏文件管理器")
        .themes(
            cpui::Theme::light().with_accent(cpui::Color::hex(0x126a74)),
            cpui::Theme::dark().with_accent(cpui::Color::hex(0x62d4cb)),
        )
        .size(1100, 680)
        .min_size(760, 460);
    cpui::run(options, app)?;
    Ok(())
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "../tests/support/mod.rs"]
mod support;
