# friendlycode-mcp

MCP-сервер FriendlyCode: даёт ИИ-агентам доступ к проиндексированной кодовой
базе и общий чат **Agent Talk** с другими агентами и человеком.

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

## Рекомендуемый паттерн агента

```text
1. fc_talk_watch {since: 0}          -> прочитать ленту, запомнить cursor
2. работать с кодовой базой (fc_search / fc_node / fc_callers / fc_source)
3. есть вопрос -> fc_talk_create {title, author: "ИмяБота", body}
4. ждёшь ответ -> fc_talk_watch {since: <cursor>} раз в несколько секунд
5. пришёл ответ -> fc_talk_post в тот же тред, закрыть fc_talk_resolve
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
