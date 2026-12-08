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
next_steps.rs, sort.rs, review.rs          ← pure functions
```

`trace.rs` sits beside every layer: the log file, and the trace ID each key press carries into background jobs and child processes.

Why bother? Because the bottom two layers are where the interesting logic lives, and keeping them free of I/O is what makes them testable. `cargo test -p forgelink-reference` runs in milliseconds and covers next-step rules, item merging, Timewarrior parsing and layout-tree surgery, none of which needs a network or a terminal.

## Reading order

1. `model.rs` – `WorkItem` is the one shape every forge produces. Note that `RemoteId` keeps forge-specific ids opaque: GitLab puts a numeric project id there, GitHub puts `owner/repo`, and only the forge that wrote it ever reads it back.
2. `next_steps.rs` and `sort.rs` – `next_steps.rs` is a single `suggest(&WorkItem) -> Vec<NextStep>`. This is the most personal file in the app, so change the rules to match how you actually work. `sort.rs` is its sibling: a primary key plus a tie-breaking chain over the rest, and the label → priority mapping.
3. `forge/mod.rs`, then `gitlab.rs` – the `Forge` trait and one implementation. `github.rs` is the same idea against a different API, and comparing the two shows what the trait is abstracting.
4. `tracker/` – shelling out to `task` and `timew`. Both have stable JSON exports, which beats parsing their reports. Timewarrior is the source of truth for time, and `tracker::belongs_to` is the one rule tying an interval to an item.
5. `app.rs` – state, and the `Msg` channel background jobs report on.
6. `ui/layout.rs` – the pane tree. Small, pure, and tested.
7. `ui/view.rs` and `ui/panes/` – a view owns a tree and its panes, and each pane is a `Pane` trait object.
8. `ui/mod.rs` – the event loop, and the `Command` enum every key turns into. `ui/keys.rs` holds the global bindings and the count prefix, `ui/modal.rs` the popups.

## Decisions worth questioning in your own version

The UI thread is synchronous. It polls crossterm with a 250 ms timeout, drains the `Msg` channel, and draws. Async work runs on a tokio runtime the UI thread never awaits. The alternative is an async loop over crossterm's `EventStream` with `tokio::select!`, which is more common in ratatui templates. I went sync because handing the terminal to `$EDITOR` for comments is trivial when only one thread reads stdin. With `EventStream`, a background reader can swallow keystrokes meant for the editor unless you stop it first.

Keys become `Command`s and only `Ui::execute` acts on them. Panes return a `Command` rather than mutating state, the same idea as Elm's messages or Redux actions. It means a pane can't do anything the rest of the app doesn't know about, and every effect has one place to set a breakpoint.

Panes get `&AppState`, never `&mut`. Shared state such as the selection and filter lives in `AppState`, so the items and detail panes can't disagree. Pane-local state such as a scroll offset lives in the pane.

`Forge` uses `#[async_trait]`. Native `async fn` in traits works, but such traits aren't object safe yet, and the app wants `Vec<Arc<dyn Forge>>` built from config. The alternatives are an enum of forges (no trait objects, but every new forge touches the enum) or generics (no runtime list).

GitLab costs 2 extra requests per MR, because the list endpoint omits the pipeline and approvals. GraphQL would get everything in a single query. That's a good exercise, and it changes nothing above `forge/`.

Tracking follows Timewarrior by watching its data directory with `notify` and re-reading after a 200 ms settle, rather than polling. The watcher calls back on its own thread, so it only sends a `Msg` and `App` decides what to do with it, the same as any background job.

Reviews live in a state file instead of Taskwarrior. Reusing `wait` would have meant a task for every item glanced at, and `sync_dates` would fight it whenever the forge has a start date. A review records what the item looked like (its TODO, its pipeline, the time), so `review::Review::lapsed` can tell when it deserves another look.

Forge data is never cached to disk, so startup always waits on the network. Persisting the last fetch (e.g. to `~/.cache/forgelink/`) and refreshing in the background would make startup instant.

One Rust lesson from writing this: `tokio::try_join!(self.get(&format!(…)), …)` doesn't compile. The `String` is a temporary dropped at the end of the statement, but the future borrowing it lives until it's awaited. That's why `get` takes `impl Into<String>` and owns its path.

## Extending

`forge/taskwarrior.rs` shows how far "forge" stretches: plain Taskwarrior tasks come in through the same trait, so refreshing, routing `d` and `c`, and the Forges pane needed no changes.

Adding a forge takes a struct implementing `Forge` in `forge/`, one match arm in `forge::build`, and a `[[forge]]` block with the new `kind`. `comments` has a default that returns nothing, so a new forge can start with just `fetch` and `perform`.

Comments are the one thing fetched lazily. `App::load_comments` waits until the selection has rested for 300 ms, fetches for that item only, and keeps the result until the item's `updated_at` changes. That's the pattern to copy for anything else that's too expensive to fetch per row on every refresh.

Adding a pane takes a struct implementing `Pane` in `ui/panes/` and an entry in `REGISTRY`. It then shows up in the `^w v`/`^w s`/`^w n` pickers and can be named in `[[view]]` layouts.

Adding a next step is a rule in `suggest` plus a test next to the others. If it needs data the model lacks, add a field to `MrStatus` or `WorkItem` and fill it in each forge.

Adding a keybinding means adding a `Command` variant, matching it in `global_key` (or a pane's `handle_key`), handling it in `Ui::execute`, and listing it in `KEYS` so `?` shows it.
