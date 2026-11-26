# ui-map-v3 — UI-фичи карты FriendlyCode (этап 4) — ГОТОВО

## Сделано (все 7 пунктов)
1. Тумблеры toggle-ast / toggle-autorefresh в шапке; get_settings с try/catch → дефолты (ast=false, auto=true); set_settings + reloadGraph; ast-смена → openAndScan (rescan+лента).
2. Автообновление: window.__TAURI__.event.listen("index://updated") → reloadGraph in-place (pan/zoom не сбрасывается); mock — не слушает.
3. CenterMap: wheel-zoom вокруг курсора (0.2..4, native passive:false), кнопки map-zoom-in/out/reset, pointer-пан (grab/grabbing), слайдер map-radius 0.5..2.5× (positions useMemo × radiusK), transform-группа translate/scale, координаты не мутируются.
4. Читаемость: контр-масштаб шрифтов clamp 10..14px, halo paint-order:stroke + strokeWidth=3/k inline, truncate 24 + <title>, >1.5 qualified / <0.8 short, легенда вне transform + плашка 0.92.
5. Ветвление: App считает focusFileIds (get_node_detail: file + endpoints' files через вложенные get_node_detail ≤12 + evidence.file_id); LeftPanel: file-hl подсветка, autoDirs/autoRows автораскрытие (схлопываются при смене выбора), manualDirs/manualRows не трогает; клик по file/module child раскрывает дальше; граф: 1-hop opacity 1, остальные 0.35.
6. i18n: 10 новых ключей ru+en.
7. Testids: toggle-ast, toggle-autorefresh, map-zoom-in/out/reset, map-radius, file-hl, symbol-focus (+ ?tab=files&node= deep-link для QA).

## Проверки
- npm run build: чистый (tsc strict + vite), лог _setup/ui_build.log, 38 modules, built in ~1s.
- npm test (_check.mjs): 189/190; FAIL: CONTRACT_VERSION mismatch ts=2 rs=3 — НЕ моя правка (contract.ts чужой, бэкенд-агент поднял rs до v3).
- Визуально: render_html overview + branch (Player.TakeDamage: подсветка boss/combat/health/player/test-файлов, автораскрытие src/tests, граф с приглушением). Кадры в shots.
- Preview-сервер остановлен. Не коммитил.
