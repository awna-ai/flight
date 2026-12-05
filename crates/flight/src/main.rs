use flight::serve::{self, Options, ServeError};
use flight_core::config;
use std::{
    path::Path,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
static CANCEL: OnceLock<Arc<AtomicBool>> = OnceLock::new();
static STOP: AtomicBool = AtomicBool::new(false);
extern "C" fn stop(_: libc::c_int) {
    if STOP.swap(true, Ordering::Relaxed)
        && let Some(cancel) = CANCEL.get()
    {
        cancel.store(true, Ordering::Relaxed);
    }
}
fn install_handlers() -> bool {
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        // SAFETY: the handler has C signal-handler ABI and only stores an atomic flag.
        if unsafe { libc::signal(signal, stop as *const () as libc::sighandler_t) } == libc::SIG_ERR
        {
            return false;
        }
    }
    true
}

fn run() -> Result<(), ServeError> {
    // Path errors use config's fixed phrases before entering the service.
    let config_dir = config::config_dir().unwrap_or_else(|e| fail(e.phrase()));
    let state_dir = config::state_dir().unwrap_or_else(|e| fail(e.phrase()));
    let home = std::env::var_os("HOME").unwrap_or_else(|| fail("no home folder"));
    let cancel = CANCEL
        .get_or_init(|| Arc::new(AtomicBool::new(false)))
        .clone();
    if !install_handlers() {
        fail("the stop handlers could not be installed");
    }
    serve::serve_with_cancel(
        &Options {
            config_dir,
            state_dir,
            radio_socket: radio_client::socket_path(Path::new(&home)),
            poll: Duration::from_secs(2),
            env: Arc::new(|name| std::env::var_os(name)),
        },
        &STOP,
        cancel,
    )
}
fn fail(phrase: &str) -> ! {
    eprintln!("flight: {phrase}");
    std::process::exit(1);
}
fn main() -> std::process::ExitCode {
    use flight::cli::{self, Command};
    let Some(command) = cli::parse(std::env::args_os().skip(1)) else {
        let mut stderr = std::io::stderr().lock();
        cli::write_output(&mut stderr, &format!("{}\n", cli::USAGE));
        return 2.into();
    };
    match command {
        Command::Serve => {
            if let Err(e) = run() {
                fail(e.phrase());
            }
            std::process::ExitCode::SUCCESS
        }
        Command::Help => {
            let mut stdout = std::io::stdout().lock();
            cli::write_output(&mut stdout, &format!("{}\n", cli::USAGE));
            std::process::ExitCode::SUCCESS
        }
        Command::Request {
            request,
            json,
            wait,
        } => {
            let mut stdout = std::io::stdout().lock();
            let mut stderr = std::io::stderr().lock();
            cli::request(&request, json, wait, &mut stdout, &mut stderr).into()
        }
        Command::Init {
            member,
            room,
            from_host,
            from_name,
            repos,
        } => {
            let mut stdout = std::io::stdout().lock();
            let mut stderr = std::io::stderr().lock();
            cli::init::run(
                &member,
                &room,
                &from_host,
                &from_name,
                &repos,
                &mut stdout,
                &mut stderr,
            )
            .into()
        }
        Command::Check => {
            let mut stdout = std::io::stdout().lock();
            let mut stderr = std::io::stderr().lock();
            cli::check::run(&mut stdout, &mut stderr).into()
        }
        Command::Socket { request, json } => {
            let mut stdout = std::io::stdout().lock();
            let mut stderr = std::io::stderr().lock();
            cli::dispatch(&request, json, &mut stdout, &mut stderr).into()
        }
    }
}
