mod advice;
mod app;
mod blocks;
mod busy;
mod cli;
mod commands;
#[cfg(test)]
mod demo;
mod duplicates;
mod engine;
mod field;
mod git;
mod hashes;
mod history;
mod index;
mod journal;
mod kind;
mod known;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(not(target_os = "macos"))]
#[path = "linux.rs"]
mod mac;
mod memory;
mod report;
mod saved;
mod scan;
#[cfg(test)]
mod screens;
#[cfg(test)]
mod testing;
mod text;
mod trash;
mod ui;
mod views;
mod weigh;
mod window;

#[global_allocator]
static BLOCKS: blocks::Blocks = blocks::Blocks;

fn main() {
    if let Err(error) = mac::prepare() {
        eprintln!("strata: can’t keep cloud files from downloading: {error}");
        std::process::exit(1);
    }
    if let Some(paths) = cli::run() {
        window::open(paths);
    }
}
