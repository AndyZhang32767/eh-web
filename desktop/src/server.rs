use std::fs::{self, File};
use std::io::{self, BufRead, BufReader};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

pub const APP_URL: &str = "http://127.0.0.1:32178/";

pub struct Server(Child);

impl Server {
    pub fn start(data: &Path) -> io::Result<Self> {
        let (root, node) = runtime(data)?;
        if !root.join("server/index.js").is_file() || !root.join("node_modules/express").is_dir() {
            return Err(io::Error::other(
                "找不到网页服务。开发模式请在项目根目录运行 npm.cmd ci。",
            ));
        }

        fs::create_dir_all(data)?;
        // Keep one log per attempt so a second launch can't truncate the running server's log.
        let log_path = data.join(format!("server-{}.log", std::process::id()));
        let log = File::create(&log_path)?;
        let child = Command::new(node)
            .args(["server/index.js", "--desktop"])
            .current_dir(root)
            .env("EH_DATA_DIR", data.join("data"))
            .env_remove("NODE_OPTIONS")
            .env_remove("NODE_PATH")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(log)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|error| {
                io::Error::other(format!(
                    "无法启动 Node.js（需要 22.19 或更新版本）。\n{error}"
                ))
            })?;
        let mut server = Self(child);
        let stdout = server.0.stdout.take().expect("piped server stdout");
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut output = BufReader::new(stdout);
            let mut line = String::new();
            let ready = output.read_line(&mut line).is_ok() && line.trim() == "EH_DESKTOP_READY";
            let _ = tx.send(ready);
            // Keep draining stdout until the process exits.
            let _ = io::copy(&mut output, &mut io::sink());
        });
        if rx.recv_timeout(Duration::from_secs(12)) != Ok(true) {
            let details = fs::read_to_string(&log_path).unwrap_or_default();
            let reason = if details.contains("EADDRINUSE") {
                "本地端口 32178 已被占用。请关闭已打开的桌面版或释放端口后重试。"
            } else {
                "网页服务启动失败。请查看日志。"
            };
            return Err(io::Error::other(format!(
                "{reason}\n{}",
                log_path.display()
            )));
        }
        // Node has a handle to the log for its lifetime. Keep startup failures on disk only.
        let _ = fs::remove_file(log_path);
        Ok(server)
    }

    pub fn exited(&mut self) -> bool {
        !matches!(self.0.try_wait(), Ok(None))
    }
}

#[cfg(feature = "standalone")]
fn runtime(data: &Path) -> io::Result<(PathBuf, PathBuf)> {
    let bundled = crate::bundle::install(data)
        .map_err(|error| io::Error::other(format!("无法准备应用内嵌的运行文件。\n{error}")))?;
    Ok((bundled.join("web"), bundled.join("runtime/node.exe")))
}

#[cfg(not(feature = "standalone"))]
fn runtime(_data: &Path) -> io::Result<(PathBuf, PathBuf)> {
    Ok((
        Path::new(env!("CARGO_MANIFEST_DIR")).join(".."),
        PathBuf::from("node.exe"),
    ))
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
