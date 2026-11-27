// Consistency verifier: TS contract mirror vs Rust contract, imports/exports.
// Run: node _check.mjs  (from app/)  — exit 0 = OK.
import { readFileSync, existsSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import path from 'node:path';

const here = path.dirname(fileURLToPath(import.meta.url));
const read = (p) => readFileSync(path.join(here, p), 'utf8');

let fails = 0;
let checks = 0;
const ok = (cond, msg) => {
  checks++;
  if (!cond) {
    fails++;
    console.error(`FAIL: ${msg}`);
  }
};

// --- files exist -----------------------------------------------------------
const files = [
  'src/types/contract.ts',
  'src/lib/tauri.ts',
  'src/components/LeftPanel.tsx',
  'src/components/CenterMap.tsx',
  'src/components/RightPanel.tsx',
  'src/components/BottomPanel.tsx',
  'src/App.tsx',
  'src/main.tsx',
  'src/styles.css',
  'index.html',
  'package.json',
  'tsconfig.json',
  'vite.config.ts',
];
for (const f of files) ok(existsSync(path.join(here, f)), `missing file ${f}`);

const ts = read('src/types/contract.ts');
const rs = read('../crates/fc-core/src/contract.rs');

// --- CONTRACT_VERSION sync --------------------------------------------------
const tsV = ts.match(/CONTRACT_VERSION\s*=\s*(\d+)/)?.[1];
const rsV = read('../crates/fc-core/src/lib.rs').match(/CONTRACT_VERSION:\s*u32\s*=\s*(\d+)/)?.[1];
ok(tsV && rsV && tsV === rsV, `CONTRACT_VERSION mismatch: ts=${tsV} rs=${rsV}`);

// --- enums mirrored ---------------------------------------------------------
for (const e of ['NodeKind', 'FactState', 'VerificationState', 'Origin', 'EdgeType']) {
  ok(rs.includes(`pub enum ${e}`), `rust enum ${e} missing`);
  ok(ts.includes(e), `ts mirror of ${e} missing`);
}

// --- every Rust enum variant exists in TS (SCREAMING_SNAKE or snake) --------
function rustVariants(src, name) {
  const m = src.match(new RegExp(`pub enum ${name}\\s*\\{([\\s\\S]*?)\\n\\}`));
  if (!m) return [];
  return [...m[1].matchAll(/^\s*([A-Z][A-Za-z0-9]*)\b\s*[,;]?\s*(?:\(|,|$)/gm)].map((x) => x[1]);
}
function toScreaming(v) {
  return v.replace(/([a-z0-9])([A-Z])/g, '$1_$2').toUpperCase();
}
function toSnake(v) {
  return v.replace(/([a-z0-9])([A-Z])/g, '$1_$2').toLowerCase();
}
for (const e of ['NodeKind', 'FactState', 'VerificationState', 'Origin', 'EdgeType']) {
  for (const v of rustVariants(rs, e)) {
    const s = toScreaming(v);
    const k = toSnake(v);
    ok(
      ts.includes(`"${s}"`) || ts.includes(`"${k}"`) || ts.includes(`'${s}'`) || ts.includes(`'${k}'`),
      `${e}.${v} not mirrored in TS (looked for '${s}'/'${k}')`,
    );
  }
}

// --- structs mirrored -------------------------------------------------------
for (const s of ['SourceRange', 'EvidenceDto', 'NodeDto', 'EdgeDto', 'OpenWorkspace', 'SearchQuery', 'NeighborhoodQuery', 'ListFilesQuery', 'ChildrenQuery', 'NodeDetailQuery', 'SourceSnippetQuery', 'FileGraphQuery', 'FileEntry', 'NodeDetail', 'EditorTarget', 'SourceSnippet', 'WorkspaceInfo', 'SearchHit', 'Neighborhood', 'FileGraphResult', 'IndexEvent', 'AppSettings', 'NodeNote', 'NodeNoteQuery', 'SetNodeNote', 'StalenessReport', 'AgentThread', 'AgentMessage', 'AgentThreadDetail', 'ListAgentThreads', 'AgentThreadQuery', 'CreateAgentThread', 'PostAgentMessage', 'SetAgentThreadState']) {
  ok(rs.includes(`pub struct ${s}`) || rs.includes(`pub enum ${s}`), `rust ${s} missing`);
  ok(ts.includes(s), `ts mirror of ${s} missing`);
}

// --- snake_case fields on the wire -----------------------------------------
for (const f of ['contract_version', 'qualified_name', 'workspace_id', 'file_id', 'parent_id', 'source_range', 'content_hash', 'extractor_version', 'lifecycle_state', 'created_at', 'updated_at', 'ast_index', 'auto_refresh', 'author_kind', 'last_seen_at', 'thread_id']) {
  ok(ts.includes(f), `ts field ${f} missing (snake_case wire format)`);
}

// --- IndexEvent union tags --------------------------------------------------
for (const tag of ['scan_started', 'file_indexed', 'file_failed', 'index_finished', 'index_cancelled']) {
  ok(ts.includes(tag), `IndexEvent tag ${tag} missing in TS`);
}

// --- imports resolve --------------------------------------------------------
const importRe = /from\s+['"](\.[^'"]+)['"]/g;
function checkImports(file) {
  const src = read(file);
  for (const m of src.matchAll(importRe)) {
    const base = path.posix.join(path.posix.dirname(file), m[1]);
    const cands = [base + '.ts', base + '.tsx', base + '.css', base + '/index.ts', base + '/index.tsx'];
    ok(cands.some((c) => existsSync(path.join(here, c))), `${file}: unresolved import '${m[1]}'`);
  }
}
for (const f of files.filter((f) => /\.(ts|tsx)$/.test(f))) checkImports(f);

// --- exported symbols used in App are exported ------------------------------
const app = read('src/App.tsx');
for (const comp of ['LeftPanel', 'CenterMap', 'RightPanel', 'BottomPanel']) {
  ok(app.includes(comp), `App.tsx does not use ${comp}`);
  const cf = read(`src/components/${comp}.tsx`);
  ok(/export (default )?function /.test(cf) || /export const /.test(cf) || /export default /.test(cf), `${comp}.tsx has no export`);
}

// --- tauri mock commands ----------------------------------------------------
const bridge = read('src/lib/tauri.ts');
for (const cmd of ['open_workspace', 'scan_workspace', 'search_nodes', 'get_neighborhood', 'list_files', 'list_children', 'get_node_detail', 'get_file_graph', 'get_source_snippet', 'get_note', 'set_note', 'delete_note', 'get_settings', 'set_settings', 'check_staleness', 'list_agent_threads', 'get_agent_thread', 'create_agent_thread', 'post_agent_message', 'mark_agent_thread_seen', 'set_agent_thread_state', 'delete_agent_thread']) {
  ok(bridge.includes(cmd), `mock bridge missing command '${cmd}'`);
}

console.log(`${checks - fails}/${checks} checks passed`);
process.exit(fails ? 1 : 0);
