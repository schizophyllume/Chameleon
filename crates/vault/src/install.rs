//! Putting the vault on this computer, and taking it off. Both run as an admin.

use crate::client::SOCKET;
use crate::invalid;
use std::fs::{self, Permissions};
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

/// Only an admin can change it here. In the user's own folder, an agent could swap it.
const PLACE: &str = "/usr/local/libexec/chameleon-vault";
const UNITS: &str = "/etc/systemd/system";
const NAMES: [&str; 2] = ["chameleon-vault.socket", "chameleon-vault@.service"];

fn socket() -> String {
    format!(
        "[Unit]
Description=Chameleon's vault

[Socket]
ListenStream={SOCKET}
# It checks who's asking, and everyone only has their own keys.
SocketMode=0666
Accept=yes
MaxConnections=64

[Install]
WantedBy=sockets.target
"
    )
}

/// `DynamicUser` is an account that systemd makes just for this. It has no password, no home and
/// nobody can log in to it.
fn service() -> String {
    format!(
        "[Unit]
Description=Chameleon's vault
CollectMode=inactive-or-failed

[Service]
ExecStart={PLACE} serve
StandardInput=socket
StandardOutput=journal
StandardError=journal
DynamicUser=yes
User=chameleon-vault
StateDirectory=chameleon-vault
StateDirectoryMode=0700
UMask=0077
TimeoutStartSec=360
RuntimeMaxSec=360
LimitCORE=0
CapabilityBoundingSet=
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=yes
ProtectProc=invisible
ProtectClock=yes
ProtectControlGroups=yes
ProtectHostname=yes
ProtectKernelLogs=yes
ProtectKernelModules=yes
ProtectKernelTunables=yes
PrivateDevices=yes
PrivateTmp=yes
RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6 AF_NETLINK
RestrictNamespaces=yes
RestrictRealtime=yes
RestrictSUIDSGID=yes
LockPersonality=yes
MemoryDenyWriteExecute=yes
SystemCallArchitectures=native
SystemCallFilter=@system-service
"
    )
}

fn admin() -> io::Result<()> {
    if !rustix::process::geteuid().is_root() {
        return Err(invalid("only an admin can do that. Put `sudo` in front"));
    }
    match Path::new("/run/systemd/system").exists() {
        true => Ok(()),
        false => Err(invalid("the vault needs systemd")),
    }
}

fn systemctl(args: &[&str]) -> io::Result<()> {
    let output = Command::new("systemctl").args(args).output()?;
    match output.status.success() {
        true => Ok(()),
        false => Err(io::Error::other(String::from_utf8_lossy(&output.stderr).trim())),
    }
}

/// Also how it's updated. The keys stay.
pub(crate) fn install() -> io::Result<()> {
    admin()?;
    let place = Path::new(PLACE);
    fs::create_dir_all(place.parent().unwrap_or(place))?;
    let new = place.with_extension("new");
    // Never into a file that's already there, in case it's someone's.
    remove_file(&new)?;
    fs::copy("/proc/self/exe", &new)?;
    fs::set_permissions(&new, Permissions::from_mode(0o755))?;
    fs::rename(&new, place)?;
    for (name, text) in NAMES.iter().zip([socket(), service()]) {
        fs::write(Path::new(UNITS).join(name), text)?;
    }
    // Only on systems with SELinux.
    let _ = Command::new("restorecon").arg(PLACE).output();
    systemctl(&["daemon-reload"])?;
    systemctl(&["enable", NAMES[0]])?;
    systemctl(&["restart", NAMES[0]])?;
    println!("The vault is ready.");
    Ok(())
}

/// Everything goes, the keys too.
pub(crate) fn remove() -> io::Result<()> {
    admin()?;
    let _ = systemctl(&["disable", "--now", NAMES[0]]);
    let _ = systemctl(&["stop", "chameleon-vault@*.service"]);
    for name in NAMES {
        remove_file(&Path::new(UNITS).join(name))?;
    }
    remove_file(Path::new(PLACE))?;
    remove_file(Path::new(SOCKET))?;
    // systemd keeps it in `private`, with a link to it.
    remove_file(Path::new("/var/lib/chameleon-vault"))?;
    match fs::remove_dir_all("/var/lib/private/chameleon-vault") {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    systemctl(&["daemon-reload"])?;
    println!("The vault and the keys in it are gone.");
    Ok(())
}

fn remove_file(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            Err(io::Error::new(error.kind(), format!("{}: {error}", path.display())))
        }
        _ => Ok(()),
    }
}
