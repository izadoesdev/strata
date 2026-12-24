mod cli;
#[cfg(test)]
mod demo;
mod duplicates;
mod engine;
mod hashes;
mod index;
mod kind;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(not(target_os = "macos"))]
#[path = "linux.rs"]
mod mac;
mod saved;
mod scan;
#[cfg(test)]
mod screens;
#[cfg(test)]
mod testing;
mod text;
mod trash;

fn main() {
    if let Err(error) = mac::prepare() {
        eprintln!("strata: can’t keep cloud files from downloading: {error}");
        std::process::exit(1);
    }
    cli::run();
}
