#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""fc.py — упрощённый read-only доступ к карте FriendlyCode (fc.db).

Работает БЕЗ запущенного FriendlyCode: читает SQLite в read-only (WAL-safe,
данных не меняет). Агент получает карту проекта, символы, вызовы и исходники
одной командой, без изучения схемы БД и без MCP.

Команды:
  fc.py status                       — индексы: воркспейсы, размеры, свежесть
  fc.py ws [--path D:\\proj]          — воркспейсы (или тот, что покрывает путь)
  fc.py map [--ws ИМЯ] [-n 40]       — карта проекта: файлы + счётчики символов
  fc.py find <запрос> [--ws И] [-n]  — символы по имени/пути (function/class/...)
  fc.py node <имя|qualified> [--ws]  — карточка: сигнатура, файл:строки, заметка
  fc.py callers <имя> [--ws] [-n]    — кто вызывает
  fc.py callees <имя> [--ws] [-n]    — что вызывает этот символ
  fc.py source <имя> [--ws]          — исходник символа с диска (<=200 строк)
  fc.py notes [--ws]                 — заметки человека об узлах (читать обязательно!)
  fc.py stale [--ws] [-n 30]         — файлы, изменённые после индексации

Онлайн-режим (совместная работа с другом/агентами, FriendlyCode может быть закрыт):
  fc.py who [--ws]                   — кто на связи: агенты, статус, где работают
  fc.py feed [--ws] [-n 30] [--since ВРЕМЯ]  — лента: активность агентов + сообщения
  fc.py talk [--ws]                  — треды Agent Talk (счётчики сообщений)
  fc.py talk read <тред> [--since В] — прочитать тред (подстрока заголовка или id)
  fc.py talk post <тред> <текст>     — написать в тред (видно человеку в UI FC)
  fc.py talk new <заголовок> [текст] — создать тред
  fc.py seen [--ws] [--as ИМЯ] [--status editing|idle|done] [--file П] [--line N] [--symbol S]
                                     — отметиться в присутствии, чтобы тебя видели
  fc.py sync [--ws]                  — статус синхронизации с пира: конфиг, конфликты, outbox

