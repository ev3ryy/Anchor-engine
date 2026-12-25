# План устранения архитектурного долга Anchor

Дата первичной верификации: 23 декабря 2026. Редакция плана: 25 декабря 2026.
Основа — текущее рабочее дерево, включая незакоммиченные изменения, а не только
`HEAD`. Разделы 2–13 определяют обязательный порядок реализации и приёмки.

## 1. Результат верификации

Исходный `architecture-debt.md` в целом верно определяет основной долг, но
некоторые формулировки и приоритеты нужно скорректировать.

| Пункт | Вердикт | Подтверждение или уточнение |
|---|---|---|
| 1. Два пути запуска | Подтверждён | `src/main.rs:6-9` вызывает `app::run`; старый host создаёт `winit`, renderer и editor (`crates/app/src/lib.rs:91-104,986-1035`). При этом оба пути используют generic `Runtime<P>`: дублируются прежде всего host/window/render/editor/resource lifecycle, а не два независимых simulation core. |
| 2. Rust-проект вне launcher | Подтверждён | Плагин хранит `Runtime<game::Empty>` (`crates/runtime/src/plugin.rs:304-338`). `rust.package`/`rust.bin` только десериализуются (`crates/runtime/src/workspace.rs:25-33,56-60`). Проектного модуля в `tools/launcher/graph.py` и acceptance-проекта с custom `Project` нет. |
| 3. Обход сервисных ABI | Подтверждён и шире описанного | Старый `app` прямо владеет `render::Context`, `editor::Editor` и окном. Но новый runtime тоже синхронно вызывает `asset::tools::import_model`, `ensure_cooked`, `prepare_texture` (`crates/runtime/src/plugin.rs:1040,1177,1217`). При этом `anchor.asset.tools/v1` уже объявлен (`launcher/include/anchor_asset.h:11,127-140`) и публикуется asset plugin, но runtime его не resolve. Недостаточно удалить старый `app`: существующий tools ABI нужно подключить к editor actions. |
| 4. Разрозненные фоновые пулы | Подтверждён | `launcher.jobs/v1` уже используется runtime/asset. Path-based `TextureCache` создаёт 2–8 потоков только в legacy path (`crates/render/src/texture_cache.rs:61-109`); новый render service уже получает байты от asset. Rayon остаётся в старом `app`. Отдельно есть detached thumbnail worker и watcher-потоки. Базовый тест «CPU group завершается при удержанной IO-задаче» уже существует (`tools/launcher/test.py:42-43`); нужен интеграционный тест с реальными asset/render задачами, а не дубликат unit-теста планировщика. |
| 5. Native hot reload | Подтверждён и шире описанного | У провайдеров нет `on_reload`/`migrate`, а у launcher нет host-side reload loop: модули стартуют один раз и выгружаются при завершении (`launcher/src/modules.c:196-253`). Luau reload работает только в debug и пересоздаёт instance state, а не сохраняет полное состояние VM. Detached thumbnail worker может продолжать исполнять код выгружаемой DLL. Сначала нужен host protocol и restart-only контракт; stateful migration — отдельный этап. |
| 6. Копии и аллокации | Кодовые пути подтверждены, числа — только для старого fixture | Полная scene model и строковые копии строятся в editor-кадре (`crates/runtime/src/plugin.rs:1287-1312`). `ScratchStrings::clear` очищает `Vec<Box<[u8]>>`, то есть освобождает сами буферы (`crates/runtime/src/plugin.rs:340-365`). Числа 31 180 → 615 и GPU 9–10 ms найдены в `target/phase8`, но относятся к старому fixture и не доказывают профиль нового launcher. |
| 7. Нет launcher benchmark | Подтверждён | `tools/baseline/template/src/main.rs:101-109` запускает `anchor::app::run`. `physics_cpp.py` — parity/replay-тест, а не microbenchmark. `benchmark.md` удалён из текущего дерева, `Docs/phase8.md` отсутствует; актуальная историческая точка — `Docs/baseline.md`. CI/regression gates не найдены. |
| 8. Netcode отсутствует | Подтверждён, вне объёма миграции | Крейтов `game-shared`, `engine-net`, `game-server`, `game-client` нет. Их не начинать до стабилизации project-runtime и launcher entry-point. |
| 9. C++/Jolt | Подтверждён и является не только «мелким» долгом | Линейные `body_sensor`/`entity_of_body` находятся на contact/query-путях (`launcher/plugins/physics/physics_cpp.cpp:1069-1123`). Есть дополнительные проблемы масштабирования и контракта capacity, перечисленные в этапе 5. |

Дополнительные проблемы, которые исходный документ не выделял:

1. **Неполный replay hash.** `state_hash` покрывает transforms, счётчики тел,
   character poses и contacts, но не произвольные project components,
   `Resources`, состояние bridge и Lua instance state
   (`crates/runtime/src/plugin.rs:657-699`). Кроме того, текущий smoke не
   различает frame-boundary parity и fixed-tick детерминизм. Текущий hash
   недостаточен для приёмки настоящего проекта.
2. **Silent physics fallback.** Если launcher не передал backend,
   `Runtime::new_with_physics` молча создаёт in-process Rust physics
   (`crates/runtime/src/lib.rs:94-116`). Ошибка графа не должна менять
   выбранный провайдер без диагностики.
3. **Rust ABI нельзя подменить C ABI.** `game::Project` использует `Sized`,
   Rust references, `Registry`, `TickContext`, `Resources` и `dyn GameApi`
   (`crates/game/src/project.rs:46-113`). Передача `dyn Project` или этих
   типов через DLL не будет стабильным C11 ABI.
4. **Lifetime component registry.** Реестр хранит `&'static ComponentSchema`
   и factory `fn() -> Box<dyn ErasedColumn>`
   (`crates/scene/src/component/registry.rs:131-140,275-295`). Отдельная
   project DLL оставила бы в реестре указатели на выгружаемый код и данные.
5. **Panic-barrier неоднороден.** Entry callbacks обёрнуты в `catch_unwind`,
   но exported scene callbacks — нет. Пользовательский `Project` увеличивает
   риск unwind через `extern "C"`; все внешние callbacks должны следовать
   одному правилу.
6. **Заимствованные ABI-строки получают неограниченное время жизни.**
   `LauncherString::as_bytes` возвращает `&'static [u8]`
   (`crates/runtime/src/plugin.rs:66-77`). При расширении ABI такие сигнатуры
   нужно заменить на время жизни, ограниченное вызовом/фазой.
7. **Clang-free fallback отсутствует.** Профили `*-rust` существуют, но C11
   launcher и window plugin всё равно собираются Clang. Их acceptance также
   не входит в обычную матрицу `build.py`.

### Фактически выполненные проверки

- `cargo check --workspace` — успешно; есть два существующих `dead_code`
  предупреждения в `crates/render/src/gpu.rs`.
- `cargo test --workspace` — все workspace-тесты прошли, включая shader,
  asset, editor и scaffold compile tests; повторено 25 декабря 2026. Кроме двух
  предупреждений в `render`, test configuration сообщает об unused helper в
  `crates/game/src/tests.rs`.
- `python tools/launcher/build.py --test --headless --game --editor` —
  dynamic/static ABI, headless, game и editor acceptance прошли; replay
  Rust adapter, Rust plugin и C++ plugin дал одинаковый hash. Повторено
  25 декабря 2026: общий hash `24b55378cb0146a1`.
- `python tools/launcher/build.py --release --headless --game --editor` —
  статические release-профили headless/game/editor собрались и прошли
  acceptance.
- Статические `headless-rust`, `game-rust`, `editor-rust` собрались, но запуск
  существующих acceptance scripts с этими launcher завершился ошибкой:
  scripts всё равно генерируют manifest с `physics_cpp`. Это подтверждённый
  пробел test harness; работоспособность fallback нельзя считать проверенной.
- Производительность нового launcher-пути не измерялась: существующие
  acceptance-тесты выполняют слишком мало кадров и не выдают нужные метрики.

## 1.1. Заметки: отличия старого движка и плагинного launcher-пути

Ниже зафиксировано сравнение старого in-process пути (`cargo build`/`cargo run`:
`crates/app` + прямые `render::Context`/`editor::Editor`) с плагинным путём
(`tools/launcher/build.py`: `crates/runtime/src/plugin.rs` + плагины `editor`,
`render`, `asset`, `physics`, `window`/`winit`). Здесь собраны конкретные
функциональные и поведенческие расхождения. Их распределение по этапам и тестам
обязательно приведено в §12; до удаления `app` каждый пункт нужно закрыть либо
явно принять как документированное исключение.

### Редактор

В репозитории два независимых редакторских UI, и пути запуска используют
разные:

