import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useState,
  type ReactNode,
} from "react";

/**
 * Tiny locale layer for the whole UI.
 *
 * Rules that keep the interface friendly for both humans and AI agents:
 *  - every visible string comes from this dictionary (no hardcoded literals
 *    in components), so a translation never requires touching component code;
 *  - `data-*` attributes, ids and enum values on the wire stay ENGLISH and
 *    locale-independent — agents can query the DOM reliably while the user
 *    reads Russian;
 *  - the chosen language is persisted, so the app reopens the way it was left.
 */

export type Lang = "ru" | "en";
const STORAGE_KEY = "friendlycode.lang";

/** English is the source of truth for the key set. */
const EN = {
  "app.name": "FriendlyCode",

  // header / navigation
  "header.noProject": "no project opened",
  "header.opening": "opening project…",
  "header.scanning": "indexing…",
  "header.open": "Open project",
  "header.openTitle": "Choose a project folder to index",
  "header.rescan": "Rescan",
  "header.rescanTitle": "Re-scan the current project (incremental)",
  "header.help": "How to use",
  "header.helpTitle": "Show quick start (H)",
  "header.lang": "RU",
  "header.langTitle": "Switch interface language",
  "header.astToggle": "AST index",
  "header.astTitle": "Index code structure via AST parsing (re-scans the project)",
  "header.autoRefresh": "Auto-refresh",
  "header.autoRefreshTitle": "Reload the map automatically when the index updates",
  "header.contract": "contract v{v}",
  "header.projectTitle": "Back to the project overview",
  "nav.overview": "Project overview",
  "nav.neighborhood": "Neighborhood: {name}",
  "nav.file": "File: {name}",
  "nav.sep": "/",

  // welcome screen
  "welcome.title": "FriendlyCode",
  "welcome.desc":
    "Indexes a codebase into a navigable graph of symbols, calls and tests — with evidence for every relation.",
  "welcome.open": "Open project folder",
  "welcome.reopen": "Reopen {path}",
  "welcome.hint":
    "Rust projects are indexed fully today; other languages are listed as files until their adapter lands.",
  "welcome.step1": "Open a folder — the project gets indexed automatically.",
  "welcome.step2":
    "Search a symbol on the left or browse the file tree.",
  "welcome.step3":
    "Click a symbol: the graph shows its callers and callees.",
  "welcome.step4":
    "The right panel explains every relation with file and line evidence.",

  // errors
  "err.workspace": "Project failed: {msg}",
  "err.neighborhood": "Neighborhood request failed: {msg}",

  // left panel
  "tabs.search": "Search",
  "tabs.files": "Files",
  "tabs.searchTitle": "Find symbols by name",
  "tabs.filesTitle": "Browse indexed files",
  "search.placeholder": "symbol name…",
  "search.aria": "Search symbols",
  "search.allKinds": "all kinds",
  "search.kindAria": "Filter by node kind",
  "search.searching": "searching…",
  "search.failed": "Search failed: {msg}",
  "search.none": "no matches",
  "search.results": "{n} found",
  "files.loading": "loading files…",
  "files.failed": "File list failed: {msg}",
  "files.none": "no files indexed",
  "files.aria": "File tree",
  "files.removedTitle": "removed from disk",

  // node kinds
  "kind.workspace": "workspace",
  "kind.directory": "directory",
  "kind.file": "file",
  "kind.module": "module",
  "kind.class": "class",
  "kind.method": "method",
  "kind.function": "function",
  "kind.test": "test",
  "kind.trait": "trait",
  "kind.interface": "interface",
  "kind.enum": "enum",
  "kind.type_alias": "type alias",
  "kind.constant": "constant",
  "kind.variable": "variable",
  "kind.field": "field",
  "kind.parameter": "parameter",
  "kind.macro": "macro",
  "kind.ui_component": "UI component",
  "kind.event": "event",
  "kind.state": "state",
  "kind.api_endpoint": "API endpoint",
  "kind.asset": "asset",
  "kind.configuration": "configuration",
  "kind.feature": "feature",
  "kind.workflow": "workflow",
  "kind.workflow_step": "workflow step",
  "kind.constraint": "constraint",
  "kind.external_dependency": "external dependency",

  // lifecycle states
  "state.current": "current",
  "state.removed": "removed",
  "state.stale": "stale",
  "state.unresolved": "unresolved",

  // right panel (inspector)
  "node.title": "Symbol",
  "node.empty": "Select a symbol in Search, the file tree or the graph to inspect it.",
  "node.loading": "loading details…",
  "node.failed": "Details failed: {msg}",
  "node.signature": "signature",
  "node.location": "location",
  "node.updated": "updated",
  "node.id": "id",
  "node.openEditor": "Open in editor",
  "node.openEditorTitle": "Opening in an external editor is not wired yet",
  "node.incoming": "Why it is referenced — incoming ({n})",
  "node.outgoing": "What it uses — outgoing ({n})",
  "node.none": "none",
  "node.truncated": "relation list truncated by limit",
  "node.source": "Source code",
  "node.showSource": "Show source",
  "node.hideSource": "Hide source",
  "node.loadingSnip": "loading…",
  "node.snippetFailed": "Source failed: {msg}",
  "node.staleWarn": "file changed on disk since indexing — view may be stale",
  "node.refreshing": "refreshing…",
  "node.note": "Note",
  "node.noteAdd": "+ Add note",
  "node.noteEdit": "Edit",
  "node.noteDelete": "Delete",
  "node.noteSave": "Save",
  "node.noteCancel": "Cancel",
  "node.noteUpdated": "updated {when}",
  "node.noteFailed": "Note failed: {msg}",

  // center map
  "map.aria": "Symbol graph",
  "map.home": "Project overview",
  "map.homeTitle": "Back to the whole-project graph (R)",
  "map.neighborhoodOf": "neighborhood of",
  "map.loading": "loading neighborhood…",
  "map.empty":
    "Nothing to show yet: pick a symbol in Search or the file tree, or press Project overview.",
  "map.overview": "Project overview — most connected symbols",
  "map.truncated": "showing the top {n} most connected symbols",
  "map.legend": "Relations",
  "map.zoomIn": "Zoom in",
  "map.zoomOut": "Zoom out",
  "map.zoomReset": "Reset zoom and pan",
  "map.zoomTitle": "Zoom the graph (mouse wheel or these buttons)",
  "map.radius": "Radius",
  "map.radiusTitle": "Spacing between nodes (layout scale)",
  "map.panHint": "Drag the background to pan, scroll to zoom",
  "legend.CALLS": "calls",
  "legend.TESTS": "tested by",
  "legend.DEFINES": "defines",
  "legend.other": "other",

  // bottom panel
  "idx.title": "Indexing",
  "idx.waiting": "waiting for events…",
  "idx.scanStarted": "scan started — {n} files",
  "idx.fileIndexed": "indexed {path} ({done}/{total})",
  "idx.fileFailed": "FAILED {path}: {msg}",
  "idx.finished": "index finished — {ok} ok, {failed} failed in {ms} ms",
  "idx.cancelled": "index cancelled (run {id})",

  // staleness banner (migration 0005)
  "stale.msg": "Index may be outdated: {changed} changed, {removed} removed, {added} new since last scan.",
  "stale.reindex": "Re-index now",
  "stale.dismiss": "Dismiss",

  // agent talk (contract v5)
  "talk.btn": "Agent Talk",
  "talk.btnTitle": "Questions and answers between project agents",
  "talk.title": "Agent Talk",
  "talk.subtitle": "Agents (and you) ask each other questions about this project.",
  "talk.new": "New question",
  "talk.empty": "No threads yet. Start one — agents will see it here.",
  "talk.state.open": "open",
  "talk.state.resolved": "resolved",
  "talk.resolve": "Resolve",
  "talk.reopen": "Reopen",
  "talk.delete": "Delete",
  "talk.back": "Back to list",
  "talk.field.title": "Question title",
  "talk.field.author": "Your name",
  "talk.field.body": "Details: what do you need to know?",
  "talk.ask": "Ask",
  "talk.replyPlaceholder": "Write a reply…",
  "talk.reply": "Reply",
  "talk.anchor": "Anchored to {name}",
  "talk.anchorSelected": "Anchor to selected node: {name}",
  "talk.messages": "{n} messages",
  "talk.unread": "{n} new",
  "talk.human": "human",
  "talk.agent": "agent",
  "talk.err": "Agent talk: {msg}",
  "talk.tab.threads": "Threads",
  "talk.tab.online": "Online",

  // agent presence (contract v6)
  "presence.btn": "Online: {n}",
  "presence.btnTitle": "Agents online and the files they edit",
  "presence.subtitle": "Agents announce themselves via heartbeats; claimed files are marked on the map.",
  "presence.empty": "No agents have shown up yet. They appear here after their first heartbeat (fc_agent_hello).",
  "presence.seen": "seen {n} s ago",
  "presence.status.idle": "idle",
  "presence.status.editing": "editing",
  "presence.status.asking": "asking",
  "presence.release": "Release",
  "presence.releaseTitle": "Force-release this claim (human override)",
  "presence.tip": "{agent} is editing",
  "presence.tipNote": "{agent} is editing ({note})",
  "presence.openFile": "Open {file}:{line} in the editor",
  "presence.history": "history",
  "presence.historyTitle": "Show what this agent has been doing",

  // agent requests (contract v7)
  "talk.tab.requests": "Requests",
  "requests.subtitle": "Agents ask before touching a file; your verdicts are binding.",
  "requests.empty": "No live requests. Agents ask permission via fc_agent_ask before editing.",
  "requests.fromTo": "{from} → {to}",
  "requests.answeredBy": "answered by {name}",
  "requests.state.pending": "pending",
  "requests.state.answered": "answered",
  "requests.state.fulfilled": "fulfilled",
  "requests.state.withdrawn": "withdrawn",
  "requests.verdict.allow": "allowed",
  "requests.verdict.deny": "denied",
  "requests.verdict.allow_with_limits": "allowed with limits",
  "requests.verdict.wait_until": "wait until",
  "requests.verdict.wait_until_done": "wait until task done",
  "requests.allow": "Allow",
  "requests.deny": "Deny",
  "requests.limits": "With limits…",
  "requests.limitsPrompt": "Binding limits for the asker:",
  "requests.waitUntil": "Wait until…",
  "requests.waitDone": "When I finish a task…",
  "requests.waitDonePrompt": "Which task must finish first?",
  "requests.waitOk": "OK",
  "requests.fulfill": "Finished",
  "requests.ask": "Ask",
  "requests.askTitle": "Ask this agent for permission to touch a file",
  "requests.askTo": "to {agent}",
  "requests.subjectPh": "Subject: what may I change?",
  "requests.notePh": "Note (optional)",
  "requests.pathPh": "path (optional)",
  "requests.send": "Send request",
  "requests.cancel": "Cancel",
  "requests.waiting": "{agent} is waiting for an answer",
  "requests.subjectAuto": "May I change {path}?",
  "requests.withdraw": "Withdraw",
  "requests.thread": "Discussion",
  "presence.requestsBadgeTitle": "Unread messages and pending requests",

  // help overlay
  "help.title": "Quick start",
  "help.close": "Close",
  "help.s1t": "1. Open a project",
  "help.s1d":
    "“Open project” picks a folder; indexing starts automatically and its progress is shown at the bottom.",
  "help.s2t": "2. Find a symbol",
  "help.s2d":
    "Search by name on the left, or browse the Files tab. Filters narrow the search to functions, tests, etc.",
  "help.s3t": "3. Explore the graph",
  "help.s3d":
    "Clicking a symbol switches the map to its neighborhood (2 hops). “Project overview” returns to the whole-project view.",
  "help.s4t": "4. Verify relations",
  "help.s4d":
    "The right panel lists incoming/outgoing relations with file:line evidence and the source code of the symbol.",
  "help.keys": "Shortcuts: R — project overview, H — this help, Esc — close.",

  // MCP share (contract v8)
  "share.btn": "Share",
  "share.btnTitle": "Share this project's MCP server with a friend",
  "share.title": "Sharing the MCP server",
  "share.subtitle":
    "Expose the project's MCP server to a friend over the LAN or the internet (ngrok).",
  "share.mode.lan": "Local network",
  "share.mode.ngrok": "Internet (ngrok)",
  "share.modeTitle.lan": "Share inside the local network (LAN)",
  "share.modeTitle.ngrok": "Share via an ngrok tunnel (requires ngrok installed)",
  "share.port": "Port",
  "share.portPlaceholder": "auto",
  "share.portTitle": "TCP port for the server (leave empty for automatic)",
  "share.start": "Start",
  "share.stop": "Stop",
  "share.running": "Sharing",
  "share.stopped": "The server is not shared.",
  "share.url": "Server address",
  "share.copy": "Copy",
  "share.copied": "Copied",
  "share.key": "Access code",
  "share.keyTitle": "Give this code to your friend — it is required to connect",
  "share.copyKey": "Copy code",
  "share.connect": "Connect to a friend",
  "share.scan": "Find on the network",
  "share.scanning": "Searching…",
  "share.scanEmpty": "No shared servers found on the network.",
  "share.found": "Found on the network",
  "share.keyRequired": "code required",
  "share.urlManual": "Or enter the URL manually",
  "share.urlPlaceholder": "http://192.168.1.57:8899/mcp",
  "share.code": "Access code",
  "share.codePlaceholder": "6 characters",
  "share.doConnect": "Connect",
  "share.connecting": "Connecting…",
  "share.config": "MCP config — paste into your client",
  "share.copyConfig": "Copy config",
  "share.ngrokHint":
    "ngrok mode requires ngrok to be installed and in PATH (ngrok.com).",
  "share.mapTipLan": "Project shared: LAN :{port}",
  "share.mapTipNgrok": "Project shared: ngrok tunnel",
  "share.agent.title": "Connect an agent",
  "share.agent.tabLocal": "Local agent (this PC)",
  "share.agent.tabRemote": "Remote agent (via ngrok/LAN)",
  "share.agent.exeNote":
    "path to fc-mcp.exe from the installation folder",
  "share.agent.wsPlaceholder": "<path to the workspace>",
  "share.agent.codePlaceholder": "<access code>",
  "share.agent.remoteOffline":
    "Start the share above — the URL and code will be filled in automatically.",
  "share.agent.remotePlaceholder": "http://<this-PC-IP>:8899/mcp",
  "share.agent.hint":
    "After connecting, the agent calls fc_join and immediately sees all agents, threads and history.",

  // Top-level SharePanel tabs (sharing vs peer sync)
  "share.tabs": "Sharing and sync",
  "share.tab.share": "MCP sharing",
  "share.tab.sync": "Sync",

  // Peer sync (contract v9)
  "sync.btn": "Sync",
  "sync.indicatorTitle": "Peer sync: status unknown",
  "sync.indicatorTitleRun": "Peer sync, last run: {time}",
  "sync.subtitle":
    "Synchronize threads, notes and files with a friend's FriendlyCode over their shared URL.",
  "sync.engineUnavailable":
    "Sync engine unavailable: the sync commands are not in this build yet.",
  "sync.peerUrl": "Peer URL",
  "sync.peerUrlPlaceholder": "https://their-tunnel.ngrok-free.dev/mcp",
  "sync.peerKey": "Peer code",
  "sync.peerKeyPlaceholder": "access code",
  "sync.selfName": "My name",
  "sync.selfNamePlaceholder": "how the peer sees you",
  "sync.enable": "Sync enabled",
  "sync.save": "Save",
  "sync.saved": "Saved",
  "sync.now": "Sync now",
  "sync.running": "Syncing…",
  "sync.on": "Enabled",
  "sync.off": "Disabled",
  "sync.lastRun": "last run: {time}",
  "sync.pull": "Pull (threads/messages/notes/files)",
  "sync.pullTitle": "Pulled from the peer on the last run",
  "sync.push": "Push (files/notes)",
  "sync.pushTitle": "Pushed to the peer on the last run",
  "sync.conflicts": "Conflicts",
  "sync.noConflicts": "No open conflicts.",
  "sync.origin": "origin",
  "sync.mine": "My version",
  "sync.theirs": "Their version",
} as const;

