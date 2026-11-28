// Smoke test for the mock share flow (contract v8): run with
//   node _share_check.mjs   (from app/)  — exit 0 = OK.
import { invoke } from './src/lib/tauri.ts';

let fails = 0;
const ok = (cond, msg) => {
  if (!cond) {
    fails++;
    console.error('FAIL:', msg);
  } else {
    console.log('ok:', msg);
  }
};

// Initially not shared.
ok((await invoke('share_status')) === null, 'share_status null before start');

// LAN start with default port.
const lan = await invoke('share_start', { mode: 'lan', port: null });
ok(lan.mode === 'lan', 'lan mode');
ok(lan.url === 'http://192.168.1.42:8899/mcp', `lan url: ${lan.url}`);
ok(/^[A-Z0-9]{6}$/.test(lan.key), `6-char key: ${lan.key}`);
ok(lan.public_url === null, 'no public url in lan');

// Status reflects the running server.
const st = await invoke('share_status');
ok(st && st.port === 8899, 'status reports port 8899');

// Custom port.
const lan2 = await invoke('share_start', { mode: 'lan', port: 9001 });
ok(lan2.port === 9001 && lan2.url.includes(':9001'), 'custom port 9001');

// ngrok mode.
const ng = await invoke('share_start', { mode: 'ngrok', port: null });
ok(ng.mode === 'ngrok', 'ngrok mode');
ok(ng.public_url === 'https://demo-tunnel.ngrok-free.dev/mcp', `ngrok url: ${ng.public_url}`);

// Privileged port fails like a busy port.
let threw = false;
try {
  await invoke('share_start', { mode: 'lan', port: 80 });
} catch {
  threw = true;
}
ok(threw, 'port 80 rejected');

// Scan finds one share.
const found = await invoke('share_scan', { timeout_ms: null });
ok(Array.isArray(found) && found.length === 1 && found[0].key_required === true, 'scan finds 1 share');

// Connect: bad code length -> error, no config.
const bad = await invoke('share_connect', { url: 'http://192.168.1.57:8899/mcp', code: 'AB' });
ok(bad.ok === false && typeof bad.error === 'string' && bad.error.length > 0, 'short code rejected');

// Connect: valid -> config JSON with mcpServers.
const good = await invoke('share_connect', { url: 'http://192.168.1.57:8899/mcp', code: 'ABC123' });
ok(good.ok === true, 'connect ok');
const parsed = JSON.parse(good.config);
ok(parsed.mcpServers && Object.keys(parsed.mcpServers).length === 1, 'config has one mcpServers entry');
const entry = Object.values(parsed.mcpServers)[0];
ok(entry.url === 'http://192.168.1.57:8899/mcp', 'config url');
ok(entry.headers['X-Share-Key'] === 'ABC123', 'config carries the code');

// Bad URL.
const badUrl = await invoke('share_connect', { url: 'ftp://x', code: 'ABC123' });
ok(badUrl.ok === false, 'non-http url rejected');

// Stop clears state.
await invoke('share_stop');
ok((await invoke('share_status')) === null, 'status null after stop');

console.log(fails === 0 ? 'ALL OK' : `${fails} FAILURES`);
process.exit(fails === 0 ? 0 : 1);
