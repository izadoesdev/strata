# The strata command

    strata [PATH]              Where the space is, what changed and what could go
    strata browse [PATH]       Look around, pick things and move them to the Trash
    strata ls [PATH]           What is in a folder, the largest first
    strata find [NAME] [PATH]  The largest things anywhere, by name, kind, size or age
    strata why [PATH]          What something is, what needs it and how to get it back
    strata changes [SINCE]     What takes more or less space than before
    strata projects [PATH]     Git repositories and worktrees, and what was built in them
    strata duplicates [PATH]   Files with the same contents
    strata kinds [PATH]        Space by kind of file

    strata clean [SIZE] [PATH] Choose what goes to the Trash
    strata trash PATH...       Move these to the Trash
    strata undo                Put back what went last
    strata empty               Delete what Strata moved to the Trash, for good

    strata open [PATH]         Open the app
    strata completions SHELL   Print completions for zsh, bash or fish. Homebrew installs them

Without a path, a command is about the whole disk. `ls` and `why` are about the
current folder. Give several paths to look at them together.

    --json          Answer in JSON
    --fresh         Read everything again, not only what changed
    -n, --limit N   Show N results (20 unless you say, 10 in the overview)
    --min SIZE      Only what takes at least this much: 500MB, 1.5GB, 2GiB
    --idle TIME     Only what hasn't changed for this long: 12h, 30d, 8w, 6mo, 1y
    --kind KIND     Only this kind, with find: builds, dependencies, git, caches, apps,
                    media, archives, documents, disks, trash, models, databases, logs, other

Exit codes: 0 when it worked, 1 when something went wrong or some things could not
be moved, 2 when the command itself was wrong.

## Looking around

`strata browse` shows one folder at a time, with how much could go from each thing. That is green
when all of it is safe. Below the list it says what the selected one is and whether it can go.

| Key | What it does |
| --- | --- |
| `↑` `↓` or `k` `j` | Move |
| `→` `←` or `l` `h` | Open a folder and go back |
| `/` | Filter by name |
| `s` | Sort by size, newest, oldest or name |
| `Space` | Pick this one |
| `a` | Pick everything shown |
| `r` | Review what you picked |
| `u` | Put back the last move |
| `f` | Show it in Finder |
| `q` | Quit |

You can pick things from several folders. The review shows how much comes back and what speaks
against each thing, the most serious first. `Enter` moves them to the Trash. If one of them is an
only copy, you confirm that with `Shift+M`.

## What the verdicts mean

| Verdict | In JSON | Meaning |
| --- | --- | --- |
| Safe | `safe` | Nothing needs it, and nothing is lost. |
| Up to you | `unknown` | Only you can tell, such as about the older builds of an app. |
| Check first | `check` | Nothing is lost, but you or a program may still need it. |
| Only copy | `only_copy` | Something in it is nowhere else. |

- **What a project built or installed** is safe once nothing in the project changed for 14 days and
  no program runs in it. Packages also need a lockfile that says which versions to install again.
  When it holds a checkout of its own, such as a Swift package, Strata looks for your work there
  too.
- **A Git worktree** is safe once it hasn't changed for 7 days, everything is committed, a branch
  keeps its last commit, no program or terminal is in it, and it has no ignored file, such as
  `.env`, that the main checkout doesn't have too. Build output doesn't count, unless there is a
  large recording, model, database or document in it. When the main branch has all of its work, 2
  days are enough. When it has to stay, Strata looks at what is in it instead.
- **A Git repository** is never marked safe. It comes up as "Check first" after 180 days when
  everything is committed, every commit is on a server, and nothing is stashed.
- **Older versions** of what a project makes again and again, such as `builds/App-1.4` next to
  `builds/App-1.5`, come up as "Up to you". The newest three stay, and so does everything in Git.
- **Caches** are safe unless a program has them open.
- **Things with a command of their own**, such as Docker's disk, simulators and pnpm's store,
  come with that command. They are listed as "Own command", and `clean` and `browse` don't move
  them.
- **A folder** is judged by the worst thing in it. If one repository in it has changes that nobody
  committed, the whole folder is an only copy.
- **A file** that a program has open comes up as "Check first".

With `clean`, `--idle TIME` replaces these numbers of days, and leaves out anything that changed
since then.

## Freeing space

    strata clean                Choose from everything Strata found
    strata clean 20GB           Start with enough safe things for 20 GB
    strata clean 20GB ~/Dev     The same, but only in ~/Dev
    strata clean --yes          Move everything safe, without asking
    strata clean --json         Only show the plan, and move nothing