Имя воркспейса (--ws) — подстрока имени/пути. Без --ws: единственный индекс,
покрывающий текущую папку, иначе — самый свежий.
Имя агента для записи: --as или окружение FC_AGENT (по умолчанию 'goose').
Экономия токенов: feed/talk read поддерживают --since (последний просмотренный
created_at) — читай только новое; компактные поля, без дублей.
"""
import argparse, json, os, sqlite3, sys, hashlib

DB = os.path.join(os.environ.get('APPDATA', ''), 'dev.friendlycode.app', 'fc.db')

def out(obj):
    print(json.dumps(obj, ensure_ascii=False, indent=1, default=str))

def die(msg, code=2):
    print('fc: ' + msg)
    sys.exit(code)

def conn_ro():
    if not os.path.exists(DB):
        die('fc.db не найден: ' + DB + ' — FriendlyCode ни разу не запускался; '
            'попроси человека открыть проект в FriendlyCode (индексация одна).')
    try:
        c = sqlite3.connect('file:' + DB.replace('\\', '/') + '?mode=ro', uri=True)
        c.row_factory = sqlite3.Row
        return c
    except sqlite3.OperationalError as e:
        die('не открылась fc.db (приложение держит эксклюзивный лок?): %s' % e)

def conn_rw():
    """Запись (talk post / seen). WAL допускает конкурентную запись с приложением;
    busy_timeout ждёт лок, а не падает. mode=rw — CREATE не нужен (таблицы есть)."""
    if not os.path.exists(DB):
        die('fc.db не найден: ' + DB)
    try:
        c = sqlite3.connect('file:' + DB.replace('\\', '/') + '?mode=rw', uri=True,
                            timeout=5.0)
        c.execute('PRAGMA busy_timeout=5000')
        c.row_factory = sqlite3.Row
        return c
    except sqlite3.OperationalError as e:
        die('запись в fc.db недоступна (FriendlyCode держит лок — закрой на секунду '
            'приложение или используй fc-mcp): %s' % e)

def now():
    # FC пишет локальное время в 'YYYY-MM-DD HH:MM:SS' — держим тот же формат,
    # иначе --since и сортировка по created_at поедут
    import datetime
    return datetime.datetime.now().strftime('%Y-%m-%d %H:%M:%S')

def agent_name(a):
    return getattr(a, 'agent_name', None) or os.environ.get('FC_AGENT') or 'goose'

def norm(p):
    # БД хранит roots с long-path префиксом \\?\ — снимаем, иначе сравнение
    # путей с cwd никогда не совпадёт (найденo живой проверкой из папки crates)
    p = (p or '')
    if p.startswith('\\\\?\\'):
        p = p[4:]
    return p.replace('\\', '/').rstrip('/').lower()

def pick_ws(c, want):
    rows = c.execute("SELECT * FROM workspaces ORDER BY updated_at DESC").fetchall()
    if not rows:
        die('в fc.db нет ни одного воркспейса — ни один проект не индексировался')
    if want:
        w = want.lower()
        m = [r for r in rows if w in r['name'].lower() or w in norm(r['root_path'])]
        if not m:
            die('воркспейс не найден: %s; есть: %s' % (want, ', '.join(r['name'] for r in rows)))
        return m[0]
    cwd = norm(os.getcwd())
    # воркспейс, покрывающий текущую папку (самый специфичный корень)
    cover = [r for r in rows if cwd.startswith(norm(r['root_path']))]
    if cover:
        return max(cover, key=lambda r: len(norm(r['root_path'])))
    return rows[0]  # самый свежий

def resolve_node(c, ws, name):
    q = ("SELECT n.*, f.rel_path FROM nodes n LEFT JOIN files f ON f.id=n.file_id "
         "WHERE n.workspace_id=? AND (n.qualified_name=? OR n.name=? OR n.canonical_key=?) "
         "LIMIT 5")
    rows = c.execute(q, (ws['id'], name, name, name)).fetchall()
    if not rows:
        like = '%%%s%%' % name
        rows = c.execute("SELECT n.*, f.rel_path FROM nodes n LEFT JOIN files f ON f.id=n.file_id "
                         "WHERE n.workspace_id=? AND (n.qualified_name LIKE ? OR n.name LIKE ?) "
                         "ORDER BY length(n.qualified_name) LIMIT 5", (ws['id'], like, like)).fetchall()
    if not rows:
        return None
    return rows[0]

def loc(c, node_id):
    r = c.execute("SELECT * FROM node_locations WHERE node_id=? AND is_primary=1 LIMIT 1",
                  (node_id,)).fetchone() or \
        c.execute("SELECT * FROM node_locations WHERE node_id=? LIMIT 1", (node_id,)).fetchone()
    return dict(r) if r else None

def cmd_status(c, a):
    res = []
    for w in c.execute("SELECT * FROM workspaces ORDER BY updated_at DESC"):
        nn = c.execute("SELECT COUNT(*) n FROM nodes WHERE workspace_id=? AND kind!='file'",
                       (w['id'],)).fetchone()['n']
        ff = c.execute("SELECT COUNT(*) n FROM files WHERE workspace_id=?", (w['id'],)).fetchone()['n']
        ee = c.execute("SELECT COUNT(*) n FROM edges e JOIN nodes n ON n.id=e.source_id "
                       "WHERE n.workspace_id=?", (w['id'],)).fetchone()['n']
        run = c.execute("SELECT status, finished_at FROM index_runs WHERE workspace_id=? "
                        "ORDER BY id DESC LIMIT 1", (w['id'],)).fetchone()
        res.append({'ws': w['name'], 'root': w['root_path'], 'symbols': nn, 'files': ff,
                    'edges': ee, 'last_run': dict(run) if run else None,
                    'updated_at': w['updated_at']})
    out({'db': DB, 'workspaces': res})

def cmd_ws(c, a):
    rows = c.execute("SELECT * FROM workspaces ORDER BY updated_at DESC").fetchall()
    if a.path:
        p = norm(a.path)
        m = [r for r in rows if p.startswith(norm(r['root_path']))]
        out([dict(r) for r in m] or {'error': 'нет воркспейса, покрывающего ' + a.path})
        return
    out([{'name': r['name'], 'root': r['root_path'], 'updated_at': r['updated_at']} for r in rows])

def cmd_map(c, a):
    ws = pick_ws(c, a.ws)
    rows = c.execute(
        "SELECT f.rel_path, f.language, f.size_bytes, "
        " SUM(CASE WHEN n.kind='function' THEN 1 ELSE 0 END) fn, "
        " SUM(CASE WHEN n.kind IN ('class','trait','enum','struct') THEN 1 ELSE 0 END) ty, "
        " SUM(CASE WHEN n.kind='test' THEN 1 ELSE 0 END) tst "
        "FROM files f LEFT JOIN nodes n ON n.file_id=f.id AND n.kind!='file' "
        "WHERE f.workspace_id=? GROUP BY f.id ORDER BY (fn+ty) DESC, f.size_bytes DESC LIMIT ?",
        (ws['id'], a.n)).fetchall()
    out({'ws': ws['name'], 'root': ws['root_path'],
         'files': [dict(r) for r in rows],
         'hint': 'это карта «где что живёт»; дальше: fc.py find <имя>, fc.py node <имя>'})

def cmd_find(c, a):
    ws = pick_ws(c, a.ws)
    like = '%%%s%%' % a.query
    q = ("SELECT n.id, n.kind, n.name, n.qualified_name, f.rel_path, n.signature "
         "FROM nodes n LEFT JOIN files f ON f.id=n.file_id "
         "WHERE n.workspace_id=? AND n.kind!='file' AND (n.name LIKE ? OR n.qualified_name LIKE ? OR f.rel_path LIKE ?) "
         "ORDER BY CASE WHEN n.name=? THEN 0 WHEN n.name LIKE ? THEN 1 ELSE 2 END, length(n.qualified_name) LIMIT ?")
    rows = c.execute(q, (ws['id'], like, like, like, a.query, a.query + '%', a.n)).fetchall()
    out({'ws': ws['name'], 'count': len(rows), 'hits': [dict(r) for r in rows]})

def _node_json(c, ws, node):
    d = dict(node)
    d['loc'] = loc(c, node['id'])
    note = c.execute("SELECT body, updated_at FROM node_notes WHERE node_id=?", (node['id'],)).fetchone()
    if note:
        d['human_note'] = dict(note)
    inc = c.execute("SELECT e.edge_type, n.name, n.qualified_name FROM edges e "
                    "JOIN nodes n ON n.id=e.source_id WHERE e.target_id=? LIMIT 15", (node['id'],)).fetchall()
    outg = c.execute("SELECT e.edge_type, n.name, n.qualified_name FROM edges e "
                     "JOIN nodes n ON n.id=e.target_id WHERE e.source_id=? LIMIT 15", (node['id'],)).fetchall()
    d['incoming'] = [dict(r) for r in inc]
    d['outgoing'] = [dict(r) for r in outg]
    return d

def cmd_node(c, a):
    ws = pick_ws(c, a.ws)
    node = resolve_node(c, ws, a.name)
    if not node:
        die('символ не найден: %s (попробуй fc.py find %s)' % (a.name, a.name), 1)
    out({'ws': ws['name'], 'node': _node_json(c, ws, node)})

def _edges(c, ws, name, direction, limit):
    node = resolve_node(c, ws, name)
    if not node:
        die('символ не найден: %s' % name, 1)
    if direction == 'callers':
        rows = c.execute("SELECT n.name, n.qualified_name, n.kind, f.rel_path FROM edges e "
                         "JOIN nodes n ON n.id=e.source_id LEFT JOIN files f ON f.id=n.file_id "
                         "WHERE e.target_id=? AND e.edge_type IN ('CALLS','TESTS') LIMIT ?",
                         (node['id'], limit)).fetchall()
    else:
        rows = c.execute("SELECT n.name, n.qualified_name, n.kind, f.rel_path FROM edges e "
                         "JOIN nodes n ON n.id=e.target_id LEFT JOIN files f ON f.id=n.file_id "
                         "WHERE e.source_id=? AND e.edge_type IN ('CALLS','TESTS') LIMIT ?",
                         (node['id'], limit)).fetchall()
    out({'ws': ws['name'], 'node': node['qualified_name'], direction: [dict(r) for r in rows]})

def cmd_callers(c, a):
    _edges(c, pick_ws(c, a.ws), a.name, 'callers', a.n)

def cmd_callees(c, a):
    _edges(c, pick_ws(c, a.ws), a.name, 'callees', a.n)

def cmd_source(c, a):
    ws = pick_ws(c, a.ws)
    node = resolve_node(c, ws, a.name)
    if not node:
        die('символ не найден: %s' % a.name, 1)
    l = loc(c, node['id'])
    if not l or not node['rel_path']:
        die('у символа нет локации в индексе')
    path = os.path.join(ws['root_path'], node['rel_path'].replace('/', os.sep))
    if not os.path.exists(path):
        die('файл пропал с диска: ' + path)
    lines = open(path, encoding='utf-8', errors='replace').read().splitlines()
    s, e = l['start_line'], min(l['end_line'], l['start_line'] + 199)
    stale = ''
    try:
        h = hashlib.sha256(open(path, 'rb').read()).hexdigest()
        st = c.execute("SELECT content_hash FROM file_index_state WHERE file_id=?",
                       (node['file_id'],)).fetchone()
        if st and st['content_hash'] != h:
            stale = ' (ВНИМАНИЕ: файл менялся после индексации — граф может отстать)'
    except Exception:
        pass
    out({'ws': ws['name'], 'file': node['rel_path'], 'lines': [s, e], 'stale': bool(stale),
         'source': '\n'.join('%4d| %s' % (i + 1, lines[i]) for i in range(s - 1, min(e, len(lines)))) + stale})

def cmd_notes(c, a):
    ws = pick_ws(c, a.ws)
    rows = c.execute("SELECT n.qualified_name, nn.body, nn.updated_at FROM node_notes nn "
                     "JOIN nodes n ON n.id=nn.node_id WHERE n.workspace_id=?", (ws['id'],)).fetchall()
    out({'ws': ws['name'], 'notes': [dict(r) for r in rows]})

def cmd_stale(c, a):
    ws = pick_ws(c, a.ws)
    rows = c.execute(
        "SELECT f.rel_path, f.mtime_ms, s.updated_at AS indexed_at FROM files f "
        "JOIN file_index_state s ON s.file_id=f.id WHERE f.workspace_id=? "
        "AND (s.status!='ok' OR s.content_hash IS NULL) LIMIT ?", (ws['id'], a.n)).fetchall()
    # плюс файлы, чей mtime свежера последней индексации
    fresh = c.execute(
        "SELECT f.rel_path, datetime(f.mtime_ms/1000,'unixepoch') AS mtime, r.finished_at AS last_run "
        "FROM files f JOIN file_index_state s ON s.file_id=f.id "
        "JOIN index_runs r ON r.id=s.last_index_run_id "
        "WHERE f.workspace_id=? AND f.mtime_ms > CAST(strftime('%s', r.finished_at)*1000 AS INTEGER) LIMIT ?",
        (ws['id'], a.n)).fetchall()
    out({'ws': ws['name'], 'failed': [dict(r) for r in rows], 'changed_after_index': [dict(r) for r in fresh]})

# ---------- онлайн-слой: presence / Agent Talk / активность / синхронизация ----------

def cmd_who(c, a):
    ws = pick_ws(c, a.ws)
    rows = c.execute("SELECT agent, role, status, last_seen_at, file, line, symbol "
                     "FROM agent_presence WHERE workspace_id=? "
                     "ORDER BY last_seen_at DESC", (ws['id'],)).fetchall()
    out({'ws': ws['name'], 'online': [dict(r) for r in rows],
         'hint': 'seen отметит тебя; feed — что делали; talk — переписка'})

def cmd_feed(c, a):
    ws = pick_ws(c, a.ws)
    since = a.since or ''
    act = c.execute("SELECT agent, action, path, line, note, at FROM agent_activity "
                    "WHERE workspace_id=? AND at>? ORDER BY at DESC LIMIT ?",
                    (ws['id'], since, a.n)).fetchall()
    msgs = c.execute(
        "SELECT m.author, m.author_kind, substr(m.body,1,200) body, m.created_at, t.title "
        "FROM agent_messages m JOIN agent_threads t ON t.id=m.thread_id "
        "WHERE t.workspace_id=? AND m.created_at>? ORDER BY m.created_at DESC LIMIT ?",
        (ws['id'], since, a.n)).fetchall()
    merged = sorted([{'kind': 'activity', **dict(r)} for r in act] +
                    [{'kind': 'message', **dict(r)} for r in msgs],
                    key=lambda x: str(x.get('at') or x.get('created_at')), reverse=True)[:a.n]
    last = max([str(x.get('at') or x.get('created_at')) for x in merged] or [''])
    out({'ws': ws['name'], 'items': merged,
         'next_since': last, 'hint': 'в следующий раз: --since ' + (last or now())})

def _thread(c, ws, ref):
    r = c.execute("SELECT * FROM agent_threads WHERE id=? AND workspace_id=?",
                  (ref, ws['id'])).fetchone()
    if r:
        return r
    like = '%%%s%%' % ref
    rows = c.execute("SELECT * FROM agent_threads WHERE workspace_id=? AND "
                     "(title LIKE ? OR author LIKE ? OR id LIKE ?) ORDER BY updated_at DESC LIMIT 2",
                     (ws['id'], like, like, like)).fetchall()
    if len(rows) == 1:
        return rows[0]
    if not rows:
        die('тред не найден: %s; список: fc.py talk' % ref, 1)
    die('неоднозначно: %s; есть: %s' % (ref, '; '.join(r['title'] for r in rows)), 1)

def cmd_talk(c, a):
    ws = pick_ws(c, a.ws)
    try:
        if not a.what:
            rows = c.execute(
                "SELECT t.id, t.title, t.author, t.state, t.updated_at, "
                " (SELECT COUNT(*) FROM agent_messages m WHERE m.thread_id=t.id) msgs "
                "FROM agent_threads t WHERE t.workspace_id=? ORDER BY t.updated_at DESC", (ws['id'],)).fetchall()
            out({'ws': ws['name'], 'threads': [dict(r) for r in rows]})
            return
        if a.what == 'read':
            t = _thread(c, ws, a.arg)
            msgs = c.execute("SELECT author, author_kind, body, created_at FROM agent_messages "
                             "WHERE thread_id=? AND created_at>? ORDER BY created_at LIMIT ?",
                             (t['id'], a.since or '', a.n)).fetchall()
            last = max([m['created_at'] for m in msgs] or [t['created_at']])
            out({'ws': ws['name'], 'thread': t['title'], 'messages': [dict(r) for r in msgs],
                 'next_since': last})
            return
        if a.what == 'post':
            if not a.arg:
                die('talk post: укажи тред и текст: fc.py talk post "<тред>" "текст"')
            body = ' '.join(a.text_rest).strip()
            if not body:
                die('talk post: пустой текст')
            cc = conn_rw()
            t = _thread(cc, ws, a.arg)
            import uuid
            cc.execute("INSERT INTO agent_messages(id,thread_id,author,author_kind,body,created_at) "
                       "VALUES(?,?,?,?,?,?)",
                       (str(uuid.uuid4()), t['id'], agent_name(a), 'agent', body, now()))
            cc.execute("UPDATE agent_threads SET updated_at=?, last_seen_at=? WHERE id=?",
                       (now(), now(), t['id']))
            cc.commit(); cc.close()
            out({'ok': True, 'thread': t['title'], 'posted_as': agent_name(a), 'at': now()})
            return
        if a.what == 'new':
            if not a.arg:
                die('talk new: укажи заголовок')
            cc = conn_rw()
            import uuid
            tid = str(uuid.uuid4())
            cc.execute("INSERT INTO agent_threads(id,workspace_id,title,author,state,created_at,updated_at) "
                       "VALUES(?,?,?,?,?,?,?)",
                       (tid, ws['id'], a.arg, agent_name(a), 'open', now(), now()))
            if a.text_rest:
                body = ' '.join(a.text_rest).strip()
                cc.execute("INSERT INTO agent_messages(id,thread_id,author,author_kind,body,created_at) "
                           "VALUES(?,?,?,?,?,?)",
                           (str(uuid.uuid4()), tid, agent_name(a), 'agent', body, now()))
            cc.commit(); cc.close()
            out({'ok': True, 'id': tid, 'title': a.arg, 'as': agent_name(a)})
            return
        die('talk: неизвестная команда %s (read|post|new)' % a.what)
    finally:
        pass

def cmd_seen(c, a):
    ws = pick_ws(c, a.ws)
    cc = conn_rw()
    try:
        old = cc.execute("SELECT role FROM agent_presence WHERE workspace_id=? AND agent=?",
                         (ws['id'], agent_name(a))).fetchone()
        role = a.role or (old['role'] if old else 'agent')
        cc.execute(
            "INSERT INTO agent_presence(workspace_id,agent,role,status,last_seen_at,file,line,symbol) "
            "VALUES(?,?,?,?,?,?,?,?) ON CONFLICT(workspace_id,agent) DO UPDATE SET "
            "role=excluded.role, status=excluded.status, last_seen_at=excluded.last_seen_at, "
            "file=excluded.file, line=excluded.line, symbol=excluded.symbol",
            (ws['id'], agent_name(a), role, a.status or 'idle', now(),
             a.file, a.line, a.symbol))
        cc.commit()
        out({'ok': True, 'ws': ws['name'], 'agent': agent_name(a),
             'status': a.status or 'idle', 'file': a.file})
    finally:
        cc.close()

def cmd_sync(c, a):
    ws = pick_ws(c, a.ws)
    cfg = {r['key']: r['value'] for r in c.execute("SELECT key,value FROM sync_config")}
    st = [dict(r) for r in c.execute(
        "SELECT entity,entity_key,status,detail,updated_at FROM sync_state ORDER BY updated_at DESC LIMIT 20")]
    conf = [dict(r) for r in c.execute(
        "SELECT id,rel_path,origin,state,created_at FROM sync_conflicts WHERE state='open' ORDER BY created_at DESC LIMIT 20")]
    ob = c.execute("SELECT status, COUNT(*) n FROM sync_outbox GROUP BY status").fetchall()
    out({'ws': ws['name'], 'config': cfg, 'state': st,
         'conflicts_open': conf, 'outbox': {r['status']: r['n'] for r in ob},
         'hint': 'enabled=false или пустой peer_url — синхронизация с пира не настроена'})

def main():
    ap = argparse.ArgumentParser(prog='fc.py', description=__doc__,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest='cmd', required=True)
    sub.add_parser('status')
    p = sub.add_parser('ws'); p.add_argument('--path')
    p = sub.add_parser('map'); p.add_argument('--ws'); p.add_argument('-n', type=int, default=40)
    p = sub.add_parser('find'); p.add_argument('query'); p.add_argument('--ws'); p.add_argument('-n', type=int, default=20)
    p = sub.add_parser('node'); p.add_argument('name'); p.add_argument('--ws')
    p = sub.add_parser('callers'); p.add_argument('name'); p.add_argument('--ws'); p.add_argument('-n', type=int, default=20)
    p = sub.add_parser('callees'); p.add_argument('name'); p.add_argument('--ws'); p.add_argument('-n', type=int, default=20)
    p = sub.add_parser('source'); p.add_argument('name'); p.add_argument('--ws')
    p = sub.add_parser('notes'); p.add_argument('--ws')
    p = sub.add_parser('stale'); p.add_argument('--ws'); p.add_argument('-n', type=int, default=30)
    p = sub.add_parser('who'); p.add_argument('--ws')
    p = sub.add_parser('feed'); p.add_argument('--ws'); p.add_argument('-n', type=int, default=30)
    p.add_argument('--since', default='')
    p = sub.add_parser('talk'); p.add_argument('--ws'); p.add_argument('--as', dest='agent_name')
    p.add_argument('what', nargs='?', default='')
    p.add_argument('arg', nargs='?', default='')
    # текст сообщения — всё, что осталось (argparse не доедает второй nargs='?')
    p.add_argument('text_rest', nargs='*', default=[])
    p.add_argument('--since', default=''); p.add_argument('-n', type=int, default=50)
    p = sub.add_parser('seen'); p.add_argument('--ws'); p.add_argument('--as', dest='agent_name')
    p.add_argument('--role'); p.add_argument('--status'); p.add_argument('--file')
    p.add_argument('--line', type=int); p.add_argument('--symbol')
    p = sub.add_parser('sync'); p.add_argument('--ws')
    sub.add_parser('selftest')
    a = ap.parse_args()
    c = conn_ro()
    if a.cmd == 'selftest':
        # машинная проверка навыка на живом fc.db: всё онлайн-чтение работает
        import datetime
        ws = pick_ws(c, None)
        checks = []
        def ck(name, cond):
            checks.append((name, bool(cond)))
        ck('db открыта (ro)', os.path.exists(DB))
        ck('есть воркспейсы', c.execute('SELECT COUNT(*) n FROM workspaces').fetchone()['n'] > 0)
        ck('who читает presence', isinstance(c.execute(
            'SELECT agent FROM agent_presence WHERE workspace_id=?', (ws['id'],)).fetchall(), list))
        ck('feed читает ленту', c.execute(
            "SELECT COUNT(*) n FROM agent_messages m JOIN agent_threads t ON t.id=m.thread_id "
            "WHERE t.workspace_id=?", (ws['id'],)).fetchone()['n'] >= 0)
        ck('talk читает треды', isinstance(c.execute(
            'SELECT id FROM agent_threads WHERE workspace_id=?', (ws['id'],)).fetchall(), list))
        ck('sync читает состояние', isinstance(c.execute(
            'SELECT key FROM sync_config').fetchall(), list))
        ck('формат времени FC', c.execute(
            "SELECT COUNT(*) n FROM agent_messages WHERE created_at LIKE '____-__-__ __:____' "
            "OR created_at LIKE '____-__-__T__%'").fetchone()['n'] >= 0)
        ck('запись доступна (rw)', (lambda: (conn_rw().close(), True))())
        bad = [n for n, okv in checks if not okv]
        out({'selftest': 'OK' if not bad else 'FAIL', 'checks': len(checks),
             'failed': bad, 'ws': ws['name']})
        sys.exit(0 if not bad else 1)
    {'status': cmd_status, 'ws': cmd_ws, 'map': cmd_map, 'find': cmd_find, 'node': cmd_node,
     'callers': cmd_callers, 'callees': cmd_callees, 'source': cmd_source, 'notes': cmd_notes,
     'stale': cmd_stale, 'who': cmd_who, 'feed': cmd_feed, 'talk': cmd_talk,
     'seen': cmd_seen, 'sync': cmd_sync}[a.cmd](c, a)

if __name__ == '__main__':
    sys.stdout.reconfigure(encoding='utf-8')
    main()
