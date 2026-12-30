use std::io::Write;

use shlink_core::AppConfig;
use shlink_db::DatabasePool;

use crate::error::CliError;
use crate::io::CliIo;

pub async fn run_db_ping<W: Write>(
    pool: &DatabasePool,
    config: &AppConfig,
    io: &mut CliIo<'_, W>,
) -> Result<(), CliError> {
    pool.ping().await?;
    writeln!(io.out, "OK: connected to {} ({})", config.db.driver, config.db.name)?;
    Ok(())
}

pub async fn run_db_create<W: Write>(
    config: &AppConfig,
    io: &mut CliIo<'_, W>,
) -> Result<(), CliError> {
    DatabasePool::create_database(&config.db).await?;
    writeln!(io.out, "OK: database {} ({}) is ready", config.db.name, config.db.driver)?;
    Ok(())
}

pub async fn run_db_migrate<W: Write>(
    pool: &DatabasePool,
    config: &AppConfig,
    io: &mut CliIo<'_, W>,
) -> Result<(), CliError> {
    pool.migrate(config.initial_api_key.as_deref()).await?;
    writeln!(io.out, "OK: migrations applied for {} ({})", config.db.name, config.db.driver)?;
    Ok(())
}
