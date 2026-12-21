//! Command-line entry point for Putaway.

use std::env;
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Write as IoWrite};
use std::path::PathBuf;
use std::process::ExitCode;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use putaway::config::Config;
use putaway::executor::{ApplyOptions, selected_operations};
use putaway::history::{
    BatchStatus, apply_plan_with_history, default_history_path, load_batches, undo_last_batch,
};
use putaway::planner::{Plan, PlanStatus, build_plan};
use putaway::review::{
    ReviewItem, ReviewStatus, approve_item, default_review_path, refresh_queue, reject_item,
};
use putaway::scanner::scan_configured_folders;
use putaway::state::{AppState, apply_state_to_config, default_state_path, load_state, save_state};
use putaway::watcher::Watcher;

const HELP: &str = "\
Putaway — Files in. Projects sorted. No AI required.

Usage:
  putaway project [list|current] [--config <path>] [--state <path>]
  putaway project use <project-id> [--config <path>] [--state <path>]
  putaway project clear [--config <path>] [--state <path>]
  putaway scan [--config <path>] [--state <path>] [--date YYYY-MM-DD] [--json]
  putaway apply [--config <path>] [--state <path>] [--date YYYY-MM-DD]
                [--history <path>] [--include-review] [--yes]
  putaway watch [--config <path>] [--state <path>] [--history <path>]
                [--review <path>] [--date YYYY-MM-DD]
                [--poll-seconds <seconds>] [--once]
  putaway review [list] [--review <path>] [--history <path>] [--all]
  putaway review approve <item-id> [--review <path>] [--history <path>] [--yes]
  putaway review reject <item-id> [--review <path>]
  putaway history [--history <path>]
  putaway undo [--history <path>] [--yes]
  putaway --help
  putaway --version

Commands:
  project  List projects or switch the active project.
  scan     Scan watched folders and print a dry-run plan. Moves nothing.
  apply    Show the plan, ask for confirmation, then move approved files.
  watch    Watch inbox folders; auto-move ready files, queue uncertain ones.
  review   Approve or reject uncertain files one by one.
  history  Show recorded batches.
  undo     Undo the most recent completed batch.

Options:
  --config <path>    Configuration file (default: putaway.toml)
  --date <date>      Date used in generated names (default: today, UTC)
  --history <path>   History file (default: platform app-data folder)
  --state <path>     State file (default: platform app-data folder)
  --review <path>    Review queue file (default: platform app-data folder)
  --all              Show completed review items too (review list only)
  --poll-seconds <n> Watcher polling interval (default: 2)
  --once             Run one watcher poll cycle and exit
  --include-review   Also apply review items with proposed destinations
  --json             Print the dry-run plan as JSON (scan only)
  --yes              Skip the confirmation prompt
";

#[derive(Debug, PartialEq, Eq)]
enum Command {
    Help,
    Version,
    Project(ProjectOptions),
    Scan(ScanOptions),
    Apply(ApplyCommandOptions),
    Watch(WatchOptions),
    Review(ReviewOptions),
    History(HistoryOptions),
    Undo(UndoOptions),
}

#[derive(Debug, PartialEq, Eq)]
enum ProjectAction {
    List,
    Current,
    Use(String),
    Clear,
}

#[derive(Debug, PartialEq, Eq)]
struct ProjectOptions {
    action: ProjectAction,
    config_path: PathBuf,
    state_path: PathBuf,
}

#[derive(Debug, PartialEq, Eq)]
struct ScanOptions {
    config_path: PathBuf,
    state_path: PathBuf,
    date: Option<String>,
    json: bool,
}

#[derive(Debug, PartialEq, Eq)]
struct ApplyCommandOptions {
    config_path: PathBuf,
    state_path: PathBuf,
    date: Option<String>,
    history_path: PathBuf,
    include_review: bool,
    yes: bool,
}

