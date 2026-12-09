use clap::{CommandFactory, FromArgMatches};
use secondbrain::cli::{Cli, Exit, run};
use secondbrain::style;

/// Stack for the command thread. Building the full clap command tree (start menus,
/// `sb commands`) needs more than the 1 MiB main-thread stack Windows gives a debug build.
const STACK_SIZE: usize = 16 * 1024 * 1024;

fn main() {
    let worker = std::thread::Builder::new()
        .name("sb".into())
        .stack_size(STACK_SIZE)
        .spawn(real_main);
    let code = match worker {
        Ok(handle) => handle.join().unwrap_or(101),
        Err(_) => real_main(),
    };
    std::process::exit(code);
}

/// Parses the command line like `Cli::parse`, with clap's help and errors following
/// `SB_COLOR` as sb's own output does.
fn parse_cli() -> Cli {
    let mut command = Cli::command();
    if let Some(choice) = style::clap_color() {
        command = command.color(choice);
    }
    let mut matches = command.get_matches_mut();
    Cli::from_arg_matches_mut(&mut matches).unwrap_or_else(|e| e.format(&mut command).exit())
}

fn real_main() -> i32 {
    let cli = parse_cli();
    let cwd = std::env::current_dir().unwrap_or_else(|_| ".".into());
    match run(cli, &cwd) {
        Ok(out) => {
            print_out(&out);
            0
        }
        Err(e) => match e.downcast_ref::<Exit>() {
            Some(exit) => {
                print_out(&exit.text);
                exit.code
            }
            None => {
                let text = format!("sb: {e:#}");
                if style::enabled(true) {
                    eprintln!("{}", style::error(&text));
                } else {
                    eprintln!("{text}");
                }
                1
            }
        },
    }
}

fn print_out(out: &str) {
    let painted;
    let out = if !out.is_empty() && style::enabled(false) {
        painted = style::paint(out);
        painted.as_str()
    } else {
        out
    };
    if out.is_empty() {
        return;
    }
    // A reader that stops early (`sb commands | head`) closes the pipe: stop quietly instead
    // of panicking.
    use std::io::Write;
    let mut stdout = std::io::stdout().lock();
    let newline = if out.ends_with('\n') { "" } else { "\n" };
    let _ = stdout
        .write_all(out.as_bytes())
        .and_then(|()| stdout.write_all(newline.as_bytes()))
        .and_then(|()| stdout.flush());
}
