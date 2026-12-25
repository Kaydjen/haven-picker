# Writing haven plugins

haven is a hotkey radial menu. The core only knows how to open the ring, read your pointer and run a
few basic actions. Everything else (translating text, searching, showing a card) comes from
plugins. This guide is enough to write one without reading haven's source.

Reference code: `crates/haven-protocol` (protocol and manifest), `haven-host` (process host),
`haven-plugin-sdk` (Rust SDK), `plugins/demo` (an example using every `host.*` call). Features the manifest
accepts but the application does not act on yet are marked **not supported yet**.

Contents: 1 Kinds - 2 Quick start - 3 plugin.toml - 4 Protocol v0 - 5 Host API (5.5 the centre
of the wheel) - 6 Reserved - 7 Other languages - 8 Porting a tray app - 9 Troubleshooting

---

## 1. What a plugin is

A slot of the ring runs an **action**. There are three ways to get an action, from simplest to
most powerful:

| Kind | What it is | Use it when |
|---|---|---|
| Core action in `config.toml` | A slot with `action = { type = ... }`: `run`, `open`, `keys`, `text`, `chain`, `submenu`, `builtin` | You only start a program, open a URL, type keys or text. No plugin needed. |
| Declarative plugin | A folder with only `plugin.toml`: a named list of actions in the same shapes. No process. | You want to ship a reusable set of actions or a one-shot script (e.g. `run` a script). |
| Resident rpc plugin | A program that haven starts and talks to over stdin/stdout (JSON-RPC 2.0). | You need your own logic, state, a window, streaming search results, or to call the host (selection, clipboard, toast, card). |

Core action examples (all go into a slot of `config.toml`):

```toml
action = { type = "run", exe = "wt.exe", args = [] }
action = { type = "open", target = "https://example.com" }
action = { type = "keys", keys = "Ctrl+Shift+T" }
action = { type = "text", text = "best regards" }
action = { type = "chain", steps = [ { type = "keys", keys = "Ctrl+C" }, { type = "open", target = "https://example.com" } ] }
action = { type = "builtin", name = "reload" }        # settings | reload | quit | search | back
action = { type = "plugin", plugin = "demo", action = "toast", params = { text = "hi" } }
```

(`submenu` holds a list of slots in `items`.) The last line is how a slot points at a plugin
action; `params` is an optional table passed to the plugin.

Rule of thumb: if the whole feature is "start this program with these arguments", use a `run`
slot. If you want a reusable package, use declarative. If you must keep state, show UI, or react
to the selection or a search, write an rpc plugin.

A plugin never draws in the ring itself (in v0). It supplies actions, search rows, and calls into
the host. Its slot's label and icon come from `config.toml` and `plugin.toml`, so the ring opens
with no plugin contact.

---

## 2. Quick start (Rust)

### 2.1 The program

`Cargo.toml` of the plugin (the SDK is in the haven source tree and is not published; depend on
it by path; `<haven checkout>` is the folder where you cloned haven):

```toml
[package]
name = "hello-plugin"
version = "0.1.0"
edition = "2024"

[dependencies]
haven-plugin-sdk = { path = "<haven checkout>/crates/haven-plugin-sdk" }
serde_json = "1"

# Only when the plugin folder lies inside the haven repository tree: this empty table makes the
# plugin its own workspace. Without it cargo looks upwards, finds haven's workspace and refuses
# to build ("current package believes it's in a workspace when it's not").
[workspace]
```

`src/main.rs`: one action (`hello`) and one search provider:

```rust
use haven_plugin_sdk::protocol::rpc::RpcError;
use haven_plugin_sdk::protocol::{ActionInvokeParams, SearchItem, SearchQueryParams};
use haven_plugin_sdk::{CancelToken, Ctx, Plugin, SearchSink, ok};
use serde_json::{Value, json};

fn invoke(ctx: &Ctx, req: ActionInvokeParams, _cancel: &CancelToken) -> Result<Value, RpcError> {
    match req.action.as_str() {
        "hello" => {
            // Ask the host for the selection of the window that had focus (needs the
            // "selection" capability). `req.context.selection` is not filled in today.
            let sel = ctx.selection_get()?.unwrap_or_default();
            ctx.toast_nowait(&format!("hello, selection is {sel:?}"));
            Ok(ok()) // "accepted"; long work continues on your side
        }
        other => Err(RpcError::invalid_params(format!("unknown action {other}"))),
    }
}

fn search(_ctx: &Ctx, req: SearchQueryParams, sink: &SearchSink, _c: &CancelToken)
    -> Result<(), RpcError>
{
    let item = SearchItem {
        id: "1".into(),
        title: format!("Hello {}", req.query),
        subtitle: Some("from hello-plugin".into()),
        icon: None,
        score: 1.0,
        action: json!({ "type": "open", "target": "https://example.com" }),
        actions: Default::default(),
        new: false,
        loading: false,
        copy_text: None,
        fill_text: None,
    };
    sink.send(vec![item]); // returns false once the search was cancelled: stop then
    Ok(())                 // the SDK sends the final {search_id, done: true}
}

fn main() {
    let code = Plugin::new("Hello").on_invoke(invoke).on_search(search).run();
    std::process::exit(code);
}
```

What the SDK does for you: runs the stdin loop, answers `initialize` (checks the protocol
version, announces `actions` and `search` according to the handlers you set), flushes every line,
runs each `action.invoke` and `search.query` on its own thread, sets the `CancelToken` on
`$/cancelRequest`, turns a panic in a handler into an error reply, and ends on `exit` or when stdin
closes. Other builder methods: `on_initialize(|ctx, init| ...)` (return `Err` to refuse),
`on_settings_changed(|ctx, values| ...)`. `Ctx` has `toast`, `toast_kind`, `toast_nowait`,
`toast_kind_nowait`, `open`,
`clipboard_get/set`, `selection_get`, `paste`, `perform`, `menu_show`, `card_show`, `log`,
`settings()` and `init()`. Host calls block the calling thread until the core answers, so make
them from a handler thread (handlers already are).

Note that `ctx.toast` is such a blocking call: it returns only after haven answered, and that
delays your answer to `action.invoke` (which has a deadline, section 4.6). When you only want to
show a message and carry on, use `ctx.toast_nowait(text)`: it sends the toast as a notification
(section 5) and returns at once, with no result and no error.

