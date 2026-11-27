# FriendlyCode — полное руководство: что это и как работает

> Документ описывает **реальное** состояние приложения (контракт v7), а не только
> задумку. Актуально на 28.11.2026. Для методики работы агента см.
> `skills/friendlycode-agent/SKILL.md`.

---

## 1. Что это такое

**FriendlyCode** — локальное desktop-приложение, которое строит **граф знаний о
кодовой базе** и даёт людям и ИИ-агентам общий способ понимать, навигировать и
**совместно править** проект, не мешая друг другу.

Три столпа продукта:

1. **Индекс без LLM.** Структура кода (файлы, символы, вызовы) извлекается
   детерминированно через Tree-sitter + языковые адаптеры. Никаких обращений к
   модели, чтобы узнать, «кто вызывает `take_damage`» — это факт из синтаксиса.
2. **Доказательность.** Каждое ребро графа несёт происхождение (parser /
   compiler / human / AI-proposal) и состояние проверки. Факт из парсера никогда
   не смешивается с чьим-то предположением.
3. **Колаборация людей и агентов.** Общий чат **Agent Talk** и карта присутствия
   **Presence** (кто онлайн, кто какой файл редактирует) живут в той же базе,
   что и индекс, — поэтому агент через MCP и человек в GUI видят одно и то же за
   ~5 секунд.

Приложение **local-first**: индексация и просмотр работают офлайн, база —
обычный SQLite-файл, полностью пересобираемый из исходников.

---

## 2. Архитектура (реальные слои)

```
┌─────────────────────────────────────────────────────────────┐
│  app/  — Tauri 2 + React/TS (GUI FriendlyCode)                │
│    src-tauri/src/lib.rs   ~25 tauri-команд (тонкий IPC-слой)  │
│    src/components/*       CenterMap, AgentTalk, панели, App   │
│    src/lib/               tauri.ts (invoke), presence.ts, i18n │
└───────────────┬─────────────────────────▲───────────────────┘
                │ invoke (snake_case DTO)  │ события индексации
┌───────────────▼──────────────────────────┴──────────────────┐
│  crates/fc-core  — Rust-ядро                                 │
│    commands.rs   32 команды (workspace/scan/graph/talk/requests)│
│    contract.rs   DTO контракта v7 (общий с UI и MCP)         │
│    index.rs      инкрементальный индексатор                  │
│    storage.rs    SQLite-репозиторий (fc.db, WAL)             │
│    lang/         адаптеры: rust, python, ts, gd, generic     │
│    migrations/   0001…0007                                   │
└───────────────▲──────────────────────────────────────────────┘
                │ общий fc.db (SQLite WAL + busy_timeout)
┌───────────────┴──────────────────────────────────────────────┐
│  crates/fc-mcp  — MCP-сервер (stdio JSON-RPC), 17 инструментов│
│    Даёт ИИ-агенту: кодовую базу + Agent Talk + Presence       │
└───────────────────────────────────────────────────────────────┘
```

**Ключевое решение:** GUI и MCP-сервер — два клиента **одной** SQLite-базы
`fc.db` (WAL-режим + `busy_timeout`, поэтому конкурентных конфликтов нет).
Тред, созданный агентом через MCP, виден человеку в окне «Агенты», и наоборот.

### Где что лежит

