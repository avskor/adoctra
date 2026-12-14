//! Run with an optional directory or file to time a local read-only scan.
fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let path = std::env::args_os()
        .nth(1)
        .map(std::path::PathBuf::from)
        .unwrap_or(std::env::current_dir()?)
        .canonicalize()?;
    let dir = if path.is_file() {
        path.parent().unwrap()
    } else {
        &path
    };
    let start = std::time::Instant::now();
    let snapshot = adoctra_git::snapshot(dir)?;
    println!(
        "{}  {}  {} paths  {:?}",
        snapshot.branch,
        snapshot.root.display(),
        snapshot.files.len(),
        start.elapsed()
    );
    if path.is_file() {
        for base in [adoctra_git::Base::Head, adoctra_git::Base::Index] {
            let bytes = adoctra_git::contents(&path, base)?;
            println!("{base:?}  {:?} bytes", bytes.map(|v| v.len()));
        }
    }
    Ok(())
}