### 2.2 The manifest

`plugin.toml` next to the executable:

```toml
id = "hello"
name = "Hello"
version = "0.1.0"
protocol_version = 0
kind = "rpc"
keyword = "h"                       # optional: "h <text>" scopes search to this plugin
capabilities = ["toast", "selection"]   # host calls you want to make

[rpc]
exe = "hello-plugin"                # ".exe" is added on Windows if the bare name is missing

[[actions]]
id = "hello"
label = "Hello"
glyph = "H"
action = { type = "plugin", plugin = "hello", action = "hello" }

[search]                            # presence of [search] means: this plugin serves search
```

A slot that uses it, in `config.toml`:

```toml
[[menus.main.slots]]
id = "hello"
label = "Hello"
action = { type = "plugin", plugin = "hello", action = "hello" }
```

### 2.3 Where to put it, and discovery rules

Put the folder in a plugin directory: `<plugin dir>\hello\plugin.toml` and the executable beside
it (or give a path in `exe`). haven scans, in this priority order: the directory set by
`[plugins] dir = "..."` in `config.toml` (use an absolute path), `plugins\` in the config directory
(`%APPDATA%\haven` on Windows, `~/.config/haven` on Linux), and `plugins\` next to `haven.exe`.
On Linux the same names apply with `/` and without `.exe`.

Three plugins are bundled. The app launcher (`plugins/launcher`, executable `launcher-plugin.exe`)
and the calculator (`plugins/calc`, executable `calc-plugin.exe`) start with haven; the music player
(`plugins/music`, executable `music-plugin.exe`) starts when a menu has `centre = "music"` (5.5). In an
installed layout put each plugin's folder (`plugin.toml` and its `.exe`) in `plugins\` next to
`haven.exe`. In a source checkout `cargo build` is enough: it builds `haven.exe` and the bundled
plugin executables into `target\<profile>`, and `haven.exe` also scans the `plugins` folder of the
checkout (found by walking up from the program's folder) and takes each plugin's program from its
own folder. When `target` is somewhere else, copy `plugins\launcher`, `plugins\calc` and
`plugins\music` next to `haven.exe` together with their executables.

The launcher has two settings, written in `config.toml` under `[plugins.launcher]` (see
`config-reference.toml`): `folders` (your own folders with portable programs, separated by `;`)
and `data_dir` (where it keeps its list of programs, icons and history; by default
`%APPDATA%\haven\state\launcher`, on Linux `~/.local/state/haven/launcher`). It also finds packaged
apps (MSIX) and the Recycle Bin; on Linux the programs of the application menu, Flatpak ones too,
and the Trash.

Typing "bin", "trash" or "корзина" shows two rows: "Recycle Bin" opens it, "Empty Recycle Bin"
deletes everything in it through the usual Windows dialog. On Linux the rows are about the Trash,
and a KDE window asks before it is emptied.

Rules of the scan (`haven_host::discover`):

- Every **immediate subdirectory** of a plugin directory that holds a file named `plugin.toml`
  is a plugin. Deeper nesting is not searched. A missing directory is skipped silently.
- The first directory that provides an `id` wins; a later duplicate is reported as an issue, not
  loaded.
- A manifest that cannot be used is reported with its reason and does not stop the others:
  unreadable or invalid TOML, an `id` outside `a-z 0-9 - _`, a `protocol_version` other than the
  build's (0), or `kind = "rpc"` without an executable for this OS.
- Directories are scanned at start and on every reload. A plugin found on a reload becomes
  available (and is prestarted if it asks). A removed plugin stays known until haven restarts; a
  changed manifest of a known plugin is read at that plugin's next start.
- A plugin with `prestart` is started 10 s after haven starts (several: 0.4 s apart), so startup
  stays fast.

### 2.4 Testing

1. Build your plugin, put the folder in the plugin directory, add a slot to `config.toml`.
2. Run `haven`, then `haven reload` after every config change or after adding a plugin folder (a
   changed manifest or executable of a known plugin needs `haven quit` and a new start). A reload
   also gives plugins in the `failed` state a fresh start.
3. `haven state` prints the running instance as JSON, including the state of every plugin
   (`id`, `state`, `error`). `state` is exactly one of `NotSpawned`, `Starting`, `Ready`,
   `Restarting(n)` (`n` is the number of crashes in a row, for example `Restarting(2)`),
   `Failed` or `Disabled`.
4. Logs: the main log is `state\haven.log` in the config directory (rotated at 1 MiB to
   `haven.log.1`). Everything the plugin writes to **stderr** is appended to
   `state\plugins\<id>.log` in the config directory, with the same 1 MiB cap and one rotation
   (`<file>.1`).
5. Without the app you can test the protocol by hand: run your exe and type lines (section 7), or
   use `plugins/demo` (`cargo build -p haven-plugin-demo`) as a model. The demo exercises every
   call: toast, echo of the whole context, a slow action, a crash, a hang, its own window, a card,
   and a streaming search.

---

## 3. `plugin.toml` reference

Unknown keys are ignored. The settings the user gives live in `config.toml` under
`[plugins.<id>]`, not here.

| Key | Type | Default | Meaning |
|---|---|---|---|
| `id` | string, required | | Stable id, only `a-z 0-9 - _`. Used in slots (`plugin = "<id>"`) and as the settings table name. |
| `name` | string, required | | Display name. |
| `version` | string, required | | Your version (free text). |
| `protocol_version` | int, required | | Must be `0`. Another value: the plugin is rejected at discovery with a reason. |
| `min_host_version` | string | none | Oldest haven you support. Read but **not enforced yet**. |
| `kind` | `"rpc"` or `"declarative"`, required | | See section 1. |
| `keyword` | string | none | Search scope word: `"d "` + text searches only this plugin (Tab in search scopes it too). |
| `prestart` | bool | `true` if `[search]` exists, else `false` | Start shortly after haven starts. Lazy plugins start on first use (an action waits for the start, up to 10 s). Only `rpc` plugins are started. |
| `keep_open_on_blur` | bool | `false` | Keep the unpinned search panel open (unfocused, without keyboard capture) when clicking outside or switching windows. Overridable per plugin under `[plugins.<id>]` in `config.toml`. |
| `capabilities` | list of strings | `[]` | Host API groups you ask for (section 5). All of them are granted; the user cannot restrict them yet. `initialize.capabilities_granted` lists them. Valid: `toast open clipboard selection paste perform menu card log hub`. An unknown name makes the manifest invalid. |

`[rpc]` (rpc plugins only):

| Key | Type | Default | Meaning |
|---|---|---|---|
| `exe` | string | none | Relative to the plugin folder (absolute allowed). If it does not exist and the OS adds a suffix, `exe + ".exe"` is tried. |
| `args` | list of strings | `[]` | Command-line arguments. |
| `[rpc.windows]` / `[rpc.linux]` | `exe`, `args` | inherit | Override of `exe` and/or `args` for that OS. |

The process starts with the plugin folder as working directory, with no console window on Windows,
and `stdin`, `stdout`, `stderr` piped. An rpc plugin needs an `exe` for the current OS (base or
OS table) or it is rejected.

`[[actions]]` (zero or more): actions slots can reference without any contact with the plugin.

| Key | Type | Default | Meaning |
|---|---|---|---|
| `id` | string, required | | Action id; this is the `action` your `action.invoke` receives. |
| `label` | string, required | | Label shown in the ring. |
| `icon` | string | none | Icon file relative to the plugin folder. |
| `glyph` | string | none | Short text drawn instead of an icon (one or two characters). |
| `action` | inline table | `{ type = "plugin", action = <id> }` | What it does. For your own actions write the full form `{ type = "plugin", plugin = "<your id>", action = "<id>" }` as the demo does. Any core action works too (declarative plugins use `run`, `open` ...). |

`[search]` (optional; its presence means "serves search"):

| Key | Type | Default | Meaning |
|---|---|---|---|
| `regex` | string | none | Routing pattern. **Not supported yet** (ignored: the plugin is asked for every query). |
| `isolate` | bool | `false` | **Not supported yet** (ignored). A keyword already scopes the search to the plugin. |
| `command` | list of strings | `[]` | Declarative search. **Not supported yet**: only `rpc` plugins serve search. |

`[[settings]]` (zero or more): schema for the values the user may set under `[plugins.<id>]`.

| Key | Type | Default | Meaning |
|---|---|---|---|
| `key` | string, required | | Setting name. |
| `type` | `"string"`, `"bool"`, `"int"`, `"number"`, required | | Value type. |
| `default` | any | none | Default when the user sets nothing. |
| `label` | string | none | Human label for a future settings window. |

The values arrive as a JSON object in `initialize.settings` and later in `settings.changed`.
`[plugins.<id>]` also accepts `enabled = false` to turn the plugin off and `keep_open_on_blur = true` / `false` to override the manifest blur behaviour.

Where the user writes them: in `config.toml`, in the table named with your plugin id:

```toml
[plugins.hello]
greeting = "hi"      # one of your [[settings]]
# enabled = false    # turns the plugin off
```

`config.toml` holds only what the user changed; the file `config-reference.toml` next to it lists
every setting of haven (the `[plugins]` section at its end shows this table) and is rewritten by
haven at every start. Describe your own settings in your plugin's README: the reference cannot
know them. The settings window shows rows for the bundled plugins only; for yours it has the page
with the file itself.

`[deadlines]` (all optional, milliseconds; see section 4.6 for what they do). haven honours them:
both the process host and the supervisor use your values. A value outside the allowed range is
moved to the nearest bound (`first_initialize_ms` and `initialize_ms` 500 to 120000, `invoke_ms`
200 to 120000, `search_ms` 100 to 30000, `kill_grace_ms` 50 to 10000):

| Key | Default |
|---|---|
| `first_initialize_ms` | 15000 |
| `initialize_ms` | 5000 |
| `invoke_ms` | 10000 |
| `search_ms` | 1500 |
| `kill_grace_ms` | 500 |

Per-OS: only `[rpc.windows]` and `[rpc.linux]` exist in the manifest. Per-slot OS variants
(`[menus.<m>.slots.windows]`) belong to `config.toml`.

Declarative example (no process; this is `plugins/demo/declarative/plugin.toml`):

```toml
id = "demo-declarative"
name = "Demo (declarative)"
version = "0.1.0"
protocol_version = 0
kind = "declarative"
keyword = "dd"

