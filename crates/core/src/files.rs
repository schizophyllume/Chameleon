use std::path::{Path, PathBuf};
use std::{fs, io};

pub fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

/// Replaces a file in one step, so a crash can't leave half of it.
pub fn write(path: &Path, contents: &str) -> io::Result<()> {
    write_bytes(path, contents.as_bytes())
}

pub fn write_bytes(path: &Path, contents: &[u8]) -> io::Result<()> {
    let mut partial = path.as_os_str().to_owned();
    partial.push(".partial");
    let partial = PathBuf::from(partial);
    fs::write(&partial, contents)?;
    fs::rename(partial, path)
}

/// Like `read_to_string`, but a missing file is empty.
pub fn read(path: &Path) -> io::Result<String> {
    match fs::read_to_string(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        result => result,
    }
}

/// Turns a name into a folder name that works on Linux and Windows.
pub fn slug(name: &str) -> String {
    let mut slug = String::new();
    for c in name.to_lowercase().chars() {
        if c.is_alphanumeric() {
            slug.push(c);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
        if slug.len() > 60 {
            break;
        }
    }
    let slug = slug.trim_end_matches('-').to_owned();
    let device = slug.trim_end_matches(|c: char| c.is_ascii_digit());
    if ["con", "prn", "aux", "nul"].contains(&slug.as_str()) || ["com", "lpt"].contains(&device) {
        return format!("{slug}-agent");
    }
    slug
}

/// Joins a name that an agent chose, refusing anything that could leave the folder.
pub fn child(folder: &Path, name: &str) -> io::Result<PathBuf> {
    if name.is_empty() || name.starts_with('.') || name.contains(['/', '\\', ':', '\0']) {
        return Err(invalid(format!("\"{name}\" isn't a plain name")));
    }
    Ok(folder.join(name))
}

/// Names of the entries in a folder, sorted. Skips hidden ones. A missing folder is empty.
pub fn list(folder: &Path) -> io::Result<Vec<String>> {
    let entries = match fs::read_dir(folder) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
        result => result?,
    };
    let mut names = vec![];
    for entry in entries {
        let name = entry?.file_name().to_string_lossy().into_owned();
        if !name.starts_with('.') {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_are_safe_folder_names() {
        assert_eq!(slug("Opus 4.6"), "opus-4-6");
        assert_eq!(slug("  ../Bee!! "), "bee");
        assert_eq!(slug("きのこ"), "きのこ");
        assert_eq!(slug("CON"), "con-agent");
        assert_eq!(slug("com1"), "com1-agent");
        assert_eq!(slug("🐝"), "");
    }

    #[test]
    fn children_stay_inside() {
        let folder = Path::new("/a");
        for bad in ["", "..", "../b", "b/c", "b\\c", "c:x", ".hidden"] {
            assert!(child(folder, bad).is_err(), "{bad}");
        }
        assert_eq!(child(folder, "b.md").unwrap(), Path::new("/a/b.md"));
    }
}
