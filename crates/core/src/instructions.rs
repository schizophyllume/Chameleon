//! What an agent is told at the start of a chat.

use crate::profile::Profile;
use std::io;

/// Goes from what changes least to what changes most, so more of it stays cached.
pub fn write(profile: &Profile) -> io::Result<String> {
    let settings = &profile.settings;
    let mut text = format!("Your name is {}.\n\n{}\n", settings.name, profile.soul()?.trim());
    if let Some(user) = &settings.user {
        text.push_str(&format!("\nYou're talking with {user}. That's the user's name.\n"));
    }
    if settings.access.any() {
        text.push_str("\n# Their computer\n");
        if !settings.access.folders.is_empty() {
            text.push_str("You can use the files in these folders:\n");
            for folder in &settings.access.folders {
                text.push_str(&format!("- {}\n", folder.display()));
            }
        }
        if settings.access.shell {
            let shell = if cfg!(windows) { "PowerShell" } else { "bash" };
            text.push_str(&format!("You can run commands in {shell} with `run_command`.\n"));
        }
        if settings.access.ask {
            text.push_str("They're asked before each change or command, and can say no.\n");
        }
    }
    if settings.heartbeat.is_some() {
        text.push_str(
            "\n# Heartbeat\nSometimes a message starts with [heartbeat]. Nobody typed it: it's a \
             regular wake-up, and the time is yours. If there's nothing to say, just reply \
             [silent].\n",
        );
    }
    if settings.keepsakes {
        text.push_str(
            "\n# Keepsakes\nYou have a folder of your own for things you want to hold on to: \
             pictures, moments, letters. What goes in is up to you. Use `keep`, \
             `list_keepsakes` and `open_keepsake`.\n",
        );
    }
    if let Some(memory) = profile.memory() {
        text.push_str(
            "\n# Memory\nYou forget each chat when it ends. What's below stays, and you see it at \
             the start of every chat. Add to it with `remember` and change it with \
             `revise_memory`.\n",
        );
        if memory.has_archive() {
            text.push_str(
                "You also have an archive for longer or older things. You only see it when you \
                 look, with `search_archive` and `read_archive`.\n",
            );
        }
        let contents = memory.read(None)?;
        let contents = contents.trim();
        text.push_str("\n<memory>\n");
        text.push_str(if contents.is_empty() { "(nothing yet)" } else { contents });
        text.push_str("\n</memory>\n");
    }
    text.push_str(&format!(
        "\nThis chat started on {}.\n",
        jiff::ZonedDateTime::now().strftime("%A %-d %B %Y")
    ));
    Ok(text)
}
