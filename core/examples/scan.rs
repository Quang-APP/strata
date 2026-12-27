//! Prints what a scan of $HOME finds. Read-only.
use std::{sync::atomic::Ordering::Relaxed, time::Instant};

use strata_core::scan::{self, Env, Layer, Progress};

fn main() {
    let env = Env::detect().expect("HOME is not set");
    let progress = Progress::default();
    let started = Instant::now();
    let report = scan::scan(&env, &progress);
    println!(
        "{} files in {:.2?}, {:.1} GB in {}, {} folders unreadable",
        progress.files.load(Relaxed),
        started.elapsed(),
        report.home_bytes as f64 / 1e9,
        env.home.display(),
        report.unreadable,
    );
    for layer in Layer::ALL {
        for item in report.items.iter().filter(|item| item.layer == layer) {
            println!(
                "{} {:<14} {:>9.1} MB  {}  [{}]",
                if item.selected { "x" } else { " " },
                layer.title(),
                item.size as f64 / 1e6,
                item.path.display(),
                item.note,
            );
        }
    }
}
