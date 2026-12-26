// A windowed program: started from Explorer or at sign-in it opens no console window.
#![windows_subsystem = "windows"]

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, Subcommand, ValueEnum};
use haven_api::Os;
use haven_app::app::{Fault, RunOptions, RunOutcome, run, run_with};
use haven_app::backend::Backend;
use haven_app::instance::InstanceId;
use haven_app::ipc::{Request, send};
use haven_app::logging;
use haven_app::settings::{WindowCommand, run_window};
use haven_config::io::{ConfigDirs, Env, resolve_config_dir};
use haven_settings::Page;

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
    /// Run under a guard process even without a desktop (tests)
    #[arg(long, hide = true)]
    supervised: bool,
    /// Be the guard of this haven process (started by haven itself)
    #[arg(long, hide = true, value_name = "PID")]
    guard: Option<u32>,
    /// How often the guard looks at the heartbeat, in milliseconds (tests)
    #[arg(long, hide = true, value_name = "MS")]
    guard_poll_ms: Option<u64>,
    /// Fail on purpose, `crash:MS` or `hang:MS` (tests)
    #[arg(long, hide = true, value_name = "KIND:MS")]
    fault: Option<String>,
    /// How soon an end of `play` counts as a quick one, in milliseconds (tests)
    #[arg(long, hide = true, value_name = "MS")]
    play_short_ms: Option<u64>,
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
    /// Open the settings window
    Settings {
        /// behaviour, look, search, programs, plugins, general, changed or config
        #[arg(value_parser = parse_page)]
        page: Option<Page>,
    },
    /// Start haven at sign-in, or no longer (Linux)
    Autostart { action: Switch },
    /// Add haven to the menu of applications, or remove it (Linux)
    MenuEntry { action: Switch },
    /// Start haven if it does not run, then open the settings window (Linux)
    Launch,
    /// Run a game or another program with haven closed
    #[cfg(any(windows, target_os = "linux"))]
    #[command(long_about = haven_app::play::HELP)]
    Play {
        /// The program and its arguments, passed on as they are
        #[arg(
            required = true,
            trailing_var_arg = true,
            allow_hyphen_values = true,
            value_name = "PROGRAM"
        )]
        line: Vec<OsString>,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum Switch {
    On,
    Off,
    Status,
}

fn main() -> ExitCode {
    // The short-lived copy that opens a program for haven, outside its process tree.
    #[cfg(windows)]
    if let Some(code) = haven_shell::helper_main() {
        std::process::exit(code);
    }
    #[cfg(windows)]
    haven_platform_win::attach_parent_console();
    let cli = Cli::parse();
    let id = InstanceId::new(cli.instance.as_deref());
    if let Some(pid) = cli.guard {
        return guard(&cli, id, pid);
    }
    match cli.command {
        None => start(&cli, id),
        Some(Command::Open { menu }) => command(&id, &Request::Open { menu }),
        Some(Command::Close) => command(&id, &Request::Close),
        Some(Command::State) => command(&id, &Request::State),
        Some(Command::Reload) => command(&id, &Request::Reload),
        Some(Command::Quit) => command(&id, &Request::Quit),
        Some(Command::Autostart { action }) => autostart(&cli, action),
        Some(Command::Settings { page }) => settings(&cli, page),
        Some(Command::MenuEntry { action }) => menu_entry(&cli, action),
        Some(Command::Launch) => launch(&cli, &id),
        #[cfg(any(windows, target_os = "linux"))]
        Some(Command::Play { ref line }) => std::process::exit(haven_app::play::run(
            haven_app::play::Call {
                id,
                line: line.clone(),
                config_dir: cli.config_dir.clone(),
                restart_args: restart_args(&cli),
                short: cli.play_short_ms.map(Duration::from_millis),
            },
        )),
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
    options.fault = cli.fault.as_deref().and_then(parse_fault);
    options.stop_on_signals = true;
    if !cli.headless {
        options.window = WindowCommand::of_this_process(&options.config_dir, cli.instance.as_deref());
    }
    #[cfg(windows)]
    if !cli.headless || cli.supervised {
        options.supervision = Some(std::sync::Arc::new(
            haven_app::guard_win::WinSupervision::new(restart_args(cli)),
        ));
    }
    #[cfg(target_os = "linux")]
    if !cli.headless || cli.supervised {
        options.supervision = Some(haven_app::guard_linux::LinuxSupervision::new(
            restart_args(cli),
            options.instance.clone(),
        ));
    }
    let result = if cli.headless {
        run_with(&options, Backend::headless())
    } else {
        run(&options)
    };
    match result {
        Ok(RunOutcome::Quit) => ExitCode::SUCCESS,
        Ok(RunOutcome::AlreadyRunning) => {
            eprintln!("haven: already running");
            ExitCode::SUCCESS
        }
        Err(e) => {
            tracing::error!("{e}");
            eprintln!("haven: {e}");
            ExitCode::FAILURE
        }
    }
}

/// The settings window, in this process.
fn open_window(cli: &Cli, page: Option<Page>) -> Result<(), String> {
    resolve_config_dir(
        cli.config_dir.as_deref(),
        &Env::from_process(),
        Os::current(),
    )
    .map_err(|e| e.to_string())
    .and_then(|dir| run_window(dir, cli.instance.as_deref(), page))
}

/// `haven settings`: the window runs in this process.
fn settings(cli: &Cli, page: Option<Page>) -> ExitCode {
    match open_window(cli, page) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("haven: {e}");
            ExitCode::FAILURE
        }
    }
}

