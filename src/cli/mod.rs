//! Command-line handling for the options that must work before GTK is
//! initialized (`--help` and `--version`). `--minimized` is consumed in
//! `main.rs` because it changes how the application is started.

/// Handles `--help` and `--version`. Returns `true` when the process
/// should exit without starting the GUI.
pub fn run_cli(args: &[String]) -> bool {
    if args.len() <= 1 { return false; }
    match args[1].as_str() {
        "--version" | "-V" => {
            println!("KeepassGTK 0.1.0");
            true
        }
        "--help" | "-h" => {
            println!("KeepassGTK - Rust port of KeePassXC");
            println!("Usage: keepassgtk [OPTIONS]");
            println!("  -h, --help       Show help");
            println!("  -V, --version    Show version");
            println!("      --minimized  Start with the window hidden in the system tray");
            true
        }
        _ => false,
    }
}
