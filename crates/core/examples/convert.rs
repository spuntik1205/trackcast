//! Converts between pack formats: `cargo run --example convert -- <in> <out.tcast|out.zip>`

use anyhow::{Context, Result};
use std::path::PathBuf;
use trackcast_core::{Progress, legacy, pack, project::new_id};

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1).map(PathBuf::from);
    let (input, output) = args
        .next()
        .zip(args.next())
        .context("usage: convert <in> <out>")?;
    let scratch = std::env::temp_dir().join(format!("trackcast-{}", new_id()));
    let progress = Progress::default();
    let result = pack::import(&input, &scratch, &progress).and_then(|(project, _)| {
        match output.extension().is_some_and(|e| e == "zip") {
            true => legacy::export(&project, &output, &progress),
            false => pack::export(&project, &output, Default::default(), &progress),
        }
    });
    let _ = std::fs::remove_dir_all(scratch);
    result
}
