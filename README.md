# forgelink

A TUI that pulls my issues and merge requests from git forges, shows each as a task with its status, and starts Taskwarrior/Timewarrior tracking on whatever I pick. Tasks from the rest of life (reading, painting, cooking, writing) sit alongside them in areas of their own.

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
cargo ref list       # print items, no TUI – good for checking tokens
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

For GitHub, a token in `pass` works (`pass show github.com/token`), and so does `gh auth token` if gh is installed. GitLab needs the `api` scope, since approving, merging and commenting are writes. GitHub needs `repo`.

## Taskwarrior and Timewarrior

Nothing is synced up front. A task is created the first time I start tracking or annotate an item, using `task import` so titles containing `project:` or `+tag` aren't parsed as attributes. Each task gets:

- the description `<ref> <title>`, e.g. `infra!412 Fix ingress`
- the repo name as its project
- the tags `forgelink` and `mr`/`issue`
- a `forgeurl` UDA, which is how forgelink finds the task again
- `due` at the end of the issue's due day, and `wait` until its start date when that is still ahead

Dates keep in step after that: every refresh copies the forge's start and due dates onto tasks that already exist. The forge wins when it has a date. When it has none, the task is left alone, so a date you set yourself survives. Only GitLab has these dates. Its REST API has returned `start_date` on issues since 18.x.

Items whose start date is ahead are hidden from the list until that day, the way `wait` hides a task. `W` shows them, marked `◌`. The item being tracked is marked `⏱` in the items list and on the plan, and a task that's started (`task start`, so it has a `start` date) with no time running against it is marked `▶`. The detail pane shows the day it was started.

forgelink defines the UDA on the command line with `rc.` overrides, so no `.taskrc` change is required. To see the URL in `task` reports as well, add:

```
uda.forgeurl.type=string
uda.forgeurl.label=Forge URL
```

With the `on-modify.timewarrior` hook installed (it is, in `~/.task/hooks`), `task start` already starts a Timewarrior interval, so forgelink only drives Taskwarrior. Without it, forgelink runs `timew start`/`stop` itself. `time = "auto"` picks between the two.

`time = "off"` turns tracking off entirely: `timew` is never run, `s`/`S` are unbound from tracking, and the footer and detail pane leave time out. `s` goes to `start_work` instead, unless the config already bound it. On a GitHub issue it sets the Status to In Progress on every Project the issue is on, with today as its Start date, and moves the parent along too if it's still in Todo. On a chunk it does the same to the chunk's issue, and on any other task it runs `task start`. An issue already In Progress is left alone, and the status line says so. Changing Project fields needs the `project` scope. Every child process gets `/dev/null` as stdin either way. A `timew` with no database asks "Create new database? (yes/no)", and with the terminal as its stdin it used to swallow every key.

Timewarrior is the truth about time. The footer timer is its open interval, and the detail pane's "today" is the sum of today's intervals for that item, so `timew move`, `retag`, `delete`, `track` or a plain `timew start` all show up within a moment. forgelink watches Timewarrior's data directory rather than polling it, and re-reads every minute regardless.

How does an interval know which item it belongs to? By tag. Whenever forgelink starts tracking, it makes sure the interval carries the item's reference (`infra!412`) as a tag of its own, which survives the title changing on the forge and is short enough to type: `timew track 9:00 - 10:30 infra!412`. Intervals from before that tag existed still count, because their description tag starts with the reference. Plain tasks are matched by their description, since `task 4` shifts as other tasks complete. When no tag names an item, the running interval is pinned on Taskwarrior's active task instead.

Plain tasks show up in the list as well, marked `TSK`: every pending or waiting task forgelink didn't create. They work like any item, so `s` tracks one and `a` annotates it. `c` also annotates, through `$EDITOR`, and `d` runs `task done` (stopping the clock first if it's the tracked task). Their annotations appear as comments in the detail pane. `priority:H/M/L` ranks like the `Priority::` labels. Under the hood Taskwarrior is just another `Forge` (`forge/taskwarrior.rs`), which is why none of the UI needed to know about it.

Annotations (`a`) go on the task and, if it is the item being tracked, on the running interval too. The Log view combines both for any day: intervals, totals per item and the notes written that day.

## Daily planning

