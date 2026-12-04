# haven

haven is a hotkey-driven radial menu for the desktop. A global hotkey opens a ring of slots around
the pointer; moving toward a slot and releasing (or tapping and moving) runs its action. The core
only knows a few basic actions (run, open, keys, text, chain, submenu); everything else is meant
to come from plugins. Windows is the first target, Linux (KDE Plasma on Wayland) is planned.

Status: the core works on Windows (hotkeys, tap / hold / type, nested wheels, search, plugins,
live config reload). Linux is not supported yet.

## Layout

- `crates/haven-api` shared types: configuration model, actions, hotkeys, diagnostics
- `crates/haven-config` parsing and validation of `config.toml`, file loading, change watcher
- `crates/haven-app` the `haven` executable
- `crates/haven-core` menu state machine, plugin supervisor and search, without IO
- `crates/haven-protocol` plugin wire protocol and manifest; `crates/haven-host` plugin processes
- `crates/haven-platform-win` Windows hotkeys, input, overlay windows and tray
- `crates/haven-ui` wheel renderer and text panels
- `crates/haven-plugin-sdk` crate for plugin authors; `plugins/demo` example plugin
- `crates/haven-testkit` test helpers

## Build and test

```
cargo build --workspace -j 4
cargo test --workspace -j 4
cargo clippy --workspace --all-targets -j 4 -- -D warnings
```

## Command line

```
haven                 start (does nothing if haven is already running)
haven open <menu>     open the menu, or close it if it is open
haven state           print the state of the running instance as JSON
haven reload          reload config.toml
haven quit            stop the running instance
```

The configuration lives in `%APPDATA%\haven\config.toml` (Linux: `$XDG_CONFIG_HOME/haven`); a
commented default is written on first start. `--config-dir <dir>` or the `HAVEN_CONFIG`
environment variable select another directory. The log is `state/haven.log` inside it.

## Restart after a crash

When haven starts it also starts a tiny helper process (`haven --guard <pid>`, about 1 MB of
memory) that watches it. If haven crashes, or its main thread stops answering for about ten
seconds, the helper ends it if needed and starts it again with the same options, after a short
pause (none, 1 s, 3 s, then 10 s). After 5 restarts within a minute it gives up and shows a
message. Quitting from the tray menu or with `haven quit` is not a crash and is never restarted;
ending haven in Task Manager is, so use Quit. Every restart and its cause are written to the log.

## Plugins

Features beyond the basic actions come from plugins: a folder with a `plugin.toml`, either
manifest-only or with a resident program that talks JSON-RPC over stdio (a Rust SDK is in
`crates/haven-plugin-sdk`, an example in `plugins/demo`). How to write one, the manifest and
protocol reference and a porting guide: [docs/plugins.md](docs/plugins.md).
