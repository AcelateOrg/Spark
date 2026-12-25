//! Stable archive ordering, timestamps and permissions for game exports.

use std::fs::{File, Metadata};
use std::io::{self, BufWriter};
use std::path::{Path, PathBuf};

struct Entry {
    path: PathBuf,
    metadata: Metadata,
}

fn collect(root: &Path, path: &Path, entries: &mut Vec<Entry>) -> io::Result<()> {
    let full = root.join(path);
    let metadata = full.symlink_metadata()?;
    let directory = metadata.is_dir();
    if !directory && !metadata.is_file() {
        return Err(io::Error::other(format!("unexpected archive entry '{}'", path.display())));
    }
    entries.push(Entry { path: path.to_owned(), metadata });
    if directory {
        for item in full.read_dir()? {
            collect(root, &path.join(item?.file_name()), entries)?;
        }
    }
    Ok(())
}

impl Entry {
    /// `program` runs on the player's system, also when the system that packs it has no such right.
    fn mode(&self, program: &Path) -> u32 {
        #[cfg(unix)]
        let executable = {
            use std::os::unix::fs::PermissionsExt;
            self.metadata.permissions().mode() & 0o111 != 0
        };
        #[cfg(not(unix))]
        let executable = self.path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("exe"));
        if self.metadata.is_dir() || executable || self.path == program { 0o755 } else { 0o644 }
    }
}

pub fn write(root: &Path, output: &str, names: &[&str], program: &Path) -> Result<(), String> {
    let mut entries = Vec::new();
    for name in names {
        collect(root, Path::new(name), &mut entries).map_err(|e| format!("cannot collect '{name}': {e}"))?;
    }
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    let file = File::create(root.join(output)).map_err(|e| e.to_string())?;
    let writer = BufWriter::new(file);
    if output.ends_with(".tar.gz") { write_tar(root, writer, entries, program) } else { write_zip(root, writer, entries, program) }
}

fn write_zip<W: io::Write + io::Seek>(root: &Path, writer: W, entries: Vec<Entry>, program: &Path) -> Result<(), String> {
    let mut archive = zip::ZipWriter::new(writer);
    let result = (|| -> Result<(), zip::result::ZipError> {
        for entry in entries {
            let name = entry.path.to_str().ok_or_else(|| io::Error::other("ZIP requires UTF-8 filenames"))?.replace('\\', "/");
            // An archive packed on Windows says so by default, and unpackers then ignore the rights in it: the program
            // of a macOS app would not start.
            let options = zip::write::SimpleFileOptions::default()
                .last_modified_time(zip::DateTime::default())
                .system(zip::System::Unix)
                .unix_permissions(entry.mode(program));
            if entry.metadata.is_dir() {
                archive.add_directory(name, options)?;
            } else {
                archive.start_file(
                    name,
                    options.compression_method(zip::CompressionMethod::Deflated).large_file(entry.metadata.len() >= u32::MAX as u64),
                )?;
                io::copy(&mut File::open(root.join(&entry.path))?, &mut archive)?;
            }
        }
        let mut writer = archive.finish()?;
        writer.flush()?;
        Ok(())
    })();
    result.map_err(|e| e.to_string())
}

fn write_tar<W: io::Write>(root: &Path, writer: W, entries: Vec<Entry>, program: &Path) -> Result<(), String> {
    let gzip = flate2::GzBuilder::new().mtime(0).operating_system(255).write(writer, flate2::Compression::default());
    let mut archive = tar::Builder::new(gzip);
    let result = (|| -> io::Result<()> {
        for entry in entries {
            let mut header = tar::Header::new_gnu();
            header.set_mode(entry.mode(program));
            header.set_uid(0);
            header.set_gid(0);
            header.set_mtime(946684800);
            if entry.metadata.is_dir() {
                header.set_entry_type(tar::EntryType::Directory);
                header.set_size(0);
                archive.append_data(&mut header, &entry.path, io::empty())?;
            } else {
                header.set_entry_type(tar::EntryType::Regular);
                header.set_size(entry.metadata.len());
                archive.append_data(&mut header, &entry.path, File::open(root.join(&entry.path))?)?;
            }
        }
        let mut writer = archive.into_inner()?.finish()?;
        writer.flush()?;
        Ok(())
    })();
    result.map_err(|e| e.to_string())
}
