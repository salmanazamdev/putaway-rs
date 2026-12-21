//! Command-line entry point for Putaway.

use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use putaway::config::Config;
use putaway::planner::{Plan, PlanStatus, build_plan};
use putaway::scanner::scan_configured_folders;

const HELP: &str = "\
Putaway — Files in. Projects sorted. No AI required.

Usage:
  putaway scan [--config <path>] [--date YYYY-MM-DD] [--json]
  putaway --help
  putaway --version

Commands:
  scan    Scan watched folders and print a dry-run plan. Moves nothing.

Options:
  --config <path>   Configuration file (default: putaway.toml)
  --date <date>     Date used in generated names (default: today, UTC)
  --json            Print the dry-run plan as JSON
";

#[derive(Debug, PartialEq, Eq)]
enum Command {
    Help,
    Version,
    Scan(ScanOptions),
}

#[derive(Debug, PartialEq, Eq)]
struct ScanOptions {
    config_path: PathBuf,
    date: Option<String>,
    json: bool,
}

fn main() -> ExitCode {
    match run(&env::args().skip(1).collect::<Vec<_>>()) {
        Ok(output) => {
            print!("{output}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[String]) -> Result<String, String> {
    match parse_args(args)? {
        Command::Help => Ok(HELP.to_owned()),
        Command::Version => Ok(format!("putaway {}\n", env!("CARGO_PKG_VERSION"))),
        Command::Scan(options) => run_scan(&options),
    }
}

fn parse_args(args: &[String]) -> Result<Command, String> {
    match args {
        [] => Ok(Command::Help),
        [flag] if matches!(flag.as_str(), "--help" | "-h" | "help") => Ok(Command::Help),
        [flag] if matches!(flag.as_str(), "--version" | "-V" | "version") => Ok(Command::Version),
        [command, rest @ ..] if command == "scan" => parse_scan_options(rest).map(Command::Scan),
        _ => Err(format!("unknown command\n\n{HELP}")),
    }
}

fn parse_scan_options(args: &[String]) -> Result<ScanOptions, String> {
    let mut options = ScanOptions {
        config_path: PathBuf::from("putaway.toml"),
        date: None,
        json: false,
    };
    let mut index = 0;

    while index < args.len() {
        match args[index].as_str() {
            "--config" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| "--config requires a path".to_owned())?;
                options.config_path = PathBuf::from(value);
            }
            "--date" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| "--date requires YYYY-MM-DD".to_owned())?;
                options.date = Some(value.clone());
            }
            "--json" => options.json = true,
            "--help" | "-h" => return Err(HELP.to_owned()),
            unknown => return Err(format!("unknown scan option: {unknown}\n\n{HELP}")),
        }
        index += 1;
    }

    Ok(options)
}

fn run_scan(options: &ScanOptions) -> Result<String, String> {
    let config_text = fs::read_to_string(&options.config_path).map_err(|error| {
        format!(
            "could not read config {}: {error}",
            options.config_path.display()
        )
    })?;
    let config = Config::from_toml_str(&config_text).map_err(|error| error.to_string())?;
    config.validate().map_err(|error| error.to_string())?;

    let scan = scan_configured_folders(&config);
    let date = options.date.clone().unwrap_or_else(today_utc);
    let plan = build_plan(&config, &scan, &date).map_err(|error| error.to_string())?;

    if options.json {
        Ok(plan_to_json(&plan))
    } else {
        Ok(plan_to_text(&plan))
    }
}

fn plan_to_text(plan: &Plan) -> String {
    let mut output = String::new();
    output.push_str("Putaway dry-run plan (nothing will be moved)\n\n");

    if plan.items.is_empty() {
        output.push_str("No files found in watched folders.\n");
    }
    for item in &plan.items {
        let _ = writeln!(
            output,
            "[{}] {}% {}",
            status_label(item.status),
            item.confidence,
            item.source.display()
        );
        if let Some(destination) = &item.destination {
            let _ = writeln!(output, "  -> {}", destination.display());
        }
        for reason in &item.reasons {
            let _ = writeln!(output, "  - {reason}");
        }
        output.push('\n');
    }

    if !plan.skipped.is_empty() {
        let _ = writeln!(output, "Skipped entries: {}", plan.skipped.len());
        for skipped in &plan.skipped {
            let _ = writeln!(
                output,
                "  - {} ({:?})",
                skipped.path.display(),
                skipped.reason
            );
        }
        output.push('\n');
    }
    if !plan.errors.is_empty() {
        let _ = writeln!(output, "Scan errors: {}", plan.errors.len());
        for error in &plan.errors {
            let _ = writeln!(output, "  - {}: {}", error.path.display(), error.message);
        }
        output.push('\n');
    }

    let summary = plan.summary();
    let _ = writeln!(
        output,
        "Summary: {} ready, {} review, {} ignore, {} leave, {} skipped, {} errors",
        summary.ready,
        summary.review,
        summary.ignore,
        summary.leave,
        summary.skipped,
        summary.errors
    );
    output
}

