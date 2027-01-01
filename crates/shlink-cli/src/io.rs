use std::io::{IsTerminal, Write};

use chrono::{DateTime, Utc};
use comfy_table::presets::UTF8_FULL_CONDENSED;
use comfy_table::{Cell, ContentArrangement, Table};
use dialoguer::{Confirm, Input, Select};
use shlink_core::serde_dates::{Tz, format_atom, parse_in_timezone};
use shlink_core::{DateRange, OrphanVisitDto, VisitDto, VisitLocationDto, VisitType};

use crate::commands::VisitsFormat;
use crate::error::CliError;

#[must_use]
pub fn is_terminal_interactive() -> bool {
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

/// Execution I/O context bundling output writer and whether interactive TTY prompts are enabled.
pub struct CliIo<'a, W: Write> {
    pub out: &'a mut W,
    pub interactive: bool,
    pub timezone: Tz,
}

impl<'a, W: Write> CliIo<'a, W> {
    #[must_use]
    pub fn new(out: &'a mut W, interactive: bool) -> Self {
        Self { timezone: Tz::UTC, out, interactive }
    }

    #[must_use]
    pub fn non_interactive(out: &'a mut W) -> Self {
        Self { timezone: Tz::UTC, out, interactive: false }
    }

    #[must_use]
    pub fn terminal(out: &'a mut W) -> Self {
        Self { timezone: Tz::UTC, out, interactive: is_terminal_interactive() }
    }

    #[must_use]
    pub const fn is_interactive(&self) -> bool {
        self.interactive
    }

    pub fn require_or_prompt(
        &self,
        value: Option<String>,
        prompt: &str,
        arg_name: &str,
    ) -> Result<String, CliError> {
        if let Some(v) = value.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
            return Ok(v);
        }

        if !self.interactive {
            return Err(CliError::InvalidInput(format!("Missing required argument <{arg_name}>")));
        }

        let entered: String = Input::new()
            .with_prompt(prompt)
            .interact_text()
            .map_err(|e| CliError::Runtime(format!("interactive prompt failed: {e}")))?;

        let trimmed = entered.trim().to_string();
        if trimmed.is_empty() {
            return Err(CliError::InvalidInput(format!("Argument <{arg_name}> cannot be empty")));
        }
        Ok(trimmed)
    }

    pub fn prompt_optional_str(&self, prompt: &str) -> Result<Option<String>, CliError> {
        if !self.interactive {
            return Ok(None);
        }
        let entered: String = Input::new()
            .with_prompt(prompt)
            .allow_empty(true)
            .interact_text()
            .map_err(|e| CliError::Runtime(format!("interactive prompt failed: {e}")))?;
        let trimmed = entered.trim().to_string();
        if trimmed.is_empty() { Ok(None) } else { Ok(Some(trimmed)) }
    }

    pub fn prompt_confirm(
        &self,
        prompt: &str,
        default_interactive: bool,
    ) -> Result<bool, CliError> {
        if !self.interactive {
            return Ok(true);
        }
        Confirm::new()
            .with_prompt(prompt)
            .default(default_interactive)
            .interact()
            .map_err(|e| CliError::Runtime(format!("interactive confirmation failed: {e}")))
    }

    pub fn prompt_select(&self, prompt: &str, items: &[String]) -> Result<usize, CliError> {
        if !self.interactive {
            return Err(CliError::InvalidInput(
                "Cannot run interactive selection in a non-interactive terminal".to_string(),
            ));
        }
        if items.is_empty() {
            return Err(CliError::Runtime("No options available to select".to_string()));
        }
        Select::new()
            .with_prompt(prompt)
            .items(items)
            .default(0)
            .interact()
            .map_err(|e| CliError::Runtime(format!("interactive selection failed: {e}")))
    }

    pub fn render_table(
        &mut self,
        headers: &[&str],
        rows: Vec<Vec<String>>,
        title: Option<&str>,
        footer: Option<&str>,
    ) -> Result<(), CliError> {
        render_table(self.out, headers, rows, title, footer)
    }

    pub fn render_visits(
        &mut self,
        visits: &[VisitRenderRow],
        format: VisitsFormat,
        include_csv_header: bool,
        page_info: Option<(u64, u64)>,
    ) -> Result<(), CliError> {
        render_visits(self.out, visits, format, include_csv_header, page_info)
    }
}

pub fn parse_optional_date(
    zone: Tz,
    raw: Option<&str>,
    field_name: &str,
) -> Result<Option<DateTime<Utc>>, CliError> {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    parse_in_timezone(s, zone).map(Some).ok_or_else(|| {
        CliError::InvalidInput(format!("Invalid ISO-8601 date for {field_name}: '{s}'"))
    })
}

