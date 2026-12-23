use clap::{CommandFactory, FromArgMatches};
use secondbrain::cli::{Cli, Cmd, Exit, run};
use secondbrain::style;
use std::ffi::OsString;
use std::io::IsTerminal;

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
    let args: Vec<OsString> = std::env::args_os().collect();
    parse(&args).unwrap_or_else(|error| {
        let terminal = if error.use_stderr() {
            std::io::stderr().is_terminal()
        } else {
            std::io::stdout().is_terminal()
        };
        shown_error(&args, error, terminal).exit()
    })
}

fn parse(args: &[OsString]) -> Result<Cli, clap::Error> {
    let mut command = Cli::command();
    if let Some(choice) = style::clap_color() {
        command = command.color(choice);
    }
    let mut matches = command.try_get_matches_from_mut(args)?;
    Cli::from_arg_matches_mut(&mut matches).map_err(|e| e.format(&mut command))
}

/// The error to print for `args`. clap quotes an argument inside text it has already colored,
/// so for a terminal the arguments are cleaned and parsed again for the message.
fn shown_error(args: &[OsString], error: clap::Error, terminal: bool) -> clap::Error {
    let cleaned: Vec<OsString> = args
        .iter()
        .map(|arg| {
            style::shown(&arg.to_string_lossy(), terminal)
                .into_owned()
                .into()
        })
        .collect();
    if !terminal || cleaned == args {
        return error;
    }
    match parse(&cleaned) {
        Err(shown) => shown,
        // Only the raw form is refused: its plain message, cleaned. `raw` adds the prefix again.
        Ok(_) => {
            let text = error.to_string();
            let text = text.strip_prefix("error: ").unwrap_or(&text);
            clap::Error::raw(error.kind(), style::clean(text))
        }
    }
}

fn real_main() -> i32 {
    let cli = parse_cli();
    let cwd = std::env::current_dir().unwrap_or_else(|_| ".".into());
    // Read before `run` consumes the command.
    let plain = cli.cmd.as_ref().is_some_and(Cmd::machine_readable);
    let color = !plain && style::enabled(false);
    match run(cli, &cwd) {
        Ok(out) => {
            print_out(&out, color);
            0
        }
        Err(e) => match e.downcast_ref::<Exit>() {
            Some(exit) => {
                print_out(&exit.text, color);
                exit.code
            }
            None => {
                let text = format!("sb: {e:#}");
                let terminal = std::io::stderr().is_terminal();
                let color = style::enabled(true);
                eprintln!("{}", style::finish(&text, terminal, color, style::error));
                1
            }
        },
    }
}

fn print_out(out: &str, color: bool) {
    if out.is_empty() {
        return;
    }
    let terminal = std::io::stdout().is_terminal();
    let out = style::finish(out, terminal, color, style::paint);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_argument_error_shows_control_characters_on_a_terminal_only() {
        let message = |args: &[&str], terminal: bool| {
            let args: Vec<OsString> = args.iter().map(OsString::from).collect();
            let error = parse(&args).err().expect("refused");
            shown_error(&args, error, terminal)
                .render()
                .ansi()
                .to_string()
        };
        let args = ["sb", "task", "show", "\x07\u{9b}2J"];
        let text = message(&args, true);
        assert!(text.contains("\\x07\\u{9b}2J"), "{text:?}");
        assert!(!text.contains(['\x07', '\u{9b}']), "{text:?}");
        assert!(message(&args, false).contains("\x07\u{9b}2J"));
        // An error whose cleaned arguments would be accepted keeps one prefix.
        let error = clap::Error::raw(clap::error::ErrorKind::InvalidUtf8, "bad text");
        let args = ["sb", "task", "add", "a\x07"].map(OsString::from);
        let text = shown_error(&args, error, true).to_string();
        assert_eq!(text.trim_end(), "error: bad text");
        // Without such characters nothing changes.
        let plain = ["sb", "--no-such-flag"];
        assert_eq!(message(&plain, true), message(&plain, false));
    }
}