- старый путь: `src/main.rs:8` → `app::run` → `Editor` (`crates/app/src/lib.rs:500`,
  `crates/editor/src/lib.rs:334`) с полноценным `Panels` из
  `crates/editor/src/panels.rs`; редактор мутирует `&mut scene::Scene` напрямую;
- launcher: `editor.dll` → `EditorSession` (`crates/editor/src/session.rs:221`,
  вызов из `crates/editor/src/plugin.rs:791,893`) с `ModelPanels`
  (`crates/editor/src/session.rs:862,1194-1257`), который работает с
  `SceneModel`/`EditCommand` через `anchor.editor/v1`.

`ModelPanels` — сокращённый порт старого `panels.rs`; в нём отсутствуют:

- gizmo (старый: `panels.rs:213-234` и `gizmo.rs`, в launcher viewport только
  текстура, debug-линии и pick: `session.rs:1626-1658`);
- wireframe коллайдеров (`panels.rs:190-196` против только
  `collider_wire::paint_lines` в `session.rs:1635-1636`);
- редактирование материала в инспекторе: старый `edit_material` и
  `material_body` (`panels.rs:1012-1047,1663-1831,1838-1906`) дают цвет,
  metallic/roughness/alpha/sampler, карты albedo/normal/ORM, `Open...`,
  `New...`, `Make Unique`, drag-and-drop, `MaterialEdited` и undo через
  `RestoreMaterials`; launcher в `session.rs:1568-1613` показывает только
  выпадающий список `Checker` + материалы. Редактирование материала в launcher
  осталось только в preview вкладки Assets (`browser/preview.rs:231-289`);
- специализированные редакторы компонентов: камера (градусы, `Game Camera`),
  свет (тип, конусы, color picker), environment (цвета, skybox picker/clear,
  `AssignSkybox`), rigid body (`Auto mass`), collider (форма/размеры),
  mesh-превью и `AssignMesh` (`panels.rs:986-1114,1296-1469,2089-2438`);
  в launcher почти всё заменено generic-полями (`session.rs:1552-1624,2000-2115`),
  optional-поля со значением `None` не редактируются, enum-варианты
  захардкожены только для четырёх пар (`session.rs:1749-1760`), а
  `Add Component` ограничен девятью встроенными компонентами
  (`session.rs:1429-1442`) вместо динамического списка зарегистрированных
  schema-компонентов;
- иерархия/вьюпорт: нет collapse/expand, shift-диапазона, `Delete`/`Ctrl+D`,
  контекстного меню, drag-and-drop ассетов на строку и viewport (spawn mesh),
  виртуализированных строк (`panels.rs:338-493,236-253`); набор кнопок другой
  (`Create/Child/Delete` против `Create/Child/Delete/Duplicate`);
- `SetGameCamera` не генерируется UI, а в `editor/src/plugin.rs:747`
  отбрасывается (`EditorAction::SetGameCamera(_) => continue`);
  `AssignMesh` в `editor/src/plugin.rs:678-689` кодируется как `ACTION_STATUS`,
  а runtime plugin его вообще не обрабатывает (в старом `app` есть
  `assign_mesh`, `crates/app/src/session.rs:325-357`);
- потеряны горячие клавиши `P`/`Esc` (старый `app/lib.rs:584-592`; в
  `session.rs:505-507` только комментарий), кнопка `Clear` в консоли
  (`panels.rs:122-139`), истечение статусных сообщений (`app/lib.rs:23-53`),
  часть Stats (fps/ms/speed/window), ограничение прокрутки камеры курсором над
  viewport (`app/lib.rs:926-936` против `session.rs:639,555-570`),
  `handle_platform_output` (копирование текста в буфер, `lib.rs:539-540`;
  `EditorSession` игнорирует `output.platform_output`), реальный список
  поддерживаемого MSAA (`session.rs:855` передаёт `all_samples()` вместо
  `msaa_supported`);
- undo/redo в launcher построен на runtime-токенах снимков сцены
  (`EditorSession` + `EditState`), не включает изменения материалов и
  не очищается при открытии новой сцены/проекта; старые токены после
  `reset_world` становятся `UnknownSnapshot`.

### Asset, cooking и индекс

- Старый `open_scene_at` перед чтением сцены вызывает
  `asset::tools::cook_scene_skyboxes` и после чтения `recook_textures`
  (`crates/app/src/session.rs:82-130,255-274`), а материалы/карты грузит через
  `ensure_cooked`/`render::Context::request_texture` (`crates/app/src/materials.rs`,
  `crates/app/src/lib.rs:395-441`). Новый `Runtime::open_scene_at`
  (`crates/runtime/src/lib.rs:258-305`) ничего не готовит: `scene_io::skybox_assets`
  (`crates/runtime/src/scene_io.rs:264-290`) и разрешение карт материала
  (`crates/runtime/src/client.rs:606-670`) используют только
  `asset::runtime::locate_cooked_texture`, которая возвращает ошибку для
  неcooked-текстуры (`crates/asset/src/store.rs:438-465`), а asset service
  отдаёт/валидирует уже cooked KTX2 (`crates/asset/src/store.rs:388-420,513-660`).
  Итог: свежая сцена с сырыми `.hdr/.exr` skybox или неcooked-картами
  открывается/рендерится в старом пути и падает в fallback/ошибку в launcher.
- `AssetStore::mount` индексирует каталог один раз (`crates/asset/src/store.rs:131-205,513-660`),
  а `Runtime` монтирует scene/assets-корни только при открытии сцены и не
  перемонтирует уже смонтированный путь (`crates/runtime/src/lib.rs:309-328`).
  Файлы, созданные после mount (импорт, `prepare_texture`, переcooking,
  material map `Open...`/`Clear`), в индекс asset service не попадают. Старый
  путь читает файлы напрямую по путям и вызывает `asset::tools` на месте.
- Следствия в editor actions: `ACTION_REFRESH_ASSETS` в runtime plugin —
  no-op (`crates/runtime/src/plugin.rs:1272`); `ACTION_RECOOK_TEXTURE` только
  делает `ensure_cooked` (`1173-1183`); `ACTION_IMPORT_FILES` копирует/готовит
  файлы без refresh браузера и remount (`1185-1222`); rename/delete в launcher
  выполняются прямо в `EditorSession::browser_requests_to_actions`
  (`crates/editor/src/session.rs:1147-1192`), тогда как старый
  `apply_browser_requests` дополнительно инвалидирует редактор и таблицы.
- `tools_scan_changes`/`anchor.asset.tools/v1` runtime пока не resolve
  (см. §1, п. 3), поэтому кэш поколений и готовность новых файлов в launcher
  расходятся со старым путём.

### Render

- Оба пути используют один `render::Context::draw`, но старый путь сам владеет
  `TextureCache`/`request_texture`/`reload_texture` и path-based загрузкой
  (`crates/app/src/materials.rs`, `crates/app/src/meshes.rs`), а новый
  `RenderService` принимает только готовые байты через `submit_resources`
  (`crates/render/src/service.rs:280-330`) и зависит от asset service.
- При смене сцены старый `App::open_scene_at` освобождает ненужные
  материалы/mesh/GPU-слоты и skybox (`crates/app/src/session.rs:170-200`,
  `crates/app/src/lib.rs:386-441`). Новый `ClientState::begin_scene`
  (`crates/runtime/src/client.rs:97-140`) очищает только Rust-таблицы, но не
  отправляет `removals` в `RenderService` и не сбрасывает старые leases;
  `RenderBackend` держит textures/meshes/materials до `close`
  (`crates/render/src/service.rs:215-225,345-370`). Повторное открытие сцен
  накапливает старые GPU-ресурсы/leases.
- Ошибки material/texture upload в новом пути в основном логируются в
  `eprintln!` (`render/src/service.rs`) и увеличивают `asset_failed`, но не
  попадают в статус редактора; старый `app` показывает их через `file_status`.
- `RenderService::get_caps` отдаёт реальную маску MSAA
  (`crates/render/src/service.rs:670+`), но `EditorSession` её не запрашивает
  и передаёт в `show_window` `all_samples()` (`session.rs:855`); старый `app`
  передаёт `render.supported_msaa()` (`crates/app/src/lib.rs:299-303`).
- UI в старом пути напрямую тесселлируется `Editor` и рисуется через
  `egui_ash_renderer`; в launcher `UiPacketData` (`crates/editor/src/ui_packet.rs`)
  сериализует primitive/deltas в `AnchorRenderUiPacket`, а `UiOverlay`
  (`crates/render/src/ui.rs`) восстанавливает mesh'ы. Это отдельный код
  конвертации; `platform_output` и часть texture/primitive случаев теряются.