fn parse_page(name: &str) -> Result<Page, String> {
    Page::from_name(name).ok_or_else(|| {
        let names: Vec<&str> = Page::ALL.iter().map(|p| p.name()).collect();
        format!("pages: {}", names.join(", "))
    })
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

fn parse_fault(text: &str) -> Option<(Fault, Duration)> {
    let (kind, ms) = text.split_once(':')?;
    let fault = match kind {
        "crash" => Fault::Crash,
        "hang" => Fault::Hang,
        _ => return None,
    };
    Some((fault, Duration::from_millis(ms.parse().ok()?)))
}

/// The arguments a restarted haven gets: as this one was started, without test faults.
fn restart_args(cli: &Cli) -> Vec<OsString> {
    let mut args = Vec::new();
    if let Some(dir) = &cli.config_dir {
        // In full: what `launch` starts runs in another folder.
        let dir = std::path::absolute(dir).unwrap_or_else(|_| dir.clone());
        args.extend([OsString::from("--config-dir"), dir.into_os_string()]);
    }
    if let Some(name) = &cli.instance {
        args.extend([OsString::from("--instance"), OsString::from(name)]);
    }
    if cli.trace_latency {
        args.push("--trace-latency".into());
    }
    if cli.headless {
        args.push("--headless".into());
    }
    if cli.supervised {
        args.push("--supervised".into());
    }
    if let Some(ms) = cli.guard_poll_ms {
        args.extend([OsString::from("--guard-poll-ms"), OsString::from(ms.to_string())]);
    }
    args
}

/// `haven --guard <pid>`: restarts haven after a crash or a hang. Nothing else is started here.
#[cfg(any(windows, target_os = "linux"))]
fn guard(cli: &Cli, id: InstanceId, pid: u32) -> ExitCode {
    use haven_app::guard::Timings;
    #[cfg(target_os = "linux")]
    use haven_app::guard_linux::{Launch, run};
    #[cfg(windows)]
    use haven_app::guard_win::{Launch, run};

    let Ok(config_dir) = resolve_config_dir(
        cli.config_dir.as_deref(),
        &Env::from_process(),
        Os::current(),
    ) else {
        return ExitCode::FAILURE;
    };
    let mut timings = Timings::default();
    if let Some(ms) = cli.guard_poll_ms {
        timings.poll = Duration::from_millis(ms);
        timings.kill_wait = Duration::from_millis(ms.max(1000));
    }
    let launch = Launch {
        args: restart_args(cli),
        log_file: ConfigDirs::new(&config_dir).log_file(),
        instance: id,
        timings,
        #[cfg(target_os = "linux")]
        headless: cli.headless,
    };
    run(pid, &launch);
    ExitCode::SUCCESS
}

#[cfg(not(any(windows, target_os = "linux")))]
fn guard(_cli: &Cli, _id: InstanceId, _pid: u32) -> ExitCode {
    ExitCode::SUCCESS
}

/// `haven autostart on|off|status`.
#[cfg(target_os = "linux")]
fn autostart(cli: &Cli, action: Switch) -> ExitCode {
    use haven_app::autostart::{Entry, dir, status, turn_off, turn_on};

    let instance = cli.instance.as_deref();
    report(dir().and_then(|dir| match action {
        Switch::On => {
            let entry = Entry::of_this_process(instance, cli.config_dir.as_deref())?;
            let path = turn_on(&dir, &entry)?;
            Ok(format!("on: {}", path.display()))
        }
        Switch::Off => {
            turn_off(&dir, instance)?;
            Ok("off".to_owned())
        }
        Switch::Status => Ok(status(&dir, instance).to_string()),
    }))
}

/// `haven menu-entry on|off|status`.
#[cfg(target_os = "linux")]
fn menu_entry(cli: &Cli, action: Switch) -> ExitCode {
    use haven_app::menu_entry::{Entry, dir, status, tell_desktop, turn_off, turn_on};

    let instance = cli.instance.as_deref();
    report(dir().and_then(|dir| match action {
        Switch::On => {
            let entry = Entry::of_this_process(instance, cli.config_dir.as_deref())?;
            let written = turn_on(&dir, &entry)?;
            tell_desktop();
            Ok(written.to_string())
        }
        Switch::Off => {
            Entry::only_the_usual_haven(instance)?;
            let done = turn_off(&dir);
            tell_desktop();
            done.map(|()| "off".to_owned())
        }
        Switch::Status => {
            Entry::only_the_usual_haven(instance)?;
            Ok(status(&dir).to_string())
        }
    }))
}

/// `haven launch`: what the entry in the menu of applications runs.
#[cfg(target_os = "linux")]
fn launch(cli: &Cli, id: &InstanceId) -> ExitCode {
    use haven_app::launch::{LIMIT, ensure_running, start};

    let answers = || send(id, &Request::State).is_ok_and(|r| r.ok);
    let done = ensure_running(answers, || start(&restart_args(cli)), LIMIT)
        .and_then(|()| open_window(cli, None));
    if let Err(e) = &done {
        // Started from the menu nobody reads the console.
        let _ = haven_platform_linux::notify_user(e);
    }
    report(done.map(|()| String::new()))
}

#[cfg(target_os = "linux")]
fn report(done: Result<String, String>) -> ExitCode {
    match done {
        Ok(text) => {
            if !text.is_empty() {
                println!("{text}");
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("haven: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn autostart(_cli: &Cli, _action: Switch) -> ExitCode {
    unsupported("autostart")
}

#[cfg(not(target_os = "linux"))]
fn menu_entry(_cli: &Cli, _action: Switch) -> ExitCode {
    unsupported("menu-entry")
}

#[cfg(not(target_os = "linux"))]
fn launch(_cli: &Cli, _id: &InstanceId) -> ExitCode {
    unsupported("launch")
}

#[cfg(not(target_os = "linux"))]
fn unsupported(what: &str) -> ExitCode {
    eprintln!("haven: {what} is not supported on this system");
    ExitCode::FAILURE
}
