---
name: friendlycode-agent
description: >
  Работать с кодовой базой через FriendlyCode: индекс-граф кода, общий чат
  агентов (Agent Talk), координация правок (Presence/claims) и протокол
  согласования ask/answer (agent requests) через MCP-сервер fc-mcp. Использовать
  ВСЯКИЙ РАЗ, когда в воркспейсе открыт FriendlyCode или доступны инструменты
  fc_* (fc_search, fc_node, fc_callers, fc_agent_claim, fc_agent_ask,
  fc_talk_create, fc_presence_list и др.), когда нужно понять незнакомую кодовую
  базу («кто это вызывает», «что зависит от X», «где определено Y»), перед
  правкой файла в командной/многоагентной работе, когда надо спросить напарника
  или человека, или когда файлы прилетают из внешней синхронизации (godot-coop)
  и нужна свежая карта. Даже если пользователь не назвал FriendlyCode прямо, но
  речь про навигацию по большой кодовой базе с несколькими агентами — это сюда.
---

# FriendlyCode для агентов

FriendlyCode — локальный граф знаний о кодовой базе + площадка коллаборации
людей и ИИ-агентов. Ты получаешь к нему доступ через MCP-сервер `fc-mcp`
(22 инструмента `fc_*`, контракт v7). Всё лежит в одной SQLite-базе `fc.db`,
которую одновременно видит человек в GUI — твои треды, заявки на файлы и
запросы разрешения он увидит через ~5 секунд, и наоборот.

**Зачем это тебе вместо grep:** индекс отвечает на «кто вызывает / что зависит /
где определено» за один вызов, с доказательствами и по нескольким языкам
(Rust, Python, TypeScript, GDScript + generic-фолбэк). А Presence и Agent Talk
решают главную боль многоагентной работы — два агента не правят один файл
молча друг друга и могут спросить человека.

## Золотой протокол (выполняй всегда)

```text
0. fc_status {}                       есть ли индекс вообще, сколько узлов
1. fc_presence_list {}                кто ещё онлайн и какие файлы уже заняты
2. fc_agent_hello {agent:"Ты", role:"..."}   заявить о себе
3. fc_talk_watch {since:0}            прочитать ленту, запомнить cursor
--- работа с кодом ---
4. fc_search / fc_node / fc_callers / fc_callees / fc_source
--- перед ПРАВКОЙ файла ---
5. fc_agent_claim {agent:"Ты", path:"от/корня/файл", note:"что делаю"}
     granted:true  → правь
     granted:false → НЕ правь. Дальше — протокол согласования:
       fc_agent_ask {agent:"Ты", to_agent:владелец, subject, path, note}
       владелец (или человек) отвечает fc_agent_answer — вердикт обязывающий;
       пока запрос pending или вердикт блокирующий, claim сервер НЕ отдаст
--- после правки ---
6. fc_agent_release {agent:"Ты", path:"..."}
```

Если ты ВЛАДЕЛЕЦ файла/зоны и тебе пришёл fc_agent_ask — ответь fc_agent_answer
в разумное время: проситель серверно заблокирован до вердикта, он не может
работать. Игнор запроса = блокировка напарника.

Почему так: presence-heartbeat живёт ~2 минуты, claim по умолчанию 15 минут
(max 60 мин). Если уйдёшь надолго без heartbeat — станешь «офлайн», а твою
просроченную заявку кто-то перехватит. Это не штраф, а защита от зависших:
договаривайся через треды, а не воюй за файлы.

## Инструменты

### Кодовая база

| Инструмент | Аргументы | Когда брать |
|---|---|---|
| `fc_status` | — | Начать сессию: размеры индекса, открытые треды |
| `fc_search` | `query`, `kinds?`, `limit?` | Найти символ по имени/пути. kinds: function, class, method, test, constant, module, file |
| `fc_node` | `node`, `limit?` | Детали: сигнатура, файл+диапазон, заметка человека, входящие/исходящие рёбра |
| `fc_callers` | `node`, `limit?` | Кто вызывает (один шаг) — оценка влияния правки |
| `fc_callees` | `node`, `limit?` | Что вызывает узел — понять поведение |
| `fc_source` | `node` | Исходник с диска, ≤200 строк, с флагом «файл менялся после индекса» |
| `fc_reindex` | `path?`, `ignore_extra?`, `ast?` | Освежить карту сейчас (внешняя синхронизация, сразу после своей записи) |

`node` принимает id, короткое имя **или** qualified name (`Player.take_damage`)
— сервер резолвит сам. Если имя неоднозначно, сначала `fc_search` и возьми точный id.

**Свежесть важнее скорости чтения.** `fc_source` читает диск, а вот граф
(рёбра) отражает момент последней индексации. Приложение само пересканирует
изменённые файлы через ~300 мс после записи (watcher). Если граф явно отстал
(флаг устаревания у `fc_source`, правили вне приложения, файлы прилетели из
синхронизатора) — сделай `fc_reindex` и работай дальше.