### Окно, ввод и цикл кадров

- Старый путь создаёт окно через `window::create` с `.with_maximized(true)`
  (`crates/window/src/lib.rs:9-13`). Launcher editor использует winit-плагин
  (`crates/window/src/plugin.rs:429-431`, окно 1280×720 без maximize), а
  launcher game — C Win32-плагин (`launcher/plugins/window/window.c`, тоже
  1280×720); профили выбирают разные window-провайдеры
  (`tools/launcher/graph.py:131-148`, `WINDOW_C`/`WINDOW_WINIT`).
- Старый `App` обновляет `Input.cursor`/`cursor_inside` по
  `CursorMoved`/`CursorEntered`/`CursorLeft` (`crates/app/src/lib.rs:914-925`),
  гейтит mouse delta условием `focused && cursor_inside` (`950-963`) и
  добавляет scroll только когда курсор в viewport редактора (`926-936`).
  В launcher `ingest_batch` (`crates/runtime/src/input.rs:36-88`) игнорирует
  `KIND_POINTER_MOVE` (13), `KIND_TEXT`, `KIND_IME_PREEDIT`, `KIND_DROP_PATH`
  и не обновляет `cursor`/`cursor_inside`; mouse delta добавляется без проверки
  фокуса/позиции. Lua-документация cursor не обещает, но `Project::update`
  получает `&input::Input` и видит другое состояние.
- C-плагин окна не присылает text/IME/drop (только raw input клавиш/мыши);
  winit-плагин их присылает, но runtime их для игры не использует. EditorSession
  дополнительно переводит только ограниченный набор клавиш
  (`crates/editor/src/session.rs:356-441`).
- Старый `App` работает по требованию: `ControlFlow::Wait` и redraw только при
  `editor.wants_repaint()`, нажатых клавишах, `looking`, streaming, активном
  Play и т.п. (`crates/app/src/lib.rs:850-876,965-975`). Runtime plugin всегда
  возвращает `FRAME_NEXT` (`crates/runtime/src/plugin.rs:2058-2066`), winit
  плагин ставит `ControlFlow::Poll` и запрашивает redraw на каждое событие
  (`crates/window/src/plugin.rs:459,588-651`), C-плагин крутит таймаут 16 мс
  (`window.c:445-455`). `FRAME_WAIT`/`wake_ns` runtime не использует; launcher
  постоянно крутит кадры и иначе потребляет CPU/батарею и даёт другую
  латентность ввода. В `--deterministic` дополнительно жёстко задаётся
  `dt_ns = TICK_INTERVAL_NS / 16` (`plugin.rs:1912-1918`).
- В game mode старый `App` и новый `Runtime::game_input`
  (`crates/runtime/src/client.rs:294-330`) оба снимают/возвращают курсор по
  `Esc`/клику, но события фокуса/клика приходят из разных backend'ов и с разной
  полнотой; это нужно покрыть отдельным acceptance.

### Физика

- Старый путь всегда использует in-process Rust `oxijolt`
  (`Runtime::new` → `physics::Physics::new`, `crates/physics/src/lib.rs:431-450`).
  Launcher по умолчанию использует C++/Jolt провайдер `physics_cpp`
  (`tools/launcher/graph.py:150-155` `_with_cpp_physics`), а `*-rust` профили
  не являются штатными и acceptance-скрипты всё равно генерируют manifest с
  `physics_cpp` (см. §1, §8.1). То есть `cargo build` и штатный launcher
  проверяют разные backend'ы.
- Кроме перечисленных в §8.1 проблем C++ провайдера, важны семантические
  расхождения: C++ игнорирует `AnchorPhysicsCapacity` и hardcode-лимиты Jolt
  (`physics_cpp.cpp:370-371,418-422`), тогда как Rust использует capacity как
  подсказки; при отсутствии сервиса `Runtime::new_with_physics` молча создаёт
  Rust backend (`crates/runtime/src/lib.rs:94-116`). Для паритета нужны
  одинаковые replay/contact/query тесты на обоих провайдерах, а не только
  производительные правки.

### Runtime, actions, workspace и scripting

- `perform_editor_action` (`crates/runtime/src/plugin.rs:956-1275`) повторяет
  старый `App::apply_actions` (`crates/app/src/lib.rs:220-297`), но не все
  действия эквивалентны:
  - `SetGameCamera` и `AssignMesh` фактически потеряны (см. раздел редактора);
  - `OpenScene`/`OpenProject`: старый `open_scene_at` очищает selection и
    history редактора и пишет статус/тайминг (`crates/app/src/session.rs:82-130`);
    launcher `EditorSession` не очищает undo/redo при смене сцены, а
    `EditState::reset_world` делает старые токены недействительными;
  - `Save As`: `ACTION_SAVE_SCENE_AS` обновляет только `runtime.scene_path`
    (`plugin.rs:995-1004`); `EditorSession` config и `browser::Roots.scene`
    остаются со старым путём, тогда как старый `save_scene_to` обновляет
    `core.scene_path` (`app/src/session.rs:15-38`) и `project_roots`;
  - Game settings: старый `App::persist_project_game_settings` пишет Game-панель
    обратно в `project.ron` (`crates/app/src/session.rs:655-680`); launcher
    `EditorSession::save_settings` сохраняет только `editor.ron`/`engine.ron`
    (`crates/editor/src/session.rs:297-305`), а `Runtime::open_project_file`
    применяет `project.game` после `engine.ron` (`crates/runtime/src/lib.rs:389-410`),
    поэтому изменения Game-панели могут быть перезаписаны/неверно показаны;
  - `RefreshAssets`/`RecookTexture`/`ImportFiles` не инвалидируют asset service
    и браузер (см. раздел Asset); старый `app` вызывает `forget_asset`/`refresh_assets`;
  - console/status: старый `App` очищает console при входе в Play и даёт
    истечение статуса; launcher хранит `scratch.status` и `console_history` в
    runtime plugin (`plugin.rs:1390-1410`) без такого поведения;
  - старый `App` имеет env-driven `baseline::Recorder` (`crates/app/src/baseline.rs`)
    и профильные `profile::span!`; в launcher есть только `--state-hash`,
    `--asset-report`, `--render-report` (см. §1, §3).
- `EditorSession::refresh_materials` получает только `runtime.material_paths`
  (материалы, упомянутые в сцене/добавленные действиями), а старый инспектор
  перечисляет `catalog.materials` браузера (все материалы проекта); новые
  материалы, ещё не привязанные к сцене, в launcher-инспекторе не видны.

### Сборка, фичи и тесты

- Корневой `cargo build` включает default feature `tracy` (`Cargo.toml:27-28`)
  и глобальный `ProfiledAllocator` (`src/main.rs:1-4`); launcher-плагины
  собираются без `tracy` (`build.py` вызывает `cargo build -p ...` и
  `anchor-plugins` без этой фичи), а C-ядро компилируется с `-DPROF_ENABLED=1`.
  Поэтому профиль/аллокации двух путей несравнимы без выравнивания features
  (требования исправлены в §3.2).
- `tools/launcher/editor.py:41-46` пересобирает Rust-модули только если файлов
  нет; запуск `editor.py` отдельно от `build.py --editor` может подхватить
  устаревшие DLL. Нужен freshness check или всегда собирать перед запуском.
- `tools/launcher/editor.py:142-151` проверяет лишь 3 headless и 4 windowed
  кадра с `--deterministic --state-hash --render-report`; нет тестов на
  UI-паритет, actions, undo/redo, редактирование материалов/компонентов,
  gizmo, cooking, asset invalidation, смену сцены и ввод. Пока эти сценарии
  не покрыты, удаление `app`/`panels.rs` потеряет функциональность.

**Вывод для плана:** этап 2 переносит оставшуюся функциональность `panels.rs`
и старых asset/runtime-действий в `EditorSession`/`ModelPanels` + versioned ABI
либо делает UI общим слоем над моделью сцены. До удаления `app` на этапе 3
обязательны auto-cook/инвалидация asset service, resource release при смене
сцены, паритет ввода/цикла кадров, `AssignMesh`/`SetGameCamera`, сохранение game
settings и parity acceptance для editor/game/headless на обоих providers.

## 2. Целевая архитектура и обязательные решения

### 2.1. Один launcher, один project-linked runtime

Не вводить `anchor.project/v1` как перенос Rust trait object через C ABI.
Проектный Rust-код компилируется **вместе с `Runtime<P>` в один project-linked
runtime-модуль**:

```text
launcher.exe (C11)
  runtime.dll                 — game::Empty для content-only проекта
  или <project-artifact>.dll  — Runtime<MyProject> + MyProject + scene/game/script
  physics.dll | physics_cpp.dll
  asset.dll (+ asset tools в editor-профиле)
  render.dll
  editor.dll
  window.dll / winit backend
```

