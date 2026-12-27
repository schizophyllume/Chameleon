//! Notices when someone changes an agent's memory without the agent's tools, by comparing it with
//! how the tools left it.

use chameleon_core::config::Words;
use chameleon_core::files;
use chameleon_core::memory::Memory;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::{fs, io};

/// In bytes. They can read the rest themselves.
const MOST: usize = 4000;

/// What's changed and not told yet.
#[derive(Default)]
pub struct Edits(Vec<String>);

impl Edits {
    /// Compares the memory with the copy in `run`, and brings the copy up to date. The first
    /// time, there's nothing to compare.
    fn look(&mut self, memory: &Memory, run: &Path) -> io::Result<()> {
        let copy = run.join("memory.json");
        let now = memory.everything()?;
        if let Ok(before) = serde_json::from_str(&files::read(&copy)?) {
            if before == now {
                return Ok(());
            }
            self.0.extend(differences(&before, &now));
        }
        save(&copy, &now)
    }

    /// Changes the memory with one of the agent's tools, which isn't an edit.
    pub fn except(
        &mut self,
        memory: &Memory,
        run: &Path,
        change: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        self.look(memory, run)?;
        change()?;
        save(&run.join("memory.json"), &memory.everything()?)
    }

    /// What to tell the agent, if anything.
    pub fn tell(
        &mut self,
        memory: &Memory,
        run: &Path,
        words: &Words,
    ) -> io::Result<Option<String>> {
        self.look(memory, run)?;
        let mut edits = std::mem::take(&mut self.0).join("\n");
        if edits.is_empty() {
            return Ok(None);
        }
        if edits.len() > MOST {
            edits.truncate((0..=MOST).rev().find(|at| edits.is_char_boundary(*at)).unwrap_or(0));
            edits.push_str("\n(there's more)");
        }
        let start = words.tell(
            "[Your memory was edited since you last spoke, by the user or a program, not with your \
             tools. - is gone, + is new.]",
        );
        Ok(Some(format!("{start}\n{edits}")))
    }
}

fn save(copy: &Path, now: &BTreeMap<String, String>) -> io::Result<()> {
    if let Some(run) = copy.parent() {
        fs::create_dir_all(run)?;
    }
    files::write(copy, &serde_json::to_string(now)?)
}

/// Lines that are gone or new, under the name of their file.
fn differences(before: &BTreeMap<String, String>, now: &BTreeMap<String, String>) -> Vec<String> {
    let mut found = vec![];
    for name in before.keys().chain(now.keys()).collect::<BTreeSet<_>>() {
        let text = |all: &BTreeMap<String, String>| all.get(name).cloned().unwrap_or_default();
        let (old, new) = (text(before), text(now));
        // Only the lines in one and not the other. One that moved isn't worth mentioning.
        let missing = |from: &str, other: &str, mark: &str| {
            let mut rest: Vec<_> = other.lines().collect();
            let mut lines = vec![];
            for line in from.lines().filter(|line| !line.trim().is_empty()) {
                match rest.iter().position(|one| *one == line) {
                    Some(at) => drop(rest.swap_remove(at)),
                    None => lines.push(format!("{mark} {line}")),
                }
            }
            lines
        };
        let mut lines = missing(&old, &new, "-");
        lines.extend(missing(&new, &old, "+"));
        if !lines.is_empty() {
            found.push(format!("{name}:"));
            found.extend(lines);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_about_edits_but_not_their_own() {
        let folder = tempfile::tempdir().unwrap();
        let (mine, run) = (folder.path().join("memory"), folder.path().join("run"));
        fs::create_dir_all(mine.join("archive")).unwrap();
        let memory = Memory::new(mine.clone(), true);
        memory.add(None, "likes rain\nlikes moss").unwrap();
        let mut edits = Edits::default();
        assert_eq!(
            edits.tell(&memory, &run, &Words::default()).unwrap(),
            None,
            "nothing to compare with yet"
        );

        edits.except(&memory, &run, || memory.add(None, "has a boat")).unwrap();
        assert_eq!(edits.tell(&memory, &run, &Words::default()).unwrap(), None);

        fs::write(mine.join("MEMORY.md"), "likes moss\nlikes fog\nhas a boat\n").unwrap();
        fs::write(mine.join("archive/boats.md"), "it's blue\n").unwrap();
        // Their own change straight after doesn't hide it.
        edits.except(&memory, &run, || memory.add(None, "has a cat")).unwrap();
        let told = edits.tell(&memory, &run, &Words::default()).unwrap().unwrap();
        assert!(
            told.ends_with("MEMORY.md:\n- likes rain\n+ likes fog\narchive/boats.md:\n+ it's blue"),
            "{told}"
        );
        assert_eq!(edits.tell(&memory, &run, &Words::default()).unwrap(), None, "once is enough");

        fs::remove_file(mine.join("archive/boats.md")).unwrap();
        // It counts after a restart too.
        let told = Edits::default().tell(&memory, &run, &Words::default()).unwrap().unwrap();
        assert!(told.ends_with("archive/boats.md:\n- it's blue"), "{told}");
    }
}