The Plan view (the first tab) answers what I'm doing today and on each day this week. Issues and merge requests are too big to put on a day, so they get broken into chunks: plain Taskwarrior tasks of an hour or two, each pointing back at its issue. Chunks and plain tasks go on days, issues and MRs don't.

A task's do-date is its `scheduled` date, or its `due` date when nothing is scheduled. Moving a task always writes `scheduled`, so `due` stays the deadline the forge syncs. Everything else lives in three UDAs:

- `estimate`, a duration (`2h`, `1h30m`). Tasks without one count as an hour.
- `planorder`, a number that orders tasks within a day.
- `forgeparent`, the URL (or `task:<uuid>`) of the item a chunk belongs to.

As with `forgeurl`, they're defined through `rc.` overrides, so `.taskrc` needs them only to show them in `task` reports. A chunk's description starts with its issue's reference (`infra#12 write tests`), so Timewarrior intervals name the issue too.

The view has four panes:

- `week`: Monday to Friday of the plan's day, plus any weekend day with something on it. Each day shows its load against capacity, and a bar of done (`█`), still to do (`▒`) and free (`░`), red when the day is over. With `[plan] measure = "tasks"` a day reads `2/5 done` instead, its bar is scaled to the week's busiest day, and estimates disappear from task lines.
- `day`: one day's tasks in order, what's due that day, and what got done, dimmed. On today it starts with what's carried over: anything still open from an earlier day, until it's moved or done.
- `agenda`: every day after today that has tasks or deadlines.
- `backlog`: unscheduled chunks, unscheduled tasks with no chunks of their own, issues and MRs with no chunks yet (`break down`), and review requests, nearest deadline first. Anything with chunks is planned through them, so a book split into sessions leaves it like a broken-down issue. Deadlines within `warn_days` with nothing scheduled are red.

`b` breaks the selected item down in `$EDITOR`, one chunk per line:

```
[3f2a1b9c] write tests ~2h @2026-12-16
draft the migration ~1h @fri
```

The `[id]` marks an existing chunk, and new lines have none. `~` is the estimate and `@` the do-date, in any form `task calc` understands (`fri`, `eow`, `today+3d`). A line that doesn't parse reopens the editor with the errors listed at the top, and saving an empty file changes nothing, like an empty git commit message.

Deleting a line deletes that chunk. The status bar counts them and the log has each `task <uuid> delete`, and since Taskwarrior only marks a task deleted, `task <uuid> modify status:pending` brings it back.

`x` grabs the selected row (or puts it back) in any pane that lists rows, the Lists and items panes included, and `V` starts a range: move the cursor, then `x` grabs every row between. A strip above the footer names what's held. `p` drops it on the plan's day (after the cursor, in the day pane), and with nothing held `p` moves the selection by itself. Esc cancels a range, then lets go of what's held, before it clears filters.

`L` links the selected task to documentation, or anything else worth having to hand: type the URL, then a title if you like. The link is saved as a Taskwarrior annotation, `link: <url> <title>`, so `task annotate <id> -- "link: https://… Title"` adds one from the command line too. Ordinary notes that merely contain a URL aren't links. Links show in the detail pane, and in the popup Enter opens on a plan task, where `1`–`9` open them.

A GitHub issue's sub-issues are its chunks too. Each listed issue with any has them fetched, open and closed, assigned to me or not. They fold and count like chunk tasks, and a closed one is done on the day it closed. Putting a sub-issue on a day gives it a chunk task of its own, under the sub-issue.

`u` undoes the newest Taskwarrior change made from a key this session, and `C-r` redoes it. Everything a single key wrote counts as one step, so `u` after `P` deletes all the chunks it made. Undo restores each task's full export from before the step (`task import` replaces a task whole, annotations and `start` included), or deletes a task the step created. If a task has changed since (another write, or a `task sync`), nothing is written: the step is dropped and the log lists the fields that differ. Background writes (word counts, dates copied from forges) and time tracking's writes aren't journaled, and neither is anything sent to GitHub or GitLab. The history is lost on quit.

