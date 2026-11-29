//! LinkCraft debug CLI. Talks to the core directly, without the UI.

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "linkcraft-cli", version, about = "LinkCraft debug CLI")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Print core and protocol versions.
    Info,
}

fn main() {
    let cli = Cli::parse();
    match cli.command {
        Command::Info => {
            println!("linkcraft-core {}", linkcraft_core::version());
            println!("KDE Connect protocol v{}", linkcraft_core::PROTOCOL_VERSION);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }
}
