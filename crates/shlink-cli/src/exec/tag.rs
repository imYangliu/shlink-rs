use std::io::Write;

use shlink_core::{ALL_ITEMS_PER_PAGE, ListTagsParams, ListVisitsParams};
use shlink_db::DatabasePool;

use crate::commands::VisitsFormat;
use crate::error::CliError;
use crate::io::{CliIo, VisitRenderRow, parse_date_range};

pub async fn run_list<W: Write>(
    pool: &DatabasePool,
    io: &mut CliIo<'_, W>,
) -> Result<(), CliError> {
    let (tags, _) = pool.tags().list_tags_stats(&ListTagsParams::default(), None).await?;

    let rows = if tags.is_empty() {
        vec![vec!["No tags found".to_string(), "-".to_string(), "-".to_string()]]
    } else {
        tags.into_iter()
            .map(|t| {
                vec![t.tag, t.short_urls_count.to_string(), t.visits_summary.total.to_string()]
            })
            .collect()
    };

    io.render_table(&["Name", "URLs amount", "Visits amount"], rows, None, None)
}

pub async fn run_rename<W: Write>(
    pool: &DatabasePool,
    io: &mut CliIo<'_, W>,
    old_name: Option<String>,
    new_name: Option<String>,
) -> Result<(), CliError> {
    let old = io.require_or_prompt(old_name, "Current name of the tag", "oldName")?;
    let new = io.require_or_prompt(new_name, "New name of the tag", "newName")?;
    pool.tags().rename(&old, &new, None).await?;
    writeln!(io.out, "Tag properly renamed.")?;
    Ok(())
}

pub async fn run_delete<W: Write>(
    pool: &DatabasePool,
    io: &mut CliIo<'_, W>,
    names: Vec<String>,
) -> Result<(), CliError> {
    if names.is_empty() {
        return Err(CliError::InvalidInput(
            "You have to provide at least one tag name via --name / -t".to_string(),
        ));
    }
    pool.tags().delete(&names, None).await?;
    writeln!(io.out, "Tags properly deleted")?;
    Ok(())
}

pub async fn run_visits<W: Write>(
    pool: &DatabasePool,
    io: &mut CliIo<'_, W>,
    tag: Option<String>,
    domain: Option<String>,
    start_date: Option<String>,
    end_date: Option<String>,
    format: VisitsFormat,
) -> Result<(), CliError> {
    let tag_name = io.require_or_prompt(tag, "For what tag do you want to get visits?", "tag")?;
    let date_range = parse_date_range(
        io.timezone,
        start_date.as_deref(),
        end_date.as_deref(),
        "--start-date",
        "--end-date",
    )?;

    let per_page = if format == VisitsFormat::Full { ALL_ITEMS_PER_PAGE } else { 1000 };
    let mut page = 1_u64;
    loop {
        let params = ListVisitsParams {
            page,
            items_per_page: per_page,
            date_range: date_range.clone(),
            exclude_bots: false,
            domain: domain.clone(),
        };
        let (visits, pagination) = pool.visits().list_tag_visits(&tag_name, &params, None).await?;
        let rows: Vec<VisitRenderRow> = visits.iter().map(VisitRenderRow::from).collect();
        let page_info = if format == VisitsFormat::Csv {
            None
        } else {
            Some((pagination.current_page, pagination.pages_count))
        };
        io.render_visits(&rows, format, page == 1, page_info)?;
        if page >= pagination.pages_count {
            break;
        }
        page += 1;
    }
    Ok(())
}
