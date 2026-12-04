# haven

haven is a hotkey-driven radial menu for the desktop. A global hotkey opens a ring of slots around
the pointer; moving toward a slot and releasing (or tapping and moving) runs its action. The core
only knows a few basic actions (run, open, keys, text, chain, submenu); everything else is meant
to come from plugins. Windows is the first target, Linux (KDE Plasma on Wayland) is planned.

This repository is at an early stage: configuration loading, logging, single-instance handling and
the command line exist; windows and hotkeys do not yet.

## Layout

- `crates/haven-api` shared types: configuration model, actions, hotkeys, diagnostics
- `crates/haven-config` parsing and validation of `config.toml`, file loading, change watcher
- `crates/haven-app` the `haven` executable
- `crates/haven-protocol`, `haven-core`, `haven-host`, `haven-platform-win`, `haven-ui`,
  `haven-plugin-sdk`, `haven-testkit`, `plugins/demo` placeholders for later work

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

## Plugins

Features beyond the basic actions come from plugins: a folder with a `plugin.toml`, either
manifest-only or with a resident program that talks JSON-RPC over stdio (a Rust SDK is in
`crates/haven-plugin-sdk`, an example in `plugins/demo`). How to write one, the manifest and
protocol reference and a porting guide: [docs/plugins.md](docs/plugins.md).
