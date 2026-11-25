# src-tauri (placeholder)

Rust Tauri crate is added at shell-build stage; core logic lives in
`crates/fc-core`.

This folder is intentionally empty for now. The frontend (`app/src`) builds
and runs standalone via `vite` with a mock IPC layer
(`app/src/lib/tauri.ts`) until the Tauri shell is wired in.

Planned at shell-build stage:

- `Cargo.toml` depending on `fc-core` and `tauri` (v2)
- `src/main.rs` / `src/lib.rs` exposing commands: `open_workspace`,
  `scan_workspace`, `search_nodes`, `get_neighborhood`
- capability/permission config and `tauri.conf.json` pointing at
  devUrl `http://localhost:1420` and frontendDist `../dist`
