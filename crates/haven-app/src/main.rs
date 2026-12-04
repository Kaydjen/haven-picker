use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use haven_api::Os;
use haven_app::app::{RunOptions, RunOutcome, run, run_with};
use haven_app::backend::Backend;
use haven_app::instance::InstanceId;
use haven_app::ipc::{Request, send};
use haven_app::logging;
use haven_config::io::{ConfigDirs, Env, resolve_config_dir};

#[derive(Parser)]
#[command(name = "haven", version, about = "Hotkey radial menu")]
struct Cli {
    /// Use this config directory instead of the default one
    #[arg(long, global = true, value_name = "DIR")]
    config_dir: Option<PathBuf>,
    /// Name suffix to run a separate instance (testing)
    #[arg(long, global = true, hide = true, value_name = "NAME")]
    instance: Option<String>,
    /// Log the time from each hotkey to the first frame handed to the OS
    #[arg(long)]
    trace_latency: bool,
    /// Run without windows, hotkeys or input (tests)
    #[arg(long, hide = true)]
    headless: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Open the menu, or close it if it is already open
    Open { menu: String },
    /// Close the open menu
    Close,
    /// Print the state of the running instance as JSON
    State,
    /// Reload the configuration
    Reload,
    /// Stop the running instance
    Quit,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let id = InstanceId::new(cli.instance.as_deref());
    match cli.command {
        None => start(&cli, id),
        Some(Command::Open { menu }) => command(&id, &Request::Open { menu }),
        Some(Command::Close) => command(&id, &Request::Close),
        Some(Command::State) => command(&id, &Request::State),
        Some(Command::Reload) => command(&id, &Request::Reload),
        Some(Command::Quit) => command(&id, &Request::Quit),
    }
}

fn start(cli: &Cli, id: InstanceId) -> ExitCode {
    let config_dir = match resolve_config_dir(
        cli.config_dir.as_deref(),
        &Env::from_process(),
        Os::current(),
    ) {
        Ok(dir) => dir,
        Err(e) => {
            eprintln!("haven: {e}");
            return ExitCode::FAILURE;
        }
    };
    if let Err(e) = logging::init(
        &ConfigDirs::new(&config_dir).log_file(),
        logging::DEFAULT_MAX_BYTES,
    ) {
        eprintln!("haven: {e}; logging to stderr");
    }
    let mut options = RunOptions::new(config_dir, id);
    options.trace_latency = cli.trace_latency;
    let result = if cli.headless {
        run_with(&options, Backend::headless())
    } else {
        run(&options)
    };
    match result {
        Ok(RunOutcome::Quit | RunOutcome::AlreadyRunning) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!("{e}");
            eprintln!("haven: {e}");
            ExitCode::FAILURE
        }
    }
}

fn command(id: &InstanceId, request: &Request) -> ExitCode {
    match send(id, request) {
        Ok(response) if response.ok => {
            match (request, response.data) {
                (Request::State, Some(data)) => {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&data).unwrap_or_default()
                    );
                }
                (Request::Quit, _) | (_, None) => {}
                (_, Some(data)) => println!("{data}"),
            }
            ExitCode::SUCCESS
        }
        Ok(response) => {
            eprintln!(
                "haven: {}",
                response.error.unwrap_or_else(|| "request failed".into())
            );
            ExitCode::FAILURE
        }
        Err(e) => {
            eprintln!("haven: {e}");
            ExitCode::FAILURE
        }
    }
}
