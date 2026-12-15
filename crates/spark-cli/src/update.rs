//! The preview keeps `spark update [version]` for compatibility but never runs a self-update.

use crate::util::{EXIT_FAILED, EXIT_USAGE};

pub fn run(args: &[String]) -> i32 {
    let args: Vec<&String> = args.iter().filter(|arg| arg.as_str() != "--self").collect();
    if args.len() > 1 || args.first().is_some_and(|arg| arg.starts_with('-')) {
        eprintln!("usage: spark update --self [version] (self-update is disabled in this preview)");
        return EXIT_USAGE;
    }
    eprintln!("spark update: self-update is disabled in this preview. No installer was downloaded or run.");
    eprintln!(
        "Build from source or install a published archive manually after checking its SHA-256. See https://github.com/dimskoff/Spark#install"
    );
    EXIT_FAILED
}