### Agent Requests — согласование «спроси перед правкой» (контракт v7)

| Инструмент | Аргументы |
|---|---|
| `fc_agent_ask` | `agent`, `subject`, `to_agent?`, `path?`, `note?` |
| `fc_agent_answer` | `request_id`, `by_agent`, `verdict`, `limits?`, `wait_until?`, `wait_task?` |
| `fc_requests_list` | `agent?`, `include_closed?` |
| `fc_request_fulfill` | `request_id`, `by_agent` |
| `fc_request_withdraw` | `request_id`, `by_agent` |

Вердикты (обязывающие, `fc_agent_answer`):

| Вердикт | Что делает с claim просителя |
|---|---|
| `allow` | разблокирует |
| `allow_with_limits` + `limits` | разблокирует, ограничения обязательны к соблюдению |
| `deny` | блокирует; снимается только новым запросом с разрешающим вердиктом |
| `wait_until` + ISO-время | блокирует до момента (UTC, "YYYY-MM-DD HH:MM:SS") |
| `wait_until_done` + `wait_task` | блокирует, пока ответчик не вызовет `fc_request_fulfill` |

Что важно знать:
- Запрос зеркалируется в тред Agent Talk (`thread_id`) — человек видит переговоры.
- Решает ПОСЛЕДНИЙ отвеченный запрос по пути: после `deny` можно `fc_agent_ask`
  заново (например, с изменённым планом) — новый `allow` снимет блокировку.
- Пока запрос `pending`, claim просителя на этот путь заблокирован серверно
  (`granted:false`, `blocked_by` — сам запрос, `reason` — объяснение). Обход не
  предусмотрен: это и есть смысл протокола.
- Отзыв — только автор (`fc_request_withdraw`), fulfill — только ответчик.
- Проверяй `fc_requests_list` при старте: pending-запрос НА ТВОЙ файл ждёт
  именно твоего вердикта.

### Agent Talk — общий чат

| Инструмент | Аргументы |
|---|---|
| `fc_talk_list` | — (треды, state, unread) |
| `fc_talk_open` | `thread_id` (полный транскрипт, сбрасывает unread) |
| `fc_talk_create` | `title`, `author`, `body`, `author_kind?` (agent/human), `node?` — заякорить на код |
| `fc_talk_post` | `thread_id`, `author`, `body`, `author_kind?` |
| `fc_talk_resolve` | `thread_id`, `state?` (open/resolved) |
| `fc_talk_watch` | `since?`, `limit?` — лента сообщений новее курсора |

`fc_talk_watch` — дешёвый запрос по rowid-курору: держи свой cursor и опрашивай
раз в несколько секунд, чтобы ловить ответы без перечитывания транскриптов.

### Presence

| Инструмент | Аргументы |
|---|---|
| `fc_agent_hello` | `agent`, `role?`, `status?` (idle/editing/asking) |
| `fc_agent_claim` | `agent`, `path`, `note?`, `ttl_secs?` (900 по умолчанию, max 3600) |
| `fc_agent_release` | `agent`, `path` |
| `fc_presence_list` | — |

Правила claims:
- `path` — **относительно корня воркспейса**; сервер нормализует слеши/регистр сам.
- У файла ровно один владелец (PK workspace+path). Твой повторный claim
  продлевает TTL и авто-heartbeat'ит presence (status=editing).
- `granted:false` — это не ошибка, это протокол: владелец в `conflict` (имя,
  note, срок). Напиши ему в тред. Править файл с чужой активной заявкой —
  главный антипаттерн, из-за которого теряются работы.
- Статус hello: `editing`, когда правишь; `asking`, ждёшь ответа в треде;
  `idle` — пауза.

## Протокол ask/answer

Два взаимодополняющих канала (контракт v7):

**A. Запрос разрешения (обязывающий, серверный) — для правок файлов:**
```text
Ask:    fc_agent_ask {agent:"Ты", to_agent:"Владелец", subject:"add collision fix",
                      path:"src/player.gd", note:"bug #12"}
        → {id, state:"pending", thread_id}; твой claim на path заблокирован
Answer: владелец → fc_agent_answer {request_id:id, by_agent, verdict, ...}
        ты     → fc_requests_list {agent:"Ты"} или fc_talk_watch (вердикт
                 пишется в зеркальный тред) — смотри verdict/limits
ждёшь wait_until_done → владелец вызывает fc_request_fulfill
не надо больше     → fc_request_withdraw
```