[[actions]]
id = "docs"
label = "Open the docs"
glyph = "D"
action = { type = "open", target = "https://example.com" }
```

---

## 4. Protocol v0

### 4.1 Framing

- The plugin's **stdin** receives messages from haven, its **stdout** carries messages to haven.
- JSON-RPC 2.0. **One JSON object per line**, UTF-8, terminated by `\n` (`\r\n` is tolerated,
  blank lines are ignored). Never pretty-print. Every object has `"jsonrpc":"2.0"`.
- A line may be at most **1 MiB** (1048576 bytes, without the newline).
- **Flush after every line.**
- **stdout is protocol only.** Anything else (a print, a library banner) is a protocol error and
  the plugin is killed. Log to **stderr**.
- Request ids may be numbers or strings (yours to the host). haven's ids to you are numbers.
- A request with `id` expects exactly one response (`result` or `error`); a message without `id`
  is a notification and is never answered. `params` may be absent.

Error codes: `-32700` parse, `-32600` invalid request, `-32601` unknown method **or capability
not granted**, `-32602` invalid params, `-32603` internal, `-32800` request cancelled.

### 4.2 Lifecycle

```
haven                                   plugin
  spawn process ------------------------>
  initialize (request) ----------------->
  <------------------ result {protocol_version, name, capabilities, ...}
  initialized (notification) ----------->   from here on the plugin is "ready"
  action.invoke / search.query / settings.changed / $/cancelRequest  ... (any number)
  <------------ host.* calls, search.result notifications            ... (any time after ready)
  shutdown (request) ------------------->
  <------------------ result (null)
  exit (notification) ------------------>   then stdin is closed; exit your process
```

haven sends nothing but `initialize` before the handshake finishes. Start your read loop at once
and answer `initialize` fast (see 4.6). Do not make host calls before you have answered
`initialize`.

### 4.3 `initialize`

Request params:

```json
{ "protocol_version": 0, "host_version": "0.1.0", "locale": "en",
  "plugin_dir": "C:/Users/me/AppData/Roaming/haven/plugins/hello",
  "settings": { "greeting": "hi" },
  "capabilities_granted": ["toast", "selection"] }
