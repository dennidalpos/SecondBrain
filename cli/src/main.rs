use clap::Parser;
use secondbrain::cli::{Cli, Exit, run};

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

fn real_main() -> i32 {
    let cli = Cli::parse();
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
                eprintln!("sb: {e:#}");
                1
            }
        },
    }
}

fn print_out(out: &str) {
    if !out.is_empty() {
        print!("{out}");
        if !out.ends_with('\n') {
            println!();
        }
    }
}
