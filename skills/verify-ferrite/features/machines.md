# Machines

A Machine is another computer whose Server the window holds beside its own. The user
links one in Settings with a pairing code. Its Threads then sit in the same sidebar,
and a file attached to one is uploaded there first.

## Sub-features

- `machine-link` pairs a machine from the Add Environment form and lists it connected.
- `machine-thread` starts, shows and prompts a Thread that runs on the machine.
- `machine-upload` uploads an attached file to the machine, where the agent reads it.

## How to get to it (user POV)

- `cmd-,`, Connections, Add, Remote link: the host and pairing code, then Add environment.
- `+` in the composer attaches a file, as does a drop or a paste.
- Scripting: `ferrite --machine <name> thread start|list`, `ferrite window attach`.

## Driving it with fv

Preconditions:

- A run launched with `--operator-home`, so the agent is signed in; `fv doctor` all `ok`.

- **Link.** Run `fv machine 128`. It fills the form itself and answers `machine=<name> repo=<folder>` once a CLI call has reached the machine with the kept credential. `fv doctor` is `ok` for `machine_server`, `machine_gateway` and `machine_wire`. `fv key cmd-,`, `fv click --selector settings-page-connections`, `fv shot linked`: the machine is listed and connected; `fv key escape`.
- **Thread.** Run `fv cli -- --machine <name> thread start --cwd <folder> --title Far --focus --ready --timeout-ms 60000 --args=--model --args=haiku --args=--permission-mode --args=bypassPermissions`. `fv shot far-thread` shows `machine / Far`, open in the window.
- **Upload.** Write a 5 MB text file whose last line is a word you choose. `fv cli -- window attach <file>`, `fv click --selector composer-block`, `fv type "Run tail -n 1 on the attached file and reply with that line only."`, `fv shot uploading`. At 128 KiB/s the upload takes about 40 seconds.
- **Read there.** Once `fv text composer-attachments` shows no `%`, `fv key enter`, `fv cli -- --machine <name> agent wait 1 --timeout-ms 120000`, `fv cli -- --machine <name> agent read 1`: the reply is the word. The path the agent read is under `<run>/machine/`.
- **Clean up.** `fv stop` ends the five processes and deletes both Stores with the credential.

## Gotchas

- Without a rate, `fv machine` puts nothing in the way: 5 MB arrives at once.
- The rate holds everything the window sends, prompts included. What the machine sends back is not held.
- Both Servers are on one computer, so an agent there could read the original file. Check the path it was given.
- The machine is named after this computer. Do not copy its name into a pull request.
- Thread ids count per Server: the machine's first Thread is `1` there too.
