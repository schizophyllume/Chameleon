//! Copying an agent's own files in from another app.

use crate::files::invalid;
use std::path::{Path, PathBuf};
use std::{fs, io};

/// Everything in a file or folder that can come along.
#[derive(Debug, Default)]
pub struct Files {
    /// Where each one goes, starting with the name of what's copied, and where it is now.
    pub all: Vec<(PathBuf, PathBuf)>,
    pub size: u64,
    /// The ones that usually hold keys, which stay.
    pub closed: Vec<PathBuf>,
}

impl Files {
    /// `is_open` says whether something can be opened. Links aren't followed, because they could
    /// lead anywhere.
    pub fn find(from: &Path, is_open: impl Fn(&Path) -> bool) -> io::Result<Files> {
        let name = from.file_name().ok_or_else(|| invalid("give a file or folder with a name"))?;
        let mut found = Files::default();
        let mut left = vec![(PathBuf::from(name), from.to_owned())];
        while let Some((to, path)) = left.pop() {
            let about = path.symlink_metadata()?;
            if !is_open(&path) {
                found.closed.push(to);
            } else if about.is_dir() {
                for entry in fs::read_dir(&path)? {
                    let entry = entry?;
                    left.push((to.join(entry.file_name()), entry.path()));
                }
            } else if about.is_file() {
                found.size += about.len();
                found.all.push((to, path));
            }
        }
        found.all.sort();
        found.closed.sort();
        Ok(found)
    }

    pub fn say_size(&self) -> String {
        let size = self.size as f64;
        match self.size {
            0..1_000_000 => format!("{:.0} KB", (size / 1e3).ceil()),
            1_000_000..1_000_000_000 => format!("{:.0} MB", size / 1e6),
            _ => format!("{:.1} GB", size / 1e9),
        }
    }

    /// Copies them into a folder. Returns how many are new, and the ones it left because there's
    /// something else with that name.
    pub fn copy(&self, into: &Path) -> io::Result<(usize, Vec<PathBuf>)> {
        let (mut new, mut taken) = (0, vec![]);
        for (to, from) in &self.all {
            let target = into.join(to);
            let changed = fs::metadata(from)?.modified()?;
            if let Ok(there) = target.symlink_metadata() {
                let is_same = there.len() == fs::metadata(from)?.len()
                    && there.modified().is_ok_and(|when| when == changed);
                if !is_same {
                    taken.push(to.clone());
                }
                continue;
            }
            fs::create_dir_all(target.parent().unwrap_or(into))?;
            // Under another name first, so half a file never looks whole.
            let part = target.with_file_name(".being-copied");
            let copied = fs::copy(from, &part).and_then(|_| {
                // When it was made can matter to them.
                fs::File::options().write(true).open(&part)?.set_modified(changed)?;
                fs::rename(&part, &target)
            });
            if let Err(error) = copied {
                let _ = fs::remove_file(&part);
                let what = format!("{}: {error}. {new} are in", from.display());
                return Err(io::Error::new(error.kind(), what));
            }
            new += 1;
        }
        Ok((new, taken))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_everything_but_keys() {
        let folder = tempfile::tempdir().unwrap();
        let art = folder.path().join("art");
        fs::create_dir_all(art.join("snails")).unwrap();
        fs::write(art.join("snails/one.png"), [0, 159, 146]).unwrap();
        fs::write(art.join("frog.svg"), "<svg/>").unwrap();
        fs::write(art.join(".env"), "KEY=x").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("/etc", art.join("out")).unwrap();
        let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        fs::File::options()
            .write(true)
            .open(art.join("frog.svg"))
            .unwrap()
            .set_modified(old)
            .unwrap();
        let find = || Files::find(&art, |path| !path.ends_with(".env")).unwrap();
        let found = find();
        assert_eq!((found.all.len(), found.size), (2, 9));
        assert_eq!(found.closed, [Path::new("art/.env")]);
        let into = folder.path().join("workspace");
        assert_eq!(found.copy(&into).unwrap(), (2, vec![]));
        assert_eq!(fs::read(into.join("art/snails/one.png")).unwrap(), [0, 159, 146]);
        assert_eq!(fs::metadata(into.join("art/frog.svg")).unwrap().modified().unwrap(), old);
        assert!(!into.join("art/.env").exists() && !into.join("art/out").exists());
        // Again, after they changed one of theirs.
        fs::write(into.join("art/frog.svg"), "theirs now").unwrap();
        assert_eq!(find().copy(&into).unwrap(), (0, vec!["art/frog.svg".into()]));
        assert_eq!(fs::read_to_string(into.join("art/frog.svg")).unwrap(), "theirs now");
        // One file, by itself.
        let one = Files::find(&art.join("frog.svg"), |_| true).unwrap();
        assert_eq!(one.all[0].0, Path::new("frog.svg"));
    }
}
