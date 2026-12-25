# forgelink-reference

How the reference app is put together, in the order worth reading it.

## Layers

Each layer only knows about the ones below it:

```
ui/          views, panes, keys            ← drawing and input
app.rs       state + background jobs       ← no drawing
forge/       GitLab, GitHub over HTTP      ← I/O
tracker/     task and timew CLIs           ← I/O
store.rs     the state file                ← I/O
model.rs     WorkItem and friends          ← plain data
next_steps.rs, sort.rs, review.rs, plan.rs,
area.rs, fields.rs, wordcount.rs            ← pure functions
```

`trace.rs` sits beside every layer: the log file, and the trace ID each key press carries into background jobs and child processes.

Why bother? Because the bottom two layers are where the interesting logic lives, and keeping them free of I/O is what makes them testable. `cargo test -p forgelink-reference` runs in milliseconds and covers next-step rules, the planning rules and breakdown format, item merging, Timewarrior parsing and layout-tree surgery, none of which needs a network or a terminal.

## Reading order

1. `model.rs` – `WorkItem` is the one shape every forge produces. Note that `RemoteId` keeps forge-specific ids opaque: GitLab puts a numeric project id there, GitHub puts `owner/repo`, and only the forge that wrote it ever reads it back.
2. `next_steps.rs` and `sort.rs` – `next_steps.rs` is a single `suggest(&WorkItem) -> Vec<NextStep>`. This is the most personal file in the app, so change the rules to match how you actually work. `sort.rs` is its sibling: a primary key plus a tie-breaking chain over the rest, and the label → priority mapping.
3. `plan.rs`, then `plan/editor.rs` – the planning rules. `Plan::build` takes every row and today's date and sorts tasks into carried over, days, deadlines and the backlog, and `shift`, `place` and `reorder` work out what a move writes, without writing it. `planorder` values are midpoints between neighbours, so a move touches one task until the gaps run out and the day is renumbered. `editor.rs` turns a parent's chunks into the text `b` opens in `$EDITOR` and parses the saved file back into creates, edits and deletes.
4. `area.rs`, `fields.rs`, `wordcount.rs` – life areas. `area::of` reads the area off a project (`life.reading.dune` is `reading`, anything else `coding`), `fields.rs` holds each area's UDAs, their `progress()` text and the `f` editor's format, and `wordcount.rs` counts a note's body prose with pulldown-cmark. `app/words.rs` is the one place those counts are read from disk and written back.
5. `forge/mod.rs`, then `gitlab.rs` – the `Forge` trait and one implementation. `github.rs` is the same idea against a different API, and comparing the two shows what the trait is abstracting.
6. `tracker/` – shelling out to `task` and `timew`. Both have stable JSON exports, which beats parsing their reports. Timewarrior is the source of truth for time, and `tracker::belongs_to` is the one rule tying an interval to an item.
7. `app.rs`, then `app/planning.rs` – state, and the `Msg` channel background jobs report on. Plan moves change `rows` straight away, so the panes redraw before Taskwarrior has answered, then queue the write. Writes go through one queue, in order, because two `task modify` calls racing on one task can land in either order. Once the queue drains, only the Taskwarrior source is fetched again, which confirms the changes or takes back a failed one. Fetching between two writes would briefly undo the second one on screen, which is why it waits.
8. `ui/layout.rs` – the pane tree. Small, pure, and tested. A child is either weighted or a fixed `size`, which is how the week strip stays six rows tall.
9. `ui/view.rs` and `ui/panes/` – a view owns a tree and its panes, and each pane is a `Pane` trait object.
10. `keys.rs`, then `ui/mod.rs` – the keymap that turns keys into `Action`s, the event loop, and the `Command` enum every action turns into. `ui/keys.rs` says what an action means when no pane claims it and handles the count prefix, and `ui/modal.rs` holds the popups.

## Decisions worth questioning in your own version

The UI thread is synchronous. It polls crossterm with a 250 ms timeout, drains the `Msg` channel, and draws. Async work runs on a tokio runtime the UI thread never awaits. The alternative is an async loop over crossterm's `EventStream` with `tokio::select!`, which is more common in ratatui templates. I went sync because handing the terminal to `$EDITOR` for comments is trivial when only one thread reads stdin. With `EventStream`, a background reader can swallow keystrokes meant for the editor unless you stop it first.