fn plan_to_json(plan: &Plan) -> String {
    let summary = plan.summary();
    let mut output = String::new();
    output.push_str("{\n  \"items\": [");
    for (index, item) in plan.items.iter().enumerate() {
        if index > 0 {
            output.push(',');
        }
        output.push_str("\n    {");
        let _ = write!(
            output,
            "\n      \"source\": {},",
            json_string(&item.source.to_string_lossy())
        );
        let _ = write!(
            output,
            "\n      \"destination\": {},",
            item.destination.as_ref().map_or_else(
                || "null".to_owned(),
                |path| json_string(&path.to_string_lossy())
            )
        );
        let _ = write!(
            output,
            "\n      \"project_id\": {},",
            json_optional(item.project_id.as_deref())
        );
        let _ = write!(
            output,
            "\n      \"category_id\": {},",
            json_optional(item.category_id.as_deref())
        );
        let _ = write!(output, "\n      \"confidence\": {},", item.confidence);
        let _ = write!(
            output,
            "\n      \"status\": {},",
            json_string(status_label(item.status))
        );
        output.push_str("\n      \"reasons\": [");
        for (reason_index, reason) in item.reasons.iter().enumerate() {
            if reason_index > 0 {
                output.push_str(", ");
            }
            output.push_str(&json_string(reason));
        }
        output.push_str("]\n    }");
    }
    if !plan.items.is_empty() {
        output.push('\n');
    }
    output.push_str("  ],\n");
    let _ = writeln!(
        output,
        "  \"summary\": {{\"ready\": {}, \"review\": {}, \"ignore\": {}, \"leave\": {}, \"skipped\": {}, \"errors\": {}}}",
        summary.ready,
        summary.review,
        summary.ignore,
        summary.leave,
        summary.skipped,
        summary.errors
    );
    output.push_str("}\n");
    output
}

fn status_label(status: PlanStatus) -> &'static str {
    match status {
        PlanStatus::Ready => "ready",
        PlanStatus::Review => "review",
        PlanStatus::Ignore => "ignore",
        PlanStatus::Leave => "leave",
    }
}

fn json_optional(value: Option<&str>) -> String {
    value.map_or_else(|| "null".to_owned(), json_string)
}

fn json_string(value: &str) -> String {
    let mut output = String::with_capacity(value.len() + 2);
    output.push('"');
    for character in value.chars() {
        match character {
            '"' => output.push_str("\\\""),
            '\\' => output.push_str("\\\\"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            character if character.is_control() => {
                let _ = write!(output, "\\u{:04x}", character as u32);
            }
            character => output.push(character),
        }
    }
    output.push('"');
    output
}

fn today_utc() -> String {
    let days = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs() / 86_400);
    date_from_days(days)
}

fn date_from_days(days_since_epoch: u64) -> String {
    // Civil-from-days algorithm by Howard Hinnant, adapted for dates after
    // the Unix epoch.
    let z = days_since_epoch + 719_468;
    let era = z / 146_097;
    let day_of_era = z % 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    };
    let year = if month <= 2 { year + 1 } else { year };

    format!("{year:04}-{month:02}-{day:02}")
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{Command, ScanOptions, date_from_days, json_string, parse_args};

    #[test]
    fn parses_scan_options() {
        assert_eq!(
            parse_args(&[
                "scan".to_owned(),
                "--config".to_owned(),
                "example.toml".to_owned(),
                "--date".to_owned(),
                "2026-12-21".to_owned(),
                "--json".to_owned(),
            ]),
            Ok(Command::Scan(ScanOptions {
                config_path: PathBuf::from("example.toml"),
                date: Some("2026-12-21".to_owned()),
                json: true,
            }))
        );
    }

    #[test]
    fn converts_days_to_date() {
        assert_eq!(date_from_days(0), "1970-01-01");
        assert_eq!(date_from_days(20_808), "2026-12-21");
    }

    #[test]
    fn escapes_json_strings() {
        assert_eq!(json_string("a\"b\\c\n"), "\"a\\\"b\\\\c\\n\"");
    }
}