#[derive(Debug, PartialEq, Eq)]
struct WatchOptions {
    config_path: PathBuf,
    state_path: PathBuf,
    history_path: PathBuf,
    review_path: PathBuf,
    date: Option<String>,
    poll_seconds: u64,
    once: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum ReviewAction {
    Interactive,
    List,
    Approve(String),
    Reject(String),
}

#[derive(Debug, PartialEq, Eq)]
struct ReviewOptions {
    action: ReviewAction,
    review_path: PathBuf,
    history_path: PathBuf,
    all: bool,
    yes: bool,
}

#[derive(Debug, PartialEq, Eq)]
struct HistoryOptions {
    history_path: PathBuf,
}

#[derive(Debug, PartialEq, Eq)]
struct UndoOptions {
    history_path: PathBuf,
    yes: bool,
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
        Command::Project(options) => run_project(&options),
        Command::Scan(options) => run_scan(&options),
        Command::Apply(options) => run_apply(&options),
        Command::Watch(options) => run_watch(&options),
        Command::Review(options) => run_review(&options),
        Command::History(options) => run_history(&options),
        Command::Undo(options) => run_undo(&options),
    }
}

fn parse_args(args: &[String]) -> Result<Command, String> {
    match args {
        [] => Ok(Command::Help),
        [flag] if matches!(flag.as_str(), "--help" | "-h" | "help") => Ok(Command::Help),
        [flag] if matches!(flag.as_str(), "--version" | "-V" | "version") => Ok(Command::Version),
        [command, rest @ ..] if command == "project" => {
            parse_project_options(rest).map(Command::Project)
        }
        [command, rest @ ..] if command == "scan" => parse_scan_options(rest).map(Command::Scan),
        [command, rest @ ..] if command == "apply" => parse_apply_options(rest).map(Command::Apply),
        [command, rest @ ..] if command == "watch" => parse_watch_options(rest).map(Command::Watch),
        [command, rest @ ..] if command == "review" => {
            parse_review_options(rest).map(Command::Review)
        }
        [command, rest @ ..] if command == "history" => {
            parse_history_options(rest).map(Command::History)
        }
        [command, rest @ ..] if command == "undo" => parse_undo_options(rest).map(Command::Undo),
        _ => Err(format!("unknown command\n\n{HELP}")),
    }
}

fn parse_project_options(args: &[String]) -> Result<ProjectOptions, String> {
    let mut action = ProjectAction::List;
    let mut config_path = PathBuf::from("putaway.toml");
    let mut state_path = default_state_path();
    let mut index = 0;
    let mut action_seen = false;

    while index < args.len() {
        match args[index].as_str() {
            "list" if !action_seen => {
                action = ProjectAction::List;
                action_seen = true;
            }
            "current" if !action_seen => {
                action = ProjectAction::Current;
                action_seen = true;
            }
            "clear" if !action_seen => {
                action = ProjectAction::Clear;
                action_seen = true;
            }
            "use" if !action_seen => {
                let project_id = next_value(args, &mut index, "project use")?.to_owned();
                action = ProjectAction::Use(project_id);
                action_seen = true;
            }
            "--config" => {
                config_path = PathBuf::from(next_value(args, &mut index, "--config")?);
            }
            "--state" => {
                state_path = PathBuf::from(next_value(args, &mut index, "--state")?);
            }
            "--help" | "-h" => return Err(HELP.to_owned()),
            unknown => {
                return Err(format!(
                    "unknown project option or action: {unknown}\n\n{HELP}"
                ));
            }
        }
        index += 1;
    }

    Ok(ProjectOptions {
        action,
        config_path,
        state_path,
    })
}

fn parse_scan_options(args: &[String]) -> Result<ScanOptions, String> {
    let mut options = ScanOptions {
        config_path: PathBuf::from("putaway.toml"),
        state_path: default_state_path(),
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
            "--state" => {
                options.state_path = PathBuf::from(next_value(args, &mut index, "--state")?);
            }
            "--json" => options.json = true,
            "--help" | "-h" => return Err(HELP.to_owned()),
            unknown => return Err(format!("unknown scan option: {unknown}\n\n{HELP}")),
        }
        index += 1;
    }

    Ok(options)
}

