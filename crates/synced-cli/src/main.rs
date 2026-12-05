//! Dispatch local history and history-aware Drive commands.
//! Reece Kalmar
//! Last modified: December 4 2026

use anyhow::Result;
use clap::{Parser, Subcommand};
use std::path::PathBuf;
mod history;
mod ops;
mod store;
use store::Repo;

/// Select the exact tracked folder and operation.
#[derive(Parser)]
#[command(name = "synced", version)]
struct Cli {
    /// Root directory; defaults to the current folder.
    #[arg(long, global = true, default_value = ".")]
    root: PathBuf,
    /// Operation to perform.
    #[command(subcommand)]
    command: Action,
}
/// Operate on offline history.
#[derive(Subcommand)]
enum Action {
    /// Reconcile with Drive, recording changed trees before and after each applied pass.
    Drive(synced_drive::DriveArgs),
    /// Initialize private history outside the working directory.
    Init,
    /// List changes since the latest commit.
    Status,
    /// Record all current regular files and directories.
    Commit {
        /// Describe this snapshot.
        #[arg(short, long)]
        message: String,
    },
    /// Print commits newest first.
    Log,
    /// Restore a regular file as a new commit; refuse dirty destinations.
    Restore {
        /// Full source commit ID.
        commit: String,
        /// Root-relative filename after `--`.
        #[arg(last = true)]
        path: PathBuf,
    },
    /// Compare HEAD to disk or compare two named commits.
    Diff {
        /// Base commit ID (defaults to HEAD).
        from: Option<String>,
        /// Target commit ID (defaults to working files).
        to: Option<String>,
    },
}
/// Run the requested operation.
fn main() -> Result<()> {
    let cli = Cli::parse();
    if let Action::Drive(drive) = cli.command {
        return synced_drive::run(
            &cli.root,
            drive,
            |pinned| {
                use std::os::unix::fs::MetadataExt;
                let repo = Repo::open(&cli.root, false)?;
                let history_root = repo.root.0.metadata()?;
                let drive_root = pinned.metadata()?;
                anyhow::ensure!(
                    (history_root.dev(), history_root.ino())
                        == (drive_root.dev(), drive_root.ino()),
                    "root changed before history snapshot"
                );
                repo.checkpoint("pre-sync", "before Drive reconciliation")?;
                Ok(repo)
            },
            |repo, complete| {
                repo.checkpoint(
                    "post-sync",
                    if complete {
                        "after Drive reconciliation"
                    } else {
                        "after partial Drive reconciliation"
                    },
                )
            },
        );
    }
    let repo = Repo::open(&cli.root, matches!(cli.command, Action::Init))?;
    match cli.command {
        Action::Drive(_) => unreachable!(),
        Action::Init => println!("initialized"),
        Action::Status => {
            let old = repo.index(repo.head()?.as_deref())?;
            let (_, new) = repo.scan(false)?;
            let diff = history::changes(&old, &new);
            if diff.is_empty() {
                println!("clean")
            }
            for (p, c) in diff {
                println!("{c} {}", p.display())
            }
        }
        Action::Commit { message } => {
            let (tree, _) = repo.scan(true)?;
            println!("{}", repo.publish(tree, message, "local")?)
        }
        Action::Restore { commit, path } => println!("{}", ops::restore(&repo, &commit, &path)?),
        Action::Log => repo.log()?,
        Action::Diff { from, to } => ops::diff(&repo, from, to)?,
    }
    Ok(())
}
