use flight::serve::{self, Options, ServeError};
use flight_core::config;
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
static STOP: AtomicBool = AtomicBool::new(false);
extern "C" fn stop(_: libc::c_int) {
    STOP.store(true, Ordering::Relaxed);
}
fn install_handlers() -> bool {
    for signal in [libc::SIGINT, libc::SIGTERM] {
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
    if !install_handlers() {
        fail("the stop handlers could not be installed");
    }
    serve::serve(
        &Options {
            config_dir,
            state_dir,
            radio_socket: radio_client::socket_path(Path::new(&home)),
            poll: Duration::from_secs(2),
            env: Arc::new(|name| std::env::var_os(name)),
        },
        &STOP,
    )
}
fn fail(phrase: &str) -> ! {
    eprintln!("flight: {phrase}");
    std::process::exit(1);
}
fn main() {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(std::ffi::OsStr::new("serve")) || args.next().is_some() {
        eprintln!("usage: flight serve");
        std::process::exit(2);
    }
    if let Err(e) = run() {
        fail(e.phrase());
    }
}