`clean` puts things that are alike in one group, and starts with everything safe picked.

| Key | What it does |
| --- | --- |
| `↑` `↓` or `k` `j` | Move |
| `→` `←` or `l` `h` | Show what is in a group, or hide it again |
| `Space` | Pick a whole group, or one thing in it |
| `a` | Pick everything safe, or none of it |
| `/` | Filter by name, kind or verdict |
| `Enter` | Review what you picked, then move it to the Trash |
| `Esc` | Go back |

A number with `≤` isn't weighed yet, so no more than that comes back.

In a pipe or with `--json`, `clean` prints what it would do. It only moves things if you add
`--yes`, and then only the ones marked safe. Right before moving anything, it looks at each one
again.

Everything goes to the Trash, so the space comes back when you empty it. `strata undo` puts back
the last move, and you can repeat it. `strata empty` deletes what Strata moved there and nothing
else. That can't be undone. macOS can refuse both to a terminal without Full Disk Access. Strata
then says so and changes nothing, and Finder still puts things back.

`strata trash PATH` moves anything you name. When the verdict is "Check first" or "Only copy",
Strata says why and asks first. In a pipe it stops instead, unless you add `--yes`.

## Space that comes back

`bytes` is how much something takes on the disk. `frees` is how much comes back when it goes.
They differ when files share space: Finder, Bun, pnpm and uv make copies that take no space of
their own, and a file can have several names. That space comes back with the last copy.

## What changed

    strata changes            In the last 7 days
    strata changes 30d ~/Dev  In ~/Dev, in the last 30 days
    strata changes yesterday
    strata changes 2026-12-01

Strata remembers how much everything over 10 MB takes, once a day when it reads the whole disk,
and keeps that for 60 days. Without a day to compare with, `remembered` is false and it only
counts what was added since.

## JSON

Every command prints one JSON value. When it fails, that is `{"error": "..."}` and the exit code
is 1. Sizes are in bytes and times look like `2026-12-25T08:30:00Z`.

Something on the disk has `path`, `folder`, `kind`, `bytes`, `files`, `changed`, `added`, and
`what` when Strata knows what it is. `incomplete` is true when some of it couldn't be read, so
that it takes more than `bytes` says.

| Command | Fields |
| --- | --- |
| `strata` | `disk` (`capacity`, `free`), `kinds`, `largest`, `clean` (`safe`, `unknown`, `check`, `tools` and `only_copy`, each with `count`, `bytes` and `frees`, then `groups` and `frees`), `changes`, `trash`, `scan` |
| `ls`, `find` | `items`, `more`, `scan` |
| `why` | The thing itself with `verdict`, `why`, `frees`, and if there are any `back`, `tool`, `part_of`, `project`, `used_by`, `source`, `largest`, `groups` |
| `clean` | `frees`, `wanted`, `groups`, and `safe`, `unknown`, `check` and `only_copy`, each with `items` and `more`, then `scan` |
| `changes` | `since`, `by`, `remembered`, `items` (`path`, `kind`, `what`, `by`, `before`, `after`), `more`, `scan` |
| `projects` | `items` with `worktree`, `branch` and `made_bytes`, then `more`, `scan` |
| `duplicates` | `groups` (`bytes`, `frees`, `paths`), `more`, `frees`, `scan` |
| `kinds` | A list of `kind` and `bytes` |
| `trash`, `clean --yes`, `undo`, `empty` | `done`, `failed` (`path`, `reason`), `frees` |

- `back` is the command that makes it again, and `tool` the one to clean it with. `tools` counts
  what has one.
- `groups` says in a few lines what could go: `verdict`, `name`, `why`, `count`, `bytes` and `frees`
  of things that are alike. In `why` it is about what could go while the rest of the folder stays.
- `frees` is null when something isn't weighed yet, which the overview only waits a second for, and
  for things that have a command of their own.
- `more` counts what the limit left out. Use `-n` to see it.
- `scan` has `places`, `bytes`, `files`, `complete` and `skipped` (`path`, `reason`). When
  `complete` is false, the real numbers are higher.

## Examples

    strata find node_modules ~/Dev --idle 6mo
    strata find '*.mov' --min 1GB
    strata find --kind models
    strata projects --json | jq -r '.items[] | select(.worktree) | .path'
    strata clean --json | jq '.frees'
    strata why ~/Library/Caches/Homebrew