fn parse_apply_options(args: &[String]) -> Result<ApplyCommandOptions, String> {
    let mut options = ApplyCommandOptions {
        config_path: PathBuf::from("putaway.toml"),
        state_path: default_state_path(),
        date: None,
        history_path: default_history_path(),
        include_review: false,
        yes: false,
    };
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--config" => {
                options.config_path = PathBuf::from(next_value(args, &mut index, "--config")?);
            }
            "--date" => options.date = Some(next_value(args, &mut index, "--date")?.to_owned()),
            "--state" => {
                options.state_path = PathBuf::from(next_value(args, &mut index, "--state")?);
            }
            "--history" => {
                options.history_path = PathBuf::from(next_value(args, &mut index, "--history")?);
            }
            "--include-review" => options.include_review = true,
            "--yes" => options.yes = true,
            "--help" | "-h" => return Err(HELP.to_owned()),
            unknown => return Err(format!("unknown apply option: {unknown}\n\n{HELP}")),
        }
        index += 1;
    }
    Ok(options)
}

fn parse_watch_options(args: &[String]) -> Result<WatchOptions, String> {
    let mut options = WatchOptions {
        config_path: PathBuf::from("putaway.toml"),
        state_path: default_state_path(),
        history_path: default_history_path(),
        review_path: default_review_path(),
        date: None,
        poll_seconds: 2,
        once: false,
    };
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--config" => {
                options.config_path = PathBuf::from(next_value(args, &mut index, "--config")?);
            }
            "--state" => {
                options.state_path = PathBuf::from(next_value(args, &mut index, "--state")?);
            }
            "--history" => {
                options.history_path = PathBuf::from(next_value(args, &mut index, "--history")?);
            }
            "--review" => {
                options.review_path = PathBuf::from(next_value(args, &mut index, "--review")?);
            }
            "--date" => {
                options.date = Some(next_value(args, &mut index, "--date")?.to_owned());
            }
            "--poll-seconds" => {
                let value = next_value(args, &mut index, "--poll-seconds")?;
                options.poll_seconds = value
                    .parse::<u64>()
                    .map_err(|_| "--poll-seconds must be a positive whole number".to_owned())?;
                if options.poll_seconds == 0 {
                    return Err("--poll-seconds must be at least 1".to_owned());
                }
            }
            "--once" => options.once = true,
            "--help" | "-h" => return Err(HELP.to_owned()),
            unknown => {
                return Err(format!("unknown watch option: {unknown}\n\n{HELP}"));
            }
        }
        index += 1;
    }
    Ok(options)
}

fn parse_review_options(args: &[String]) -> Result<ReviewOptions, String> {
    let mut options = ReviewOptions {
        action: ReviewAction::Interactive,
        review_path: default_review_path(),
        history_path: default_history_path(),
        all: false,
        yes: false,
    };
    let mut index = 0;
    let mut action_seen = false;
    while index < args.len() {
        match args[index].as_str() {
            "list" if !action_seen => {
                options.action = ReviewAction::List;
                action_seen = true;
            }
            "approve" if !action_seen => {
                options.action = ReviewAction::Approve(
                    next_value(args, &mut index, "review approve")?.to_owned(),
                );
                action_seen = true;
            }
            "reject" if !action_seen => {
                options.action =
                    ReviewAction::Reject(next_value(args, &mut index, "review reject")?.to_owned());
                action_seen = true;
            }
            "--review" => {
                options.review_path = PathBuf::from(next_value(args, &mut index, "--review")?);
            }
            "--history" => {
                options.history_path = PathBuf::from(next_value(args, &mut index, "--history")?);
            }
            "--all" => options.all = true,
            "--yes" => options.yes = true,
            "--help" | "-h" => return Err(HELP.to_owned()),
            unknown => {
                return Err(format!(
                    "unknown review option or action: {unknown}\n\n{HELP}"
                ));
            }
        }
        index += 1;
    }
    Ok(options)
}

fn parse_history_options(args: &[String]) -> Result<HistoryOptions, String> {
    let mut options = HistoryOptions {
        history_path: default_history_path(),
    };
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--history" => {
                options.history_path = PathBuf::from(next_value(args, &mut index, "--history")?);
            }
            "--help" | "-h" => return Err(HELP.to_owned()),
            unknown => return Err(format!("unknown history option: {unknown}\n\n{HELP}")),
        }
        index += 1;
    }
    Ok(options)
}