Это сохраняет существующий `impl game::Project`, typed components,
`Project::tick`, `bridge` и `TickContext` без нестабильного Rust ABI. Реестр,
schema, column vtables и код проекта живут и выгружаются вместе с runtime.
Launcher и сервисные ABI остаются универсальными; engine не называет конкретный
игровой проект.

Ограничения решения:

- один manifest выбирает ровно один runtime: Empty или project-linked;
- заданный `rust.package` никогда не означает молчаливый возврат к Empty;
- native reload dynamic project-linked runtime означает остановку сессии и
  пересоздание модуля, а не перенос живого Rust-состояния;
- static build не выгружает код: restart там означает только пересоздание состояния;
- dynamic и static используют один и тот же `P`, одинаковые project features и
  один граф зависимостей; различаются способ связывания и оптимизация профиля;
- проект зависит от одного `anchor` SDK из того же engine checkout, поэтому
  runtime и проект не собираются с разными версиями `scene`/`game`.

### 2.2. Границы владения

- `runtime` владеет ECS, проектом, Lua, playback, fixed tick и ресурсными
  очередями верхнего уровня.
- `physics::Physics` остаётся Rust-фасадом проекта и runtime. Launcher-путь
  получает scoped `anchor.physics/v1`; in-process backend создаётся только
  явно в unit-тестах или специальном test profile.
- `asset` владеет файлами, cooking, mmap, индексом, поколениями и lease. Editor
  не выполняет asset rename/delete/import в обход этой границы. `render` не
  запускает собственный файловый loader и получает готовые байты/поколения.
- `render` владеет Vulkan и GPU upload. `editor` владеет egui и историей UI,
  но не обращается к ECS в обход scene transactions.
- `launcher.jobs/v1` — единственный владелец пулов plugin-работы. Кадровый
  CPU-пул и фоновый IO/decode-пул разделены, но имеют общий учитываемый бюджет
  и жизненный цикл.
- `anchor` — project SDK, а не публичный доступ к `app`, `winit`,
  `render::Context` или `editor::Editor`.

### 2.3. Виды эквивалентности

Слово «паритет» не используется без указания вида проверки.

| Проверка | Вход | Что сравнивается |
|---|---|---|
| Host parity | Один provider, scene, seed и **идентичный frame trace** с теми же `dt_ns` и input events | Observable frame hash, reports и editor actions на старом и launcher-путях |
| Fixed-tick replay | Один provider, seed и tick-stamped input | Per-tick hash на границе каждого tick при разном frame batching |
| Provider repeatability | Повтор одного provider с тем же replay | Одинаковый hash и одинаковые semantic reports |
| Cross-provider semantics | Rust и C++ provider на одном сценарии | Entities, queries, contacts, counts и заданные допуски; bit-for-bit hash не требуется |
| Functional editor parity | Одинаковые пользовательские действия | Scene/material documents, undo/redo, selection, settings, asset index и resource counts |

`Project::update`, Lua и interpolated write-back выполняются на frame phase, поэтому
равенство полного frame hash при разном frame batching **не требуется**. Для
fixed-tick replay проект переносит gameplay effects в `Project::tick`; события из
frame phase ставятся в очередь с номером tick. Presentation-only состояние и
interpolation не входят в per-tick hash.

Старый `app` сравнивается с launcher через host parity на Rust provider в
headless/game runtime-сценариях. Editor UI сравнивается функционально отдельной
матрицей, а не по предположению об одинаковой стоимости двух разных UI.

### 2.4. Replay-контракт

До изменения runtime добавляется общий replay driver и versioned replay file.
Он используется старым host, dynamic/static launcher и обоими physics providers.

Файл содержит:

- `format_version`, scene/project content revision и seed;
- последовательность frames с точным `dt_ns`;
- input events с frame index, порядком внутри кадра и полными payload;
- tick-stamped gameplay events, если они подаются напрямую проекту;
- scheduled asset/job completions с frame index и deterministic payload/status;
- условие остановки: exact frame или exact tick;
- ожидаемый режим: host, fixed-tick или provider semantics.

Правила исполнения:

- replay подаёт время и ввод в одну точку перед `Runtime::simulate_frame`;
- wall clock, `Instant::now()` и события ОС не подмешиваются;
- hot reload и внешние изменения контента отключены; asset/job completions либо
  записываются и вводятся на заданных frame indices, либо сценарий явно объявляется
  недетерминированным pressure/performance test, а не replay;
- fixed-tick suite не получает скрытый вход от per-frame Lua/`Project::update`:
  gameplay events заранее представлены как tick-stamped records;
- остановка на exact tick не допускает лишнего tick в последнем multi-tick frame;
- frame trace сохраняет последовательность даже для zero-tick frames;
- backlog drop допускается только в отдельном сценарии и записывается в report;
- текущий `--deterministic` остаётся smoke-режимом с фиксированным `dt_ns`, но не
  заменяет replay driver;
- hash снимается в заданной точке: после fixed tick до interpolated write-back
  либо на frame boundary после `post_physics`.

### 2.5. Hash и покрытие состояния

Вместо одного неформального `state_hash` вводятся два diagnostics-результата:

- `TickStateHash` — на границе fixed tick: tick, entities, simulation transforms,
  components, deterministic project state, exported physics state и queued
  deterministic commands;
- `FrameStateHash` — на frame boundary: scene, components, transforms, physics
  report, project/frame state и поддерживаемое Lua instance state.

Каждый результат — структура, а не одна строка с числом:

```text
HashReport {
    format_version,
    kind,
    frame,
    tick,
    value,
    coverage,
    incomplete_reasons,
}
```

Каноническое кодирование фиксирует:

- hash algorithm и `format_version`;
- сортировку entities по packed handle, components по stable `ComponentKey`,
  fields по schema name; runtime `ComponentId` и `TypeId` в hash не попадают;
- component schema versions и теги всех `FieldValue` variants;
- float bits, включая различие `-0.0`, строки как UTF-8 bytes и длины контейнеров;
- stable ordering contacts, poses и project-supplied records;
- body/character poses, velocities, previous poses, physics tick, contacts и
  доступные deterministic queued commands. Недоступное через facade состояние,
  необходимое заявленной проверке, отмечается incomplete, а не выбрасывается молча.

Project hook возвращает canonical bytes для детерминированных `Resources`, bridge
и другого project state. Для custom `Project` acceptance отсутствие обязательного
hook означает `incomplete coverage` и failed acceptance. Empty project может
объявить project state неприменимым.

Lua diagnostics либо канонически покрывает поддерживаемые instance values с
сортировкой ключей и обработкой cycles, либо помечает неподдерживаемые значения
как incomplete. Acceptance fixture использует только покрытые значения и отдельно
проверяет, что изменение Lua `self` меняет `FrameStateHash`. Нельзя называть hash
полным, если Lua/project/physics часть пропущена молча.

`TickStateHash` не претендует на сериализацию скрытого solver state. Полный
versioned snapshot для продолжения mid-play reload — отдельный контракт этапа 7;
наличие hash не доказывает возможность восстановления состояния.

Hash вычисляется только по запросу diagnostics/acceptance. Реализация живёт в
общем runtime diagnostics, а не в private plugin helper, чтобы оба host пути
использовали один код.

## 3. Этап 0 — replay, наблюдаемость и эталон (P0)

### 3.1. Replay и diagnostics до миграции

1. Реализовать формат и driver из §2.4, общий для старого host и launcher.
2. Вынести hash из `runtime/src/plugin.rs` в общий diagnostics-модуль и добавить
   `HashReport`, canonical encoding и coverage из §2.5.
3. Добавить негативные тесты: изменение custom component, project resource,
   physics velocity и Lua `self` меняет соответствующий hash; неподдерживаемое
   состояние даёт incomplete, а не стабильный ложный hash.
4. Добавить три разных acceptance suite: host parity, fixed-tick batching и
   provider repeatability. Не объединять их в одно требование.
5. Зафиксировать текущие smoke hash только как regression fixture, не как
   доказательство полного покрытия.

### 3.2. Benchmark и метрики

1. Добавить `tools/launcher/benchmark.py` и versioned JSON report. Сохранять
   git/core revisions, dirty flag, ОС, compiler versions, GPU/driver, profile,
   provider, scene, project artifact hash, features, dynamic/static, replay id,
   параметры запуска и число прогревов.
2. Добавить structured metrics в runtime/render без per-frame stdout:
   `frame_ms`, `wait_ms`, `cpu_ms`, `gpu_ms`, ticks/frame, simulation phases,
   jobs wait, queue full/fallback, draw/resource counters. Определить точки
   начала/конца каждой метрики и монотонные часы; `cpu_ms` не получать из
   неявного смешивания wait и work.
