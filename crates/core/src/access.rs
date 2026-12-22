//! What an agent may do with the user's files and shell.

use crate::files::invalid;
use serde::{Deserialize, Serialize};
use std::path::{Component, Path, PathBuf};
use std::{fs, io};

const MOST_LINES: usize = 2000;
const MOST_BYTES: usize = 100_000;

/// `[access]` in `profile.toml`. By default an agent can't touch anything.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Access {
    /// Folders they can use. Relative paths start in the first one.
    pub folders: Vec<PathBuf>,
    /// Whether they can run commands. A command can reach everything the user can.
    pub shell: bool,
    /// Whether to ask the user before each change or command.
    pub ask: bool,
}

impl Default for Access {
    fn default() -> Self {
        Access { folders: vec![], shell: false, ask: true }
    }
}

impl Access {
    pub fn any(&self) -> bool {
        self.shell || !self.folders.is_empty()
    }

    /// The real path of a file the agent named. An error if it's outside their folders,
    /// even through a link.
    fn find(&self, path: &str) -> io::Result<PathBuf> {
        let Some(first) = self.folders.first() else {
            return Err(invalid("you can't use any folders"));
        };
        let real = real_path(&first.join(path))?;
        for folder in &self.folders {
            if fs::canonicalize(folder).is_ok_and(|folder| real.starts_with(folder)) {
                return Ok(real);
            }
        }
        let folders: Vec<_> = self.folders.iter().map(|f| f.display().to_string()).collect();
        Err(invalid(format!("that's outside the folders you can use: {}", folders.join(", "))))
    }

    /// Names in a folder. Folders end with `/`.
    pub fn list(&self, path: &str) -> io::Result<Vec<String>> {
        let mut names = vec![];
        for entry in fs::read_dir(self.find(path)?)? {
            let entry = entry?;
            let slash = if entry.path().is_dir() { "/" } else { "" };
            names.push(format!("{}{slash}", entry.file_name().to_string_lossy()));
        }
        names.sort();
        Ok(names)
    }

    /// For reading a picture. Everything else should use [`Access::read`].
    pub fn file(&self, path: &str) -> io::Result<PathBuf> {
        self.find(path)
    }

    /// Text from a file, starting at a line. Says so if there's more.
    pub fn read(&self, path: &str, first_line: usize) -> io::Result<String> {
        let contents = fs::read(self.find(path)?)?;
        let contents =
            String::from_utf8(contents).map_err(|_| invalid("that isn't a text file"))?;
        let mut text = String::new();
        let total = contents.lines().count();
        let mut next = first_line.max(1);
        for line in contents.lines().skip(next - 1).take(MOST_LINES) {
            if text.len() + line.len() > MOST_BYTES && !text.is_empty() {
                break;
            }
            text.push_str(line);
            text.push('\n');
            next += 1;
        }
        if next <= total {
            text.push_str(&format!("(there are {total} lines; carry on from line {next})\n"));
        }
        Ok(text)
    }

    /// Checks a change and returns it, ready for [`Change::make`].
    pub fn write(&self, path: &str, contents: &str) -> io::Result<Change> {
        let path = self.find(path)?;
        let what = if path.exists() { "replace" } else { "create" };
        Ok(Change {
            summary: format!("{what} {}\n{}", path.display(), preview(contents, "+ ")),
            before: read_if_there(&path)?,
            path,
            contents: contents.into(),
        })
    }

    /// Like [`Access::write`], replacing some text that's there exactly once.
    pub fn edit(&self, path: &str, old: &str, new: &str) -> io::Result<Change> {
        let path = self.find(path)?;
        let before = fs::read_to_string(&path)?;
        match before.matches(old).count() {
            _ if old.is_empty() => Err(invalid("the old text is empty")),
            1 => Ok(Change {
                summary: format!(
                    "edit {}\n{}{}",
                    path.display(),
                    preview(old, "- "),
                    preview(new, "+ ")
                ),
                contents: before.replacen(old, new, 1),
                before: Some(before.into_bytes()),
                path,
            }),
            0 => Err(invalid("the old text isn't there")),
            count => Err(invalid(format!("the old text is there {count} times; give more of it"))),
        }
    }
}

/// A change to a file that the user may still say no to.
pub struct Change {
    /// What to show the user.
    pub summary: String,
    path: PathBuf,
    before: Option<Vec<u8>>,
    contents: String,
}

