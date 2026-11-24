# forgelink

A TUI that pulls my issues, merge requests and TODOs from git forges, shows each as a task with its status and a suggested next step, and starts Taskwarrior/Timewarrior tracking on whatever I pick.

## Layout

```
crates/
├── reference/   complete app, binary `forgelink`
├── mine/        my own rewrite, binary `mine` – starts as `cargo new`
└── life/        Game of Life kata and winit experiments
```

The two apps share nothing, so `mine` can make different choices everywhere (crates, architecture, even language-level patterns). `crates/reference/README.md` walks through how the reference is put together and is the place to start reading.

## Running

```sh
cargo ref            # the reference TUI
cargo ref list       # print items and next steps, no TUI – good for checking tokens
cargo mine           # mine
nix run .#reference  # or .#mine / .#life
```

`cargo ref`/`cargo mine` are aliases in `.cargo/config.toml`. Nix flakes only see files git knows about, so `git add` new crates before `nix build` or `nix run` will find them.

## Switching between apps

`packages.default` in `flake.nix` is the app I actually use. It points at `reference` today. When `mine` is good enough, change one line:

```nix
default = mine;
```

and anything consuming the flake follows, e.g. in home-manager:

```nix
home.packages = [ inputs.forgelink.packages.${pkgs.system}.default ];
```

Reading the same `~/.config/forgelink/config.toml` from `mine` makes the switch painless, but nothing forces that.

## Setup

```sh
cargo ref config --init   # writes ~/.config/forgelink/config.toml from the example
cargo ref config --example
```

Each `[[forge]]` has a `token_cmd` that is run with `sh -c`, and the first line of its output is used as the token. Nothing is written to disk. When the forge answers 401, forgelink runs the command again and retries once, so short-lived tokens keep working.

That matters for GitLab, because glab logs in with OAuth by default. Its access tokens expire after two hours, and glab only renews the stored one when it makes an API call itself. So the command makes a cheap call first and then reads the token:

```toml
token_cmd = "glab api user --hostname code.gs.epichosted.com >/dev/null && glab config get token --host code.gs.epichosted.com"
```

forgelink sends tokens as `Authorization: Bearer`, which GitLab accepts for both OAuth tokens and personal access tokens. A PAT from `pass` works just as well and never expires mid-session.

For GitHub, a token in `pass` works (`pass show github.com/token`), and so does `gh auth token` if gh is installed. GitLab needs the `api` scope, since approving, merging and commenting are writes. GitHub needs `repo` and `notifications`.

## Taskwarrior and Timewarrior

Nothing is synced up front. A task is created the first time I start tracking or annotate an item, using `task import` so titles containing `project:` or `+tag` aren't parsed as attributes. Each task gets:

- the description `<ref> <title>`, e.g. `infra!412 Fix ingress`
- the repo name as its project
- the tags `forgelink` and `mr`/`issue`
- a `forgeurl` UDA, which is how forgelink finds the task again
- `due` at the end of the issue's due day, and `wait` until its start date when that is still ahead

Dates keep in step after that: every refresh copies the forge's start and due dates onto tasks that already exist. The forge wins when it has a date. When it has none, the task is left alone, so a date you set yourself survives. Only GitLab has these dates. Its REST API has returned `start_date` on issues since 18.x.

Items whose start date is ahead are hidden from the list until that day, the way `wait` hides a task. `W` shows them, marked `◌`. An item with a pending TODO is never hidden, because someone is waiting on you.

forgelink defines the UDA on the command line with `rc.` overrides, so no `.taskrc` change is required. To see the URL in `task` reports as well, add:

```
uda.forgeurl.type=string
uda.forgeurl.label=Forge URL
```

With the `on-modify.timewarrior` hook installed (it is, in `~/.task/hooks`), `task start` already starts a Timewarrior interval, so forgelink only drives Taskwarrior. Without it, forgelink runs `timew start`/`stop` itself. `time = "auto"` picks between the two.

Plain tasks show up in the list as well, marked `TSK`: every pending or waiting task forgelink didn't create. They work like any item, so `s` tracks one and `a` annotates it. `c` also annotates, through `$EDITOR`, and `d` runs `task done` (stopping the clock first if it's the tracked task). Their annotations appear as comments in the detail pane. Their next step comes from the due date, and `priority:H/M/L` ranks like the `Priority::` labels. Under the hood Taskwarrior is just another `Forge` (`forge/taskwarrior.rs`), which is why none of the UI needed to know about it.

Annotations (`a`) go on the task and, if it is the item being tracked, on the running interval too. The Log view combines both for any day: intervals, totals per item and the notes written that day.

## Priority and sorting

Items and epics sort by one key at a time, and the remaining keys break ties: sorting by priority still puts the most urgent of two High items first. Items sort by priority, urgency, due, updated or project. Epics sort by yours, priority, due, progress or updated. The items sort is shared by every items pane, because the selection follows display order. Each epics pane keeps its own.

Priority comes from labels, through the `[priority]` table in the config. Without one, `Priority::Critical/High/Medium/Low` rank 4 to 1, and anything else counts as unprioritised. Unprioritised items sort last in either direction.

## Keys

`?` in the app lists them all. The ones worth knowing up front:

```
s        start/stop tracking the selected item     a     note what you did
o Enter  open in browser                           c     comment in $EDITOR
A / M    approve / merge (asks first)              d     mark TODO done
/        filter                                    r     refresh
< / >    sort by previous / next key               I     invert the sort
T        group by type (TODOs, MRs, issues, tasks), keeping the sort within groups
H        show/hide column headers                  Esc   clear filter and epic
W        show items whose start date is ahead
Enter    (epics) narrow items to the epic
1-9      switch view                               Tab   next pane
^w v     split side by side                        ^w s  split stacked
^w c     close pane                                ^w n  new view
```
