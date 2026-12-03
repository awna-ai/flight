fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    std::process::exit(flight_claude::run(
        &args,
        std::io::stdin().lock(),
        std::io::stdout().lock(),
    ));
}