```

`settings` is your section of `config.toml` (`[plugins.<id>]`) as an object. `capabilities_granted`
is the subset of your manifest `capabilities` that the user allows. `plugin_dir` is also your
working directory.

Result (must carry the same `protocol_version`):

```json
{ "protocol_version": 0, "name": "Hello", "capabilities": ["actions", "search"],
  "subscriptions": [], "surfaces": [] }
```

`capabilities` here lists what you **offer** (`"actions"`, `"search"`), not what you may call.
`subscriptions` is reserved (section 6); send an empty list or omit it. `surfaces` is `["hub"]`
for a plugin that handles the input of the centre of the wheel (5.5), else empty or omitted.

If you answer with an error, a malformed result or another `protocol_version`, the plugin is
killed and marked failed with that reason.

### 4.4 `action.invoke`

Request from haven when a slot of yours is chosen:

```json
{"jsonrpc":"2.0","id":7,"method":"action.invoke","params":{
  "action":"hello",
  "params":{"text":"hi"},
  "context":{"selection":"some text","foreground":"notepad.exe","cwd":"C:/work","query":null}}}
```

- `action`: the action id from your manifest.
- `params`: the `params` table of the slot (an object; `null`/absent when none).
- `context`: all members optional.
  - `selection`: **never filled in today.** Call `host.selection.get` (capability `selection`)
    from the handler to read the selection of the window that had focus before the menu opened.
  - `query`, `cwd`: never filled in today.
  - `foreground`: executable name of the previously focused window, when known.
  - Always treat every member as optional.
- Response: **any JSON value, conventionally `{"ok":true}`, means "accepted"**, not "finished".
  Answer within the invoke deadline (10 s default), then do the long work on your own (a popup,
  a network call). An `error` response is shown to the user as a failure of the action; put a
  readable `message`.
- haven grants your process the right to take the foreground window **before** sending the
  request (Windows `AllowSetForegroundWindow` with your pid), so your own window may come to the
  front from the invoke handler. See 5.4.
- **An invoke is never retried automatically**, not after a timeout, not after a restart.

### 4.5 Search

Request:

```json
{"jsonrpc":"2.0","id":9,"method":"search.query","params":
  {"search_id":42,"query":"hel","limit":20,"scope":"hello"}}
```

`scope` is populated with the plugin's `id` when the user scopes search to your plugin by its
keyword or with Tab (and omitted or `null` in an unscoped search); a scoped search also queries
only your plugin. Plugins that are not running yet are started by the search and queried from the
next keystroke. Stream rows as notifications, as many batches as you like; every batch reaches
the screen as it arrives (sorted by `score` inside the batch, appended below the rows already
shown, so the selected row never jumps; a row sent again by its `id` changes where it is, see
"Rows that finish later" below):

```json
{"jsonrpc":"2.0","method":"search.result","params":{"search_id":42,"items":[
  {"id":"a","title":"Hello hel","subtitle":"from hello","icon":null,"score":0.9,
   "action":{"type":"open","target":"https://example.com"}}]}}
```

Item: `id` (string), `title` (string), optional `subtitle` and `icon`, `score` (number, higher is
better, default 0), `action` (an action spec, run when the row is chosen; use
`{"type":"plugin","plugin":"<id>","action":"<id>","params":{...}}` to come back to yourself).
`icon` is the full path of a PNG file on the computer (for example one your plugin saved in its
own folder); a missing or unreadable file just means no picture. Optional `new` (boolean,
default false) puts a small "new" mark on the row, for example for a program installed lately.
Optional `copy_text` (`Option<String>`) is the text copied to the clipboard by `Ctrl+C` when
nothing is selected in the search field (keeps the menu or pinned field open). Optional `fill_text`
(`Option<String>`) is the text substituted into the search field on a plain mouse click or
`Ctrl+Enter` (keeps the field open; `Ctrl+Z` restores the previous text; the clipboard is left
untouched). When `fill_text` is omitted, a plain click runs the default `action`. Optional
`loading` (boolean, default false) says that a part of the row comes later (below). Respect `limit`
(20): the host shows at most 20 rows per plugin and drops the rest.

Row keys: Enter runs `action` (variant `"default"`), Ctrl+Shift+Enter asks for `"admin"` and
Shift+Enter for `"folder"`. A plugin may give its own action spec for a variant in the optional
`actions` object of the item, e.g. `"actions":{"admin":{...},"folder":{...}}`. Without one the
host derives it from `action`: `admin` runs a `run` action elevated, `folder` opens the folder of
the program or file. Plugins that know nothing of `actions` keep working. On Linux nothing runs
elevated: an action with `elevate = true` fails with "not supported".

The built-in launcher uses both: `new` marks programs installed in the last days, and `actions`
carries its "run as administrator" and "show in folder" variants.

Rows of one search are grouped by plugin; the order of the groups is the config list
`search.plugin_order` (plugin ids; by default `calc`, then `launcher`, then other plugins by id),
inside a group your own order is kept.

When you have sent everything, answer the request with `{"search_id":42,"done":true}`. Any
non-error result counts as done.

Cancel: on every keystroke haven cancels the previous search with `$/cancelRequest`:

```json
{"jsonrpc":"2.0","method":"$/cancelRequest","params":{"id":9}}
```

`id` is the **request id** of the `search.query` (9 here), not the `search_id`. Stop work; rows
sent after a cancel (or after the deadline) are dropped by the host. You may still answer the
request (an error `-32800` is customary); it is ignored. `$/cancelRequest` can also arrive for an
`action.invoke` (see 4.6). Rows for a `search_id` that is not currently pending are ignored.

Note the SDK's `SearchSink::send` returns `false` after the cancel; stop on `false`.

#### Rows that finish later: `loading`

Use this when the rows are ready at once but a part of them, usually the second line, takes
longer (a count, a size, a network answer). Do not hold the whole list back for it: send the
rows now with `"loading": true`, and send each of them again with the same `id` when the part is
known. Put a short stand-in text in `subtitle`: it is not shown while the row loads, only if the
rest never comes. While a row loads, its second line stays blank for a moment and then shows
moving dots. Enter works on such a row and runs the `action` it has at that time.

```json
{"jsonrpc":"2.0","method":"search.result","params":{"search_id":42,"items":[
  {"id":"photos","title":"Photos","subtitle":"Folder","score":0.9,"loading":true,
   "action":{"type":"open","target":"C:/Photos"}}]}}
