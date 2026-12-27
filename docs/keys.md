# Keys

An agent can use a key without having it. They say what to send, Chameleon adds the key and sends it to that key's site, and they get the answer.

- They have a tool for it, `use_key`.
- In a script, `$GOVEE_KEY_URL` takes the place of `https://openapi.api.govee.com`, and the script leaves the key out:
  ```
  curl "$GOVEE_KEY_URL/router/api/v1/user/devices"
  ```
  It works while Chameleon runs, and only outside a container. Answers arrive in one piece, up to 20 MB.

## The vault or your keyring

**The vault** is a small service with an account of its own, which systemd makes for it. The account has no password and nobody can log in to it. Your keys are in a file that only it and an admin can open, and nothing it can be asked gives one back. Each person who uses the computer has their own.

Setting it up asks for your admin password, because only an admin can make an account. It puts these on your computer, and removing it takes them off, with every key in it:
```
/usr/local/libexec/chameleon-vault
/etc/systemd/system/chameleon-vault.socket
/etc/systemd/system/chameleon-vault@.service
/var/lib/private/chameleon-vault/    the keys
```

**Your keyring** needs nothing set up, and works everywhere. But any program that runs as you can ask it for a key, and so can an agent's commands. Chameleon doesn't show agents the key, and that's all that stops them.

## What stops what

| | Vault | Keyring |
|---|---|---|
| An agent reading a key in their chat, tools or files | stopped | stopped |
| An agent's command reading it as you | stopped | **not stopped** |
| Sending it to another site | stopped | only through Chameleon |
| Pointing it at another site | needs the key pasted again | **not stopped** |
| A site repeating the key in its answer | hidden, if it's written in a usual way | the same |

Neither one stops:
- **An agent using a key.** One who runs commands as you can use every key in the vault, even one you gave to someone else, and can remove them. Only a container keeps them to their own.
- **An admin.** If an agent can use `sudo` without a password, or is in the `docker` group, they're an admin.
- **Someone changing Chameleon itself** before you paste a key or set up the vault. An agent who runs commands as you could.
- **Someone with your disk,** unless it's encrypted.

## Keys that a program has to hold
Some programs won't work without the key itself. Turn on **A program has to hold it**, and the agent's commands get it as `$NAME`. They can read it, so it's hidden in what commands print, but that only catches accidents. It's always in your keyring.

The same goes for keys that Chameleon has to hold: the ones for models, and an add-on's, such as a Discord bot's token.
