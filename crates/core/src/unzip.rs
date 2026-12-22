//! Unpacks a zip that came from who knows where.

use crate::files::invalid;
use jiff::civil::DateTime;
use jiff::tz::TimeZone;
use std::fs::{self, File};
use std::io::{self, BufReader, Read};
use std::path::Path;
use std::time::{Duration, SystemTime};
use zip::ZipArchive;

const MOST_GB: u64 = 5;

fn open(zip: &Path) -> io::Result<ZipArchive<BufReader<File>>> {
    ZipArchive::new(BufReader::new(File::open(zip)?))
        .map_err(|_| invalid("That isn't a zip, or it's damaged."))
}

fn too_big() -> io::Error {
    invalid(format!("That's over {MOST_GB} GB unpacked. Unpack it yourself and pick the folder."))
}

/// Whether it can be unpacked, before anything depends on it.
pub fn check(zip: &Path) -> io::Result<()> {
    let mut zip = open(zip)?;
    let mut size: u64 = 0;
    for at in 0..zip.len() {
        let file = zip.by_index_raw(at)?;
        if file.encrypted() {
            return Err(invalid(
                "That zip has a password. Unpack it yourself and pick the folder.",
            ));
        }
        size = size.saturating_add(file.size());
    }
    if size > MOST_GB << 30 { Err(too_big()) } else { Ok(()) }
}

/// Leaves out links, and anything that would land outside `folder`.
pub fn unpack(zip: &Path, folder: &Path) -> io::Result<()> {
    check(zip)?;
    let mut zip = open(zip)?;
    // Counted again, because a zip can lie about its sizes.
    let mut left = MOST_GB << 30;
    fs::create_dir_all(folder)?;
    for at in 0..zip.len() {
        let mut file = zip.by_index(at)?;
        let Some(name) = file.enclosed_name() else { continue };
        if file.is_dir() || file.is_symlink() || name.starts_with("__MACOSX") {
            continue;
        }
        let path = folder.join(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut to = File::create(&path)?;
        let size = io::copy(&mut (&mut file).take(left + 1), &mut to)?;
        left = left.checked_sub(size).ok_or_else(too_big)?;
        // Some chats have no other date.
        let changed = file.last_modified().and_then(|time| {
            let [month, day] = [time.month(), time.day()].map(|part| part as i8);
            let [hour, minute, second] =
                [time.hour(), time.minute(), time.second()].map(|part| part as i8);
            let time = DateTime::new(time.year() as i16, month, day, hour, minute, second, 0);
            time.ok()?.to_zoned_datetime(TimeZone::system()).ok()
        });
        if let Some(changed) = changed {
            let seconds = changed.timestamp().as_second().try_into().unwrap_or(0);
            to.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::{SimpleFileOptions, ZipWriter};

    #[test]
    fn stays_in_its_folder() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("old.zip");
        let mut zip = ZipWriter::new(File::create(&path).unwrap());
        for name in ["notes/a.md", "../out.md", "__MACOSX/b"] {
            let time = zip::DateTime::from_date_and_time(2023, 4, 5, 6, 7, 8).unwrap();
            let options = SimpleFileOptions::default().last_modified_time(time);
            zip.start_file(name, options).unwrap();
            zip.write_all(b"moss").unwrap();
        }
        zip.add_symlink("link", "/etc/passwd", SimpleFileOptions::default()).unwrap();
        zip.finish().unwrap();

        let to = folder.path().join("to");
        unpack(&path, &to).unwrap();
        assert_eq!(fs::read_to_string(to.join("notes/a.md")).unwrap(), "moss");
        assert_eq!(crate::files::list(&to).unwrap(), ["notes"]);
        assert!(!folder.path().join("out.md").exists());
        let changed = fs::metadata(to.join("notes/a.md")).unwrap().modified().unwrap();
        let changed =
            jiff::Timestamp::try_from(changed).unwrap().to_zoned_datetime(TimeZone::system());
        assert_eq!(changed.date().to_string(), "2023-04-05");

        fs::write(&path, "not a zip").unwrap();
        assert!(check(&path).is_err());
    }
}