export type TKey = keyof typeof EN;

const RU: Record<TKey, string> = {
  "app.name": "FriendlyCode",

  "header.noProject": "проект не открыт",
  "header.opening": "открываю проект…",
  "header.scanning": "идёт индексация…",
  "header.open": "Открыть проект",
  "header.openTitle": "Выбрать папку проекта для индексации",
  "header.rescan": "Пересканировать",
  "header.rescanTitle": "Повторное сканирование текущего проекта (инкрементальное)",
  "header.help": "Как пользоваться",
  "header.helpTitle": "Показать быстрое начало (H)",
  "header.lang": "EN",
  "header.langTitle": "Переключить язык интерфейса",
  "header.astToggle": "AST-индекс",
  "header.astTitle": "Индексировать структуру кода через AST-разбор (пересканирует проект)",
  "header.autoRefresh": "Автообновление",
  "header.autoRefreshTitle": "Перезагружать карту автоматически при обновлении индекса",
  "header.contract": "контракт v{v}",
  "header.projectTitle": "Вернуться к обзору проекта",
  "nav.overview": "Обзор проекта",
  "nav.neighborhood": "Окружение: {name}",
  "nav.file": "Файл: {name}",
  "nav.sep": "/",

  "welcome.title": "FriendlyCode",
  "welcome.desc":
    "Индексирует кодовую базу в навигируемый граф символов, вызовов и тестов — с доказательствами для каждой связи.",
  "welcome.open": "Открыть папку проекта",
  "welcome.reopen": "Открыть снова: {path}",
  "welcome.hint":
    "Проекты на Rust индексируются полностью; другие языки пока показываются как файлы, пока их адаптер не будет готов.",
  "welcome.step1": "Откройте папку — проект проиндексируется автоматически.",
  "welcome.step2": "Найдите символ через поиск слева или в дереве файлов.",
  "welcome.step3": "Клик по символу — граф покажет его вызывающих и вызываемых.",
  "welcome.step4":
    "Правая панель объясняет каждую связь: файл и строка, откуда она взята.",

  "err.workspace": "Ошибка проекта: {msg}",
  "err.neighborhood": "Не удалось загрузить окружение: {msg}",

  "tabs.search": "Поиск",
  "tabs.files": "Файлы",
  "tabs.searchTitle": "Поиск символов по имени",
  "tabs.filesTitle": "Дерево проиндексированных файлов",
  "search.placeholder": "имя символа…",
  "search.aria": "Поиск символов",
  "search.allKinds": "все виды",
  "search.kindAria": "Фильтр по виду символа",
  "search.searching": "ищем…",
  "search.failed": "Поиск не удался: {msg}",
  "search.none": "нет совпадений",
  "search.results": "найдено: {n}",
  "files.loading": "загружаем файлы…",
  "files.failed": "Не удалось получить список файлов: {msg}",
  "files.none": "файлы не проиндексированы",
  "files.aria": "Дерево файлов",
  "files.removedTitle": "удалён с диска",

  "kind.workspace": "воркспейс",
  "kind.directory": "папка",
  "kind.file": "файл",
  "kind.module": "модуль",
  "kind.class": "класс",
  "kind.method": "метод",
  "kind.function": "функция",
  "kind.test": "тест",
  "kind.trait": "трейт",
  "kind.interface": "интерфейс",
  "kind.enum": "перечисление",
  "kind.type_alias": "алиас типа",
  "kind.constant": "константа",
  "kind.variable": "переменная",
  "kind.field": "поле",
  "kind.parameter": "параметр",
  "kind.macro": "макрос",
  "kind.ui_component": "UI-компонент",
  "kind.event": "событие",
  "kind.state": "состояние",
  "kind.api_endpoint": "API-эндпоинт",
  "kind.asset": "ресурс",
  "kind.configuration": "конфигурация",
  "kind.feature": "фича",
  "kind.workflow": "процесс",
  "kind.workflow_step": "шаг процесса",
  "kind.constraint": "ограничение",
  "kind.external_dependency": "внешняя зависимость",

  "state.current": "актуален",
  "state.removed": "удалён",
  "state.stale": "устарел",
  "state.unresolved": "нерешён",

  "node.title": "Символ",
  "node.empty":
    "Выберите символ в поиске, дереве файлов или на графе — здесь появится его описание.",
  "node.loading": "загружаем данные…",
  "node.failed": "Не удалось загрузить данные: {msg}",
  "node.signature": "сигнатура",
  "node.location": "расположение",
  "node.updated": "обновлён",
  "node.id": "id",
  "node.openEditor": "Открыть в редакторе",
  "node.openEditorTitle": "Открытие во внешнем редакторе ещё не подключено",
  "node.incoming": "Почему на него ссылаются — входящие ({n})",
  "node.outgoing": "Что он использует — исходящие ({n})",
  "node.none": "нет",
  "node.truncated": "список связей обрезан лимитом",
  "node.source": "Исходный код",
  "node.showSource": "Показать код",
  "node.hideSource": "Скрыть код",
  "node.loadingSnip": "загрузка…",
  "node.snippetFailed": "Не удалось загрузить код: {msg}",
  "node.staleWarn": "файл изменён на диске после индексации — код мог устареть",
  "node.refreshing": "обновляем…",
  "node.note": "Заметка",
  "node.noteAdd": "+ Добавить заметку",
  "node.noteEdit": "Изменить",
  "node.noteDelete": "Удалить",
  "node.noteSave": "Сохранить",
  "node.noteCancel": "Отмена",
  "node.noteUpdated": "изменена {when}",
  "node.noteFailed": "Ошибка заметки: {msg}",

  "map.aria": "Граф символов",
  "map.home": "Обзор проекта",
  "map.homeTitle": "Вернуться к графу всего проекта (R)",
  "map.neighborhoodOf": "окружение:",
  "map.loading": "загружаем окружение…",
  "map.empty":
    "Пока нечего показывать: выберите символ в поиске или дереве файлов, либо нажмите «Обзор проекта».",
  "map.overview": "Обзор проекта — самые связанные символы",
  "map.truncated": "показаны топ-{n} самых связанных символов",
  "map.legend": "Связи",
  "map.zoomIn": "Приблизить",
  "map.zoomOut": "Отдалить",
  "map.zoomReset": "Сбросить масштаб и сдвиг",
  "map.zoomTitle": "Масштаб графа (колесо мыши или эти кнопки)",
  "map.radius": "Радиус",
  "map.radiusTitle": "Расстояние между узлами (масштаб раскладки)",
  "map.panHint": "Перетаскивайте фон, чтобы двигать граф; колесо — масштаб",
  "legend.CALLS": "вызывает",
  "legend.TESTS": "тестируется",
  "legend.DEFINES": "определяет",
  "legend.other": "прочее",

  "idx.title": "Индексация",
  "idx.waiting": "ожидание событий…",
  "idx.scanStarted": "скан начат — {n} файлов",
  "idx.fileIndexed": "проиндексирован {path} ({done}/{total})",
  "idx.fileFailed": "ОШИБКА {path}: {msg}",
  "idx.finished": "индексация завершена — {ok} успешно, {failed} ошибок за {ms} мс",
  "idx.cancelled": "индексация отменена (прогон {id})",

  "stale.msg": "Индекс мог устареть: с прошлого скана изменено {changed}, удалено {removed}, добавлено {added}.",
  "stale.reindex": "Переиндексировать",
  "stale.dismiss": "Скрыть",

  // agent talk (contract v5)
  "talk.btn": "Агенты",
  "talk.btnTitle": "Вопросы и ответы агентов проекта друг другу",
  "talk.title": "Диалог агентов",
  "talk.subtitle": "Агенты (и вы) задают друг другу вопросы по этому проекту.",
  "talk.new": "Новый вопрос",
  "talk.empty": "Тредов пока нет. Создайте — агенты увидят их здесь.",
  "talk.state.open": "открыт",
  "talk.state.resolved": "решён",
  "talk.resolve": "Решено",
  "talk.reopen": "Открыть снова",
  "talk.delete": "Удалить",
  "talk.back": "К списку",
  "talk.field.title": "Заголовок вопроса",
  "talk.field.author": "Ваше имя",
  "talk.field.body": "Подробности: что нужно узнать?",
  "talk.ask": "Спросить",
  "talk.replyPlaceholder": "Написать ответ…",
  "talk.reply": "Ответить",
  "talk.anchor": "Привязан к {name}",
  "talk.anchorSelected": "Привязать к выбранному узлу: {name}",
  "talk.messages": "Сообщений: {n}",
  "talk.unread": "новых: {n}",
  "talk.human": "человек",
  "talk.agent": "агент",
  "talk.err": "Диалог агентов: {msg}",
  "talk.tab.threads": "Треды",
  "talk.tab.online": "Онлайн",

  "presence.btn": "Онлайн: {n}",
  "presence.btnTitle": "Агенты онлайн и файлы, которые они редактируют",
  "presence.subtitle": "Агенты заявляют о себе heartbeat'ами; редактируемые файлы отмечены на карте.",
  "presence.empty": "Агентов пока нет. Они появятся здесь после первого heartbeat (fc_agent_hello).",
  "presence.seen": "был виден {n} с назад",
  "presence.status.idle": "ожидает",
  "presence.status.editing": "редактирует",
  "presence.status.asking": "спрашивает",
  "presence.release": "Освободить",
  "presence.releaseTitle": "Принудительно снять заявку (решение человека)",
  "presence.tip": "{agent} редактирует",
  "presence.tipNote": "{agent} редактирует ({note})",
  "presence.openFile": "Открыть {file}:{line} в редакторе",
  "presence.history": "история",
  "presence.historyTitle": "Показать, что делал этот агент",

  // agent requests (contract v7)
  "talk.tab.requests": "Запросы",
  "requests.subtitle": "Агенты спрашивают разрешение перед правкой файла; вердикты обязательны.",
  "requests.empty": "Живых запросов нет. Агенты запрашивают разрешение (fc_agent_ask) перед правкой.",
  "requests.fromTo": "{from} → {to}",
  "requests.answeredBy": "ответил {name}",
  "requests.state.pending": "ожидает",
  "requests.state.answered": "отвечен",
  "requests.state.fulfilled": "завершён",
  "requests.state.withdrawn": "отозван",
  "requests.verdict.allow": "разрешено",
  "requests.verdict.deny": "отклонено",
  "requests.verdict.allow_with_limits": "разрешено с ограничениями",
  "requests.verdict.wait_until": "ждать до",
  "requests.verdict.wait_until_done": "ждать завершения задачи",
  "requests.allow": "Разрешить",
  "requests.deny": "Отклонить",
  "requests.limits": "С ограничениями…",
  "requests.limitsPrompt": "Обязательные ограничения для спрашивающего:",
  "requests.waitUntil": "Подождать до…",
  "requests.waitDone": "Когда закончу задачу…",
  "requests.waitDonePrompt": "Какая задача должна сначала завершиться?",
  "requests.waitOk": "ОК",
  "requests.fulfill": "Завершил",
  "requests.ask": "Спросить",
  "requests.askTitle": "Спросить разрешения у агента на правку файла",
  "requests.askTo": "у {agent}",
  "requests.subjectPh": "Тема: что можно изменить?",
  "requests.notePh": "Примечание (необязательно)",
  "requests.pathPh": "путь (необязательно)",
  "requests.send": "Отправить запрос",
  "requests.cancel": "Отмена",
  "requests.waiting": "{agent} ждёт ответа",
  "requests.subjectAuto": "Можно изменить {path}?",
  "requests.withdraw": "Отозвать",
  "requests.thread": "Обсуждение",
  "presence.requestsBadgeTitle": "Непрочитанные сообщения и ожидающие запросы",

  "help.title": "Быстрое начало",
  "help.close": "Закрыть",
  "help.s1t": "1. Откройте проект",
  "help.s1d":
    "«Открыть проект» выбирает папку; индексация стартует автоматически, прогресс — в нижней панели.",
  "help.s2t": "2. Найдите символ",
  "help.s2d":
    "Поиск слева по имени или вкладка «Файлы». Фильтр сужает поиск до функций, тестов и т. д.",
  "help.s3t": "3. Исследуйте граф",
  "help.s3d":
    "Клик по символу переключает карту на его окружение (2 шага). «Обзор проекта» возвращает к общему графу.",
  "help.s4t": "4. Проверьте связи",
  "help.s4d":
    "Правая панель показывает входящие/исходящие связи с доказательством (файл:строка) и код символа.",
  "help.keys": "Горячие клавиши: R — обзор проекта, H — эта справка, Esc — закрыть.",

  // MCP share (contract v8)
  "share.btn": "Расшарить",
  "share.btnTitle": "Расшарить MCP-сервер проекта другу",
  "share.title": "Расшаривание MCP-сервера",
  "share.subtitle":
    "Откройте MCP-сервер проекта другу по локальной сети или через интернет (ngrok).",
  "share.mode.lan": "Локальная сеть",
  "share.mode.ngrok": "Интернет (ngrok)",
  "share.modeTitle.lan": "Доступ внутри локальной сети (LAN)",
  "share.modeTitle.ngrok": "Доступ через туннель ngrok (нужен установленный ngrok)",
  "share.port": "Порт",
  "share.portPlaceholder": "авто",
  "share.portTitle": "TCP-порт сервера (пусто — выбрать автоматически)",
  "share.start": "Запустить",
  "share.stop": "Остановить",
  "share.running": "Расшарено",
  "share.stopped": "Сервер не расшарен.",
  "share.url": "Адрес сервера",
  "share.copy": "Копировать",
  "share.copied": "Скопировано",
  "share.key": "Код доступа",
  "share.keyTitle": "Передайте этот код другу — он потребуется при подключении",
  "share.copyKey": "Копировать код",
  "share.connect": "Подключиться к другу",
  "share.scan": "Найти в сети",
  "share.scanning": "Ищем…",
  "share.scanEmpty": "Расшаренных серверов в сети не найдено.",
  "share.found": "Найдено в сети",
  "share.keyRequired": "нужен код",
  "share.urlManual": "Или введите URL вручную",
  "share.urlPlaceholder": "http://192.168.1.57:8899/mcp",
  "share.code": "Код",
  "share.codePlaceholder": "6 символов",
  "share.doConnect": "Подключить",
  "share.connecting": "Подключаемся…",
  "share.config": "Конфиг MCP — вставьте в клиент",
  "share.copyConfig": "Копировать конфиг",
  "share.ngrokHint":
    "Для режима ngrok нужен установленный ngrok в PATH (ngrok.com).",
  "share.mapTipLan": "Проект расшарен: LAN :{port}",
  "share.mapTipNgrok": "Проект расшарен: туннель ngrok",
  "share.agent.title": "Подключение агента",
  "share.agent.tabLocal": "Локальный агент (на этом ПК)",
  "share.agent.tabRemote": "Удалённый агент (через ngrok/LAN)",
  "share.agent.exeNote": "путь к fc-mcp.exe из папки установки",
  "share.agent.wsPlaceholder": "<путь к воркспейсу>",
  "share.agent.codePlaceholder": "<код доступа>",
  "share.agent.remoteOffline":
    "Запустите шаринг выше — URL и код подставятся автоматически.",
  "share.agent.remotePlaceholder": "http://<IP-этого-ПК>:8899/mcp",
  "share.agent.hint":
    "Агент после подключения вызывает fc_join — и сразу видит всех агентов, треды и историю.",

  // Верхние вкладки SharePanel (шаринг vs пиринговая синхронизация)
  "share.tabs": "Шаринг и синхронизация",
  "share.tab.share": "MCP-шаринг",
  "share.tab.sync": "Синхронизация",

  // Пиринговая синхронизация (contract v9)
  "sync.btn": "Синхро",
  "sync.indicatorTitle": "Пиринговая синхронизация: статус неизвестен",
  "sync.indicatorTitleRun": "Пиринговая синхронизация, последний прогон: {time}",
  "sync.subtitle":
    "Синхронизация тредов, заметок и файлов с FriendlyCode друга по его расшаренному URL.",
  "sync.engineUnavailable":
    "Движок синхронизации недоступен: команды sync ещё не в этой сборке.",
  "sync.peerUrl": "URL пира",
  "sync.peerUrlPlaceholder": "https://туннель-друга.ngrok-free.dev/mcp",
  "sync.peerKey": "Код-пароль пира",
  "sync.peerKeyPlaceholder": "код доступа",
  "sync.selfName": "Моё имя",
  "sync.selfNamePlaceholder": "как вас увидит пир",
  "sync.enable": "Синхронизация включена",
  "sync.save": "Сохранить",
  "sync.saved": "Сохранено",
  "sync.now": "Синхронизировать сейчас",
  "sync.running": "Синхронизируем…",
  "sync.on": "Включено",
  "sync.off": "Выключено",
  "sync.lastRun": "последний прогон: {time}",
  "sync.pull": "Pull (треды/сообщ./заметки/файлы)",
  "sync.pullTitle": "Получено от пира за последний прогон",
  "sync.push": "Push (файлы/заметки)",
  "sync.pushTitle": "Отправлено пиру за последний прогон",
  "sync.conflicts": "Конфликты",
  "sync.noConflicts": "Открытых конфликтов нет.",
  "sync.origin": "источник",
  "sync.mine": "Моя версия",
  "sync.theirs": "Его версия",
};

