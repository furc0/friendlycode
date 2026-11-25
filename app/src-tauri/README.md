# src-tauri — FriendlyCode desktop shell (Tauri 2)

Thin IPC layer binding the React UI (`app/`) to the Rust core
(`crates/fc-core`). No business logic lives here.

## Layout

- `Cargo.toml` — own workspace root (empty `[workspace]`) so the repo-root
  workspace does not adopt this crate; depends on `tauri = "2"`,
  `fc-core` (path), `rusqlite` (same 0.32/bundled as core).
- `build.rs` — `tauri-build`.
- `tauri.conf.json` — v2 schema; `devUrl http://localhost:1420`,
  `frontendDist ../dist`, `withGlobalTauri: true` (the UI bridge talks to
  `window.__TAURI__.core.invoke`; there is no `@tauri-apps/api` npm dep).
- `capabilities/default.json` — `core:default` (app commands are always
  allowed; events are part of core).
- `icons/` — generated minimal valid PNG/ICO (see `_setup/make_icons.ps1`).
- `src/lib.rs` — the 8 `#[tauri::command]` wrappers + `AppState`
  (`Mutex<Connection>` opened from `app_data_dir/fc.db` via
  `fc_core::storage::open_db`, current workspace remembered in a `RwLock`).
- `src/main.rs` — entry point.

## Wire contract (matches `app/src/lib/tauri.ts`)

| UI command | core call | notes |
|---|---|---|
| `open_workspace` | `commands::open_workspace` | remembers workspace id+root |
| `scan_workspace` | `commands::scan_workspace` | snake_case args; streams `index-event`; returns `string[]` of indexed paths |
| `search_nodes` | `commands::search` | uses remembered workspace id |
| `get_neighborhood` | `commands::neighborhood` | bounded 1-hop (UI layers depth client-side) |
| `list_files` | `commands::list_files` | |
| `list_children` | `commands::list_children` | returns `{nodes, truncated}` |
| `get_node_detail` | `commands::get_node_detail` | uses remembered root path |
| `get_source_snippet` | `commands::get_source_snippet` | uses remembered root path |

All `CoreError`s are mapped to `String` for the UI.

## Commands

- `npm run tauri:dev` — vite dev server + shell with hot reload.
- `npm run tauri:build` — release bundle (requires `npm run build` output
  in `app/dist`; the tauri config runs it automatically).
- `cargo check` / `cargo build --release` inside this folder work standalone
  (cargo via `_setup/cargo.ps1` on this machine).
