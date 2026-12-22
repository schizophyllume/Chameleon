//! Skills: folders with a `SKILL.md`, in the format Claude Code and others use. An agent sees
//! what each is for, and reads it when they need it.

use crate::files::{self, invalid};
use serde::Serialize;
use std::path::PathBuf;
use std::{fs, io, path::Path};

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Skill {
    pub id: String,
    pub about: String,
    pub folder: PathBuf,
}

impl Skill {
    pub fn load(folder: PathBuf) -> io::Result<Skill> {
        let path = folder.join("SKILL.md");
        let text = fs::read_to_string(&path)
            .map_err(|error| invalid(format!("{}: {error}", path.display())))?;
        let id = folder.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let about = description(&text)
            .ok_or_else(|| invalid(format!("{}: it has no description", path.display())))?;
        Ok(Skill { id, about, folder })
    }

    /// Every skill in a folder. Anything else in it is ignored.
    pub fn all(folder: &Path) -> io::Result<Vec<Skill>> {
        let folders = files::list(folder)?.into_iter().map(|name| folder.join(name));
        folders.filter(|folder| folder.join("SKILL.md").is_file()).map(Skill::load).collect()
    }

    /// `SKILL.md`, or another file that comes with it.
    pub fn read(&self, file: Option<&str>) -> io::Result<String> {
        let path = fs::canonicalize(self.folder.join(file.unwrap_or("SKILL.md")))?;
        if !path.starts_with(fs::canonicalize(&self.folder)?) {
            return Err(invalid("that's not part of the skill"));
        }
        fs::read_to_string(path)
    }
}

/// `description` from the lines between `---`, which can carry on over more, indented, lines.
fn description(text: &str) -> Option<String> {
    let mut lines = text.lines().skip_while(|line| line.trim().is_empty());
    if lines.next()?.trim() != "---" {
        return None;
    }
    let mut head = lines.take_while(|line| line.trim() != "---");
    let first = head.find_map(|line| line.strip_prefix("description:"))?.trim().to_owned();
    let marks = [">", "|", ">-", "|-"];
    let first = if marks.contains(&first.as_str()) { String::new() } else { first };
    let rest = head.take_while(|line| line.starts_with([' ', '\t'])).map(str::trim);
    let words: Vec<_> =
        [first.as_str()].into_iter().chain(rest).filter(|l| !l.is_empty()).collect();
    let words = words.join(" ");
    let bare = |mark: char| words.strip_prefix(mark)?.strip_suffix(mark);
    Some(bare('"').or_else(|| bare('\'')).unwrap_or(&words).to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_descriptions() {
        let said = |text: &str| description(&format!("---\nname: a\n{text}\n---\nhi"));
        assert_eq!(said("description: Fix pots").as_deref(), Some("Fix pots"));
        assert_eq!(said("description: \"Fix: pots\"").as_deref(), Some("Fix: pots"));
        assert_eq!(said("description: >-\n  Fix\n  pots\nother: x").as_deref(), Some("Fix pots"));
        assert_eq!(description("description: no"), None);
    }

    #[test]
    fn only_reads_its_own_files() {
        let folder = tempfile::tempdir().unwrap();
        let pots = folder.path().join("pots");
        fs::create_dir(&pots).unwrap();
        fs::write(folder.path().join("secret"), "no").unwrap();
        fs::write(pots.join("SKILL.md"), "---\ndescription: a\n---\n").unwrap();
        fs::write(pots.join("glaze.md"), "blue").unwrap();
        let skill = &Skill::all(folder.path()).unwrap()[0];
        assert_eq!(skill.read(Some("glaze.md")).unwrap(), "blue");
        assert!(skill.read(None).is_ok() && skill.read(Some("../secret")).is_err());
    }
}
