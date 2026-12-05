//! Run the standalone Drive adapter without offline history.
//! Reece Kalmar
//! Last modified: December 4 2026
use clap::Parser;
use std::path::PathBuf;

/// Select the working tree and Drive operation.
#[derive(Parser)]
#[command(version, about)]
struct Cli {
    /// Existing local directory to reconcile.
    #[arg(long, default_value = ".")]
    root: PathBuf,
    /// Drive options shared with the integrated CLI.
    #[command(flatten)]
    drive: synced_drive::DriveArgs,
}
/// Report failures and return a nonzero exit status.
fn main() {
    let cli = Cli::parse();
    if let Err(error) = synced_drive::run(&cli.root, cli.drive, |_| Ok(()), |_, _| Ok(())) {
        eprintln!("{error:#}");
        std::process::exit(1);
    }
}
