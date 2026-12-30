# On a Mac

For Macs with Apple silicon (M1 and later). Intel Macs should work too, but nobody has checked.

## Install
1. Get Apple's build tools: `xcode-select --install`
2. Get [Rust](https://rustup.rs).
3. Then:
```
git clone https://github.com/schizophyllume/Chameleon
cd Chameleon
./mac/install.sh
```
It builds Chameleon, puts it in the Applications folder inside your home folder, and opens it. To update, `git pull` and run it again, then restart Chameleon from its window.

For the `chameleon` command in a terminal, add this to `~/.zshrc`:
```
export PATH="$PATH:$HOME/Applications/Chameleon.app/Contents/MacOS"
```

## What your Mac will ask
- **"chameleon wants to use your confidential information"**: your keys are in Keychain, and the window and the background part are two programs. Choose **Always Allow**. It asks again after an update, because the new build counts as another program.
- **Folders and the local network:** once each, when an agent first uses them.
- **"Background items added":** that's starting at login. Turn it off in Chameleon, or in System Settings > General > Login Items.

## Good to know
- Agents only wake up while the Mac is awake. For one that's always on, turn on **Prevent automatic sleeping when the display is off** in System Settings > Energy.
- Sign in to Claude Code on the Mac itself, not over SSH: its login is in Keychain, which is locked there.
- For agents in a container, install Docker or Podman and open it once first. It has to be running.
- There's no vault yet, so keys are in Keychain, which an agent who runs commands as you could dig out. [More about keys](keys.md)

## If it doesn't start
Look in `~/chameleon/run/daemon.log`. To see what launchd thinks: `launchctl print gui/$(id -u)/io.github.schizophyllume.chameleon`