| Путь | Назначение |
|---|---|
| `crates/fc-core/` | Ядро: команды, контракт, индексатор, хранилище, языковые адаптеры |
| `crates/fc-mcp/` | MCP-сервер для агентов (`fc-mcp.exe`, 22 инструмента) |
| `app/` | Tauri-приложение (React/TS UI + Rust-шелл) |
| `app/src-tauri/src/lib.rs` | Тонкий IPC-слой: команды-адаптеры к `fc_core::commands` |
| `docs/architecture/` | Спеки: data-model, indexing, collaboration, ADR |
| `fc.db` | База (в `%APPDATA%\dev.friendlycode.app\` и в app_data приложения) |

---

## 3. Модель данных (граф)

Один типизированный направленный граф. Узлы — сущности, рёбра — отношения.

- **NodeKind** (28): workspace, directory, file, module, function, method,
  class, interface, trait, enum, type_alias, constant, variable, field,
  parameter, macro, ui_component, event, state, api_endpoint, asset,
  configuration, test, feature, workflow, workflow_step, constraint,
  external_dependency.
- **EdgeType** (33) в 4 группах: структурные (CONTAINS, IMPORTS, EXTENDS,
  IMPLEMENTS…), технические (CALLS, REFERENCES, USES_TYPE, TESTS…), семантические
  (PART_OF, REQUIRES, CONSTRAINED_BY…), рабочие процессы (HAS_STEP, TRIGGERS…).
- **Происхождение (Origin):** parser, compiler, language_server, runtime_trace,
  metadata, human, ai_proposal — никогда не схлопываются.
- **Два независимых статуса:** `FactState` (current/stale/unresolved/removed —
  для фактов из исходников) и `VerificationState` (proposed/confirmed/
  rejected/superseded — для смысловых утверждений). Не смешиваются: вызов может
  быть current, а его цель — unresolved.
- **Идентичность:** никогда не номер строки. Для файлов — нормализованный
  относительно воркспейса путь; для символов — детерминированный id из
  qualified name + сигнатуры + области видимости.
- **Сырой код в базу не кладётся** — исходники читаются с диска по требованию
  (`get_source_snippet` / `fc_source`, до 200 строк, с флагом устаревания).

---

## 4. Индексация: как код превращается в граф

1. Пользователь открывает воркспейс (`open_workspace`) — путь проверяется на
   безопасность, всё чтение остаётся внутри корня.
2. Сканер обходит файлы, применяя ignore-правила (`.gitignore`-подобные +
   встроенные: `node_modules`, `.git`, `target`, для Godot — `.godot/`,
   `.coop/`, `*.uid`, `*.import`).
3. **Языковые адаптеры** (`lang/`) через Tree-sitter извлекают объявления,
   области видимости, ссылки и вызовы:
   - `rust.rs`, `python.rs`, `ts.rs`, `gd.rs` (GDScript), `generic.rs` (фолбэк).
   - Разрешение вызовов: уникальное имя + `self`/`Self`; неоднозначное →
     остаётся unresolved-ссылкой с диагностикой, а не угадывается.
4. Нормализатор присваивает стабильные id и строит рёбра с доказательствами.
5. Индекс-координатор коммитит атомарное обновление в SQLite. Повторная
   индексация идемпотентна; ошибка парсера не затирает last-known-good данные.

**Два режима (настройка `AppSettings`):**
- `ast_index: false` (по умолчанию) — индексируются только файлы (быстро, карта
  файлов).
- `ast_index: true` — полный символьный индекс: функции/классы/вызовы.

**Автообновление (`auto_refresh: true` по умолчанию):** файловый watcher
(notify) ловит правки на диске и через **debounce ~300 мс** запускает
инкрементальный перескан. Поэтому внешняя синхронизация (например godot-coop)
подхватывается почти мгновенно; агент может и форсить через `fc_reindex`.

**Staleness:** `check_staleness` сравнивает mtime файлов с моментом индексации и
возвращает отчёт, где карта отстала от диска.

---

## 5. Что умеет ядро — `fc_core::commands` (27 команд)

| Группа | Команды |
|---|---|
| Воркспейс | `open_workspace`, `scan_workspace`, `check_staleness` |
| Настройки | `get_settings`, `set_settings` (ast_index, auto_refresh) |
| Поиск/граф | `search`, `neighborhood`, `graph_overview`, `file_graph` |
| Файлы/узлы | `list_files`, `list_children`, `get_node_detail`, `get_source_snippet` |
| Заметки (v4) | `get_node_note`, `set_node_note`, `delete_node_note` |
| Agent Talk (v5) | `list_agent_threads`, `get_agent_thread`, `create_agent_thread`, `post_agent_message`, `mark_agent_thread_seen`, `set_agent_thread_state`, `delete_agent_thread` |
| Presence (v6) | `agent_hello`, `agent_claim`, `agent_release`, `presence_list` |
| Requests (v7) | `agent_ask`, `agent_answer`, `request_fulfill`, `request_withdraw`, `request_list` |

---

## 6. Agent Talk — общий чат людей и агентов (контракт v5)

Доска обсуждений прямо в приложении. Треды и сообщения хранятся в `fc.db`
(миграция 0006), поэтому видны и в GUI (кнопка «Агенты»), и агенту через MCP.

- Тред = заголовок + первое сообщение, можно **заякорить на узел кода** (`node`).
- Автор может быть `agent` или `human`.
- Состояния: `open` / `resolved`.
- **`fc_talk_watch {since}`** — дешёвая инкрементальная лента по rowid-курсору:
  один SQL-запрос, вытаскивает все сообщения новее курсора (по всем тредам).
  Это способ с низкой латентностью ловить ответы, не перечитывая транскрипты.
- Изоляция по воркспейсу; лента идёт по rowid-курсору.

---

## 7. Presence — карта агентов и заявки на файлы (контракт v6)

Миграция 0007 добавила две таблицы: `agent_presence` (heartbeat) и
`agent_claims` (заявка на файл). PK claims — `(workspace, path)`, то есть **у
файла ровно один владелец**.

- **Heartbeat:** `agent_hello {agent, role?, status?}`. Статус: `idle` /
  `editing` / `asking`. Онлайн держится **~120 с** — обновляй heartbeat.
- **Claim:** `agent_claim {agent, path, note?, ttl_secs?}` перед правкой файла.
  Возвращает `{granted, claim, conflict}`:
  - `granted: true` → файл твой, правь.
  - `granted: false` → в `conflict` имя владельца, его заметка и срок. **Спроси
    владельца в `fc_talk_create`, не правь файл молча.**
  - TTL по умолчанию **900 с**, максимум **3600 с**. Просроченную заявку можно
    перехватить — зависший агент не блокирует файл навсегда.
  - Повторный claim своего файла продлевает TTL; claim авто-heartbeat'ит
    presence (status=editing).
- **Release:** `agent_release {agent, path}` после окончания правки.
- **Paths нормализуются** сервером (слэши, регистр, обратные слеши) — compare
  идёт по lowercase forward-slash.
- **`presence_list`** — снимок: все агенты, что делали heartbeat или claim, с
  online-флагом, статусом и активными заявками.

### Протокол коллаборации (обязательный для агента)

```text
1. fc_agent_hello   {agent:"Alice", role:"dev"}        заявить о себе при старте
2. fc_presence_list {}                                   кто ещё в воркспейсе
3. fc_agent_claim   {agent:"Alice", path:"src/app.rs", note:"refactor"}
     granted:true  → править
     granted:false → спросить владельца (fc_agent_ask / fc_talk_create),
                     НЕ править молча
4. ...правка...
5. fc_agent_release {agent:"Alice", path:"src/app.rs"}  освободить
```

---

## 7b. Agent Requests — «спроси перед правкой» (контракт v7, миграция 0008)

Claims решают конфликт «кто уже правит», но не отвечают на вопрос «можно ли
вообще трогать чужую зону». **Agent Requests** — переговорный слой: запрос
разрешения, на который владелец (или человек) даёт **обязывающий вердикт**.

- **Запрос:** `agent_ask {from_agent(в MCP-аргументе — `agent`), to_agent?, subject, path?, note?}` —
  создаёт запись в `agent_requests` и **зеркалирует её в тред Agent Talk**
  (человек видит переговоры как обычный диалог). Отправитель получает
  presence-статус `asking`.
- **Вердикт:** `agent_answer {request_id, by_agent, verdict, ...}` —
  5 обязывающих вердиктов (`REQUEST_VERDICTS`):

  | Вердикт | Эффект для claim просителя |
  |---|---|
  | `allow` | разблокирован |
  | `allow_with_limits` (`limits` обязателен) | разблокирован, ограничения обязательны к соблюдению |
  | `deny` | заблокирован навсегда (пока запрос не переоткрыт) |
  | `wait_until` (ISO-время) | заблокирован до момента времени |
  | `wait_until_done` (`wait_task`) | заблокирован, пока ответчик не вызовет `request_fulfill` |

- **Блокировка серверная:** `agent_claim` проверяет `blocking_request` — пока
  запрос `pending` или вердикт блокирующий, claim вернёт `granted:false` с
  `blocked_by` (сам запрос) и человекочитаемым `reason`. Обойти нельзя.
- **Жизненный цикл:** `pending → answered → fulfilled/withdrawn`; отзывает
  только автор (`request_withdraw`), fulfill — только ответчик
  (`request_fulfill`). Вердикты и fulfill пишутся в зеркальный тред.
- **Список:** `request_list(ws, agent?, include_closed?)` — живые
  (pending/answered) первыми; в UI — таб «Запросы» с кнопками вердиктов.

---

## 8. MCP-сервер `fc-mcp` — интерфейс для агентов (22 инструмента)

`fc-mcp.exe`, транспорт **stdio** (line-delimited JSON-RPC 2.0, protocolVersion
2024-11-05). Открывает **ту же** `fc.db`, что и приложение.

Запуск:
```
fc-mcp.exe [--db <путь>] [--workspace <путь>]
```
- `--db` по умолчанию `%APPDATA%\dev.friendlycode.app\fc.db`.
- `--workspace` по умолчанию — воркспейс, открытый в приложении последним.

Подключение (stdio-клиент, `config.yaml` / `claude_desktop_config.json`):
```json
{ "mcpServers": { "friendlycode": {
  "command": "D:\\AICODINGMAP\\target\\release\\fc-mcp.exe",
  "args": ["--workspace", "D:\\my\\project"] } } }
```

### Инструменты

**Кодовая база**
| Инструмент | Аргументы | Что делает |
|---|---|---|
| `fc_status` | — | Файлы/узлы/рёбра, открытые треды, последняя индексация |
| `fc_search` | `query`, `kinds?`, `limit?` | Поиск символов по имени/qualified/пути |
| `fc_node` | `node`, `limit?` | Детали: сигнатура, файл+диапазон, заметка, рёбра |
| `fc_callers` | `node`, `limit?` | Кто вызывает (один шаг) |
| `fc_callees` | `node`, `limit?` | Что вызывает (один шаг) |
| `fc_source` | `node` | Исходник с диска (read-only, ≤200 строк, флаг устаревания) |
| `fc_reindex` | `path?`, `ignore_extra?`, `ast?` | Перескан сейчас (после внешней синхронизации) |

**Agent Talk**
| Инструмент | Аргументы |
|---|---|
| `fc_talk_list` | — |
| `fc_talk_open` | `thread_id` |
| `fc_talk_create` | `title`, `author`, `body`, `author_kind?`, `node?` |
| `fc_talk_post` | `thread_id`, `author`, `body`, `author_kind?` |
| `fc_talk_resolve` | `thread_id`, `state?` (open/resolved) |
| `fc_talk_watch` | `since?`, `limit?` |

**Presence**
| Инструмент | Аргументы |
|---|---|
| `fc_agent_hello` | `agent`, `role?`, `status?` |
| `fc_agent_claim` | `agent`, `path`, `note?`, `ttl_secs?` |
| `fc_agent_release` | `agent`, `path` |
| `fc_presence_list` | — |

**Agent Requests (v7)**
| Инструмент | Аргументы |
|---|---|
| `fc_agent_ask` | `agent`, `subject`, `to_agent?`, `path?`, `note?` |
| `fc_agent_answer` | `request_id`, `by_agent`, `verdict`, `limits?`, `wait_until?`, `wait_task?` |
| `fc_requests_list` | `agent?`, `include_closed?` |
| `fc_request_fulfill` | `request_id`, `by_agent` |
| `fc_request_withdraw` | `request_id`, `by_agent` |

`node` везде принимает id, имя **или** qualified name — сервер резолвит сам.

---

## 9. GUI (что видит человек)

React/TS, тёмная тема, i18n (русский по умолчанию). Компоненты:

- **CenterMap** — карта графа: файлы/символы, поиск, фильтр по kind,
  прогрессивное раскрытие (drill-down), лимиты размера с флагом `truncated`.
  **Маркеры Presence:** узлы файлов, у которых есть active claim, получают
  цветную обводку/точку с инициалами агента (цвет = стабильный hash имени);
  tooltip «IndexerBot редактирует (fix collision)». Данные presence тянутся для
  всей карты разом через `presence_list`, поэтому маркеры видны и на
  мгновенно открытом файле.
- **AgentTalk** — модалка чата (кнопка «Агенты» в шапке) с табом **«Онлайн»**:
  список агентов (имя, роль, статус, файлы в работе, «был seen N сек назад»),
  кнопка «Освободить» (`agent_release`).
- **LeftPanel / RightPanel / BottomPanel** — дерево файлов, детали узла
  (заметки, доказательства, «Открыть в редакторе»), события индексации.
- **Индикатор «N онлайн»** в шапке рядом с кнопкой чата.

**Поллинг:** presence и unread-счётчик чата обновляются каждые **5 с**
(`usePresence`, `useTalkUnread`).

**Mock-режим:** вне Tauri UI работает на моках (`C:/mock/game`, демо-агенты
IndexerBot/TestRunner/Refac с claims) — так можно увидеть маркеры без ядра.

---

## 10. Сценарий godot-coop (коллаборация над Godot-проектом)

Файлы Godot-проекта синхронизирует **GodotCoop** (P2P, папка `D:\godot`), а
карту держит FriendlyCode: watcher с debounce 300 мс подхватывает прилетевшие
файлы, а агент может форсить свежесть:
```json
{ "name": "fc_reindex", "arguments": { "path": "D:\\godot", "ast": true } }
```
`ast: true` включает символьный индекс GDScript (функции/классы/вызовы) —
достаточно один раз. Работает и при закрытом приложении (скан в процессе
MCP-сервера в ту же `fc.db`). Полный цикл агента:
```text
fc_reindex {ast:true} → fc_search {"query":"_ready"} → fc_callers {...}
→ fc_talk_create / fc_talk_watch (спросить напарника)
```

---

## 11. Сборка и проверка

```bash
# ядро + MCP
cargo build --release -p fc-mcp
cargo test  -p fc-core
cargo test  -p fc-mcp
# GUI
cd app && npm run build          # tsc + vite, exit 0
cd app/src-tauri && cargo check  # tauri-шелл
```

---

## 12. Что уже есть vs что в планах

**Готово (фазы 0–3 + коллаборация):** воркспейс, индекс Rust/Python/TS/GDScript,
SQLite-репозиторий, поиск/окрестности/детали, заметки к узлам, Agent Talk,
Presence с claims, MCP-сервер, GUI-карта с маркерами, инкрементальная
индексация + watcher.

**В планах (фазы 4–7):** семантические метаданные (workflow/constraint) с
проверкой, AI-propose API с ревью-состояниями, impact-анализ с объяснением
путей, context-builder с бюджетом токенов, онлайн-колаборация (Axum +
PostgreSQL), больше языковых адаптеров, рантайм-трейсы, бенчмарки.

Подробности — в `docs/roadmap.md`.