fn parse_undo_options(args: &[String]) -> Result<UndoOptions, String> {
    let mut options = UndoOptions {
        history_path: default_history_path(),
        yes: false,
    };
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--history" => {
                options.history_path = PathBuf::from(next_value(args, &mut index, "--history")?);
            }
            "--yes" => options.yes = true,
            "--help" | "-h" => return Err(HELP.to_owned()),
            unknown => return Err(format!("unknown undo option: {unknown}\n\n{HELP}")),
        }
        index += 1;
    }
    Ok(options)
}

fn next_value<'a>(args: &'a [String], index: &mut usize, option: &str) -> Result<&'a str, String> {
    *index += 1;
    args.get(*index)
        .map(String::as_str)
        .ok_or_else(|| format!("{option} requires a value"))
}

fn load_config(
    config_path: &std::path::Path,
    state_path: &std::path::Path,
) -> Result<(Config, AppState), String> {
    let config_text = fs::read_to_string(config_path)
        .map_err(|error| format!("could not read config {}: {error}", config_path.display()))?;
    let mut config = Config::from_toml_str(&config_text).map_err(|error| error.to_string())?;
    config.validate().map_err(|error| error.to_string())?;
    let state = load_state(state_path).map_err(|error| error.to_string())?;
    apply_state_to_config(&mut config, &state).map_err(|error| error.to_string())?;
    Ok((config, state))
}

fn load_plan(
    config_path: &std::path::Path,
    state_path: &std::path::Path,
    date: Option<&str>,
) -> Result<Plan, String> {
    let (config, _state) = load_config(config_path, state_path)?;
    let scan = scan_configured_folders(&config);
    let date = date.map_or_else(today_utc, str::to_owned);
    build_plan(&config, &scan, &date).map_err(|error| error.to_string())
}

fn confirm(prompt: &str) -> Result<bool, String> {
    print!("{prompt} [y/N] ");
    io::stdout()
        .flush()
        .map_err(|error| format!("could not show confirmation prompt: {error}"))?;
    let mut answer = String::new();
    io::stdin()
        .read_line(&mut answer)
        .map_err(|error| format!("could not read confirmation: {error}"))?;
    Ok(matches!(answer.trim().to_lowercase().as_str(), "y" | "yes"))
}