pub fn parse_date_range(
    zone: Tz,
    start: Option<&str>,
    end: Option<&str>,
    start_name: &str,
    end_name: &str,
) -> Result<DateRange, CliError> {
    let start_date = parse_optional_date(zone, start, start_name)?;
    let end_date = parse_optional_date(zone, end, end_name)?;
    Ok(DateRange::new(start_date, end_date))
}

pub fn render_table<W: Write>(
    out: &mut W,
    headers: &[&str],
    rows: Vec<Vec<String>>,
    title: Option<&str>,
    footer: Option<&str>,
) -> Result<(), CliError> {
    if let Some(t) = title {
        writeln!(out, "{t}")?;
    }

    let mut table = Table::new();
    table.load_preset(UTF8_FULL_CONDENSED).set_content_arrangement(ContentArrangement::Disabled);
    table.set_header(headers.iter().map(|h| Cell::new(*h)));
    for row in rows {
        table.add_row(row);
    }

    writeln!(out, "{table}")?;
    if let Some(f) = footer {
        writeln!(out, "{f}")?;
    }
    Ok(())
}

/// Normalized visit row for CLI table / CSV rendering across all `*:visits` commands.
#[derive(Debug, Clone)]
pub struct VisitRenderRow {
    pub date: DateTime<Utc>,
    pub potential_bot: bool,
    pub user_agent: String,
    pub referer: String,
    pub location: Option<VisitLocationDto>,
    pub visited_url: Option<String>,
    pub redirect_url: Option<String>,
    pub visit_type: VisitType,
}

impl From<&VisitDto> for VisitRenderRow {
    fn from(v: &VisitDto) -> Self {
        Self {
            date: v.date,
            potential_bot: v.potential_bot,
            user_agent: v.user_agent.clone(),
            referer: v.referer.clone(),
            location: v.visit_location.clone(),
            visited_url: v.visited_url.clone(),
            redirect_url: v.redirect_url.clone(),
            visit_type: VisitType::ValidShortUrl,
        }
    }
}

impl From<&OrphanVisitDto> for VisitRenderRow {
    fn from(v: &OrphanVisitDto) -> Self {
        Self {
            date: v.date,
            potential_bot: v.potential_bot,
            user_agent: v.user_agent.clone(),
            referer: v.referer.clone(),
            location: v.visit_location.clone(),
            visited_url: v.visited_url.clone(),
            redirect_url: v.redirect_url.clone(),
            visit_type: v.visit_type,
        }
    }
}

const VISIT_HEADERS: &[&str] = &[
    "Date",
    "Potential bot",
    "User agent",
    "Referer",
    "Country",
    "Region",
    "City",
    "Visited URL",
    "Redirect URL",
    "Type",
];

fn visit_row_cells(v: &VisitRenderRow) -> Vec<String> {
    let country = v
        .location
        .as_ref()
        .map(|l| l.country_name.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("Unknown");
    let region = v
        .location
        .as_ref()
        .map(|l| l.region_name.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("Unknown");
    let city = v
        .location
        .as_ref()
        .map(|l| l.city_name.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("Unknown");

    vec![
        format_atom(&v.date),
        if v.potential_bot { "Potential bot".to_string() } else { String::new() },
        v.user_agent.clone(),
        v.referer.clone(),
        country.to_string(),
        region.to_string(),
        city.to_string(),
        v.visited_url.as_deref().unwrap_or("Unknown").to_string(),
        v.redirect_url.as_deref().unwrap_or("Unknown").to_string(),
        v.visit_type.as_str().to_string(),
    ]
}

pub fn render_visits<W: Write>(
    out: &mut W,
    visits: &[VisitRenderRow],
    format: VisitsFormat,
    include_csv_header: bool,
    page_info: Option<(u64, u64)>,
) -> Result<(), CliError> {
    match format {
        VisitsFormat::Csv => {
            let mut wtr = csv::Writer::from_writer(Vec::new());
            if include_csv_header {
                wtr.write_record(VISIT_HEADERS)?;
            }
            for visit in visits {
                wtr.write_record(visit_row_cells(visit))?;
            }
            let bytes = wtr.into_inner().map_err(|e| CliError::Runtime(e.to_string()))?;
            out.write_all(&bytes)?;
            Ok(())
        }
        VisitsFormat::Full | VisitsFormat::Paginated => {
            let rows: Vec<Vec<String>> = visits.iter().map(visit_row_cells).collect();
            let footer = page_info.map(|(cur, total)| format!("Page {cur} of {total}"));
            render_table(out, VISIT_HEADERS, rows, None, footer.as_deref())
        }
    }
}
