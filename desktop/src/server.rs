use eh_web::DesktopControl;
use std::io;
use std::path::Path;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::Duration;
use tokio::sync::oneshot;

pub const APP_URL: &str = "http://127.0.0.1:32178/";

pub struct Server {
    shutdown: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
    control: DesktopControl,
}

impl Server {
    pub fn start(data: &Path) -> io::Result<Self> {
        let directory = data.join("data");
        let (shutdown, stopped) = oneshot::channel();
        let (ready, startup) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("eh-web-server".into())
            .spawn(move || {
                let result = (|| {
                    let runtime = tokio::runtime::Builder::new_multi_thread()
                        .enable_all()
                        .build()?;
                    let result = runtime.block_on(eh_web::serve_desktop(
                        directory,
                        "127.0.0.1",
                        32178,
                        |_, control| {
                            let _ = ready.send(Ok(control));
                        },
                        async {
                            let _ = stopped.await;
                        },
                    ));
                    runtime.shutdown_timeout(Duration::from_secs(2));
                    result.map_err(io::Error::other)
                })();
                if let Err(error) = result {
                    let _ = ready.send(Err(error));
                }
            })?;
        let control = match startup.recv_timeout(Duration::from_secs(12)) {
            Ok(Ok(control)) => control,
            Ok(Err(error)) => {
                let _ = shutdown.send(());
                return Err(io::Error::other(format!("网页服务启动失败：{error}")));
            }
            Err(error) => {
                let _ = shutdown.send(());
                return Err(io::Error::other(format!("网页服务未能启动：{error}")));
            }
        };
        Ok(Self {
            shutdown: Some(shutdown),
            thread: Some(thread),
            control,
        })
    }

    pub fn control(&self) -> DesktopControl {
        self.control.clone()
    }

    pub fn minimize_to_tray(&self) -> bool {
        self.control.minimize_to_tray()
    }

    pub fn lock_desktop(&self) -> bool {
        self.control.lock_desktop()
    }

    pub fn exited(&mut self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }

    pub fn stop(mut self) {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
    }
}
