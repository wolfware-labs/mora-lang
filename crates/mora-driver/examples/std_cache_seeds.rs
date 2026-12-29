//! Writes the seed inputs of the standard library cache fuzz target into the
//! folder it is given, one file for each (`cargo run -p mora-driver --example
//! std_cache_seeds --features test-support -- <folder>`).

#[cfg(unix)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::fs;
    use std::path::PathBuf;

    use mora_driver::test_support::StdCacheSample;

    let folder: PathBuf = std::env::args_os()
        .nth(1)
        .ok_or("usage: std_cache_seeds <folder>")?
        .into();
    fs::create_dir_all(&folder)?;
    let [payload, entry] = StdCacheSample::default().fuzz_seeds()?;
    fs::write(folder.join("payload"), payload)?;
    fs::write(folder.join("entry"), entry)?;
    let constants = StdCacheSample::with_source(&StdCacheSample::constant_sources().0);
    let [payload, entry] = constants.fuzz_seeds()?;
    fs::write(folder.join("constants-payload"), payload)?;
    fs::write(folder.join("constants-entry"), entry)?;
    Ok(())
}

/// The standard library cache is unavailable on this platform.
#[cfg(not(unix))]
fn main() {}
