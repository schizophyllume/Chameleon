//! What an agent may do with the user's files and shell.

use crate::files::invalid;
use serde::{Deserialize, Serialize};
use std::path::{Component, Path, PathBuf};
use std::{fs, io};

const MOST_LINES: usize = 2000;
const MOST_BYTES: usize = 100_000;
pub const IMAGE: &str = "docker.io/library/debian:stable";

/// What holds an agent to their folders.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Reach {
    /// Their commands run in a Podman or Docker container with only their folders in it.
    Container,
    /// Nothing: they can use whatever the user can.
    Everything,
    /// The file tools check, but a command can go anywhere. They're only told not to.
    #[default]
    Trust,
}

/// When to ask the user before a change or command.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Ask {
    Never,
    /// A model reads each one first, and the user is asked if it isn't sure it's safe.
    Risky,
    Always,
}

impl<'de> Deserialize<'de> for Ask {
    fn deserialize<D: serde::Deserializer<'de>>(from: D) -> Result<Ask, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Written {
            /// How it was before there was a middle.
            Old(bool),
            Named(String),
        }
        match Written::deserialize(from)? {
            Written::Old(false) => Ok(Ask::Never),
            Written::Old(true) => Ok(Ask::Always),
            Written::Named(name) => match name.as_str() {
                "never" => Ok(Ask::Never),
                "risky" => Ok(Ask::Risky),
                "always" => Ok(Ask::Always),
                _ => Err(serde::de::Error::custom("`ask` can be never, risky or always")),
            },
        }
    }
}

/// `[access]` in `profile.toml`. Anything left out of the file isn't allowed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Access {
    pub reach: Reach,
    /// What the container is made from. None is [`IMAGE`].
    pub image: Option<String>,
    /// The user's folders that they can use.
    pub folders: Vec<PathBuf>,
    /// A folder of their own, which they can always use. It's where relative paths and commands
    /// start. Helpers don't have one.
    #[serde(skip)]
    pub own: Option<PathBuf>,
    /// Whether they can run commands.
    pub shell: bool,
    /// Whether they can start and steer sessions in the user's projects. Those answer to the
    /// project's own permissions, and run outside any container.
    pub projects: bool,
    pub ask: Ask,
}

impl Default for Access {
    fn default() -> Self {
        Access {
            reach: Reach::Trust,
            image: None,
            folders: vec![],
            own: None,
            shell: false,
            projects: false,
            ask: Ask::Always,
        }
    }
}

impl Access {
    pub fn any(&self) -> bool {
        self.shell || self.files()
    }

    /// Whether they have the file tools.
    pub fn files(&self) -> bool {
        self.reach == Reach::Everything || self.all().next().is_some()
    }

    /// Their own folder, then the user's.
    pub fn all(&self) -> impl Iterator<Item = &PathBuf> {
        self.own.iter().chain(&self.folders)
    }

    /// Whether something is in their own folder, where they can do what they like.
    pub fn is_own(&self, path: &Path) -> bool {
        let own = self.own.as_ref().and_then(|own| fs::canonicalize(own).ok());
        own.is_some_and(|own| path.starts_with(own))
    }

    pub fn image(&self) -> &str {
        self.image.as_deref().unwrap_or(IMAGE)
    }

    /// Where relative paths and commands start.
    pub fn start(&self) -> Option<PathBuf> {
        self.all().next().cloned().or_else(std::env::home_dir)
    }

    /// The real path of a file the agent named. An error if it's outside their folders,
    /// even through a link.
    fn find(&self, path: &str) -> io::Result<PathBuf> {
        if self.reach == Reach::Everything {
            let start = self.start().ok_or_else(|| invalid("can't find the home folder"))?;
            return real_path(&start.join(path));
        }
        let Some(first) = self.all().next() else {
            return Err(invalid("you can't use any folders"));
        };
        let real = real_path(&first.join(path))?;
        for folder in self.all() {
            if fs::canonicalize(folder).is_ok_and(|folder| real.starts_with(folder)) {
                return Ok(real);
            }
        }
        let folders: Vec<_> = self.all().map(|f| f.display().to_string()).collect();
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
            whole: format!("{what} {}\n{contents}", path.display()),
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
                whole: format!("edit {}\nfrom:\n{old}\nto:\n{new}", path.display()),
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
    /// The same, however long it is.
    pub whole: String,
    path: PathBuf,
    before: Option<Vec<u8>>,
    contents: String,
}

impl Change {
    /// The real path of what changes.
    pub fn path(&self) -> &Path {
        &self.path
    }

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
    fn reaches_everything_only_when_allowed() {
        let folder = tempfile::tempdir().unwrap();
        fs::write(folder.path().join("other.txt"), "hi\n").unwrap();
        let other = folder.path().join("other.txt").display().to_string();
        let mut access = access(folder.path());
        for reach in [Reach::Container, Reach::Trust] {
            access.reach = reach;
            assert!(access.read(&other, 1).is_err());
        }
        access.reach = Reach::Everything;
        assert_eq!(access.read(&other, 1).unwrap(), "hi\n");
        assert_eq!(access.read("../other.txt", 1).unwrap(), "hi\n");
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

    #[test]
    fn their_own_folder_comes_first() {
        let folder = tempfile::tempdir().unwrap();
        let own = folder.path().join("own");
        fs::create_dir(&own).unwrap();
        let access = Access { own: Some(own.clone()), ..access(folder.path()) };
        let is_own = |path: &str| access.is_own(access.write(path, "x").unwrap().path());
        assert!(is_own("art/frog.svg"));
        assert!(!is_own(folder.path().join("mine/a.txt").to_str().unwrap()));
        assert!(access.write("../private.txt", "x").is_err());
        assert_eq!(access.start(), Some(own));
        assert!(Access { folders: vec![], ..access }.files());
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
