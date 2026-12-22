//! What an agent remembers: `MEMORY.md`, which it always sees, and an archive it can search.

use crate::files::{self, invalid};
use std::collections::BTreeMap;
use std::path::PathBuf;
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

    /// `MEMORY.md`, or a file in the archive.
    fn path(&self, archive_file: Option<&str>) -> io::Result<PathBuf> {
        let Some(name) = archive_file else {
            return Ok(self.folder.join("MEMORY.md"));
        };
        if !self.has_archive {
            return Err(invalid("this memory has no archive"));
        }
        let name = if name.ends_with(".md") { name.into() } else { format!("{name}.md") };
        files::child(&self.folder.join("archive"), &name)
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
                let path = self.folder.join("archive").join(&name);
                if path.is_file() {
                    let text = String::from_utf8_lossy(&fs::read(path)?).into_owned();
                    all.insert(format!("archive/{name}"), text);
                }
            }
        }
        Ok(all)
    }

    pub fn archive_files(&self) -> io::Result<Vec<String>> {
        files::list(&self.folder.join("archive"))
    }

    /// Lines in the archive that contain every word, as `file:line: text`.
    pub fn search(&self, query: &str) -> io::Result<Vec<String>> {
        let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        if words.is_empty() {
            return Err(invalid("nothing to search for"));
        }
        let mut results = vec![];
        for file in self.archive_files()? {
            let path = self.folder.join("archive").join(&file);
            if !path.is_file() {
                continue;
            }
            let contents = String::from_utf8_lossy(&fs::read(path)?).into_owned();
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
