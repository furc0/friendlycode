// Smoke test for the mock bridge (Phase 3 commands). Run: node _smoke.mjs
import { build } from "esbuild";
import { writeFileSync, rmSync } from "node:fs";

const out = "_smoke_bundle.mjs";
await build({
  entryPoints: ["src/lib/tauri.ts"],
  bundle: true,
  format: "esm",
  outfile: out,
  external: ["../types/contract"],
});
// contract.ts is type-only + one const; inline it via alias instead:
rmSync(out, { force: true });
await build({
  entryPoints: ["src/lib/tauri.ts"],
  bundle: true,
  format: "esm",
  outfile: out,
});
const { invoke } = await import("./" + out);

const files = await invoke("list_files", {
  query: { contract_version: 2, workspace_id: "ws-mock-0001" },
});
console.log("list_files:", files.length, "entries;",
  files.filter((f) => f.lifecycle_state === "removed").length, "removed;",
  "player symbols =", files.find((f) => f.rel_path === "src/player.rs")?.symbol_count);

const kids = await invoke("list_children", {
  query: { contract_version: 2, parent_id: "file-player", limit: 1 },
});
console.log("list_children(file-player,limit1):", kids.nodes.length, "truncated =", kids.truncated);

const detail = await invoke("get_node_detail", {
  query: { contract_version: 2, node_id: "sym-player-take-damage", limit: 20 },
});
console.log("get_node_detail:", detail.incoming.length, "in,",
  detail.outgoing.length, "out; ev0 =", detail.incoming[0]?.evidence[0]?.detail,
  "; location =", detail.location?.path + ":" + detail.location?.line,
  "; truncated =", detail.truncated);

const snip = await invoke("get_source_snippet", {
  query: { contract_version: 2, node_id: "sym-player-take-damage" },
});
const lines = snip.text.trimEnd().split("\n").length;
console.log("get_source_snippet:", snip.rel_path, snip.start_line + "-" + snip.end_line,
  "lines =", lines, "match =", lines === snip.end_line - snip.start_line + 1,
  "; modified =", snip.modified_since_index);

const nb = await invoke("get_neighborhood", {
  query: { contract_version: 2, node_id: "sym-player-take-damage", depth: 2, edge_types: [], limit: 100 },
});
console.log("get_neighborhood:", nb.nodes.length, "nodes,", nb.edges.length, "edges, root =", nb.root_id);

rmSync(out, { force: true });
console.log("SMOKE OK");
