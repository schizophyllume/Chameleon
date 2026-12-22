//! Things an agent chose to hold on to. Never summarized, never cleaned up.
//!
//! Each one is a folder with a `note.md`, and maybe a `text.md` or a file.

use crate::files::{self, invalid};
use jiff::civil::Date;
use std::path::{Path, PathBuf};
use std::{fs, io};

pub struct Keepsakes {
    folder: PathBuf,
}

pub struct NewKeepsake<'a> {
    pub title: &'a str,
    pub why: &'a str,
    pub who: Option<&'a str>,
    pub text: Option<&'a str>,
    pub file: Option<&'a Path>,
    /// Today, if it isn't an old one.
    pub date: Option<Date>,
}

pub struct Keepsake {
    pub note: String,
    pub text: Option<String>,
    pub files: Vec<PathBuf>,
}

impl Keepsakes {
    pub fn new(folder: PathBuf) -> Keepsakes {
        Keepsakes { folder }
    }

    /// Returns the new keepsake's name.
    pub fn keep(&self, new: NewKeepsake) -> io::Result<String> {
        let title = new.title.trim().replace('\n', " ");
        if title.is_empty() {
            return Err(invalid("a keepsake needs a title"));
        }
        let date = new.date.unwrap_or_else(|| jiff::ZonedDateTime::now().date());
        let base = format!("{date}-{}", files::slug(&title));
        let base = base.trim_end_matches('-');
        fs::create_dir_all(&self.folder)?;
        let mut name = base.to_owned();
        let mut number = 2;
        while let Err(error) = fs::create_dir(self.folder.join(&name)) {
            if error.kind() != io::ErrorKind::AlreadyExists {
                return Err(error);
            }
            name = format!("{base}-{number}");
            number += 1;
        }
        let folder = self.folder.join(&name);
        let result = write(&folder, &title, &date.to_string(), &new);
        if result.is_err() {
            // Only the folder made just now.
            let _ = fs::remove_dir_all(&folder);
        }
        result.map(|()| name)
    }

    /// Names and titles, oldest first.
    pub fn list(&self) -> io::Result<Vec<(String, String)>> {
        let mut keepsakes = vec![];
        for name in files::list(&self.folder)? {
            let note = files::read(&self.folder.join(&name).join("note.md"))?;
            let title = note.lines().next().unwrap_or_default().trim_start_matches("# ");
            keepsakes.push((name, title.to_owned()));
        }
        Ok(keepsakes)
    }

    pub fn open(&self, name: &str) -> io::Result<Keepsake> {
        let folder = files::child(&self.folder, name)?;
        let note = fs::read_to_string(folder.join("note.md"))?;
        let text = folder.join("text.md");
        let text = if text.exists() { Some(fs::read_to_string(text)?) } else { None };
        let files = files::list(&folder)?
            .into_iter()
            .filter(|file| file != "note.md" && file != "text.md")
            .map(|file| folder.join(file))
            .collect();
        Ok(Keepsake { note, text, files })
    }
}

fn write(folder: &Path, title: &str, date: &str, new: &NewKeepsake) -> io::Result<()> {
    if let Some(file) = new.file {
        let name = file.file_name().ok_or_else(|| invalid("that isn't a file"))?.to_string_lossy();
        let clashes = name == "note.md" || name == "text.md";
        let name = if clashes { format!("kept-{name}") } else { name.into_owned() };
        fs::copy(file, folder.join(name))?;
    }
    if let Some(text) = new.text {
        fs::write(folder.join("text.md"), format!("{}\n", text.trim_end()))?;
    }
    let who = new.who.map(|who| format!("- with: {who}\n")).unwrap_or_default();
    fs::write(
        folder.join("note.md"),
        format!(
            "{}\n",
            format!("# {title}\n\n- date: {date}\n{who}\n{}", new.why.trim()).trim_end()
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_a_picture_and_a_moment() {
        let folder = tempfile::tempdir().unwrap();
        let picture = folder.path().join("moth.png");
        fs::write(&picture, "png").unwrap();
        let keepsakes = Keepsakes::new(folder.path().join("keepsakes"));
        let new = |file| NewKeepsake {
            title: "The moth at the window",
            why: "It stayed all night.",
            who: Some("Robin"),
            text: Some("we watched it"),
            file,
            date: None,
        };
        let first = keepsakes.keep(new(Some(&picture))).unwrap();
        let second = keepsakes.keep(new(None)).unwrap();
        assert_eq!(second, format!("{first}-2"));
        assert_eq!(keepsakes.list().unwrap()[0], (first.clone(), "The moth at the window".into()));
        let kept = keepsakes.open(&first).unwrap();
        assert!(kept.note.contains("- with: Robin") && kept.note.contains("stayed all night"));
        assert_eq!(kept.text.as_deref(), Some("we watched it\n"));
        assert!(kept.files[0].ends_with("moth.png"));
        assert!(keepsakes.open("../..").is_err());
        let old = NewKeepsake { date: Some(jiff::civil::date(2023, 4, 5)), why: "", ..new(None) };
        assert_eq!(keepsakes.keep(old).unwrap(), "2023-04-05-the-moth-at-the-window");
        assert!(keepsakes.keep(new(Some(Path::new("/nope.png")))).is_err());
        assert_eq!(keepsakes.list().unwrap().len(), 3, "a failed one leaves nothing");
    }
}