GitHub issues also carry their Project's dates: `Start date` is shown as `planned` in the detail pane, and `Target date` becomes the due date, so it shows as a deadline. `P` puts sub-issues on the plan on their Start date. On an issue it places every open sub-issue, and on a sub-issue just that one. A sub-issue that already has a chunk on a day is left where it is, and the status line counts those and any without a Start date. Reading Project fields needs the `read:project` scope (`gh auth refresh -s read:project`). Without it, forgelink warns once in the log and carries on with no Project dates.

In the Work view, chunks fold into their issue and a chunks column shows progress (`1/4 · Wed 16`, the next day one is planned). `C` lists them as rows of their own. A chunk whose issue isn't on the list stays visible either way.

The `[plan]` table sets the daily capacity, the default estimate, `warn_days`, and how many days of finished tasks to fetch (`cargo ref config --example` documents each).

## Life areas

Tasks outside coding live in Taskwarrior under `life.<area>.<slug>` projects: `life.reading.dune`, `life.cooking.miso`. The second part is the area. Forge items and every other project count as `coding`. The `areas` pane lists each area with its open and today counts: `Space` hides an area everywhere (its tasks stay on the plan, dimmed), and `Enter` narrows the items list to it.

Some areas carry fields of their own, stored as UDAs and edited with `f` in `$EDITOR`, one `key: value` per line (an empty value clears it):

- reading: `author`, `pages_total`, `page`, `words_total`, `released`, `venue`, `doi`, shown as `p. 142/412`
- watching: `released`, `runtime` (minutes), `director`, `genres`, `episodes_total`, `episode`, shown as `ep. 6/19`, or `1995 · 170 min` for a film
- listening: `artist`, `released`, `tracks`, `genres`, shown as `Radiohead · 2007`
- painting: `medium`, `size`, `reference`, shown as `oil · 40×50`
- writing: `note` (a path in the vault), `words_target`, and `words`, shown as `1,240/3,000 w`

A count that isn't a whole number is refused with its line, and nothing is written. The items list shows these in a progress column, and the detail pane lists them all.

`words` is computed. After each fetch, forgelink counts the body prose of each writing task's note (code blocks, front matter, footnotes, images, HTML and callout markers left out) and writes `words` only when the count changed. The vault is `[writing] vault`, or `$WRITING_VAULT` when that's unset.

Cooking has no fields. A dish is the parent task and each cook is a chunk of it, so the dish shows `3 attempts · Dec 20`. `d` on an attempt opens `$EDITOR` for a tasting note, which is saved as an annotation before the task is done. An empty note finishes it without one, and quitting the editor with an error leaves it open.

The `done` pane is the history side: what was finished in the last `[plan] history_days`, by day, each day headed with its count and how it splits across areas (`Thu 24 Dec · 2 done · cooking 1 · reading 1`).

A layout for this, with the work tabs swapped out:

```toml
[plan]
measure = "tasks"

[taskwarrior]
time = "off"

[[view]]
name = "Areas"
layout = { split = "row", children = [
  { pane = "areas", weight = 3 },
  { pane = "items", weight = 4 },
  { pane = "detail", weight = 3 },
] }

[[view]]
name = "Done"
layout = { split = "row", children = [{ pane = "done", weight = 3 }, { pane = "detail", weight = 2 }] }
```

## tend: lists, inbox and directory

forgelink is tend's front end (https://github.com/KaheroH/tend). Four panes read tend's UDAs and registry:

