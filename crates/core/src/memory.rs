//! What an agent remembers: `MEMORY.md`, which it always sees, and an archive it can search.

use crate::files::{self, invalid};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::{fs, io};

const MOST_RESULTS: usize = 30;

pub struct Memory {
    folder: PathBuf,
    has_archive: bool,
}

impl Memory {
    pub fn new(folder: PathBuf, has_archive: bool) -> Memory {
        Memory { folder, has_archive }
    }

    pub fn has_archive(&self) -> bool {
        self.has_archive
    }

    /// `MEMORY.md`, or a file in the archive, such as `people/bill`.
    fn path(&self, archive_file: Option<&str>) -> io::Result<PathBuf> {
        let Some(name) = archive_file else {
            return Ok(self.folder.join("MEMORY.md"));
        };
        if !self.has_archive {
            return Err(invalid("this memory has no archive"));
        }
        let name = if name.ends_with(".md") { name.into() } else { format!("{name}.md") };
        let mut path = self.folder.join("archive");
        for part in name.split('/') {
            path = files::child(&path, part)?;
            // A link could lead anywhere.
            if path.is_symlink() {
                return Err(invalid(format!("\"{part}\" is a link")));
            }
        }
        Ok(path)
    }

    pub fn read(&self, archive_file: Option<&str>) -> io::Result<String> {
        let path = self.path(archive_file)?;
        match archive_file {
            None => files::read(&path),
            Some(_) => fs::read_to_string(path),
        }
    }

    /// Adds to the end.
    pub fn add(&self, archive_file: Option<&str>, text: &str) -> io::Result<()> {
        let path = self.path(archive_file)?;
        let mut contents = files::read(&path)?;
        if !contents.is_empty() && !contents.ends_with('\n') {
            contents.push('\n');
        }
        contents.push_str(text.trim_end());
        contents.push('\n');
        fs::create_dir_all(path.parent().unwrap_or(&self.folder))?;
        files::write(&path, &contents)
    }

    /// Replaces some text that's there exactly once. An empty `new` removes it.
    pub fn revise(&self, archive_file: Option<&str>, old: &str, new: &str) -> io::Result<()> {
        let path = self.path(archive_file)?;
        let contents = files::read(&path)?;
        match contents.matches(old).count() {
            _ if old.is_empty() => Err(invalid("the old text is empty")),
            1 => files::write(&path, &contents.replacen(old, new, 1)),
            0 => Err(invalid("the old text isn't there")),
            count => Err(invalid(format!("the old text is there {count} times; give more of it"))),
        }
    }

    /// Every file, by its name.
    pub fn everything(&self) -> io::Result<BTreeMap<String, String>> {
        let mut all = BTreeMap::from([("MEMORY.md".to_owned(), self.read(None)?)]);
        if self.has_archive {
            for name in self.archive_files()? {
                let text = fs::read(self.folder.join("archive").join(&name))?;
                let text = String::from_utf8_lossy(&text).into_owned();
                all.insert(format!("archive/{name}"), text);
            }
        }
        Ok(all)
    }

    /// Copies notes into the archive as they are. Returns the names it gave them, and the ones
    /// left out because something else already has that name.
    pub fn bring_in(&self, notes: &[(String, PathBuf)]) -> io::Result<(Vec<String>, Vec<String>)> {
        let (mut new, mut taken) = (vec![], vec![]);
        for (name, from) in notes {
            let to = self.path(Some(name))?;
            let text = fs::read(from)?;
            if fs::read(&to).is_ok_and(|old| old != text) {
                taken.push(name.clone());
                continue;
            }
            fs::create_dir_all(to.parent().unwrap_or(&self.folder))?;
            fs::write(to, text)?;
            new.push(name.clone());
        }
        Ok((new, taken))
    }

    /// Every file in the archive, such as `people/bill.md`. Skips links.
    pub fn archive_files(&self) -> io::Result<Vec<String>> {
        let archive = self.folder.join("archive");
        let mut left = files::list(&archive)?;
        let mut found = vec![];
        while let Some(name) = left.pop() {
            let kind = archive.join(&name).symlink_metadata()?.file_type();
            if kind.is_dir() {
                let inside = files::list(&archive.join(&name))?;
                left.extend(inside.into_iter().map(|inside| format!("{name}/{inside}")));
            } else if kind.is_file() {
                found.push(name);
            }
        }
        found.sort();
        Ok(found)
    }

    /// Lines in the archive that contain every word, as `file:line: text`.
    pub fn search(&self, query: &str) -> io::Result<Vec<String>> {
        let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        if words.is_empty() {
            return Err(invalid("nothing to search for"));
        }
        let mut results = vec![];
        for file in self.archive_files()? {
            let contents = fs::read(self.folder.join("archive").join(&file))?;
            let contents = String::from_utf8_lossy(&contents).into_owned();
            for (number, line) in contents.lines().enumerate() {
                let lower = line.to_lowercase();
                if words.iter().all(|word| lower.contains(word)) {
                    results.push(format!("{file}:{}: {}", number + 1, line.trim()));
                }
            }
        }
        if results.len() > MOST_RESULTS {
            let more = results.len() - MOST_RESULTS;
            results.truncate(MOST_RESULTS);
            results.push(format!("({more} more; use more specific words)"));
        }
        Ok(results)
    }
}