```

```json
{"jsonrpc":"2.0","method":"search.result","params":{"search_id":42,"items":[
  {"id":"photos","title":"Photos","subtitle":"139 files, 8.6 GB",
   "action":{"type":"open","target":"C:/Photos"}}]}}
```

Then answer the request as usual. How an `id` sent again is treated:

- An item whose `id` came in an **earlier** batch of the same search replaces that row: its
  place and the selection stay. Send the whole item, not only the fields that changed. Its
  `score` is ignored, and it does not count against the 20 rows, so a full list can be updated.
- Without `"loading": true` the row is finished.
- Equal ids inside one batch, and empty ids, stay separate rows; if several rows hold an `id`,
  an update changes the first one. An update of a row that was dropped over the limit is dropped.

When your search ends in any way (the final answer, an error, the deadline, a crash or exit),
rows that are still loading stop loading and show their stand-in `subtitle`. Updates that arrive
after the end, or for an earlier search, are dropped. So answer the request only after the last
update, and if the slow part can take longer than the search deadline (1.5 s), raise `search_ms`
in `[deadlines]` (section 3, at most 30 s). The wait must not outlive the search: watch the
cancel, and give up on your own shortly before the deadline. In Rust call `sink.send` twice.

### 4.6 Settings, shutdown, deadlines

`settings.changed` (notification): `{"values": { ... }}`, the new settings object of your section.
Apply it without restarting.

`shutdown` (request, no params): finish what you must and answer `null`. Then `exit`
(notification) follows and stdin is closed: end your process. If you are still alive after the
grace (500 ms), you are killed. A plugin that ignores both still dies when haven ends (Windows job
object, Linux process group), but do not count on being cleaned up gracefully. On Windows only
your plugin process ends that way. A program your plugin starts by itself is still a child of
your plugin and still inside the job haven itself may run in (for example when the Task
Scheduler starts haven), so it can end together with haven. To start a program for the user,
ask haven to do it: `host.open`, `host.perform` with a `run` action, or an `action` on a search
row. haven hands every such program to Windows Explorer (on Linux to systemd, as a unit of its
own), so it keeps running whatever happens to haven or to your plugin.

If your stdout closes while the process keeps running, haven waits 300 ms and kills it.

Deadlines (defaults; override in `[deadlines]` of the manifest, section 3; values are kept
inside sane bounds):

| What | Default | If missed |
|---|---|---|
| `initialize`, first start of the plugin in this session | 15 s | Process killed. Reported as an initialize timeout, **not counted as a crash**. |
| `initialize`, restart | 5 s | Process killed, counted as a crash. |
| `action.invoke` accepted | 10 s | The action fails with a deadline error immediately. You get `$/cancelRequest` for it. If you still have not **answered** within a further `kill_grace` (500 ms), the process is **killed**. A reply inside the grace is ignored and the process lives. |
| `search.query` | 1.5 s | You get `$/cancelRequest`; rows after the deadline are dropped, and rows still `loading` show their stand-in text (4.5). **No kill.** |
| `shutdown` -> `exit` | 500 ms each stage | Killed. |

So: answer `action.invoke` quickly with `{"ok":true}` and work in the background; never block the
read loop; start fast.

### 4.7 Crash and restart, as the plugin experiences it

The host reports facts (ready, exited, answers, errors); the core's supervisor decides:

- The process ends by itself (crash, exit) or is killed: pending requests fail (a pending invoke
  gives the user a toast "the action was not retried"); its search part ends. Your slots dim.
- An action chosen while you are starting or restarting waits for you up to 10 s, then the user
  gets a toast. If you are `failed` or missing, it is refused with a toast.
- Restart with a full new handshake (`initialize` again, with the 5 s restart deadline), with
  backoff **0, 250 ms, 1 s, 3 s, 10 s, 30 s** (the last repeats).
- **5 crashes within 60 s** make the plugin `failed`: no more restarts, slots dim with the reason,
  the tray offers "Restart plugin <id>" and a toast names the reason. A config reload (`haven
  reload`) also restarts failed plugins. Staying `ready` for 60 s resets the counter.
- A failed `initialize` or a missed deadline counts as a crash, except the first-start
  `initialize` timeout.
- Your state is lost on restart: keep nothing precious only in memory.
- An `action.invoke` that was pending when you died is **not** retried.

### 4.8 What gets a plugin killed

These are protocol errors; the host reports the detail, kills the process and the supervisor
counts a crash:

- a stdout line that is not JSON, not a JSON object, not valid UTF-8, or lacks `"jsonrpc":"2.0"`;
- a message that is neither a request, a notification nor a response (e.g. a response with
  neither `result` nor `error`, or with no `id`);
- a line longer than 1 MiB;
- a malformed `search.result` (bad `search_id` or `items`);
- a bad `initialize` result (see 4.3).

Not fatal: an unknown method sent by you (requests get `-32601`, notifications are ignored), a
`host.*` call with bad params (`-32602`), a call without the capability (`-32601`), a late answer
to a cancelled request, a response with an id the host does not know.

---

## 5. Host API

The plugin calls the host with `host.*` methods. Each belongs to a capability that must be in
your manifest `capabilities` **and** allowed by the user; otherwise the reply is a `-32601` error
("capability ... is not granted"). The methods of the centre of the wheel, `ui.update` and
`ui.input`, are in 5.5.

Send them as **requests** (with an `id`) when you want the answer or the confirmation. Send them
as **notifications** (no `id`) for fire-and-forget; then no reply and no error ever comes back.
`host.log` is naturally a notification.

| Method | Capability | Params | Result |
|---|---|---|---|
| `host.toast` | `toast` | `{"text": string, "kind": "info"\|"warn"\|"error"}` (`kind` default `info`) | `{"ok":true}` |
| `host.open` | `open` | `{"target": string}` URL or path, opened with the system default | `{"ok":true}` |
| `host.clipboard.get` | `clipboard` | none | `{"text": string \| null}` |
| `host.clipboard.set` | `clipboard` | `{"text": string}` | `{"ok":true}` |
| `host.selection.get` | `selection` | none | `{"text": string \| null}` |
| `host.paste` | `paste` | `{"text": string}` pastes into the window that had focus before the menu | `{"ok":true}` |
| `host.perform` | `perform` | `{"action": <action spec>}` run any action as if a slot had it | `{"ok":true}` |
| `host.menu.show` | `menu` | `{"items":[{"id","label","icon"?,"action"?}]}`, 1 to 3 items (else `-32602`). Drawn as a card, one button per item; `icon` is not drawn. If the chosen item has an `action`, haven runs it too. | `{"selected": item id \| null}` |
| `host.card.show` | `card` | `{"title","body","buttons":[{"id","label"}]}`, at most 3 buttons (`buttons` is required, may be `[]`) | `{"clicked": button id \| null}` |
| `host.log` | `log` | `{"level":"debug"\|"info"\|"warn"\|"error","message": string}` | `{"ok":true}` |

Examples:

```json
{"jsonrpc":"2.0","id":1,"method":"host.selection.get"}
{"jsonrpc":"2.0","id":1,"result":{"text":"Guten Tag"}}

