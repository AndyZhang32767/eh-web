use std::io;
use std::path::Path;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::Duration;
use tokio::sync::oneshot;

pub const APP_URL: &str = "http://127.0.0.1:32178/";

pub struct Server {
    shutdown: Option<oneshot::Sender<()>>,
    thread: JoinHandle<()>,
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
                    let result = runtime.block_on(eh_web::serve(
                        directory,
                        "127.0.0.1",
                        32178,
                        true,
                        |_| {
                            let _ = ready.send(Ok(()));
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
        let server = Self {
            shutdown: Some(shutdown),
            thread,
        };
        startup
            .recv_timeout(Duration::from_secs(12))
            .map_err(|error| io::Error::other(format!("网页服务未能启动：{error}")))?
            .map_err(|error| io::Error::other(format!("网页服务启动失败：{error}")))?;
        Ok(server)
    }

    pub fn exited(&mut self) -> bool {
        self.thread.is_finished()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
    }
}