/// The notes in a file or folder, and what the archive would call them. Where they were becomes
/// part of the name.
pub fn notes_in(from: &Path) -> io::Result<Vec<(String, PathBuf)>> {
    let is_note = |path: &Path| {
        let kind = path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
        ["md", "markdown", "txt"].contains(&kind.as_str())
    };
    let mut found = vec![];
    let mut left = vec![(
        files::slug(&from.file_stem().unwrap_or_default().to_string_lossy()),
        from.to_owned(),
    )];
    let start = left[0].0.clone();
    while let Some((name, path)) = left.pop() {
        // A link could lead anywhere.
        if path.symlink_metadata()?.is_symlink() {
            continue;
        }
        if !path.is_dir() {
            if is_note(&path) {
                found.push((format!("{name}.md"), path));
            }
            continue;
        }
        for entry in files::list(&path)? {
            let inside = path.join(&entry);
            let stem = match inside.is_dir() {
                true => entry.clone(),
                false => inside.file_stem().unwrap_or_default().to_string_lossy().into_owned(),
            };
            let stem = files::slug(&stem);
            left.push((if name == start { stem } else { format!("{name}-{stem}") }, inside));
        }
    }
    found.sort();
    // Two can end up with one name, such as `a b.md` and `a-b.md`.
    let mut last = String::new();
    let mut again = 1;
    for (name, _) in &mut found {
        if *name == last {
            again += 1;
            *name = format!("{}-{again}.md", name.trim_end_matches(".md"));
        } else {
            (last, again) = (name.clone(), 1);
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brings_notes_in_as_they_are() {
        let folder = tempfile::tempdir().unwrap();
        let old = folder.path().join("old skill");
        fs::create_dir_all(old.join("areas/Winter")).unwrap();
        let notes =
            [("SKILL.md", "a  b\r\n"), ("areas/pond.txt", "x"), ("areas/Winter/the plan.md", "é")];
        for (name, text) in notes {
            fs::write(old.join(name), text).unwrap();
        }
        fs::write(old.join("areas/tool.py"), "no").unwrap();
        let memory = Memory::new(folder.path().join("memory"), true);
        let found = notes_in(&old).unwrap();
        let names = ["areas-pond.md", "areas-winter-the-plan.md", "skill.md"];
        assert_eq!(memory.bring_in(&found).unwrap(), (names.map(String::from).into(), vec![]));
        assert_eq!(memory.read(Some("skill")).unwrap(), "a  b\r\n");
        assert_eq!(memory.bring_in(&found).unwrap().0.len(), 3, "the same again is fine");
        memory.add(Some("skill"), "more").unwrap();
        assert_eq!(memory.bring_in(&found).unwrap().1, ["skill.md"], "it doesn't replace theirs");
        assert_eq!(notes_in(&old.join("SKILL.md")).unwrap()[0].0, "skill.md");
    }

    #[test]
    fn remembers_revises_and_searches() {
        let folder = tempfile::tempdir().unwrap();
        fs::create_dir(folder.path().join("archive")).unwrap();
        let memory = Memory::new(folder.path().into(), true);
        memory.add(None, "likes morels").unwrap();
        memory.add(None, "likes rain").unwrap();
        assert!(memory.revise(None, "likes", "loves").is_err(), "it's there twice");
        memory.revise(None, "likes rain", "loves rain").unwrap();
        assert_eq!(memory.read(None).unwrap(), "likes morels\nloves rain\n");

        memory.add(Some("walks"), "Found a Morel by the oak").unwrap();
        assert_eq!(memory.search("oak morel").unwrap(), ["walks.md:1: Found a Morel by the oak"]);
        assert!(memory.search("oak chanterelle").unwrap().is_empty());
        assert!(memory.add(Some("../MEMORY"), "x").is_err());
    }

    #[test]
    fn the_archive_can_have_folders() {
        let folder = tempfile::tempdir().unwrap();
        let memory = Memory::new(folder.path().into(), true);
        memory.add(Some("people/bill.md"), "keeps bees").unwrap();
        memory.add(Some("people/old/ada"), "keeps newts").unwrap();
        memory.add(Some("walks"), "saw bees").unwrap();
        memory.revise(Some("people/bill"), "bees", "ten bees").unwrap();
        assert_eq!(memory.read(Some("people/bill.md")).unwrap(), "keeps ten bees\n");
        let files = ["people/bill.md", "people/old/ada.md", "walks.md"];
        assert_eq!(memory.archive_files().unwrap(), files);
        let bees = ["people/bill.md:1: keeps ten bees", "walks.md:1: saw bees"];
        assert_eq!(memory.search("bees").unwrap(), bees);
        assert!(memory.everything().unwrap().contains_key("archive/people/old/ada.md"));
        for bad in ["people/../../MEMORY", "/etc/hosts", "people//bill", "people/", ".git/x"] {
            assert!(memory.read(Some(bad)).is_err_and(|e| e.kind() == io::ErrorKind::InvalidInput));
            assert!(memory.add(Some(bad), "x").is_err(), "{bad}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn links_in_the_archive_dont_lead_out() {
        use std::os::unix::fs::symlink;
        let folder = tempfile::tempdir().unwrap();
        let memory = Memory::new(folder.path().join("memory"), true);
        memory.add(Some("walks"), "saw bees").unwrap();
        fs::write(folder.path().join("private.md"), "secret bees").unwrap();
        let archive = folder.path().join("memory/archive");
        symlink(folder.path(), archive.join("out")).unwrap();
        symlink(folder.path().join("private.md"), archive.join("note.md")).unwrap();
        for link in ["out/private", "note"] {
            assert!(memory.read(Some(link)).is_err());
            assert!(memory.add(Some(link), "x").is_err());
        }
        assert_eq!(memory.archive_files().unwrap(), ["walks.md"]);
        assert_eq!(memory.search("bees").unwrap(), ["walks.md:1: saw bees"]);
    }
}