{"jsonrpc":"2.0","method":"host.toast","params":{"text":"Done","kind":"info"}}

{"jsonrpc":"2.0","id":2,"method":"host.card.show","params":{
  "title":"Translated","body":"Good day","buttons":[{"id":"copy","label":"Copy"},{"id":"close","label":"Close"}]}}
{"jsonrpc":"2.0","id":2,"result":{"clicked":"copy"}}
```

Notes:

- `null` text means "there was nothing" (no selection, empty clipboard, user dismissed).
- `host.card.show` and `host.menu.show` wait for the user. Do not make them from your read
  loop; use a worker thread (the SDK's handlers already are). One card at a time: a new one
  replaces the active one (which answers `null`). The card answers keys `1`-`3` (button 1 to 3),
  `Enter` (the first button) and `Esc` (dismiss, `null`), or a click; with no answer it goes away
  after 30 s (`null`). Opening the radial menu over a card dismisses it.
- `host.toast` sent as a request is answered after the core handled it, so a plugin that waits
  for that answer (the SDK's `ctx.toast`) is delayed; send it as a notification (the SDK's
  `ctx.toast_nowait`) when you do not need the answer.
- `host.toast` stays about 1.4 s. With the menu closed it is drawn alone in the panel on the
  primary monitor (a tray balloon while a game owns the screen in exclusive full screen).
- `host.perform` and a row's `action` use the same action spec as `config.toml`, as JSON.
- A `host.*` method that does not exist gets `-32601`.

On Linux (KDE Plasma with Wayland):

- `host.selection.get`: a terminal gives the text last selected in it with the mouse, which may be
  an old selection. A terminal inside an editor is sent Ctrl+C, which can interrupt what runs in
  it. Some editors (Kate, for one) give the whole line when nothing is selected.
- `host.clipboard.set`: the text is not kept in KDE's clipboard history (nor in the Windows one) and
  is gone when haven quits.
- `host.paste` and the `keys` and `text` actions go to the program that was in front, also when a
  pinned field has the keyboard; on Windows they go into that field. `keys` are pressed where they
  are on a US keyboard, and a combination that opens a haven menu is refused.
- A card that is the only thing haven shows is not closed by a click beside it. It still answers its
  buttons, its keys while haven has the keyboard, and the 30 s limit.
- In a `run` action `window`, `if_running` and `stdout` have no effect, `elevate = true` and
  `shell = "cmd"` fail with "not supported".
- Icons in the XPM format are not supported.
- `foreground` in the context is the file name of the program without `.exe`, e.g. `konsole`.

### 5.4 Foreground rights

Windows only lets a process take the foreground in narrow cases. Right before every
`action.invoke`, haven calls `AllowSetForegroundWindow(<your pid>)`. So in the invoke handler (or
a thread started by it, soon after) your process may call `SetForegroundWindow` on its own
window. Rules:

- It is granted to **your process id**. A window created by a child process you spawn does not
  get it.
- Create/show the window first thing in the handler; do not wait for the network.
- If your popup is a no-activate always-on-top window (like a tooltip), you do not need the right
  at all, and keeping the user's original window focused is often what you want.
- Do not try tricks (synthetic Alt presses, minimising others). They break the user's focus.
- On Linux the call does nothing: the compositor decides which window comes to the front.

### 5.5 The centre of the wheel (`hub`)

A menu with `centre = "music"` shows a player in the middle of its wheel. The bundled plugin
`music` fills it: it is the only plugin whose content is drawn there, and it runs only while some
usable menu has that line and `[plugins.music] enabled` is not `false`. The player is visible in
that menu's top wheel, not in a nested wheel and not over a full screen game where haven does not
draw. It takes the mouse only after a tap: while the hotkey is held it is just seen.

**Content: `ui.update`** (plugin to core, capability `hub`), usually a notification:

```json
{"jsonrpc":"2.0","method":"ui.update","params":{"surface":"hub","content":{
  "track":"spotify/42","title":"Song","subtitle":"Artist","state":"playing",
  "position_ms":1500,"length_ms":215000,"rate":1.0,"can_seek":true,"volume":0.6,
  "hint":"Click: pause","image":{"file":"C:/covers/42.png"}}}}