3. Внешним harness измерять process spawn → entry initialized, до первого
   submitted frame и до первого presented frame там, где presentation существует.
   Отдельно сохранять RSS после прогрева, peak RSS, wall time и размер полного
   distribution closure. Для DLL-профиля учитывать launcher и все обязательные
   модули.
4. Определить allocation events и bytes по каждому Rust plugin в profiling
   build. Имя plugin, allocator scope и process-wide total выводить раздельно.
   Не выдавать счётчики одного allocator за процессный результат. Сравнивать
   пути с одинаковыми Tracy/profiling features.
5. Воспроизвести light/heavy сцены на старом пути и launcher с Rust physics,
   используя одинаковый replay для 0/1/N тиков на кадр, serial/jobs prep, с
   фоновыми assets и без них.
6. Headless/game сравнивать непосредственно. Editor разложить минимум на runtime,
   scene model/UI conversion и presentation. Старый `Editor` и `ModelPanels` не
   считать одинаковой функциональной сценой до завершения этапа 2.
7. Для on-demand старого host и polling launcher отдельно измерять throughput на
   заданном числе кадров, idle CPU/wakeups и input-to-frame latency. Не сравнивать
   только `frame_ms` при разном scheduling.
8. Сохранять все повторы, p50/p95/p99 и оценку вариативности. Старый baseline
   остаётся историческим эталоном; его бюджеты на launcher не переносятся.

**Выход:** версионированные replay/hash контракты, воспроизводимый отчёт старого
и нового путей и задокументированная погрешность. Численные regression budgets
пока не фиксируются.

## 4. Этап 1 — project-linked runtime (P0)

### 4.1. Обобщение plugin host и failure contract

1. Обобщить `PluginState`, `Headless`, scene/editor helpers и diagnostics над
   `P: game::Project`; убрать сигнатуры `Runtime<game::Empty>` из generic glue.
2. Вынести reusable export glue в `runtime` и предоставить через `anchor` macro
   для конкретного проекта.
3. Оставить существующий Empty runtime только для content-only проектов и базовых
   acceptance-тестов. Наличие `rust.package` требует project artifact либо явную
   ошибку.
4. Обернуть каждый exported callback, включая scene ABI и plugin lifecycle, в
   единый panic/status boundary. Panic не пересекает C ABI.
5. После panic сессия становится poisoned: новые project callbacks не вызываются,
   host получает ошибку, stop/drain/unload выполняются по безопасному пути.
   Проверяется не только возвращённый status, но и отсутствие последующих calls,
   leaks и завершения процесса unwind.
6. Rust plugin profiles, где требуется `catch_unwind`, собираются с
   `panic=unwind`. Конфигурация, делающая barrier неработоспособным, отклоняется
   build check.
7. Partial init/start очищается владельцем состояния в обратном порядке. Ошибка
   после `open_editor_service`/render open не оставляет активный provider.
8. Разделить constructors на явные варианты resolved service, in-process test
   backend и разрешённый `none`. Launcher без обязательной physics role получает
   ошибку запуска, не fallback.

### 4.2. Точный дескриптор проекта и crate layout

1. Пустой `rust.package` означает content-only проект. Непустой — имя Cargo
   package project-linked runtime; корень package всегда каталог `project.ron`.
2. Сборка читает Cargo metadata и проверяет, что package name совпадает с
   `rust.package`, а library target ровно один. Не выводить путь из имени пакета.
3. Project crate содержит `src/lib.rs` с project type и export macro и объявляет:

   ```toml
   [lib]
   crate-type = ["rlib", "cdylib"]
   ```

   `rlib` нужен static aggregator, `cdylib` — dynamic dev.
4. Descriptor schema v2 удаляет `rust.bin`; scaffold сразу создаёт v2 library.
   Schema v1 продолжает читаться на переходном этапе, а заданный `rust.bin`
   выдаёт диагностику об устаревшем поле. Один parser не читает v2 молча как v1.
5. Export macro публикует канонический `plugin_get_desc_runtime`. Встроенный
   Empty export находится за отдельным feature и не включается в project build.
   Граф проверяет ровно один runtime descriptor и отсутствие duplicate symbols.
6. Dynamic manifest использует логическое module name `runtime`, а filename
   получает из Cargo target metadata/copy step. Не строить имя файла ручной
   заменой `-`/`_` и не предполагать `<project>_runtime.dll`.

### 4.3. Dynamic/static graph, features и freshness

1. `tools/launcher/graph.py` выбирает Empty или project-linked runtime из
   descriptor; другие modules/roles не меняют своих границ.
2. Для static release генерируется profile-specific aggregator в `target/launcher`
   с собственным workspace и path dependency на проект. Проект не добавляется в
   engine workspace. Cargo вызывается через aggregator `--manifest-path`.
3. Dynamic и static builds получают одинаковый project source, `P` и feature set
   выбранного профиля. Headless не тащит render/editor; game/editor получают
   только необходимые features. Tracy/profiling фиксируется в report.
4. Static aggregator содержит ровно один внешний project package и не содержит
   Empty runtime. Generic `anchor-plugins` продолжает собираться без проекта.
5. Каждый dev launch через штатный runner вызывает Cargo freshness check и
   обновляет изменившиеся DLL; простая проверка «файл существует» запрещена.
   Ручной `--no-build` допускается только как явный expert-режим и попадает в
   diagnostics.
6. Acceptance копирует modules по manifest и проверяет descriptor ABI, artifact
   identity и отсутствие второго runtime. Release boundary tests дополнительно
   проверяют exported symbols и закрытый distribution closure.
7. Build report сохраняет package/artifact paths, features, profile и content
   fingerprint, чтобы benchmark не сравнивал устаревшие DLL с новым launcher.
8. Component registry принадлежит коду linked runtime. Dynamic unload выполняется
   только после уничтожения scene/columns. Static restart при неизменном `P` либо
   создаёт runtime-owned registry, либо повторно использует process registry после
   уничтожения всех scene; обязательный сброс глобального `OnceLock` без отдельного
   рефакторинга не обещается.

### 4.4. Acceptance-проект

Добавить отдельный fixture с:

- custom component, сериализацией `.ron`/cooked scene и schema-driven editor
  inspection/add/edit;
- нетривиальными `register_components`, `init`, `update`, `tick`,
  `post_physics`, `play`/`stop`, `bridge` и `debug_draw`;
- детерминированным project resource и Luau-вызовом через bridge;
- Lua `self`, покрытым diagnostics;
- project hash hook;
- replay input, который меняет custom component и project state на fixed tick;
- frame-only наблюдаемым состоянием, позволяющим отличить host parity от
  fixed-tick replay.

Проверки:

1. dynamic project-linked runtime: headless replay, `--game`, editor scene;
2. static project-linked runtime: те же сценарии и закрытый symbol boundary;
3. обе конфигурации проходят Rust и C++ provider matrix;
4. старый путь и launcher с Rust provider дают одинаковый `FrameStateHash` на
   идентичном frame trace;
5. разное frame batching даёт одинаковую последовательность `TickStateHash` без
   требования равенства frame-only состояния;
6. повтор одного provider даёт одинаковый hash и semantic report;
7. hash меняется при изменении custom component, project resource и Lua `self`;
8. `Project::tick` проходит replay-тест с фиксированным seed/input;
9. panic в project callback возвращает ошибку, poison-session и безопасный stop;
10. отсутствие provider, duplicate runtime, stale/incompatible artifact и
    incomplete project hash дают явную ошибку, а не fallback.

**Выход:** настоящий `impl game::Project` работает через launcher в dynamic и
static builds, а replay различает frame и tick контракты. Это необходимое, но не
достаточное условие удаления `app`.

## 5. Этап 2 — функциональный паритет перед удалением host (P0)

Все пользовательские возможности из §1.1 обязательны к переносу. Исключение
возможно только отдельным решением с названием возможности, причиной, заменой и
обновлённой документацией; на момент этой редакции исключений нет. Smoke editor
acceptance не считается parity.

### 5.1. Editor UI, schema и actions

1. Перенести оставшуюся функциональность `panels.rs` в `EditorSession`/
   `ModelPanels` и versioned ABI либо сделать UI общим слоем над scene model.
   Прямой доступ launcher editor к ECS не добавлять.
2. Вернуть gizmo, collider wireframe, иерархию, selection/shortcuts/context menu,
   drag-and-drop и viewport spawn. Gizmo продолжает генерировать scene edits.
3. Перенести полный material inspector: parameters, maps, `Open`/`New`/
   `Make Unique`, drag-and-drop и material-aware undo/redo.
