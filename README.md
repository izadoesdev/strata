# Strata

Strata shows you what’s taking up space on your Mac and what’s safe to remove. It checks for running programs, recent project changes and work you haven’t pushed to Git. You can see how much space you’ll get back before removing anything.

![The Strata window](pictures/window.webp)

## Install

The [latest release](https://github.com/izadoesdev/strata/releases/latest) runs on Apple silicon with macOS Monterey or later. It has the Mac app, the `strata` command and completions for zsh, bash and fish.

```sh
brew install --cask izadoesdev/tap/strata
open -a Strata
strata
```

The app is ad hoc signed and has no Apple notarization ticket. If macOS blocks the first launch, see [Apple’s guidance](https://support.apple.com/en-us/102445).

macOS keeps some folders from every program, such as Mail and the data of other apps. Strata counts them too once it has Full Disk Access in **System Settings → Privacy & Security**. For the command, your terminal needs that instead.

## In the terminal

```sh
strata                     # what takes the space, what changed and what could go
strata browse              # look around, pick things and move them to the Trash
strata clean 20GB          # choose what goes, starting with enough for 20 GB
strata why node_modules    # what it is, what needs it and how to get it back
strata changes 30d         # what grew in the last month
strata undo                # put back what went last
```

![Choosing what goes with strata clean 20GB](pictures/clean.webp)

Add a folder to look only there, as in `strata ~/Dev`. The [command guide](CLI.md) has the rest.

## What can go

Strata looks at what each thing is, when its project last changed, which programs have it open and what Git says about it. Then it gives one of four answers and the reason.

| Answer | What it means |
| --- | --- |
| **Safe** | Nothing needs it, and nothing is lost. |
| **Up to you** | Only you can tell, such as about the older builds of an app. |
| **Check first** | Nothing is lost, but you or a program may still need it. |
| **Only copy** | Something in it is nowhere else. |

- `node_modules`, `target` and other things a project installed or built are safe when the project hasn’t changed for 14 days and nothing runs in it. For packages, a lockfile also has to say which versions to install again.
- A Git worktree is safe when it hasn’t changed for a week, everything is committed, a branch keeps the last commit, and it has no ignored file, such as `.env`, that the main checkout doesn’t have too. Once its work is in the main branch, two days are enough.
- Older versions of what a project makes again and again, such as `builds/App-1.4`, are up to you. Strata never suggests the newest three.
- Strata never calls a repository safe. It suggests one after half a year without changes, if everything is committed and every commit is on a server.
- Docker’s disk, simulators and pnpm’s store come with the command that cleans them.
- A folder is judged by the worst thing in it. If one repository in `~/Dev/old` has changes that you never committed, that whole folder is an only copy.

Strata only moves things to the Trash. `strata undo` or **⌘Z** puts them back. `strata empty` deletes for good, and only what Strata moved there itself.

## How much comes back

Files can share their space. Finder, Bun, pnpm and uv all make copies that take no room of their own, so deleting a `node_modules` can free much less than its size. Strata asks macOS what each file shares and shows what you really get back.

## With coding agents

Give your agent the [Strata skill](skills/strata/SKILL.md). Every command answers in JSON with `--json`. In a pipe, `strata clean` only shows its plan, and moves nothing until you add `--yes`.

```sh
strata why target --json | jq '{path, what, bytes, verdict, why, back, frees}'
```

```json
{
  "path": "/Users/sam/Dev/ember/target",
  "what": "Rust build output",
  "bytes": 30492721152,
  "verdict": "check",
  "why": "You worked on this project 2 days ago.",
  "back": "cargo build",
  "frees": 30492721152
}
```

## Speed and privacy

Xcode has 123,000 files. On an M4 Max, Strata reads them in 0.4 seconds, twice as fast as `du`. After that it only reads the folders that changed, so looking again takes 0.03 seconds.

Strata makes no network connections. What it remembers stays in `~/Library/Caches/dev.izadoes.strata` and `~/Library/Application Support/dev.izadoes.strata`, where only you can read it.

## Build from source

You need an Apple silicon Mac with Xcode’s command line tools and Rust 1.100 or later.

```sh
git clone https://github.com/izadoesdev/strata.git
cd strata
make bundle
open target/Strata.app
```

`make install` puts the app in `~/Applications` and links the command into `~/.local/bin`. `make check` runs every check that a change has to pass. The tests also run on Linux, where stand-ins take the place of macOS. That is only for working on Strata.

The code starts in [`main.rs`](src/main.rs). [`scan.rs`](src/scan.rs) reads the disk, [`advice.rs`](src/advice.rs) decides what can go, [`known.rs`](src/known.rs) lists what Strata recognises, and [`weigh.rs`](src/weigh.rs) works out what comes back. The window is in [`app.rs`](src/app.rs) and the command line in [`cli`](src/cli).

If Strata doesn’t know a folder that some tool makes, add a line to `known.rs`.

## License

[MIT](LICENSE). Each [release](https://github.com/izadoesdev/strata/releases/latest) includes the licenses of the libraries it uses.