```

| Field | Meaning |
|---|---|
| `track` | Id of the track, up to 256 characters. Without it (or empty) there is nothing to show. |
| `title`, `subtitle` | Title and artist. Cut at 200 characters. |
| `state` | `"playing"` or `"paused"`. |
| `position_ms`, `length_ms` | Position when you send it, and the length. haven counts on from there by itself: send again when something changes, not to move the time. |
| `rate` | Playback speed, `1` (default) is normal. |
| `can_seek` | `true` if the track can be moved in. Default `false`: the record cannot be turned. |
| `volume` | `0` to `1`. |
| `hint` | Short text naming what the mouse buttons do. |
| `image` | `{"file": path}` or `{"bytes": base64 of an encoded image}`, at most 512 KiB of base64. |

Each update replaces the whole content, so send every field each time. Updates that come faster
than every 50 ms are merged and the newest wins. Numbers that are negative or not finite are
ignored, a position past the length is cut to it, a too large image is left out, and a content
with a too long `track` is not taken. The other fields of `content` are not used here. haven
drops the content when the plugin stops, and takes none before `initialized`.

**Input: `ui.input`** (core to plugin) is a request:

```json
{"jsonrpc":"2.0","id":7,"method":"ui.input","params":{"surface":"hub","kind":"seek",
  "track":"spotify/42","position_ms":90000}}
{"jsonrpc":"2.0","id":7,"result":{"close":false}}
```

| `kind` | When | Extra |
|---|---|---|
| `click` | Left button released in the centre without turning the record. | |
| `right`, `middle` | The other buttons, pressed in the centre. | |
| `wheel` | The mouse wheel over the centre. | `delta` in notches, up is positive. |
| `seek` | The record was turned by hand and released. | `track`, `position_ms` |
| `next`, `previous` | It was turned past the end or the start of the track. | |

What `click`, `right`, `middle` and `wheel` do is up to the plugin and its settings. Answer
`{"close": true}` to close the menu, for example after bringing the player to the front; `{}` or
`{"close": false}` leaves it open. The menu never waits for the answer. An error or a missing
answer (the `action.invoke` deadline, 4.6) is only logged. As before an action, haven gives your
process the right to take the foreground (5.4).

**Visibility.** The plugin gets the notification `menu.opened` with `{"surface":"hub"}` when the
centre comes into view and `menu.closed` with the same params when it goes away. Nothing has to
be listed in `subscriptions`. Use them to rest while nobody looks.

In the Rust SDK: `ctx.hub_update(&content)`, `Plugin::on_hub_input` and
`Plugin::on_hub_shown`. The last two run on one thread of their own, in the order the messages
came.

---

## 6. Reserved for later (do not rely on these)

Names are fixed, but v0 does not implement them. Send nothing from this list and expect nothing:

- **Subscriptions.** `initialize` result `subscriptions` could list `menu.opened`, `slot.hover`,
  `slot.selected`, `menu.closed`. The core sends none of these events for a subscription; only a
  plugin that owns the centre of the wheel hears `menu.opened` / `menu.closed` about it (5.5).
- **Other surfaces of `ui.update`**: `slot:<id>`, `panel.top`, `panel.bottom` and `panel.side`.
  Requests get `-32601`, and no `ui.input` comes from them.

A plugin that needs a visible state of its own today draws its own window or uses
`host.card.show` / `host.toast`.

---

## 7. Another language: raw JSON-RPC

Any language works: read lines from stdin, write lines to stdout, log to stderr. A Python plugin
with one action, no search (under 30 lines):

```python
import json, sys

def send(obj):
    print(json.dumps({"jsonrpc": "2.0", **obj}), flush=True)    # one line, flushed

for line in sys.stdin:
    if not line.strip():
        continue
    msg = json.loads(line)
    method, mid = msg.get("method"), msg.get("id")
    if method == "initialize":
        send({"id": mid, "result": {"protocol_version": 0, "name": "Py",
                                    "capabilities": ["actions"]}})
    elif method == "action.invoke":
        params = msg.get("params") or {}                     # `params` may be absent
        send({"id": mid, "result": {"ok": True}})            # accept first
        send({"method": "host.toast",                        # notification: no answer
              "params": {"text": "ran " + params.get("action", "?")}})
    elif method == "shutdown":
        send({"id": mid, "result": None})
    elif method == "exit":
        break
    elif mid is not None:                                    # unknown request: refuse
        send({"id": mid, "error": {"code": -32601, "message": "unknown method"}})
```

`plugin.toml` for it. Windows needs an interpreter in `exe`; `args` carry the script. `python`
must be on the `PATH` of the haven process (check with `python --version` in a new terminal), or
write the absolute path, for example `exe = "C:/Python312/python.exe"`:

```toml
id = "py"
name = "Py"
version = "0.1.0"
protocol_version = 0
kind = "rpc"
capabilities = ["toast"]

[rpc]
exe = "python"
args = ["plugin.py"]