4. Перенести специализированные camera/light/environment/rigid-body/collider/mesh
   editors. Optional `None` редактируется; enum variants и `Add Component`
   формируются из schemas, включая project components.
5. Реализовать настоящие `AssignMesh` и `SetGameCamera` через scene transactions;
   `ACTION_STATUS` и dropped action не считаются реализацией.
6. Вернуть console clear/expiry, Stats, `P`/`Esc`, viewport scroll gate,
   `platform_output`, реальные render caps/MSAA и полный UI packet conversion.
7. Очищать scene/material undo/redo при open scene/project/world reset. Старый
   token не должен применяться к новому миру; это ошибка с понятным статусом, а
   не способ восстановления.
8. Показывать в material picker весь project catalog, включая материалы, ещё не
   упомянутые в сцене.
9. Добавить `tools/launcher/editor_parity.py`: model-level assertions плюс вызовы
   через editor/scene ABI. Проверить scene и material roundtrip, custom component,
   optional/enum, gizmo result, shortcuts, `AssignMesh`, `SetGameCamera`, undo
   после смены сцены и platform output. Скриншот не заменяет semantic assertions.

### 5.2. Asset tools v2, cooking и индекс

1. Сохранить `anchor.asset.tools/v1` для существующих consumers и добавить
   `anchor.asset.tools/v2`; не менять layout v1 structs. Editor-профиль требует
   v2, game/headless подключают только необходимые сервисы.
2. В v2 каждый async result содержит ticket, kind, status, owner/world generation,
   output paths и warnings/errors. Данные результата принадлежат provider и
   заимствуются до `release_task_result(lease)`; бесплатный `&'static` и висячие
   указатели запрещены.
3. Покрыть import model, cook/recook texture, skybox preparation, build pak,
   source scene/material read и atomic write, material save, import/copy files,
   rename/delete, async mount/reindex и scan. Сервис передаёт source bytes;
   project-specific scene parse выполняет runtime со своим registry, а чистые
   parsers остаются общим Rust-кодом. Файловые операции и индекс принадлежат asset.
4. Runtime переводит editor actions на ticket/poll и continuation. Например,
   import завершается как refresh index → результат → open generated scene;
   open scene как async read → parse/install, а Save As обновляет roots только
   после успешной atomic write. Material inspector получает source documents из
   кэша/сервиса, а не вызывает синхронный `asset::load_material` в UI frame.
   Ошибка возвращает warnings/status и не применяет частичный результат.
5. `queue_full` оставляет действие pending. Скрытый синхронный cooking/copy/scan
   в `frame` запрещён. `UNAVAILABLE` обязательного service — явная ошибка или
   последнее готовое поколение с диагностикой.
6. Завершение файловой операции атомарно обновляет mount index/generation и
   инвалидирует browser/material/mesh caches. `RefreshAssets` перестаёт быть
   no-op; rename/delete получают ту же invalidation, что import/cook.
7. Открытие сцены с raw `.hdr/.exr` skybox или uncooked material maps запускает
   preparation и даёт понятный pending/status. До готовности допускается explicit
   placeholder, но не silent asset failure. Parity проверяет итоговый cooked
   результат после ready, а не совпадение async timing по кадрам.
8. Старые completions отбрасываются по owner/world/asset generation; lease
   освобождается выделившей стороной после чтения/GPU completion.
9. Добавить `tools/launcher/asset_parity.py`: fresh raw skybox, uncooked maps,
   async scene open/save, source material read/save, import/recook/import files/
   rename/delete, новые файлы без remount вручную, stale completion, failed
   atomic write и повторный mount.

### 5.3. Render resource lifetime и ошибки

1. На scene open/reset вычислять removals для materials/textures/meshes/skybox,
   сбрасывать старые leases и generations. Lease нельзя освобождать до завершения
   чтения/GPU использования.
2. Texture removal освобождает GPU texture **независимо от наличия mesh с тем же
   id**. Mesh/material/skybox slots имеют отдельные явные правила владения.
3. Повторное открытие A → B → A возвращает resource/lease counts к документированному
   baseline. Не использовать общий `close` как замену scene-scoped release.
4. Upload/parse failures попадают в structured editor failures/status и
   `asset_failed`, а не только в `eprintln!`.
5. Editor запрашивает реальные render caps; unsupported MSAA не предлагается.
6. Покрыть UI texture/primitive cases и clipboard/platform output integration.

### 5.4. Окно, ввод и scheduling

1. Унифицировать input semantics для C window и winit backend: pointer position,
   enter/leave, focus, mouse delta, wheel, полный key map, text, IME и drop path.
   Если game API не потребляет text/IME, editor всё равно получает их корректно.
2. `Input.cursor`/`cursor_inside`, focus gating и viewport scroll совпадают со
   старым контрактом. `Project::update` не видит зависящее от backend состояние.
3. Покрыть cursor grab/release по Esc, click и focus loss для game mode.
4. Начальные size/maximized/state задаются общей конфигурацией, а не случайным
   выбором window plugin.
5. Реализовать `FRAME_WAIT` и `wake_ns`: stopped idle editor спит, input, asset
   completion, streaming, Play и status deadline пробуждают. Winit использует
   соответствующий `Wait`/`WaitUntil`; C backend получает тот же request contract.
6. Replay/benchmark режимы явно выбирают fixed-frame driving и не зависят от
   on-demand scheduling.
7. Добавить `tools/launcher/input_parity.py`: одинаковый event trace на старом и
   обоих launcher backends, cursor/focus/delta/wheel/text/drop, grab, idle без
   лишних frames, wake по событию и asset completion.

### 5.5. Workspace, persistence и запуск tools

1. `Save As` обновляет runtime scene path, editor config и browser roots; сохранённый
   document открывается из нового расположения без ручного refresh.
2. Game-панель сохраняется в `project.ron` и после reopen имеет приоритет,
   эквивалентный старому пути. `editor.ron`/`engine.ron` не перезаписывают её.
3. OpenScene/OpenProject очищает selection/history и показывает status/timing.
4. Console/status и список материалов соответствуют старому поведению.
5. `build.py`, `editor.py`, `game.py`, `headless.py` используют общий параметр
   profile/provider и freshness logic. `*-rust` запускает именно Rust provider.
6. Обновить scaffold compile tests и launcher acceptance, чтобы они проверяли
   новый library layout, а не наличие старого `main.rs`.

### 5.6. Обязательная parity-матрица

| Область | Dynamic | Static | Проверка |
|---|---|---|---|
| Custom `Project` | headless/game/editor × Rust/C++ | те же сценарии × Rust/C++ | Replay, components, project/Lua state, no Empty runtime |
| Host parity | старый app и launcher × Rust | не применимо | Идентичный frame trace и `FrameStateHash` |
| Fixed tick | разные batching × Rust/C++ | повтор release replay | Per-tick hashes; cross-provider без bit-equality |
| Editor | все semantic suites × Rust/C++ | smoke + scene/material roundtrip × Rust/C++ | Действия, documents, undo, schemas, caps |
| Assets | raw/cooked/import/mutation × Rust/C++ | cooked distribution + reopen | Индекс, generations, warnings, no sync fallback |
| Render lifetime | A → B → A и failure cases | release smoke | Resource/lease counts и stale generation rejection |
| Input/scheduling | C window и winit | выбранный release backend | Event parity, cursor, idle/wake |
| Failures | panic, missing provider/tools, stale ABI | duplicate/missing symbols | Явный status, poison/stop, no fallback |

**Выход:** launcher функционально заменяет старый host. Только эта матрица
разблокирует удаление `app`; project-linked replay сам по себе её не заменяет.

## 6. Этап 3 — единственный entry-point и удаление старого host (P0)

1. Добавить один canonical dev runner, который строит свежие modules, создаёт
   manifest из `graph.py`, запускает `launcher.exe`, пробрасывает stdio/signals и
   возвращает его exit code. Текущий каталог и project path разрешаются одинаково
   во всех запусках.
2. Заменить корневой `src/main.rs` на тонкий bootstrap этого runner. Он не создаёт
   окно, renderer, editor или physics и не содержит второго lifecycle. Release
   содержит только launcher и выбранные modules.
3. Перевести `crates/editor/src/scaffold.rs`, `Docs/projects.md`, crate docs и
   генерируемые примеры на descriptor v2, project library, export macro и launcher.
   Обновить архитектурную карту crates и убрать `anchor::app::run` из штатных
   инструкций.
4. Перевести baseline fixture на project-linked launcher. Старый host до этого
   шага используется только как эталон этапов 0–2, а не как второй штатный путь.
