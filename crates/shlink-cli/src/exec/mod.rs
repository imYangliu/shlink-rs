pub mod api_key;
pub mod db;
pub mod domain;
pub mod env_var;
pub mod import;
pub mod matomo;
pub mod rules;
pub mod short_url;
pub mod tag;
pub mod visit;

use std::io::Write;

use shlink_core::AppConfig;
use shlink_db::DatabasePool;

use crate::commands::Commands;
use crate::error::CliError;
use crate::io::CliIo;

/// Execute any CLI command, writing human-readable/table/CSV output to stdout.
pub async fn execute_command(cmd: Commands, config: &AppConfig) -> anyhow::Result<()> {
    let mut stdout = std::io::stdout();
    let mut io = CliIo::terminal(&mut stdout);
    execute_command_with_io(cmd, config, &mut io).await?;
    Ok(())
}

/// Execute any non-`serve` CLI command (`shlink-server` delegates `Commands::Serve` to its HTTP server).
pub async fn execute_non_serve(cmd: Commands, config: &AppConfig) -> anyhow::Result<()> {
    if matches!(cmd, Commands::Serve) {
        return Ok(());
    }
    execute_command(cmd, config).await
}

/// Execute a CLI command non-interactively against `config`, writing output to `out`.
pub async fn execute_command_with_output<W: Write>(
    cmd: Commands,
    config: &AppConfig,
    out: &mut W,
) -> Result<(), CliError> {
    let mut io = CliIo::non_interactive(out);
    execute_command_with_io(cmd, config, &mut io).await
}

/// Execute a CLI command against `config` using an explicit `CliIo` context.
pub async fn execute_command_with_io<W: Write>(
    cmd: Commands,
    config: &AppConfig,
    io: &mut CliIo<'_, W>,
) -> Result<(), CliError> {
    match cmd {
        Commands::Serve => Ok(()),
        Commands::DbCreate => db::run_db_create(config, io).await,
        Commands::EnvVarRead { env_var } => env_var::run_read(config, io, env_var),
        other => {
            let pool = DatabasePool::connect(&config.db).await?;
            execute_with_pool_io(other, config, &pool, io).await
        }
    }
}

/// Execute a CLI command non-interactively against an already-connected `DatabasePool`.
pub async fn execute_with_pool<W: Write>(
    cmd: Commands,
    config: &AppConfig,
    pool: &DatabasePool,
    out: &mut W,
) -> Result<(), CliError> {
    let mut io = CliIo::non_interactive(out);
    execute_with_pool_io(cmd, config, pool, &mut io).await
}

