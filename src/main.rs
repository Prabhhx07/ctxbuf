fn main() {
    let code = ctxbuf::cli::dispatch_main();
    if code != 0 {
        std::process::exit(code);
    }
}