- `inbox`: notes jotted on the phone or with `w`. `m` triages one into a type (or a plain task).
- `lists`: media entries grouped by type, and within a type in progress (`▸`, with the action's state and status), in progress with nothing logged yet (`▹`: no progress and no finished chunk or session), paused (`‖`), then listed (`○`). Each type's header counts them apart (`1 in progress · 2 not begun · 4 listed`). `v` picks which types show and whether finished (`✓`) and dropped (`✗`) entries do too; the choice is saved in the state file. `+` promotes a list item (the dispatcher acts on it), resumes a paused one, or starts a finished one again, `z` pauses and resumes, `-` unmarks, and `!` retries a failed or stuck action.
- `directory`: every app in `~/.config/tend/registry.toml`, with its host, its units' health, and its types' counts.
- `app`: the selected app's units (state, next and last run), its types and their commands. `l` opens the app, through `ssh -t <host>` when it runs elsewhere, and forgelink takes the terminal back when it exits.

Items on the `inbox`, `list` or `paused` stage stay off the plan until they're promoted or dropped on a day (`x`, then `p`). Triage runs the type's lookup on htpc, so a list item has its fields before it's begun. The rows show the fields in short (`p. 142/604`, `ep. 6/19`, `1995 · 170 min`). The detail pane shows a tend item's type, stage (and phase), action state, status, ref and file, whether the action has run, the entry it repeats, its fields, the overview, the span a chunk covers and what you felt.

How an entry moves between phases is `tend::lifecycle` (see tend's README):

- `+` on a list item puts it in progress. The state is cleared only while the action has never run (`tend_acted`), so promoting again after an unmark doesn't request it twice. `b` or `J` on a listed entry promotes it first, and on a paused one resumes it.
- `z` pauses an entry in progress: it and its open chunks and sessions are unscheduled, and the chunks are held at `tend_stage:paused`, off the plan. `z` (or `+`) again resumes it, with the chunks back from today in span order on their weekdays.
- `-` unmarks an entry in progress: back to the list when nothing was logged on it (its unstarted chunks deleted), else paused.
- `d` on an entry short of its known end (p. 143 of 428) drops it: the same feelings and review as finishing, with `tend_outcome:dropped`. Tab in the feelings picker flips between finished and dropped. The Diary marks a dropped entry `✗ dropped at p. 143/428` and counts only the pages it got through; Stats has a dropped column.
- `+` on a finished or dropped entry starts it again: a new entry in progress with the work's fields (not the progress or feelings) and `tend_previous` naming the old one, which stays in the Diary.

### Tracking what you watch, hear and read

`b` on a book, paper or series (a type with `split` in the registry) asks how many pages or episodes per chunk, then replaces its open chunks with ones covering what's left, one a day from today: `Dune: pp. 143–292` today, `pp. 293–442` tomorrow, and so on. Day names after the size put the chunks only on those weekdays, week after week, starting with each day's next date (today counts): on a Friday, `5 sat sun` puts episodes 7–11 on Sat 26, 12–16 on Sun 27 and 17–19 on Sat 2 Jan. Days are English names or any prefix of three letters or more (`mon`, `thurs`, `Saturday`).

Days with no size (`daily`, `sat sun`) make open sessions instead: a `Read Dune by Frank Herbert` (or `Watch Severance`) on the next matching day, with no amount set. `d` on one asks where you stopped, and optionally how long it took (`350`, `350 40m`, `1h30m`), then feelings and a note. The session is renamed to what it covered (`Dune by Frank Herbert: pp. 293–350`), the entry's page moves to 350, and the next session goes on the next matching day after the session's own day or today, whichever is later. Reaching the last page or episode makes no next session, and the entry's own finish follows: feelings for the whole thing, then the review. Finishing an entry deletes its unfinished chunks and sessions. What's left starts after `page` or `episode` and ends at `pages_total` or `episodes_total`, so the total has to be set first (the action usually does, or `f`).

`d` on a chunk asks how it made you feel (any of `[media] feelings`, Space to pick, Enter with none is fine), then for a one-line note, which can start with the time it took (`45m The Fremen at last`). The feelings go in the chunk's `feelings` UDA, the note is an annotation, and the entry's `page` or `episode` moves up to the chunk's last, never down. `d` on the entry itself (a film, an album, a finished book) asks for feelings, then a review in `$EDITOR`: empty finishes it without one, and exiting with an error (`:cq`) keeps it open. Esc at either prompt keeps it open.

```toml
[media]
feelings = ["moved", "joyful", "comforted", "inspired", "curious", "amused", "tense",
            "unsettled", "melancholy", "angry", "bored", "drained"]
wpm = 250
words_per_page = 275
```

Time left shows in the Lists rows (`p. 500/604 · ~1.1 h left`) and the detail pane (`left  ~1.1 h at 440 wpm (measured, 4 sessions)`). A series' is the episodes left × its runtime, and a film's its runtime. A book's or paper's is the words left ÷ words a minute. Words a page are `words_total` ÷ `pages_total` when the entry has both, else `words_per_page`. Words a minute are `wpm` until 3 finished sessions or chunks of that type (book, paper) have a time, and then the words over the minutes of the last 10 of them. Fixed chunks get their time as their `estimate`.

`y` in Lists opens the list form, to add an item straight onto a list without the inbox: its type (←→ to change it), its title, and the type's own fields (a game's developer, released, genres, platforms, played and length). Tab and Shift-Tab move between fields, Enter saves and Esc closes. Counts must be whole numbers, and a refused save keeps the form open with the reason under it. The new item is at the list stage, so nothing runs until `+` promotes it. `Y` opens the form on the selected item, filled in, and writes only what changed: a new type moves it to that type's area (`life.playing.hades`).

The form's last type, "new list type…", defines one: a name, a description, an area, and how progress is counted (none, pages, episodes, time or listen). Progress needs an area that holds its fields (pages: reading's `page` and `pages_total`; episodes: watching's; time: playing's `played` and `length`; listen: reading's `played` and `length`, an audiobook's position and running time), so a type in a new area can only be listed. It's saved to tend's `types.toml` and offered at once, and the form moves on to its first item. On the personal hosts that file is in the NixOS config, so committing it shares the type with the other hosts.