/// Execute a CLI command against an already-connected `DatabasePool` using an explicit `CliIo`.
#[allow(clippy::too_many_lines)]
pub async fn execute_with_pool_io<W: Write>(
    cmd: Commands,
    config: &AppConfig,
    pool: &DatabasePool,
    io: &mut CliIo<'_, W>,
) -> Result<(), CliError> {
    io.timezone = config.server.timezone;
    match cmd {
        Commands::Serve => Ok(()),
        Commands::DbPing => db::run_db_ping(pool, config, io).await,
        Commands::DbCreate => db::run_db_create(config, io).await,
        Commands::DbMigrate => db::run_db_migrate(pool, config, io).await,

        Commands::ApiKeyGenerate {
            name,
            expiration_date,
            author_only,
            domain_only,
            no_orphan_visits,
            key,
            key_hash,
        } => {
            api_key::run_generate(
                pool,
                config,
                io,
                name,
                expiration_date,
                author_only,
                domain_only,
                no_orphan_visits,
                key,
                key_hash,
            )
            .await
        }
        Commands::ApiKeyInitial { api_key } => api_key::run_initial(pool, io, api_key).await,
        Commands::ApiKeyList { enabled_only } => api_key::run_list(pool, io, enabled_only).await,
        Commands::ApiKeyDisable { name } => api_key::run_disable(pool, io, name).await,
        Commands::ApiKeyRename { old_name, new_name } => {
            api_key::run_rename(pool, io, old_name, new_name).await
        }
        Commands::ApiKeyDelete { name, force } => api_key::run_delete(pool, io, name, force).await,

        Commands::ShortUrlCreate {
            long_url,
            tags,
            valid_since,
            valid_until,
            max_visits,
            title,
            crawlable,
            no_forward_query,
            domain,
            custom_slug,
            short_code_length,
            path_prefix,
            find_if_exists,
        } => {
            short_url::run_create(
                pool,
                config,
                io,
                long_url,
                tags,
                valid_since,
                valid_until,
                max_visits,
                title,
                crawlable,
                no_forward_query,
                domain,
                custom_slug,
                short_code_length,
                path_prefix,
                find_if_exists,
            )
            .await
        }
        Commands::ShortUrlEdit {
            short_code,
            domain,
            long_url,
            tags,
            clear_tags,
            valid_since,
            clear_valid_since,
            valid_until,
            clear_valid_until,
            max_visits,
            clear_max_visits,
            title,
            clear_title,
            crawlable,
            no_crawlable,
            no_forward_query,
            forward_query,
        } => {
            short_url::run_edit(
                pool,
                config,
                io,
                short_code,
                domain,
                long_url,
                tags,
                clear_tags,
                valid_since,
                clear_valid_since,
                valid_until,
                clear_valid_until,
                max_visits,
                clear_max_visits,
                title,
                clear_title,
                crawlable,
                no_crawlable,
                no_forward_query,
                forward_query,
            )
            .await
        }
        Commands::ShortUrlResolve { short_code, domain } => {
            short_url::run_resolve(pool, io, short_code, domain).await
        }
        Commands::ShortUrlList {
            page,
            all,
            start_date,
            end_date,
            search_term,
            domain,
            tags,
            tags_all,
            exclude_tags,
            exclude_tags_all,
            exclude_max_visits_reached,
            exclude_past_valid_until,
            order_by,
            api_key_name,
            show_tags,
            show_domain,
            show_api_key,
        } => {
            short_url::run_list(
                pool,
                config,
                io,
                page,
                all,
                start_date,
                end_date,
                search_term,
                domain,
                tags,
                tags_all,
                exclude_tags,
                exclude_tags_all,
                exclude_max_visits_reached,
                exclude_past_valid_until,
                order_by,
                api_key_name,
                show_tags,
                show_domain,
                show_api_key,
            )
            .await
        }
        Commands::ShortUrlDelete { short_code, domain, ignore_threshold } => {
            short_url::run_delete(pool, config, io, short_code, domain, ignore_threshold).await
        }
        Commands::ShortUrlDeleteExpired { evaluate_max_visits, force, dry_run } => {
            short_url::run_delete_expired(pool, io, evaluate_max_visits, force, dry_run).await
        }
        Commands::ShortUrlVisits { short_code, domain, start_date, end_date, format } => {
            short_url::run_visits(pool, io, short_code, domain, start_date, end_date, format).await
        }
        Commands::ShortUrlVisitsDelete { short_code, domain, force } => {
            short_url::run_visits_delete(pool, io, short_code, domain, force).await
        }
        Commands::ShortUrlManageRules { short_code, domain, rules, clear } => {
            rules::run_manage_rules(pool, io, short_code, domain, rules, clear).await
        }
        Commands::ShortUrlImport {
            source,
            file,
            url,
            token,
            api_key,
            import_short_codes,
            import_visits,
            import_orphan_visits,
        } => {
            import::run_import(
                pool,
                config,
                io,
                source,
                file,
                url,
                token,
                api_key,
                import_short_codes,
                import_visits,
                import_orphan_visits,
            )
            .await
        }

        Commands::TagList => tag::run_list(pool, io).await,
        Commands::TagRename { old_name, new_name } => {
            tag::run_rename(pool, io, old_name, new_name).await
        }
        Commands::TagDelete { names } => tag::run_delete(pool, io, names).await,
        Commands::TagVisits { tag, domain, start_date, end_date, format } => {
            tag::run_visits(pool, io, tag, domain, start_date, end_date, format).await
        }

        Commands::DomainList { show_redirects } => {
            domain::run_list(pool, config, io, show_redirects).await
        }
        Commands::DomainRedirects {
            domain,
            base_url_redirect,
            regular_404_redirect,
            invalid_short_url_redirect,
            clear_base_url_redirect,
            clear_regular_404_redirect,
            clear_invalid_short_url_redirect,
        } => {
            domain::run_redirects(
                pool,
                config,
                io,
                domain,
                base_url_redirect,
                regular_404_redirect,
                invalid_short_url_redirect,
                clear_base_url_redirect,
                clear_regular_404_redirect,
                clear_invalid_short_url_redirect,
            )
            .await
        }
        Commands::DomainVisits { domain, start_date, end_date, format } => {
            domain::run_visits(pool, io, domain, start_date, end_date, format).await
        }

        Commands::VisitOrphan { domain, visit_type, start_date, end_date, format } => {
            visit::run_orphan(pool, config, io, domain, visit_type, start_date, end_date, format)
                .await
        }
        Commands::VisitNonOrphan { domain, start_date, end_date, format } => {
            visit::run_non_orphan(pool, io, domain, start_date, end_date, format).await
        }
        Commands::VisitOrphanDelete { force } => visit::run_orphan_delete(pool, io, force).await,
        Commands::VisitDownloadDb => visit::run_download_db(pool, config, io).await,
        Commands::VisitLocate { retry, all, force } => {
            visit::run_locate(pool, config, io, retry, all, force).await
        }

        Commands::IntegrationMatomoSendVisits { since, until, force } => {
            matomo::run_send_visits(pool, config, io, since, until, force).await
        }

        Commands::EnvVarRead { env_var } => env_var::run_read(config, io, env_var),
    }
}