5. После зелёной §5.6 удалить `app::run`, `App`, crate `app`, legacy
   `Editor`/`Panels`, path-based `TextureCache`, rayon-зависимость и мёртвые
   adapters. Не переписывать старый host на сервисные ABI перед удалением.
6. В `crates/anchor` оставить project/runtime API и нейтральные типы; `render`,
   `window`, `app` и editor internals не являются project SDK.
7. Проверить, что `winit`, Vulkan constructors и editor internals остались только
   внутри соответствующих plugins. Поиск не находит штатного `anchor::app::run`.

**Выход:** `cargo run` в dev и release launcher используют один manifest/граф.
Workspace и launcher acceptance проходят без crate `app` и legacy editor UI.

## 7. Этап 4 — jobs, shutdown и ABI hardening (P1)

### 7.1. Пулы и время жизни

1. Зафиксировать процессный бюджет: main thread, frame CPU workers, background
   IO/decode workers и Jolt workers. Jolt и внешние библиотеки — явные исключения
   с лимитом, а не невидимые пулы.
2. Сохранить раздельные frame/background очереди: frame wait не помогает
   блокирующей IO-работе. `run_chunks` ждёт только свою CPU-группу.
3. Запретить новые `thread::spawn`, rayon pools и самодельные channels для
   plugin-работы вне контракта. Offline tools не входят в runtime budget.
   Platform engine thread остаётся владельцем окна, watcher-потоки `notify` —
   ограниченными исключениями с shutdown.
4. Убрать detached `asset-thumbs` worker: сохранять `JoinHandle`, закрывать приём,
   дожидаться завершения и не оставлять код plugin исполняющимся после shutdown.
5. При stop/reload сначала закрыть приём задач, отменить/drain callbacks и
   completions, затем освободить leases/GPU resources и только потом выгрузить
   provider. Учитывать launcher jobs, thumbnails, watchers и Jolt.
6. Добавить `tools/launcher/jobs_pressure.py` с реальными asset/texture задачами:
   удержанная IO-задача, заполненная очередь, cancel, выход во время decode,
   смена сцены и повторный mount. Проверять отсутствие блокировки launcher,
   callbacks после provider shutdown и синхронного fallback.

### 7.2. Давление очередей и generations

1. На `queue_full` запрос остаётся pending до следующего кадра; per-action state
   machine не теряет continuation и не допускает дубликатов.
2. Overflow result/completion buffers диагностируется и повторно читается;
   обязательные events не выбрасываются молча.
3. Отмена scene/project операции инвалидирует owner generation и гарантирует
   освобождение результата даже при позднем completion.
4. Повторные mount/unmount и asset failures не оставляют leases, stale index или
   заблокированный pending request.

### 7.3. ABI hardening

1. Оставить канонические C headers и автоматические layout/ABI тесты для C,
   Rust и C++; устранить расхождения вручную продублированных определений.
2. Ограничить borrowed strings/views временем вызова, phase или result lease;
   убрать искусственный `&'static` из `LauncherString::as_bytes`.
3. Проверять `struct_size`, version, null/range/overflow на каждом внешнем
   входе. Обязательные ошибки возвращаются status, без panic и log spam.
   Единый panic/status boundary применяется ко всем exported callbacks всех Rust
   plugins, не только к project runtime.
4. Задокументировать в `Docs/projects.md` ownership, provider selection/failure,
   asset v2 result lifetime, требование Clang и pinned `c-engine`; не обещать
   Clang-free source build.

**Выход:** один владелец фоновых пулов, проверенный pressure/shutdown и отсутствие
скрытых fallback, активных callbacks или leases после provider close.

## 8. Этап 5 — масштабирование C++/Jolt и regression gates (P1)

### 8.1. Контракт и алгоритмические проблемы

В `launcher/plugins/physics/physics_cpp.cpp`:

1. Перестать игнорировать `AnchorPhysicsCapacity`: проверять лимиты при
   `open_world`, заранее выделять слоты/буферы и возвращать явный overflow без
   частично инициализированного мира. Hardcoded Jolt limits не расходятся с ABI.
2. Добавить `body_id -> slot` индексацию с проверкой поколения и корректным
   удалением retired entries. Убрать линейные `entity_of_body`/`body_sensor` из
   contacts/query. Порядок итерации hash map не влияет на sim state.
3. Индексировать character commands по entity, сохранив существующее правило
   «последняя подходящая команда выигрывает» и детерминированный порядок.
4. Не читать poses/velocities всех static тел каждый tick. Сначала ввести
   versioned full/dirty pose contract: полный snapshot на open/reset и при потере
   revision, затем changed/active/kinematic/character poses. Consumer хранит
   последнее состояние; static teleport, spawn/despawn и sleep/wake обязаны
   попадать в output. Просто пропустить static entries в существующем ABI нельзя.
5. Для nearest raycast использовать one-pass min, сохранив текущий deterministic
   tie-break по fraction, body id и subshape id. Линейный character query
   заменять spatial index только после замера.
6. Убрать realloc/mutex contention контактов после прогрева: capacity,
   per-worker буферы при многопоточном solver и детерминированное слияние.
   Overflow диагностируется, обязательные события не теряются.
7. Зафиксировать инвариант «одна активная physics role и один владелец глобальных
   Jolt callbacks в процессе» на уровне manifest и теста. Само наличие linked
   oxijolt кода в Rust facade не является нарушением; C++ profile не создаёт
   in-process Rust world и не регистрирует второй набор JPH callbacks.
8. Сохранить Rust provider как reference/test backend. Его production status
   определяется явно и не используется как способ собрать C11 launcher без Clang.

Каждое изменение сопровождается replay/query/contact тестами и сравнением
counts + bytes на ABI. Сначала исправляются асимптотика и capacity, затем
микрооптимизации по профилю.

### 8.2. Автоматические бюджеты

Матрица benchmark:

| Измерение | Обязательные варианты |
|---|---|
| Сцена | light, heavy, project fixture с custom `Project` |
| Профиль | headless, game; editor отдельно для runtime/UI/presentation |
| Physics | Rust reference и C++ provider |
| Связывание | dynamic для dev, static для release |
| Tick load | 0, 1 и несколько тиков на кадр через replay |
| Фон | idle, asset streaming, очередь под давлением |
| Frame prep | serial и jobs там, где включён render |
| Scheduling | fixed-frame throughput, idle wakeups, input latency |

После серии повторов зафиксировать отдельные budgets для конкретного класса
машины. Использовать абсолютный noise floor и допустимый относительный regression;
не устанавливать проценты до измерения вариативности. GPU timing gates запускать
только на стабильном выделенном hardware runner. Детерминированные hash,
allocation/capacity и build-size проверки выполняются в обычном CI.

**Выход:** один JSON отчёт и машинно проверяемые пороги. Acceptance smoke и старые
`Docs/baseline.md`/`target/phase8` числа не заменяют отчёт.

## 9. Этап 6 — копии и аллокации кадра (P2)

### 9.1. Editor scene model

1. Разделить неизменяемые schema metadata и изменяемые entity values. Имена
   components/fields заимствовать из schema или кэша, не создавать `String` на
   каждый entity/field.
2. Полный snapshot отправлять при open/world reset и при переполнении истории.
   В остальных кадрах использовать `AnchorSceneChanges` с revision, removed и
   upserts. Consumer с устаревшей revision явно запрашивает reset. Изменить
   производство deltas, а не подключать другое имя ABI к полному `build_entities`.
3. Убрать промежуточную полную `Vec<EntityModel>` перед `SceneArena` там, где
   можно кодировать изменённые entities напрямую в reusable arena. Устранить
   повторное выделение статических имён и вторую полную модель при editor decode.
4. Заменить `ScratchStrings<Vec<Box<[u8]>>>` на reusable byte arena: `clear`
   сбрасывает длину, но сохраняет capacity. Проверить вложенные scratch buffers,
   чьи внутренние `Vec` могут освобождаться на `clear`.
5. Добавить тест: повторный неизменный editor-кадр не пересобирает строки и scene
   model; изменение одного поля создаёт только соответствующий upsert.

### 9.2. Lua bridge

1. Сначала измерить allocations/bytes отдельно для `game:state`, scoped world,
   аргументов и вызова метатаблиц, а также query/raycast/contacts/component API.
2. Использовать borrowed Lua strings/`&str` для input names и других ключей,
   кэшировать статические keys/metatables, избегать Rust `String`, где владение
   не требуется.
3. Не переиспользовать таблицы или userdata, если скрипт может сохранить ссылку
   после вызова. Оптимизировать только доказанно ephemeral объекты либо изменить
   API с явной версией и тестами.
