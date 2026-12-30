use std::future::Future;
use std::sync::LazyLock;

use shlink_db::DatabasePool;
use tokio::sync::{mpsc, oneshot};

type LocalJob = Box<dyn FnOnce() + Send + 'static>;

static DB_EXECUTOR_TX: LazyLock<mpsc::Sender<LocalJob>> = LazyLock::new(|| {
    let (tx, mut rx) = mpsc::channel::<LocalJob>(DB_LIMIT);
    std::thread::Builder::new()
        .name("shlink-rest-db-local".to_string())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("failed to build local DB tokio runtime");
            let local = tokio::task::LocalSet::new();
            rt.block_on(local.run_until(async move {
                while let Some(job) = rx.recv().await {
                    job();
                }
            }));
        })
        .expect("failed to spawn shlink-rest-db-local thread");
    tx
});

/// Execute an async `shlink-db` operation (whose future may be `!Send` due to `sea_query` `Rc`
/// internals) on a dedicated `LocalSet` runtime, returning a `Send` future for Axum handlers.
pub async fn run_db<F, Fut, T>(pool: DatabasePool, f: F) -> shlink_db::DbResult<T>
where
    F: FnOnce(DatabasePool) -> Fut + Send + 'static,
    Fut: Future<Output = shlink_db::DbResult<T>> + 'static,
    T: Send + 'static,
{
    let permit =
        DB_SLOTS.try_acquire().map_err(|_| shlink_db::DbError::Pool("DB queue full".into()))?;
    let (res_tx, res_rx) = oneshot::channel();
    let job: LocalJob = Box::new(move || {
        tokio::task::spawn_local(async move {
            let _permit = permit;
            if res_tx.is_closed() {
                return;
            }
            let output = f(pool).await;
            let _ = res_tx.send(output);
        });
    });

    DB_EXECUTOR_TX
        .try_send(job)
        .map_err(|_| shlink_db::DbError::Pool("DB executor unavailable".into()))?;
    res_rx.await.map_err(|_| shlink_db::DbError::Pool("DB task cancelled".into()))?
}

const DB_LIMIT: usize = 256;
static DB_SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(DB_LIMIT);
static EVENTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(128);

pub fn dispatch(job: impl Future<Output = ()> + Send + 'static) {
    let Ok(permit) = EVENTS.try_acquire() else {
        tracing::warn!("Notification queue full, dropping event");
        return;
    };
    tokio::spawn(async move {
        let _permit = permit;
        if tokio::time::timeout(std::time::Duration::from_secs(30), job).await.is_err() {
            tracing::warn!("Notification timed out");
        }
    });
}

pub async fn drain() {
    let _ =
        tokio::time::timeout(std::time::Duration::from_secs(31), EVENTS.acquire_many(128)).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn executor_rejects_overload() {
        let _hold = DB_SLOTS.acquire_many(256).await.unwrap();
        let pool = DatabasePool::Sqlite(sqlx::SqlitePool::connect_lazy("sqlite::memory:").unwrap());
        assert!(run_db(pool, |_| async { Ok(()) }).await.is_err());
    }
}
