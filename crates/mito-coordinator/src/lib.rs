//! Mitochondria coordinator: device registry, scheduler, job store and API.

pub mod activity;
pub mod api;
pub mod cron;
pub mod db;
pub mod discovery;
pub mod monitor;
pub mod scheduler;
pub mod schedules;
pub mod sessions;
pub mod state;
pub mod workspaces;

use std::net::SocketAddr;
use std::sync::Arc;

pub use state::{Config, Coordinator};

/// Serve the API, dashboard and worker endpoint on `listener`, and run the
/// scheduler, until the process ends.
pub async fn serve(c: Arc<Coordinator>, listener: tokio::net::TcpListener) -> anyhow::Result<()> {
    serve_until(c, listener, std::future::pending()).await
}

/// Like [`serve`], but stops when `shutdown` completes. Everything runs on a
/// private runtime that is torn down on the way out, so the scheduler loop,
/// open worker websockets and the listener are all gone when this returns
/// (in-flight requests get a few seconds to finish first).
pub async fn serve_until(
    c: Arc<Coordinator>,
    listener: tokio::net::TcpListener,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> anyhow::Result<()> {
    let std_listener = listener.into_std()?;
    let (done_tx, done_rx) = tokio::sync::oneshot::channel();
    std::thread::Builder::new().name("mito-coordinator".into()).spawn(move || {
        let res = (|| -> anyhow::Result<()> {
            let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
            let res = rt.block_on(async move {
                let listener = tokio::net::TcpListener::from_std(std_listener)?;
                tokio::spawn(c.clone().run());
                monitor::spawn(c.clone());
                tokio::spawn(schedules::run(c.clone()));
                let app = api::router(c);
                let (gs_tx, gs_rx) = tokio::sync::oneshot::channel::<()>();
                let server = axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>())
                    .with_graceful_shutdown(async {
                        let _ = gs_rx.await;
                    });
                let mut server = std::pin::pin!(server.into_future());
                let stop = async {
                    shutdown.await;
                    let _ = gs_tx.send(());
                    // Websockets never finish on their own; give requests a moment, then drop.
                    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                };
                tokio::select! {
                    r = &mut server => r.map_err(anyhow::Error::from),
                    _ = stop => Ok(()),
                }
            });
            // Drops the scheduler loop and every connection task.
            rt.shutdown_timeout(std::time::Duration::from_secs(2));
            res
        })();
        let _ = done_tx.send(res);
    })?;
    done_rx.await.unwrap_or(Ok(()))
}

/// Start a coordinator on an ephemeral localhost port (tests, demos).
/// Returns it and its base URL.
pub async fn spawn_local(config: Config) -> anyhow::Result<(Arc<Coordinator>, String)> {
    let c = Coordinator::new(config)?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    tokio::spawn(serve(c.clone(), listener));
    Ok((c, url))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn serve_until_really_stops() {
        let c = Coordinator::new(Config::default()).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(serve_until(c.clone(), listener, async {
            let _ = rx.await;
        }));
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert!(tokio::net::TcpStream::connect(addr).await.is_ok());
        assert!(Arc::strong_count(&c) > 1);
        tx.send(()).unwrap();
        task.await.unwrap().unwrap();
        // The port is free again and nothing (scheduler, connections) still holds the coordinator.
        tokio::net::TcpListener::bind(addr).await.unwrap();
        assert_eq!(Arc::strong_count(&c), 1);
    }
}