4. Сохранить sandbox, generation-checked `EntityRef`, strict defs и Lua-level
   тесты. Изменение scriptable API требует синхронного обновления `api.rs`,
   `engine.d.luau`, `Docs/scripting` и тестов. Diagnostics/hash hook не должен
   молча стать новым незащищённым способом чтения произвольной VM памяти.

### 9.3. Rust physics events

Если Rust provider остаётся поддерживаемым reference backend, добавить в
`oxijolt` переиспользуемый output buffer/`take_events_into` для `drain_contacts`.
Если его статус сужается до test-only, это явно фиксируется и release/game матрица
его больше не называет production fallback.

**Выход:** после прогрева нет полной editor scene rebuild при неизменной сцене;
allocation events и bytes объяснены измеренными Lua/FFI источниками. Нулевые
аллокации Lua не обещаются без доказательства.

## 10. Этап 7 — безопасный native reload (P2)

1. Добавить host-side протокол quiesce → drain/join → stop/close → unload/load →
   start. **Restart-only** обязателен для runtime, physics, render, asset и editor
   и выполняется на frame boundary после stop input, завершения workers, lease
   release и GPU fences.
2. Dynamic project-linked runtime выгружается только после исчезновения всех
   callbacks и указателей в его код/данные. Static profile не выполняет unload:
   он только пересоздаёт состояние и не выдаёт это за native DLL reload.
3. Dynamic перезапуск создаёт новый реестр, scene, Lua VM и `Project`; никакие
   schema/column/function pointers не переносятся из старой DLL. Static перезапуск
   создаёт новые scene/Lua VM/`Project` и следует правилу реестра из §4.3: при
   неизменном артефакте допускается reuse зарегистрированных schemas после полного
   уничтожения старых scene/columns.
4. Poison после panic проходит тот же stop/drain путь. Невозможность безопасно
   выгрузить модуль — явная ошибка, а не попытка продолжить частично живую сессию.
5. Определить acceptance:
   - restart + replay с tick 0 совпадает с эталоном;
   - reload во время asset IO/GPU upload/contacts не оставляет callbacks, leases,
     старые GPU generations или jobs;
   - продолжение текущего Play без разрыва требует stateful migration и не
     выдаётся за restart-only;
   - ошибка загрузки нового artifact завершается контролируемым откатом на старую
     остановленную конфигурацию либо понятным выходом без unload-active-code.
6. Не восстанавливать mid-play physics только из scene transforms: velocities,
   previous poses, character/solver state, tick, queued commands и contacts тоже
   влияют на продолжение. Для stateful physics сначала определить полный versioned
   snapshot и детерминированный restore.
7. `PluginDesc::migrate` не использовать как копирование байтов Rust structs с
   указателями. Stateful migration допускается только через явный сериализуемый
   state каждой подсистемы.

**Выход:** restart-only безопасен и воспроизводим. Stateful mid-play reload —
отдельное расширение, а не скрытое следствие наличия `on_reload`.

## 11. Что не входит в ближайшую миграцию

- `game-shared`, `engine-net`, `game-server`, `game-client` начинаются только
  после завершения P0 и стабильного project replay. Перед их созданием отдельно
  решить, где живут общие math/handles/spatial queries: `engine-core` или `scene`.
- Не оптимизировать GPU на основании старого fixture. Сначала launcher benchmark;
  если GPU-bound подтвердится, составить отдельный план по измеренным passes,
  draws, overdraw и ресурсным stalls.
- Не переносить `dyn Project`, `Scene`, `TickContext`, `Resources`, `Vec`,
  `String` или trait objects через C ABI.
- Не поддерживать старый `app::run` как второй штатный путь после §5.6.
- Не вводить stateful native reload ради галочки и не начинать netcode до P0.
- Не требовать bit-for-bit равенство Rust и C++ Jolt без отдельного решения.
- Не выдавать diagnostics hash за полный mid-play snapshot.

## 12. Трассировка findings → работа → приёмка

Ни одна проблема из §1/§1.1 не закрывается удалением старого кода без проверки.

| Finding | Этап | Обязательная приёмка |
|---|---|---|
| Два host lifecycle и project SDK | 3 | Нет `app`, legacy `Editor`/`Panels`, `anchor::app::run`; один runner |
| Custom `Project` вне launcher, registry lifetime | 1 | Dynamic/static custom fixture, один runtime, no Empty fallback |
| Неполный hash и смешение frame/tick | 0–1 | Replay suites, coverage reports, mutation tests |
| Silent physics/provider fallback | 1 | Missing role/artifact — явная ошибка |
| Panic через exported callbacks | 1, 7 | Poison, безопасный stop, отсутствие callbacks/unwind |
| Editor UI, materials, components, hierarchy | 2 | `editor_parity.py` semantic suites |
| `AssignMesh`/`SetGameCamera`, undo, settings, Save As | 2 | Scene/project documents и history assertions |
| Auto-cook, source scene/material IO, mount index, refresh/import/rename/delete | 2 | `asset_parity.py`, итоговый document/cooked asset и generation |
| Asset ABI result payload/lifetimes | 2, 4 | v2 output/warnings/lease и ABI tests |
| GPU resources/leases, MSAA, upload errors, UI packet | 2 | A → B → A counts, caps/failure/UI tests |
| Input, window backend, frame scheduling | 2 | `input_parity.py`, idle/wake/latency |
| Build features и stale DLL | 0–3 | Feature/artifact report, freshness и symbol boundary |
| Разрозненные pools, detached workers, shutdown | 4 | `jobs_pressure.py`, join/drain, no late callbacks |
| C++ capacity и алгоритмические проблемы | 5 | Query/contact/replay/counts/bytes и budgets |
| Editor/Lua/physics allocations | 6 | Allocation attribution и delta/scratch tests |
| Native reload | 7 | Dynamic restart-only; static state restart; no stateful claim |
| Netcode | После P0 | Отдельный план на стабильном fixed-tick фундаменте |

## 13. Приоритеты и окончательная приёмка

| Порядок | Результат | Блокирует |
|---|---|---|
| P0 / этап 0 | Replay/hash/metrics с определённым покрытием | Любые утверждения о паритете и производительности |
| P0 / этап 1 | Project-linked runtime в dynamic/static | Настоящий project acceptance |
| P0 / этап 2 | Функциональный editor/asset/input/render parity | Удаление `app` |
| P0 / этап 3 | Один launcher entry-point; старый host удалён | Завершение архитектурного перехода |
| P1 / этап 4 | Единый jobs owner, проверенный shutdown и ABI | Стабильный p99 и reload |
| P1 / этап 5 | Масштабируемый C++ provider и performance budgets | Production release |
| P2 / этап 6 | Устранены измеренные per-frame копии | Дальнейшая оптимизация |
| P2 / этап 7 | Безопасный restart-only native reload | Быстрая native iteration |
| P3 | Netcode на стабильном project/fixed-tick фундаменте | Сетевая игра |

**Архитектурный переход на `c-engine` завершён** после этапа 3, когда:

1. Нет штатного запуска в обход launcher и второго lifecycle.
2. Custom `Project` проходит dynamic/static headless/game/editor и provider matrix.
3. Host parity, fixed-tick replay и functional editor parity проходят как разные
   suites с заявленным покрытием.
4. Scaffold, документация и examples не генерируют `anchor::app::run`.
5. `app`, legacy editor/path loaders и project-facing window/render/editor
   зависимости удалены.
6. Raw/cooked assets, resource release, input/scheduling и persistence не
   регрессировали относительно §5.6.

**Production migration завершена** дополнительно после этапов 4–5, когда:

1. Runtime не выполняет editor cooking/IO в обход asset service/jobs; отсутствие
   обязательного provider не скрывается fallback.
2. Background работа имеет учитываемый бюджет и проходит pressure/shutdown suite.
3. Benchmark покрывает light/heavy/custom project, оба providers, dynamic/static,
   background load и scheduling; зафиксированы автоматические budgets.

Минимальный набор проверок на соответствующих этапах:

```text
cargo check --workspace
cargo test --workspace
python tools/launcher/build.py --test --headless --game --editor
python tools/launcher/build.py --release --headless --game --editor
python tools/launcher/replay.py --suite host,tick,provider
python tools/launcher/project_acceptance.py --dynamic --static --providers rust,cpp
python tools/launcher/editor_parity.py
python tools/launcher/asset_parity.py
python tools/launcher/input_parity.py
python tools/launcher/jobs_pressure.py
python tools/launcher/benchmark.py --check <зафиксированные budgets>
```

Точные CLI flags реализуются вместе с tools; обязательна перечисленная матрица, а
не только запуск файлов с такими именами. Этапы 6–7 не задерживают удаление `app`
после P0, но production release не считается завершённым без этапов 4–5.