fn run_project(options: &ProjectOptions) -> Result<String, String> {
    let config_text = fs::read_to_string(&options.config_path).map_err(|error| {
        format!(
            "could not read config {}: {error}",
            options.config_path.display()
        )
    })?;
    let config = Config::from_toml_str(&config_text).map_err(|error| error.to_string())?;
    config.validate().map_err(|error| error.to_string())?;
    let mut state = load_state(&options.state_path).map_err(|error| error.to_string())?;

    match &options.action {
        ProjectAction::Use(project_id) => {
            let project = config.project(project_id).ok_or_else(|| {
                let available = config
                    .projects
                    .iter()
                    .map(|project| project.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("unknown project '{project_id}'. Available projects: {available}")
            })?;
            state.active_project = Some(project.id.clone());
            save_state(&options.state_path, &state).map_err(|error| error.to_string())?;
            Ok(format!(
                "Active project: {} ({})\nState: {}\n",
                project.name,
                project.id,
                options.state_path.display()
            ))
        }
        ProjectAction::Clear => {
            state.active_project = None;
            save_state(&options.state_path, &state).map_err(|error| error.to_string())?;
            Ok(match &config.active_project {
                Some(project_id) => format!(
                    "Cleared saved active project. Configuration active project is now used: {project_id}\n"
                ),
                None => {
                    "Cleared saved active project. No active project is configured.\n".to_owned()
                }
            })
        }
        ProjectAction::Current => {
            let mut effective = config.clone();
            apply_state_to_config(&mut effective, &state).map_err(|error| error.to_string())?;
            Ok(match effective.active_project {
                Some(project_id) => {
                    let source = if state.active_project.is_some() {
                        "saved state"
                    } else {
                        "configuration"
                    };
                    format!("Active project: {project_id} ({source})\n")
                }
                None => "No active project.\n".to_owned(),
            })
        }
        ProjectAction::List => {
            let mut effective = config.clone();
            apply_state_to_config(&mut effective, &state).map_err(|error| error.to_string())?;
            let mut output = String::new();
            for project in &config.projects {
                let marker = if effective.active_project.as_deref() == Some(project.id.as_str()) {
                    "*"
                } else {
                    " "
                };
                let _ = writeln!(
                    output,
                    "{marker} {}  {}  {}",
                    project.id,
                    project.name,
                    project.root.display()
                );
            }
            output.push_str("\nSwitch with: putaway project use <project-id>\n");
            Ok(output)
        }
    }
}

fn run_apply(options: &ApplyCommandOptions) -> Result<String, String> {
    let plan = load_plan(
        &options.config_path,
        &options.state_path,
        options.date.as_deref(),
    )?;
    print!("{}", plan_to_text(&plan));
    let apply_options = ApplyOptions {
        include_review: options.include_review,
    };
    let selected = selected_operations(&plan, apply_options);
    if selected.is_empty() {
        return Ok("No files selected to apply.\n".to_owned());
    }
    if !options.yes && !confirm(&format!("Apply {} file move(s)?", selected.len()))? {
        return Ok("Cancelled. Nothing was moved.\n".to_owned());
    }

    let result = apply_plan_with_history(&plan, apply_options, &options.history_path)
        .map_err(|error| error.to_string())?;
    Ok(format!(
        "Applied {} file move(s). Batch: {}\nHistory: {}\nUndo with: putaway undo --history {}\n",
        result.report.operations.len(),
        result.batch_id.as_deref().unwrap_or("none"),
        options.history_path.display(),
        options.history_path.display()
    ))
}

fn run_watch(options: &WatchOptions) -> Result<String, String> {
    let mut watcher = Watcher::new();
    let mut announced = false;

    loop {
        let cycle = (|| -> Result<String, String> {
            let (config, _state) = load_config(&options.config_path, &options.state_path)?;
            if !announced {
                println!(
                    "Watching {} folder(s). Mode: {:?}. Active project: {}.",
                    config.watch.folders.len(),
                    config.mode,
                    config.active_project.as_deref().unwrap_or("none")
                );
                println!(
                    "Stable for {} second(s); polling every {} second(s). Press Ctrl+C to stop.",
                    config.watch.stable_for_seconds, options.poll_seconds
                );
                announced = true;
            }
            let date = options.date.clone().unwrap_or_else(today_utc);
            let report = watcher
                .poll_once(&config, &date, &options.history_path, &options.review_path)
                .map_err(|error| error.to_string())?;

            for operation in &report.applied {
                println!(
                    "Moved: {} -> {}",
                    operation.source.display(),
                    operation.destination.display()
                );
            }
            if let Some(batch_id) = &report.batch_id {
                println!("Batch: {batch_id} (undo with: putaway undo)");
            }
            for item in &report.queued {
                println!("Queued for review [{}]: {}", item.id, item.source.display());
                if let Some(destination) = &item.destination {
                    println!("  -> {}", destination.display());
                }
            }
            if report.waiting_for_stability > 0 {
                println!(
                    "Waiting for {} file(s) to finish changing.",
                    report.waiting_for_stability
                );
            }
            for error in &report.scan_errors {
                eprintln!("scan error: {}: {}", error.path.display(), error.message);
            }
            if let Some(error) = &report.apply_error {
                eprintln!("could not auto-apply ready files; will retry: {error}");
            }
            io::stdout()
                .flush()
                .map_err(|error| format!("could not flush watcher output: {error}"))?;
            Ok(String::new())
        })();

        match cycle {
            Ok(_) if options.once => return Ok(String::new()),
            Ok(_) => {}
            Err(error) if options.once => return Err(error),
            Err(error) => {
                eprintln!("watcher error: {error}");
                announced = false;
            }
        }
        thread::sleep(Duration::from_secs(options.poll_seconds));
    }
}

fn run_review(options: &ReviewOptions) -> Result<String, String> {
    match &options.action {
        ReviewAction::List => {
            let queue = refresh_queue(&options.review_path).map_err(|error| error.to_string())?;
            let items: Vec<&ReviewItem> = queue
                .items
                .iter()
                .filter(|item| options.all || item.status == ReviewStatus::Pending)
                .collect();
            if items.is_empty() {
                return Ok(if options.all {
                    "Review queue is empty.\n".to_owned()
                } else {
                    "No files waiting for review.\n".to_owned()
                });
            }
            let mut output = String::new();
            for item in items {
                output.push_str(&review_item_to_text(item));
                output.push('\n');
            }
            Ok(output)
        }
        ReviewAction::Approve(item_id) => {
            let queue = refresh_queue(&options.review_path).map_err(|error| error.to_string())?;
            let item = queue
                .items
                .iter()
                .find(|item| item.id == *item_id)
                .ok_or_else(|| format!("review item not found: {item_id}"))?;
            print!("{}", review_item_to_text(item));
            if !options.yes && !confirm("Approve and move this file?")? {
                return Ok("Cancelled. Nothing was moved.\n".to_owned());
            }
            let approved = approve_item(&options.review_path, item_id, &options.history_path)
                .map_err(|error| error.to_string())?;
            Ok(format!(
                "Approved {}. Batch: {}\nUndo with: putaway undo --history {}\n",
                approved.item.id,
                approved.batch_id.as_deref().unwrap_or("none"),
                options.history_path.display()
            ))
        }
        ReviewAction::Reject(item_id) => {
            let rejected =
                reject_item(&options.review_path, item_id).map_err(|error| error.to_string())?;
            Ok(format!(
                "Rejected {}. File left alone: {}\n",
                rejected.id,
                rejected.source.display()
            ))
        }
        ReviewAction::Interactive => run_review_interactive(options),
    }
}

fn run_review_interactive(options: &ReviewOptions) -> Result<String, String> {
    let queue = refresh_queue(&options.review_path).map_err(|error| error.to_string())?;
    let pending: Vec<ReviewItem> = queue.pending().into_iter().cloned().collect();
    if pending.is_empty() {
        return Ok("No files waiting for review.\n".to_owned());
    }

    let mut approved = 0;
    let mut rejected = 0;
    let mut skipped = 0;
    for item in pending {
        print!("{}", review_item_to_text(&item));
        print!("Approve? [y]es / [n]o, reject / [Enter] skip / [q]uit: ");
        io::stdout()
            .flush()
            .map_err(|error| format!("could not show review prompt: {error}"))?;
        let mut answer = String::new();
        io::stdin()
            .read_line(&mut answer)
            .map_err(|error| format!("could not read review answer: {error}"))?;
        match answer.trim().to_lowercase().as_str() {
            "y" | "yes" => {
                match approve_item(&options.review_path, &item.id, &options.history_path) {
                    Ok(report) => {
                        approved += 1;
                        println!(
                            "Approved. Batch: {}",
                            report.batch_id.as_deref().unwrap_or("none")
                        );
                    }
                    Err(error) => println!("Could not approve: {error}"),
                }
            }
            "n" | "no" => {
                reject_item(&options.review_path, &item.id).map_err(|error| error.to_string())?;
                rejected += 1;
                println!("Rejected. File left alone.");
            }
            "q" | "quit" => break,
            _ => {
                skipped += 1;
                println!("Skipped.");
            }
        }
        println!();
    }

    Ok(format!(
        "Review finished: {approved} approved, {rejected} rejected, {skipped} skipped.\n"
    ))
}

fn review_item_to_text(item: &ReviewItem) -> String {
    let mut output = String::new();
    let _ = writeln!(
        output,
        "[{:?}] {}  {}%",
        item.status, item.id, item.confidence
    );
    let _ = writeln!(output, "  {}", item.source.display());
    if let Some(destination) = &item.destination {
        let _ = writeln!(output, "  -> {}", destination.display());
    } else {
        output.push_str("  -> no proposed destination\n");
    }
    if let Some(project_id) = &item.project_id {
        let _ = writeln!(output, "  project: {project_id}");
    }
    if let Some(category_id) = &item.category_id {
        let _ = writeln!(output, "  category: {category_id}");
    }
    for reason in &item.reasons {
        let _ = writeln!(output, "  - {reason}");
    }
    output
}

fn run_history(options: &HistoryOptions) -> Result<String, String> {
    let batches = load_batches(&options.history_path).map_err(|error| error.to_string())?;
    if batches.is_empty() {
        return Ok(format!(
            "No batches recorded in {}.\n",
            options.history_path.display()
        ));
    }

    let mut output = String::new();
    for batch in batches.iter().rev() {
        let _ = writeln!(
            output,
            "{}  {:?}  {} file(s)",
            batch.id,
            batch.status,
            batch.operations.len()
        );
        for operation in &batch.operations {
            let _ = writeln!(
                output,
                "  {} -> {}",
                operation.source.display(),
                operation.destination.display()
            );
        }
    }
    Ok(output)
}

fn run_undo(options: &UndoOptions) -> Result<String, String> {
    let batches = load_batches(&options.history_path).map_err(|error| error.to_string())?;
    let Some(batch) = batches
        .iter()
        .rev()
        .find(|batch| batch.status == BatchStatus::Completed)
    else {
        return Err("no completed batch to undo".to_owned());
    };

    println!(
        "Undo batch {} ({} file(s)):",
        batch.id,
        batch.operations.len()
    );
    for operation in batch.operations.iter().rev() {
        println!(
            "  {} -> {}",
            operation.destination.display(),
            operation.source.display()
        );
    }
    if !options.yes && !confirm("Undo this batch?")? {
        return Ok("Cancelled. Nothing was moved.\n".to_owned());
    }

    let result = undo_last_batch(&options.history_path).map_err(|error| error.to_string())?;
    Ok(format!(
        "Undid batch {}. Restored {} file(s).\n",
        result.batch_id,
        result.operations.len()
    ))
}

fn run_scan(options: &ScanOptions) -> Result<String, String> {
    let plan = load_plan(
        &options.config_path,
        &options.state_path,
        options.date.as_deref(),
    )?;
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

    use super::{
        Command, ProjectAction, ProjectOptions, ReviewAction, ReviewOptions, ScanOptions,
        WatchOptions, date_from_days, json_string, parse_args,
    };
    use putaway::state::default_state_path;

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
                state_path: default_state_path(),
                date: Some("2026-12-21".to_owned()),
                json: true,
            }))
        );
    }

    #[test]
    fn parses_project_use() {
        assert_eq!(
            parse_args(&[
                "project".to_owned(),
                "use".to_owned(),
                "video-project".to_owned(),
                "--state".to_owned(),
                "state.json".to_owned(),
            ]),
            Ok(Command::Project(ProjectOptions {
                action: ProjectAction::Use("video-project".to_owned()),
                config_path: PathBuf::from("putaway.toml"),
                state_path: PathBuf::from("state.json"),
            }))
        );
    }

    #[test]
    fn parses_review_approve() {
        assert_eq!(
            parse_args(&[
                "review".to_owned(),
                "approve".to_owned(),
                "r123".to_owned(),
                "--review".to_owned(),
                "queue.json".to_owned(),
                "--yes".to_owned(),
            ]),
            Ok(Command::Review(ReviewOptions {
                action: ReviewAction::Approve("r123".to_owned()),
                review_path: PathBuf::from("queue.json"),
                history_path: putaway::history::default_history_path(),
                all: false,
                yes: true,
            }))
        );
    }

    #[test]
    fn parses_watch_once() {
        assert_eq!(
            parse_args(&[
                "watch".to_owned(),
                "--poll-seconds".to_owned(),
                "5".to_owned(),
                "--once".to_owned(),
            ]),
            Ok(Command::Watch(WatchOptions {
                config_path: PathBuf::from("putaway.toml"),
                state_path: default_state_path(),
                history_path: putaway::history::default_history_path(),
                review_path: putaway::review::default_review_path(),
                date: None,
                poll_seconds: 5,
                once: true,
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