`J` in the Diary or Lists logs something watched or read ad hoc, with nothing planned for it. The picker offers more of the selected book, paper or series (or the one a selected Diary row belongs to) while it's open, then something new of each type in the registry:

- More of an entry asks where you stopped, the time and the day in one line (`230 40m @ yesterday`), then feelings and a note. It becomes a finished session (`Dune by Frank Herbert: pp. 143–230`), and the entry's page or episode moves up to it. Fixed chunks still to do are split again from there, the same size on the same weekdays, starting on the day the first of them had (or today, if that's past). Open sessions are left as they are. Reaching the end leads into the entry's own finish, as `d` does.
- Something new asks for its title, with `@` and a day if it wasn't today (`Heat (1995) @ dec 20`: `yesterday`, a weekday, `dec 20` or `2026-12-20`, never one in the future). A book, paper or series then asks where you stopped and the time (`120 40m`). Leave that empty, or give only a time, if you finished it. Then feelings, then the review in `$EDITOR` for a finished one or a one-line note for a part. A finished entry goes straight into the Diary. A part is an open entry in Lists, at that page or episode, with the part as a finished session.

An audiobook (`split = "listen"`) is in the reading area with hours instead of pages: its fields are author, narrator, length, listened, released and ASIN, where a book's are pages, page, words, venue and DOI. Times are typed as `11h42m`, `11:42` or minutes, in the list form and in `f`, and stored as minutes. Its row reads `5h10m/16h10m`, a session asks for the position you stopped at (`5h10m`, or `5h10m 45m` with the time it took), `b` splits what's left into chunks of that many minutes (`120`: `5h10m–7h10m`, `7h10m–9h10m`, …), and reaching its length ends it. Stats count it under listen h.

A game counts time, not pages: a session is how long it was and a note on one line (`1h30m Beat the second boss`), added to `played`, then feelings. Its row reads `3h20m/~22h` against IGDB's time to beat, or `3h20m played` without one, and a game never finishes by reaching its length: `d` on the entry finishes it. `J` on something new takes the time played so far (`1h30m`), or nothing, or `20h done` for a finished one.

A new entry has `tend_stage:logged`, so the dispatcher never runs its action (nothing goes to Radarr, Sonarr or Lidarr) and runs the type's `lookup` instead, which fills in the year, runtime, pages and the rest. It stays off the plan like a list item. `+` promotes it like one if you want it fetched after all. Esc at any prompt, or exiting the editor with an error, logs nothing, and `u` undoes a log.

Two panes read what that leaves behind:

- `diary`: every finished entry and chunk, newest first, by month: the day, type, title, feelings and the first line of the note. `c` on a row edits what was logged with the same popups as when it was finished, filled in: feelings, then for a chunk or session its time and note on one line (`45m The water of life`; clearing the line clears both), or for a film or book its review in `$EDITOR`. The note is replaced in place, keeping its timestamp. Esc, or exiting the editor with an error, changes nothing, and `u` undoes a saved edit.
- `stats`: the same by month: finished entries by type, hours played and listened, pages and episodes (a chunk counts its span; an entry finished without chunks counts its total, less what its chunks covered), hours watched (films' runtime, and episodes × the series' runtime), hours read (the time given at `d`, else the pages at the type's speed), and the three feelings logged most. It has no cursor: the month of whatever is selected is highlighted.

A layout with both, reading from the month to the entry:

```toml
[[view]]
name = "Diary"
layout = { split = "row", children = [
  { pane = "stats", weight = 2 },
  { pane = "diary", weight = 3 },
  { pane = "detail", weight = 2 },
] }
```

A layout with the lists and the directory:

```toml
[[view]]
name = "Lists"
layout = { split = "row", children = [
  { pane = "lists", weight = 2 },
  { split = "column", weight = 1, children = [{ pane = "detail", weight = 2 }, { pane = "inbox", weight = 1 }] },
] }

[[view]]
name = "Directory"
layout = { split = "row", children = [{ pane = "directory", weight = 2 }, { pane = "app", weight = 3 }] }
```

## Small screens and phones

Below `[ui] compact_below` columns (100 by default), a view shows one pane at a time, full size, with its place and the next pane in the corner (`1/3 · Tab Detail`). `Tab` and the `C-h C-n C-e C-i` focus keys move between panes as if the screen were wide. Below 80 columns the items list drops its chunks column, which stays in the detail pane.

On my machines the rest is NixOS config (`KaheroH/nixos`):

- `modules/taskwarrior-sync`: a TaskChampion sync server on htpc, reachable only over Tailscale, and every personal host syncing to it every five minutes. The encryption secret comes from sops.
- `modules/forgelink`: forgelink and the config above on htpc and nixos, with GitHub through `gh auth token`.

From the phone, over Tailscale: `ssh htpc -t forgelink`.

## Reviewing and hiding

`R` marks the selected item reviewed: it drops out of the list until tomorrow. A count puts it off longer, so `3R` hides it for three days, and `0R` asks for a date in anything `task calc` reads (`fri`, `eow`, `+2w`, `2026-12-15`). It comes back early when something deserves another look: its pipeline failing, or any update on the forge after the review. `W` shows reviewed items alongside waiting ones, marked `✓`, and `R` on one of those brings it back for good.

The Forges pane hides whole forges: `Space` on a row drops that forge's items and epics everywhere, which is how to keep GitHub out of a work day.

Both are remembered in `~/.local/state/forgelink/state.toml`. That file is state, not config, so losing it only brings hidden things back.

## Logs

forgelink logs to `~/.local/state/forgelink/forgelink.log`, never the terminal. `FORGELINK_LOG` takes a `tracing` filter (`forgelink=trace`, `warn`). The default logs forgelink's own events at `debug`, which includes every `task`, `timew` and forge call, and libraries at `info`. Every key gets a trace ID that follows it into background jobs and child processes (as `FORGELINK_TRACE_ID`), so `grep trace_id=3f6c71bc` shows everything one key press set off. Tokens and `token_cmd` output are never logged.

## Priority and sorting

Items and epics sort by one key at a time, and the remaining keys break ties: sorting by priority still puts the sooner due of two High items first. Items sort by priority, due, updated or project, and start on updated. Epics sort by yours, priority, due, progress or updated. The items sort is shared by every items pane, because the selection follows display order. Each epics pane keeps its own.

Priority comes from labels, through the `[priority]` table in the config. Without one, `Priority::Critical/High/Medium/Low` rank 4 to 1, and anything else counts as unprioritised. Unprioritised items sort last in either direction.

## Keys

Prompts (notes, filters, dates) wrap what's typed and grow with it, up to the screen's height, and are wide enough for their title where the screen allows. Inside one, Left/Right (`C-b`/`C-f`) move by character, `C-Left`/`C-Right` (`A-b`/`A-f`) by word, Home/End (`C-a`/`C-e`) to either end, and Up/Down between wrapped rows, keeping the column. Backspace and Delete (`C-d`) remove a character, `C-w` (`A-Backspace`) the word before the cursor, `C-u` everything before it and `C-k` everything after. Enter saves and Esc cancels.

Every list keeps 10 rows visible above and below the cursor, like vim's `scrolloff=10`, and scrolls only once the cursor comes inside that margin (fewer rows on a pane under 21 rows, so the cursor stays centred). `?` in the app lists the keys for the panes in the current view, plus the ones that work everywhere, with whatever keys are actually bound. `?` again lists every key, and any other key closes it. The defaults suit classic Colemak, so `h`/`n`/`e`/`i` move left/down/up/right, where QWERTY's `h`/`j`/`k`/`l` sit. Arrows, PageUp/PageDown and Home/End always work too. The ones worth knowing up front:

```
h n e i  left / down / up / right                  g / G  top / bottom
s        start/stop tracking the selected item     a     note what you did
o Enter  open in browser                           c     comment in $EDITOR
A / M    approve / merge (asks first)              d     mark task done
/        filter                                    r     refresh
< / >    sort by previous / next key               =     invert the sort
T        group by type (MRs, issues, tasks), keeping the sort within groups
_        show/hide column headers                  Esc   cancel a range, let go, or clear filters
R        reviewed: hide until tomorrow (3R three days, 0R pick a date)
W        show waiting and reviewed items           C     list or fold chunks
Space    (forges, areas) hide a forge's or area's items
Enter    (epics, areas) narrow items to the epic or area
f        edit the task's area fields in $EDITOR
t        plan today                                 h / i  (week, day) previous / next day
H / I    move a day earlier / later                 N / E  reorder down / up
x        grab (several, any pane)                   p     drop after the cursor, or on the day
V        start a range; x then grabs all of it      p     with nothing held, moves the selection
@        schedule by date (empty unschedules)       ~     set the estimate
b        break down in $EDITOR, or split a book or series (`100`, `100 mon wed fri`, `sat sun`)
D        delete a chunk (asks first)
P        plan sub-issues on their Project start date (on an issue: all of them)
L        link the task to docs (URL, then title)
w        jot into the tend inbox                   m     triage the selected note
J        (diary, lists) log something watched, read or played ad hoc
y        (lists) add to a list, or define a list type   Y     edit the selected list item
+        promote, resume, or start again           !     retry its action
z        (lists) pause / resume                    -     (lists) unmark in progress
v        (lists) filter types, show finished and dropped
l        (directory, app) open the app
M-1..9   switch view (bare digits are a count)      Tab   next pane
[ / ]    previous / next view                       C-h C-n C-e C-i  focus the pane left / below / above / right
^w v     split side by side                        ^w s  split stacked
^w c     close pane                                ^w n  new view
```

`C-i` needs a terminal that speaks the kitty keyboard protocol (kitty, WezTerm, foot, Ghostty, recent Alacritty), because everywhere else Ctrl-i and Tab are the same byte. forgelink turns the protocol on when the terminal has it. Elsewhere `C-i` arrives as Tab and focuses the next pane, and the log says which one you got.

In WezTerm the same keys can cross between forgelink's panes and the terminal's, the way vim-tmux-navigator does for tmux. While it runs, forgelink titles its pane `forgelink` (and sets the user var `forgelink` to `1`), so a WezTerm binding can pass `C-h C-n C-e C-i` through to it. When there's no forgelink pane in that direction, it runs `wezterm cli activate-pane-direction` itself, which reaches the GUI from inside WSL too. Titles are used because Windows' ConPTY passes them to WSL panes, where user vars may not arrive. Moving back into forgelink returns you to the pane you were on, and the WezTerm config forwards `C-i` as Ctrl-Alt-i (Alt-Tab to forgelink), since a plain `C-i` would arrive as Tab. Both sides wrap at the edges like tmux, and ties go to the pane you were on last. Outside WezTerm none of this happens.

Any of them can be rebound under `[keys]`, by action name. A binding replaces that action's keys, `[]` unbinds it, and two actions on one key is an error at startup:

```toml
[keys]
down = ["j", "C-j"]
up = "k"
delete = []
```

Keys are written as one character, or `Enter`, `Esc`, `Tab`, `S-Tab`, `Space`, `Backspace`, `Up`, `Down`, `Left`, `Right`, `PageUp`, `PageDown`, `Home` or `End`, with `C-` or `A-` in front for Ctrl or Alt. Digits (a count), `M-1`–`M-9`, `^c` and the `^w` window keys aren't in the map, so binding a digit is an error too, and the action names are in `crates/reference/src/keys.rs`.