impl Change {
    /// Refuses if the file changed while the user was deciding.
    pub fn make(self) -> io::Result<()> {
        if read_if_there(&self.path)? != self.before {
            return Err(invalid("the file changed in the meantime; read it again"));
        }
        if let Some(folder) = self.path.parent() {
            fs::create_dir_all(folder)?;
        }
        fs::write(&self.path, self.contents)
    }
}

fn read_if_there(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(contents) => Ok(Some(contents)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn preview(text: &str, mark: &str) -> String {
    const SHOWN: usize = 30;
    let mut shown: String =
        text.lines().take(SHOWN).map(|line| format!("{mark}{line}\n")).collect();
    let more = text.lines().count().saturating_sub(SHOWN);
    if more > 0 {
        shown.push_str(&format!("  ({more} more lines)\n"));
    }
    shown
}

/// Follows every link. The end of the path doesn't have to exist yet.
fn real_path(path: &Path) -> io::Result<PathBuf> {
    // A link to something missing would otherwise look like a new file.
    if path.symlink_metadata().is_ok() {
        return fs::canonicalize(path);
    }
    let (Some(parent), Some(Component::Normal(name))) =
        (path.parent(), path.components().next_back())
    else {
        return Err(invalid("that path doesn't work"));
    };
    Ok(real_path(parent)?.join(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn access(folder: &Path) -> Access {
        fs::create_dir(folder.join("mine")).unwrap();
        fs::write(folder.join("private.txt"), "secret").unwrap();
        Access { folders: vec![folder.join("mine")], ..Access::default() }
    }

    #[test]
    fn stays_in_its_folders() {
        let folder = tempfile::tempdir().unwrap();
        let access = access(folder.path());
        let private = folder.path().join("private.txt");
        for path in ["../private.txt", private.to_str().unwrap(), "new/../../private.txt", "/"] {
            assert!(access.read(path, 1).is_err(), "{path}");
            assert!(access.write(path, "x").is_err(), "{path}");
        }
        assert!(access.write("../new.txt", "x").is_err());
        assert!(access.list("..").is_err());
        assert!(Access::default().read("x", 1).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn links_dont_lead_out() {
        use std::os::unix::fs::symlink;
        let folder = tempfile::tempdir().unwrap();
        let access = access(folder.path());
        let mine = folder.path().join("mine");
        symlink(folder.path(), mine.join("out")).unwrap();
        symlink(folder.path().join("missing.txt"), mine.join("dangling")).unwrap();
        assert!(access.read("out/private.txt", 1).is_err());
        assert!(access.write("out/new.txt", "x").is_err());
        assert!(access.write("dangling", "x").is_err());
        assert!(!folder.path().join("missing.txt").exists());
    }

    #[test]
    fn writes_edits_and_reads() {
        let folder = tempfile::tempdir().unwrap();
        let access = access(folder.path());
        access.write("garden/bees.txt", "one\ntwo\n").unwrap().make().unwrap();
        assert_eq!(access.list("garden").unwrap(), ["bees.txt"]);
        let change = access.edit("garden/bees.txt", "two", "three").unwrap();
        assert!(change.summary.contains("- two\n+ three\n"));
        change.make().unwrap();
        assert_eq!(access.read("garden/bees.txt", 2).unwrap(), "three\n");
        assert!(access.edit("garden/bees.txt", "e", "x").is_err(), "it's there more than once");
    }

    #[test]
    fn a_change_is_dropped_if_the_file_moved_on() {
        let folder = tempfile::tempdir().unwrap();
        let access = access(folder.path());
        let change = access.write("a.txt", "agent").unwrap();
        fs::write(folder.path().join("mine/a.txt"), "user").unwrap();
        assert!(change.make().is_err());
        assert_eq!(access.read("a.txt", 1).unwrap(), "user\n");
    }

    #[test]
    fn long_files_come_in_parts() {
        let folder = tempfile::tempdir().unwrap();
        let access = access(folder.path());
        let long: String = (1..=2500).map(|n| format!("{n}\n")).collect();
        access.write("long.txt", &long).unwrap().make().unwrap();
        assert!(access.read("long.txt", 1).unwrap().ends_with("carry on from line 2001)\n"));
        assert!(access.read("long.txt", 2001).unwrap().ends_with("2500\n"));
    }
}