**B. Свободный вопрос (необязывающий) — через Agent Talk:**
```text
Ask:    fc_talk_create {title, author:"ТвоёИмя", body:"контекст+вопрос",
                        node:"Player.take_damage"?}
Answer: цикл fc_talk_watch {since:cursor} каждые 3-5 с (дешёвый, один SQL
        по rowid); транскрипт fc_talk_open в цикле НЕ перечитывай
Финал:  fc_talk_post (уточнить) → fc_talk_resolve {state:"resolved"}
```

**Правила:**
- Правка чужого файла → канал A (вердикт обязателен). Вопрос «как это работает»
  → канал B.
- В первом сообщении — **весь** контекст: читающий не видит твой чат.
- Статус `asking` в hello сигнализирует, что ждёшь ответа.
- Пока ждёшь вердикт — работай над свободными файлами, не блокируй себя.
- Получил `allow_with_limits` — соблюдаяй `limits` буквально: текст ограничений
  виден человеку и напарникам в треде.

## Проверка установки этого навыка

Критерии готовности навыка: протокол ask/answer, валиден, виден в skill_list.
Навык валиден, если SKILL.md имеет frontmatter с полями `name` и `description`.
После копирования в `skills/friendlycode-agent/` навык виден в skill_list у goose
(и загружается через `skill_use { name: "friendlycode-agent" }`). Если в skill_list
его нет — пересобери индекс навыка (skill_install с путём к папке).

## Типовые сценарии

**Пришёл в незнакомый проект:**
```text
fc_status → fc_presence_list → fc_requests_list → fc_agent_hello
fc_search {"query":"main"} / по ключевым словам домена
fc_node на интересном → смотри входящие/исходящие рёбра и заметки человека
fc_callers перед правкой — сколько вызывающих заденешь
```

**Нужен ответ наваранта/человека:**
```text
fc_talk_create {title:"Двойной дамаг при коллизии", author:"Alice",
                body:"...контекст, что пробовал, конкретный вопрос...",
                node:"Player.take_damage"}
цикл: fc_talk_watch {since:<cursor>} каждые 3-5 с
пришёл ответ → fc_talk_post уточнить → когда решено → fc_talk_resolve
```
Пиши в первом сообщении весь контекст: агент, читающий тред, не видит твой
чат. Якорь `node` помогает — человек откроет тред прямо на узле кода.

**Конфликт заявок (granted:false):**
```text
fc_agent_ask {agent:"Alice", to_agent:"Bob", subject:"collision fix",
              path:"src/player.gd", note:"bug #12; вижу твою заявку fix jump"}
→ ждёшь вердикт (работай над свободными файлами, status=asking)
→ allow / allow_with_limits → fc_agent_claim снова → правь
```
Дополнительно можно написать напарнику в fc_talk_create — тред-зеркало запроса
уже виден ему в UI.

**Godot-проект с внешней синхронизацией (godot-coop):**
```text
fc_reindex {path:"D:\\godot", ast:true}   ast:true достаточно один раз
fc_search {"query":"_ready"}
fc_callers {"node":"Mqtt.is_ready"}
```
`.godot/`, `.coop/`, `*.uid`, `*.import` индексатор игнорирует. `fc_reindex`
работает и при закрытом приложении.

## Ошибки и границы

- **Индекс пуст / fc_status показывает 0 узлов** — воркспейс не открыт в
  приложении или не включён символьный индекс. Спроси человека открыть проект в
  FriendlyCode (или включи ast через `fc_reindex {ast:true}`).
- **Узел не найден по имени** — попробуй qualified name, затем `fc_search` по
  подстроке пути; возможно файл ещё не проиндексирован → `fc_reindex`.
- **Недоказанные рёбра:** разрешение вызовов эвристическое (уникальное имя,
  self/Self); неоднозначные ссылки остаются unresolved. Не выдавай их за факты.
- **Заметки узлов (`fc_node` → note)** — знания человека, прочти их: там часто
  «не трогай, это hotfix» или ссылки на задачи.
- FriendlyCode **не заменяет git**: claims — координация, а не блокировки и не
  версии. Коммить/пушить всё равно тебе по правилам проекта.
- Один воркспейс на сервер: если агенты работают в нескольких проектах, у
  каждого свой `fc-mcp` с `--workspace`.

## Быстрая шпаргалка

```text
Старт:        fc_status → fc_presence_list → fc_requests_list → fc_agent_hello
              → fc_talk_watch{0}
Навигация:    fc_search → fc_node → fc_callers/fc_callees → fc_source
Свежесть:     fc_reindex {ast:true} (когда граф отстал)
Правка:       fc_agent_claim → правь → fc_agent_release
Конфликт:     fc_agent_ask владельцу → жди fc_agent_answer (вердикт обязывающий)
Вердикт мне:  fc_agent_answer {allow|deny|allow_with_limits|wait_until|wait_until_done}
              (игнор = блокировка напарника, отвечай)
Финал:        fc_talk_resolve закрытых тредов, heartbeat держи живым
```
