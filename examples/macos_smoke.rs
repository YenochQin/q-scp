//! Native M9 probe. Launch only isolated --demo windows and only ask the
//! process identified by our own private trace and executable path to quit.
#[cfg(target_os = "macos")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use objc2_app_kit::NSRunningApplication;
    use std::{
        fs::{self, File},
        path::PathBuf,
        process::Command,
        thread::sleep,
        time::{Duration, Instant},
    };

    let app =
        PathBuf::from(std::env::args_os().nth(1).ok_or("expected an app path")?).canonicalize()?;
    let binary = app.join("Contents/MacOS/q-scp");
    let temp = tempfile::tempdir()?;
    for via_workspace in [false, true] {
        let log = temp.path().join(if via_workspace {
            "desktop.log"
        } else {
            "terminal.log"
        });
        let mut launch = if via_workspace {
            File::create(&log)?;
            let mut open = Command::new("/usr/bin/open");
            open.args(["-n", "-W", "--env", "CPUI_TRACE=1", "--stderr"])
                .arg(&log)
                .arg(&app)
                .args(["--args", "--demo"]);
            open
        } else {
            let mut direct = Command::new(&binary);
            direct
                .env("CPUI_TRACE", "1")
                .stderr(File::create(&log)?)
                .arg("--demo");
            direct
        };
        let mut child = launch.current_dir(temp.path()).spawn()?;
        let start = Instant::now();
        let mut quit = false;
        loop {
            if let Some(status) = child.try_wait()? {
                if !status.success() || !quit {
                    return Err(format!("launch exited early: {status}").into());
                }
                break;
            }
            if start.elapsed() > Duration::from_secs(25) {
                return Err(
                    format!("window or quit timed out, launch services = {via_workspace}").into(),
                );
            }
            sleep(Duration::from_millis(100));
            if quit {
                continue;
            }
            let trace = fs::read_to_string(&log).unwrap_or_default();
            if !trace.contains("cpui: frame drawn=true") {
                continue;
            }
            let Some(pid) = trace
                .lines()
                .find_map(|line| line.strip_prefix("q-scp: AppKit menu pid="))
            else {
                continue;
            };
            let pid: i32 = pid.parse()?;
            // SAFETY: AppKit queries on the main thread. Check the exact binary
            // and the ARM64 process architecture before requesting normal quit.
            unsafe {
                let instance = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
                    .ok_or("no running window process")?;
                let path = instance
                    .executableURL()
                    .and_then(|url| url.path())
                    .ok_or("missing executable URL")?;
                if PathBuf::from(path.to_string()).canonicalize()? != binary
                    || instance.executableArchitecture() != 0x0100000c
                {
                    return Err("unexpected executable or architecture".into());
                }
                if !instance.terminate() {
                    return Err("quit request failed".into());
                }
            }
            quit = true;
        }
        println!("PASS ARM64 menu, first paint and quit, launch services = {via_workspace}");
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("This probe requires macOS.");
}
