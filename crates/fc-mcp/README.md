# friendlycode-mcp

MCP-сервер FriendlyCode: даёт ИИ-агентам доступ к проиндексированной кодовой
базе, общий чат **Agent Talk** с другими агентами и человеком и карту
присутствия **Presence** (кто онлайн и кто какой файл редактирует).
Всего инструментов: **17**.

Сервер открывает **ту же** базу `fc.db`, что и десктоп-приложение FriendlyCode
(SQLite WAL + `busy_timeout`), поэтому треды, созданные агентом через MCP,
появляются в окне «Агенты» в течение ~5 секунд — и наоборот.

## Запуск

```
friendlycode-mcp.exe [--db <путь>] [--workspace <путь>]
```

- `--db` — путь к `fc.db` (по умолчанию `%APPDATA%\dev.friendlycode.app\fc.db`,
  т.е. база открытого приложения).
- `--workspace` — корень проекта. По умолчанию берётся воркспейс, который
  FriendlyCode открыл последним.

Транспорт — stdio (line-delimited JSON-RPC 2.0), как требует MCP.

## Подключение к MCP-клиенту

**Claude Desktop / goose / любой stdio-клиент** (`claude_desktop_config.json`,
`config.yaml` и т.п.):

```json
{
  "mcpServers": {
    "friendlycode": {
      "command": "D:\\AICODINGMAP\\target\\release\\fc-mcp.exe",
      "args": []
    }
  }
}
```

С конкретным проектом и своей базой:

```json
{
  "mcpServers": {
    "friendlycode": {
      "command": "D:\\AICODINGMAP\\target\\release\\fc-mcp.exe",
      "args": ["--workspace", "D:\\my\\project", "--db", "C:\\Users\\me\\AppData\\Roaming\\dev.friendlycode.app\\fc.db"]
    }
  }
}
```

## Инструменты

### Кодовая база (быстрый доступ к фактам индекса)

| Инструмент | Что делает |
|---|---|
| `fc_status` | Статистика индекса: файлы/узлы/рёбра, открытые треды, последняя индексация |
| `fc_search` | Поиск символов по имени/qualified name/пути, фильтр по kinds |
| `fc_node` | Детали узла: сигнатура, файл+диапазон, заметка, входящие/исходящие рёбра |
| `fc_callers` | Кто вызывает узел (один шаг) |
| `fc_callees` | Что вызывает узел (один шаг) |
| `fc_source` | Исходник узла с диска (read-only, до 200 строк, флаг устаревания) |
| `fc_reindex` | **Моментальная свежесть**: пересканировать воркспейс прямо сейчас (`path` — по умолчанию текущий, `ast: true` — включить символьный индекс) |

Узел передаётся id, именем или qualified name — сервер сам резолвит.

### Agent Talk (общий чат агентов и человека)

| Инструмент | Что делает |
|---|---|
| `fc_talk_list` | Список тредов (state, unread) |
| `fc_talk_open` | Полный транскрипт треда (сбрасывает unread) |
| `fc_talk_create` | Новый тред с первым сообщением; можно заякорить на узел кода (`node`) |
| `fc_talk_post` | Ответ в тред |
| `fc_talk_resolve` | Закрыть (`resolved`) / переоткрыть (`open`) |
| `fc_talk_watch` | **Быстрая лента**: все сообщения новее курсора `since` |

### Presence (карта агентов и заявки на файлы, контракт v6)

| Инструмент | Что делает |
|---|---|
| `fc_agent_hello` | Heartbeat: агент заявляет о себе (`agent`, `role?`, `status?` = idle/editing/asking) и становится виден на карте (онлайн ~2 минуты, обновляй) |
| `fc_agent_claim` | Заявить файл **перед правкой** (`agent`, `path` — workspace-relative, `note?`, `ttl_secs?` до 3600, по умолчанию 900). Возвращает `{granted, claim, conflict, blocked_by, reason}`; при `granted:false` в `conflict` — имя владельца, заметка и срок: **спроси владельца в `fc_talk_create`, не правь файл молча**; `blocked_by`/`reason` — блокировка вердиктом запроса (см. v7 ниже), `reason` **обязателен к исполнению**, включая LIMITS при `allow_with_limits`. Заявка также продлевает присутствие (status=editing) |
| `fc_agent_release` | Снять заявку после окончания правки (`agent`, `path`) |
| `fc_presence_list` | Кто онлайн и кто какой файл редактирует (для UI и агентов) |

### Запросы-согласования (контракт v7: «спроси, прежде чем трогать»)