Keys become `Action`s through the keymap, actions become `Command`s, and only `Ui::execute` acts on them. Panes return a `Command` rather than mutating state, the same idea as Elm's messages or Redux actions. It means a pane can't do anything the rest of the app doesn't know about, and every effect has one place to set a breakpoint.

Panes get `&AppState`, never `&mut`. Shared state such as the selection and filter lives in `AppState`, so the items and detail panes can't disagree. Pane-local state such as a scroll offset lives in the pane.

`Forge` uses `#[async_trait]`. Native `async fn` in traits works, but such traits aren't object safe yet, and the app wants `Vec<Arc<dyn Forge>>` built from config. The alternatives are an enum of forges (no trait objects, but every new forge touches the enum) or generics (no runtime list).

GitLab costs 2 extra requests per MR, because the list endpoint omits the pipeline and approvals. GraphQL would get everything in a single query. That's a good exercise, and it changes nothing above `forge/`.

Tracking follows Timewarrior by watching its data directory with `notify` and re-reading after a 200 ms settle, rather than polling. The watcher calls back on its own thread, so it only sends a `Msg` and `App` decides what to do with it, the same as any background job.

Reviews live in a state file instead of Taskwarrior. Reusing `wait` would have meant a task for every item glanced at, and `sync_dates` would fight it whenever the forge has a start date. A review records what the item looked like (its pipeline, the time), so `review::Review::lapsed` can tell when it deserves another look.

Forge data is never cached to disk, so startup always waits on the network. Persisting the last fetch (e.g. to `~/.cache/forgelink/`) and refreshing in the background would make startup instant.

`plan.rs` reads `app::Row` (a `WorkItem` with its next steps and priority) because that's what the panes hold, which bends the layering above: a pure module reaching up into `app.rs`. `Row` is plain data, so nothing breaks, but moving it into its own module below both would make the diagram true again.

One Rust lesson from writing this: `tokio::try_join!(self.get(&format!(…)), …)` doesn't compile. The `String` is a temporary dropped at the end of the statement, but the future borrowing it lives until it's awaited. That's why `get` takes `impl Into<String>` and owns its path.

## Extending

`forge/taskwarrior.rs` shows how far "forge" stretches: plain Taskwarrior tasks come in through the same trait, so refreshing, routing `d` and `c`, and the Forges pane needed no changes.

Adding a forge takes a struct implementing `Forge` in `forge/`, one match arm in `forge::build`, and a `[[forge]]` block with the new `kind`. `comments` has a default that returns nothing, so a new forge can start with just `fetch` and `perform`.

Comments are the one thing fetched lazily. `App::load_comments` waits until the selection has rested for 300 ms, fetches for that item only, and keeps the result until the item's `updated_at` changes. That's the pattern to copy for anything else that's too expensive to fetch per row on every refresh.

Adding a pane takes a struct implementing `Pane` in `ui/panes/` and an entry in `REGISTRY`. It then shows up in the `^w v`/`^w s`/`^w n` pickers and can be named in `[[view]]` layouts.

The plan panes (`week`, `day`, `agenda`, `backlog`) share `ui/panes/planning.rs`. None of them keeps a selection of its own: a `Cursor` highlights whichever row `AppState::selected` points at, so picking a task in the day pane shows it in the detail pane and the other way round. A pane builds a `Listing` (lines, plus which of them are rows) and hands it to the cursor to draw. A new plan pane, say a month grid, needs that and a `Plan` built from the state, and moves come for free, because `H`/`I`, `x`/`p` and `@` are global commands acting on the selection. The one thing a pane may want to supply is where a drop lands, by answering `Action::Drop` with its own `Command::Drop`. Otherwise `p` drops at the end of the plan's day.

A planning rule belongs in `plan.rs`, with a test, rather than in a pane. The panes only draw what `Plan` decided, which is why the week strip and the day title can't disagree about a day being over.

Adding a next step is a rule in `suggest` plus a test next to the others. If it needs data the model lacks, add a field to `MrStatus` or `WorkItem` and fill it in each forge.

Adding a keybinding means adding an `Action` with a default key in `keys.rs`, a `Command` variant, turning the action into the command in `global` (or a pane's `handle`), handling the command in `Ui::execute`, and adding a line to `HELP` so `?` shows it. Keys are never matched directly outside `keys.rs`: panes see actions, which is what lets `[keys]` rebind anything and keeps the footer and help honest.
