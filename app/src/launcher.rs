//! Tells a Linux desktop about the window. Without this it has no icon in the taskbar and isn't in
//! the menu.

use std::path::{Path, PathBuf};
use std::{env, fs, io};

/// The desktop finds the file by the name the window goes by, which is the program's.
const FILE: &str = "applications/chameleon-app.desktop";
const ICON: &str = "icons/hicolor/scalable/apps/chameleon.svg";

pub fn add() -> io::Result<()> {
    let program = env::current_exe()?;
    // An installed package brings its own.
    if program.starts_with("/usr") {
        return Ok(());
    }
    let data = env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|data| data.is_absolute());
    let data = data.or_else(|| Some(env::home_dir()?.join(".local/share")));
    data.map_or(Ok(()), |data| write(&data, &program))
}

fn write(data: &Path, program: &Path) -> io::Result<()> {
    let icon = data.join(ICON);
    let about = format!(
        "[Desktop Entry]\nType=Application\nName=Chameleon\nComment=A home for AI agents\n\
         Exec={}\nIcon={}\nCategories=Utility;\n",
        quote(&program.display().to_string()),
        icon.display(),
    );
    for (file, new) in [(icon, include_str!("../icons/icon.svg")), (data.join(FILE), &about)] {
        if fs::read_to_string(&file).is_ok_and(|old| old == new) {
            continue;
        }
        fs::create_dir_all(file.parent().unwrap_or(data))?;
        fs::write(file, new)?;
    }
    Ok(())
}

/// The rules for `Exec`: backslashes count twice, and `%` stands for something.
fn quote(program: &str) -> String {
    let mut quoted = String::new();
    for c in program.chars() {
        match c {
            '\\' => quoted.push_str("\\\\\\\\"),
            '"' | '`' | '$' => quoted.push_str(&format!("\\\\{c}")),
            '%' => quoted.push_str("%%"),
            c => quoted.push(c),
        }
    }
    format!("\"{quoted}\"")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_a_launcher() {
        let data = tempfile::tempdir().unwrap();
        write(data.path(), Path::new("/my pond/50%/chameleon-app")).unwrap();
        let file = fs::read_to_string(data.path().join(FILE)).unwrap();
        assert!(file.contains("\nExec=\"/my pond/50%%/chameleon-app\"\n"), "{file}");
        assert!(data.path().join(ICON).is_file());
        assert_eq!(quote("a$b"), "\"a\\\\$b\"");
    }
}