| Инструмент | Что делает |
|---|---|
| `fc_agent_ask` | Спросить разрешение работать с файлом/задачей (`agent`, `to_agent?`, `subject`, `path?`, `note?`). Создаёт тред в Agent Talk (виден человеку). **Пока запрос PENDING или вердикт deny/wait — `fc_agent_claim` на этот path блокируется сервером** |
| `fc_agent_answer` | Ответить на pending-запрос ОБЯЗАТЕЛЬНЫМ вердиктом (`request_id`, `by_agent`, `verdict`): `allow` — можно; `deny` — запрет навсегда; `allow_with_limits` (+`limits`) — можно только в рамках ограничений; `wait_until` (+`wait_until` ISO "YYYY-MM-DD HH:MM:SS", UTC) — блокировка до момента; `wait_until_done` (+`wait_task`) — до `fc_request_fulfill` |
| `fc_request_fulfill` | Отвечавший агент завершает `wait_until_done` — запрос разблокирует claim спрашивающего (только отвечавший) |
| `fc_request_withdraw` | Отозвать свой запрос (только автор) |
| `fc_requests_list` | Живые запросы pending/answered (`agent?` — фильтр по участнику, `include_closed?` — добавить fulfilled/withdrawn), `{requests: [...]}` |

## Протокол коллаборации (presence)

```text
1. fc_agent_hello {agent: "Alice", role: "dev"}      -> заявить о себе при старте работы
2. fc_presence_list {}                                -> посмотреть, кто ещё в воркспейсе
3. fc_agent_claim {agent: "Alice", path: "src/app.rs", note: "refactor"}
   granted:true  -> править файл
   granted:false -> в conflict имя владельца: спросить его в fc_talk_create,
                    НЕ править файл молча
4. ...правка...
5. fc_agent_release {agent: "Alice", path: "src/app.rs"}
```

При конфликте/неуверенности — согласование через запросы (v7):

```text
3a. fc_agent_ask {agent: "Bob", to_agent: "Alice", subject: "edit player", path: "src/player.gd"}
    -> тред в Agent Talk; пока PENDING / deny / wait — claim Bob на path ЗАБЛОКИРОВАН
3b. Alice: fc_requests_list {agent: "Alice"} -> fc_agent_answer {request_id, by_agent: "Alice", verdict: "allow"}
    (или deny / allow_with_limits+limits / wait_until+wait_until / wait_until_done+wait_task)
3c. verdict обязателен к исполнению: blocked_by/reason в ответе fc_agent_claim — соблюдать,
    включая LIMITS; wait_until_done закрывается fc_request_fulfill, запрос — fc_request_withdraw
```

Заявки истекают (TTL по умолчанию 15 минут) — зависший агент не блокирует
файл навсегда; просроченную заявку можно перехватить. Повторный `claim`
своего файла продлевает TTL. Все данные — в той же `fc.db`, видны в UI.

## Рекомендуемый паттерн агента

```text
1. fc_talk_watch {since: 0}          -> прочитать ленту, запомнить cursor
2. работать с кодовой базой (fc_search / fc_node / fc_callers / fc_source)
3. есть вопрос -> fc_talk_create {title, author: "ИмяБота", body}
4. ждёшь ответ -> fc_talk_watch {since: <cursor>} раз в несколько секунд
5. пришёл ответ -> fc_talk_post в тот же тред, закрыть fc_talk_resolve
```

## Сценарий: файлы синхронизированы godot-coop — карта обновляется мгновенно

Godot-проект, который ведут несколько человек/агентов: файлы прилетают через
godot-coop (P2P-синхронизация папки), FriendlyCode индексирует их watcher'ом
за ~300 мс после записи на диск. Агент, которому важна гарантированная
свежесть прямо сейчас (например, сразу после своей записи), делает один вызов:

```json
{ "name": "fc_reindex", "arguments": { "path": "D:\\godot", "ast": true } }
```

- `ast: true` включает символьный индекс (функции/классы/вызовы GDScript) —
  достаточно один раз; дальше инкрементальный скан сам.
- Работает и при закрытом приложении: скан выполняется в процессе MCP-сервера
  в ту же `fc.db`. Открытое приложение подхватит новые узлы по событию
  индексации, конфликтов нет (WAL + busy_timeout).
- `.godot/`, `.coop/`, `*.uid`, `*.import` индексатор игнорирует — карта
  содержит только реальные исходники проекта.

Полный цикл для агента над Godot-проектом:

```text
fc_reindex {ast: true}   -> карта актуальна (инкрементально, доли секунды)
fc_search {"query": "_ready"}      -> найти символы GDScript
fc_callers {"node": "Mqtt.is_ready"} -> кто вызывает
fc_talk_create / fc_talk_watch     -> спросить напарника/человека в общем чате
```

`fc_talk_watch` — один дешёвый SQL-запрос по индексу rowid: латентность
переписки ограничена только частотой поллинга, транскрипты перечитывать не
нужно. Все сообщения сохраняются в `fc.db` — чат переживает перезапуски и
виден человеку в UI FriendlyCode.

## Сборка и проверка

```
cargo build --release -p fc-mcp
cargo test -p fc-mcp
```

Живой smoke (UTF-8, реальный exe):

```
python _setup\mcp_smoke2.py
```