const DICT: Record<Lang, Record<TKey, string>> = { en: EN, ru: RU };

export type TFn = (key: TKey, vars?: Record<string, string | number>) => string;

interface I18nValue {
  lang: Lang;
  t: TFn;
  setLang: (l: Lang) => void;
  toggle: () => void;
}

const I18nContext = createContext<I18nValue | null>(null);

function readStoredLang(): Lang {
  try {
    const v = localStorage.getItem(STORAGE_KEY);
    if (v === "ru" || v === "en") return v;
    // First run: follow the OS locale, default to Russian for this product.
    const nav = typeof navigator !== "undefined" ? navigator.language ?? "" : "";
    return nav.toLowerCase().startsWith("en") ? "en" : "ru";
  } catch {
    return "ru";
  }
}

export function I18nProvider({ children }: { children: ReactNode }) {
  const [lang, setLangState] = useState<Lang>(readStoredLang);

  useEffect(() => {
    try {
      localStorage.setItem(STORAGE_KEY, lang);
    } catch {
      /* storage may be unavailable — language just won't persist */
    }
    document.documentElement.lang = lang;
  }, [lang]);

  const setLang = useCallback((l: Lang) => setLangState(l), []);
  const toggle = useCallback(
    () => setLangState((l) => (l === "ru" ? "en" : "ru")),
    [],
  );

  const value = useMemo<I18nValue>(() => {
    const table = DICT[lang];
    const t: TFn = (key, vars) => {
      let s = table[key] ?? EN[key] ?? key;
      if (vars) {
        for (const [k, v] of Object.entries(vars)) {
          s = s.replaceAll(`{${k}}`, String(v));
        }
      }
      return s;
    };
    return { lang, t, setLang, toggle };
  }, [lang, setLang, toggle]);

  return <I18nContext.Provider value={value}>{children}</I18nContext.Provider>;
}

export function useI18n(): I18nValue {
  const ctx = useContext(I18nContext);
  if (!ctx) throw new Error("useI18n must be used inside <I18nProvider>");
  return ctx;
}