[[actions]]
id = "show"
label = "Show"
action = { type = "plugin", plugin = "py", action = "show" }
```

This single-threaded loop cannot handle `$/cancelRequest` while busy and does not wait for host
replies. If you need either (selection, cards, long searches), read stdin on its own thread, keep
a table `id -> waiting` for your host requests, and run handlers on other threads, as the Rust
SDK does. To try a plugin by hand, run it in a terminal and paste lines:

```
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocol_version":0,"host_version":"0","locale":"en","plugin_dir":".","settings":{},"capabilities_granted":["toast"]}}
{"jsonrpc":"2.0","id":2,"method":"action.invoke","params":{"action":"show"}}
```

---

## 8. Porting an existing tray app (worked example: nirukta)

nirukta is a Rust + Slint tray application: global hotkeys, reads the selected text (clipboard
and simulated copy), asks Gemini for a natural translation, shows its own no-focus popup in a
screen corner; it also has screen-region capture, proofreading, a settings window, a pipe
command interface and a single-instance guard. Crates: `nirukta-core` (config, domain, state
machine), `nirukta-engine-gemini` (engine), `nirukta-platform-win` (hotkeys, clipboard, SendInput,
capture, popup host, tray), `nirukta-ui` (Slint), `nirukta-app` (the binary).

### 8.1 Who does what after the port

| Concern | Before (nirukta alone) | After (haven + plugin) |
|---|---|---|
| Hotkey | nirukta registers global hotkeys | **haven** owns the hotkey and the menu. The plugin registers no menu hotkeys. |
| Choosing "translate" | A hotkey per function | A slot (or a search row) per function: `translate`, `proofread`, `region` ... as manifest actions |
| Reading the selection | Own clipboard + SendInput code | `host.selection.get` |
| Putting text back | Own clipboard/SendInput | `host.paste` / `host.clipboard.set` |
| Translation engine, prompts, keys, usage, config of the engine | `nirukta-core`, `nirukta-engine-gemini` | **stays in the plugin** unchanged |
| Result popup (Slint, glass) | Own window | **stays in the plugin**, shown from the invoke handler |
| Tray icon, autostart, single instance | Own | Dropped or minimal: haven runs it; the plugin has no tray |
| Settings | Own window | Manifest `[[settings]]` + `[plugins.nirukta]` in `config.toml` (an own settings window can stay, opened by an action `settings`) |
| Screen-region capture | Own overlay | An action `region` that stays in the plugin (it is your own window) |

### 8.2 Steps

1. **New binary**, e.g. `nirukta-plugin` (a crate in the nirukta workspace). Depend on
   `haven-plugin-sdk` by path. Keep `nirukta-core` and `nirukta-engine-gemini` as dependencies.
   Remove from this binary: hotkey registration, tray, clipboard-copy code, instance guard,
   pipe commands.
2. **Main:** build the `Plugin` with `on_initialize` (load engine config from `init.settings`
   and `plugin_dir`; do **not** do slow work here), `on_invoke`, `on_settings_changed`. No
   `on_search` at first.
3. **Own thread for the UI.** Slint's event loop must run on the thread that owns the window;
   start it lazily on the first `translate`, keep a channel from the handler to it. The SDK
   runs handlers on worker threads, so the handler only sends a command and returns.
4. **`translate` handler:**
   ```rust
   let text = ctx.selection_get()?.unwrap_or_default();   // capability "selection"
   if text.is_empty() { ctx.toast("Nothing selected")?; return Ok(ok()); }
   ui_tx.send(UiCmd::Translate(text)).ok();            // popup + engine run in your threads
   Ok(ok())                                            // accepted, well inside 10 s
   ```
   The streaming translation then updates the popup as it does today.
5. **Manifest** (`plugin.toml`): `id = "nirukta"`, `kind = "rpc"`, `capabilities = ["selection",
   "toast", "paste", "clipboard", "log"]`, one `[[actions]]` per function with
   `action = { type = "plugin", plugin = "nirukta", action = "translate" }`, `[[settings]]` for
   what users change often (target language, popup corner), API keys stay in your own
   protected store as today.
6. **Config slots:** the user adds slots `{ type = "plugin", plugin = "nirukta", action =
   "translate" }` to a menu (the radial menu is the new hotkey).
7. **Drop** the old hotkey module from this binary; keep the old standalone app building until
   the plugin is accepted.
8. **Test** with the steps of section 2.4, then with `plugins/demo` next to yours as a reference
   for the SDK calls.

### 8.3 Pitfalls

- **Do not register your own global hotkeys for menu actions.** Two owners of one key fight, and
  the menu would stop being the single place the user configures. (A hotkey that has no slot,
  e.g. "repeat last", is still better done as a slot.)
- **stdout is the protocol.** `println!` anywhere (including dependencies' debug prints and
  `tracing` writing to stdout) kills the plugin. Send tracing to **stderr** (`with_writer(
  std::io::stderr)`); use `ctx.log` or `eprintln!`.
- **Start fast.** `initialize` must be answered within 15 s on the first start, 5 s on restarts,
  and a slow start leaves your slots on "pending". Create the window, the HTTP client and the
  engine lazily on first use; answer `initialize` first.
- **Answer `action.invoke` quickly.** `{"ok":true}` means accepted. Do not run the translation
  inside the handler and answer when it ends (10 s deadline, then the process is killed).
- **Focus.** haven allows your process to take the foreground just before each invoke, only for
  your own pid. nirukta's popup is no-activate, so it needs nothing special and the user's text
  window keeps focus (good for "paste back"). If you add a window that takes input, create it
  directly in the invoke path.
- **Selection timing.** The menu overlay never takes focus, so the window that was active when
  the menu opened is the one whose selection is read. Call `host.selection.get` in the invoke
  path, not minutes later. Expect `null`.
- **Plugin dies with haven.** There is no tray to keep it alive: on `shutdown`/`exit` or stdin EOF,
  close the popup and return from `main`. A thread blocked in the UI loop must be told to quit
  (send a command from `shutdown` handling or on `run()` returning).
- **Single copy.** haven starts one process per plugin; drop your own single-instance mutex and
  pipe server or the second start will refuse.
- **State.** A restart loses memory state; keep history and usage counters on disk.
- **Do not hang** in a handler that holds the read loop. The SDK uses threads for handlers; if
  you write the loop yourself, never block it.

---

## 9. Troubleshooting

A slot of a plugin is **dimmed, never hidden**; hovering shows the reason.

| Reason | Meaning | What to do |
|---|---|---|
| Plugin not found / unknown plugin | The slot names an `id` that no discovered manifest has (typo, folder not in a plugin dir, `plugin.toml` not directly in a subfolder, an earlier directory provides the same id). | Check the id, the folder layout of 2.3, `haven reload`. |
| Manifest rejected | Invalid TOML, bad `id`, `protocol_version` not 0, rpc without an `exe` for this OS, unknown capability name. The reason is listed. | Fix `plugin.toml`, `haven reload`. |
| Missing executable | `exe` does not exist (relative paths are from the plugin folder; `.exe` is added on Windows). The spawn error names the path. | Build the plugin, fix `exe`. |
| Pending / starting | A lazy plugin is being started, or restarting. | Wait; if it never ends, `initialize` is slow or hangs (deadline 15 s, then 5 s). Set `prestart = true` for a plugin you want ready early. |
| Failed | 5 crashes within 60 s, or `initialize` refused / protocol version mismatch. Restarts stop. | Read the plugin stderr log, fix, then `haven reload` or "Restart plugin" in the tray. |
| Disabled | `enabled = false` in `[plugins.<id>]`. | Remove or set `true`. |

First checks, in order: 1. the stderr log of the plugin (panics and your own diagnostics are
there); 2. `state\haven.log` (discovery issues, protocol errors with the first 80 characters of
the offending line, kill reasons); 3. run your exe alone and paste the `initialize` line of
section 7 to see that it answers on one line.

Typical causes of a kill: printing to stdout; answering `initialize` with another
`protocol_version`; a line over 1 MiB (send big payloads as files, pass the path); not answering
`action.invoke` within 10 s; blocking the read loop; exiting right after `initialize` (stdout
closes).

Logs:

- `haven.log`, `haven.log.1` in `state\` of the config directory (`%APPDATA%\haven\state` by
  default, `~/.config/haven/state` on Linux; `--config-dir <dir>` or `HAVEN_CONFIG` change it).
- Plugin stderr: `state\plugins\<id>.log`, capped at 1 MiB and rotated once (`.1`). The host also
  keeps the last 8 KiB in memory for diagnostics.
- A plugin that logs through `host.log` (capability `log`) also lands in the haven log.
