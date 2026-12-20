# Benchmark — фаза 0 (базовая линия)

Текущие зафиксированные замеры старого запуска Anchor. Полный отчёт и методика: [`Docs/baseline.md`](Docs/baseline.md).

## Ревизии и окружение

| Параметр | Значение |
|---|---|
| Anchor | `feff3ed94e18d60aca6acf2c566822e25fec67ba`, ветка `new-core` + baseline-проба фазы 0 |
| c-engine | `69120b2968757421d2fbdd0496befeac5d9aaa49` |
| Rust | `rustc 1.100.0 (0ef1bc386 2026-11-09)`, `x86_64-pc-windows-msvc` |
| Cargo | `1.100.0 (3acc79c0c 2026-11-05)` |
| Clang | `23.1.7`, цель `x86_64-pc-windows-msvc` |
| ОС | Windows 11 IoT Enterprise LTSC, 10.0.26100, 15 930 312 KiB RAM |
| CPU | AMD Ryzen 5 6600H, 6 ядер / 12 потоков |
| GPU | AMD Radeon(TM) Graphics (интегрированная), драйвер 32.0.13046.2004 |
| Окно / рендер | 1550x926 (с рамкой окна), 1536x960 рабочий стол |
| Дата замера | 2026-12-20T06:50:15Z |

## Сценарии

Оба проекта используют шаблон `tools/baseline/template/`, один release-бинарник, `--game`, 30 прогревочных и 300 замеряемых кадров. Настройки по умолчанию: vsync выкл., MSAA выкл., bloom вкл., physics `worker_threads = 1`, скрипты вкл., seed 1, бюджет скриптов 8 ms, лимит 64 MiB.

| Сценарий | Содержимое |
|---|---|
| `light` | 6 узлов: земля, капсула игрока с `Character` и скриптом, один динамический куб, камера, directional light, environment |
| `heavy` | 1093 узла: 960 статических кубов с телами и коллайдерами, 128 динамических кубов (`gravity_factor: 0.0`, статичная эталонная сцена), земля, игрок, камера, свет, environment |

Все сцены детерминированы; скриншоты обоих сценариев дали одинаковый SHA-256 на повторных запусках.

## Время кадра, CPU, GPU, память

| Метрика | `light` | `heavy` |
|---|---:|---:|
| `startup_ms` (вход в `app::run` до конца первого кадра) | 462.7 | 434.1 |
| `frame_ms` p50 / p95 / p99 / max | 9.956 / 10.657 / 11.193 / 11.533 | 11.281 / 12.092 / 12.672 / 14.394 |
| `cpu_ms` p50 / p95 / p99 / max | 1.231 / 1.610 / 1.785 / 2.036 | 2.013 / 2.526 / 2.917 / 4.047 |
| `gpu_ms` p50 / p95 / p99 / max | 9.312 / 9.620 / 10.202 / 10.424 | 10.215 / 10.988 / 11.775 / 13.458 |
| Пик RSS, MiB | 425.6 | 428.5 |
| Тиков за 300 кадров | 195 | 222 |
| Время процесса, ms | 4032.5 | 4415.3 |

`cpu_ms` = `frame_ms` минус ожидание fence предыдущего GPU-кадра в `render::wait_frame`. `gpu_ms` — Vulkan timestamp queries вокруг командного буфера, читаются на следующем fence.

## Аллокации

| Метрика | `light` | `heavy` |
|---|---:|---:|
| Событий выделения (`alloc + realloc`) на кадр p50 / p95 / p99 / max | 637 / 639 / 639 / 639 | 647 / 649 / 649 / 649 |
| За 300 кадров: `alloc` / `realloc` / `dealloc` | 132 852 / 58 200 / 132 770 | 133 153 / 60 900 / 133 396 |
| Итого за процесс: `alloc` / `realloc` / `dealloc` | 159 969 / 64 521 / 159 799 | 178 918 / 69 981 / 178 748 |

Проверки tick-путей:

- `cargo test -p scene --test alloc -- --nocapture` — 2 passed; typed/dynamic доступ к компонентам: **0 аллокаций** за 16 прогретых итераций.
- `cargo test -p physics --test alloc -- --nocapture --test-threads=1` — 2 passed; `sync` и `write_back`: **0 аллокаций** на 64 вызова; `step_with` с записью контактов: **7** backend-событий на 64 тика (это владение Jolt-событиями), с выключенными контактами: **0**.

Примечание: fixture собран без `tracy` и использует `CountingAllocator`; `engine.exe` release собран с фичами по умолчанию и аллокатором Tracy.

## Размеры сборок

| Артефакт | Байты | MiB |
|---|---:|---:|
| `target/release/engine.exe` (с Tracy-клиентом) | 19 466 240 | 18.56 |
| `target/release/engine.pdb` | 9 908 224 | 9.45 |
| `target/debug/engine.exe` | 58 512 896 | 55.80 |
| Fixture release `anchor-baseline.exe` (без Tracy) | 19 257 344 | 18.37 |

## Replay и тесты

| Команда | Результат |
|---|---|
| `cargo test --workspace` | 409 passed, 0 failed (лог: `target/baseline/logs/tests-workspace.log`) |
| `cargo test -p physics -p game replay -- --nocapture` | 5 physics + 3 game replay-теста passed |
| `cargo test -p app workspace::tests::a_legacy_anchor_project_file_with_core_fields_loads` | 1 passed |
| `cargo test -p app playback::tests` | 2 passed |

Покрытые replay-сценарии: `replaying_the_same_scene_gives_the_same_state_hash`, `character_replay_is_deterministic`, `contacts_are_identical_across_a_replay`, `body_commands_are_applied_deterministically_across_a_replay`, `a_tick_hook_does_not_change_the_state_hash_of_an_empty_replay`, `a_ticked_fire_event_replays_identically_at_any_frame_batching`.

## Старые данные, Play/Stop, рендер

- **Старые данные**: `project.ron` версии 1 с дефолтами и legacy `.anchor` с core-полями загружаются; `.ron`-сцены без `materials`/`skybox` загружаются; cooked-сцены версии 4 загружаются; неизвестные компоненты и material GUID сохраняются при round-trip; версия выше 1 и пустая папка скриптов отклоняются.
- **Play/Stop**: вход `Stopped -> Playing` снимает snapshot сцены; `Paused <-> Playing` не пересоздают snapshot; `Stopped` вызывает `game.stop`/`project.stop`, восстанавливает snapshot и пересоздаёт physics (`clear + sync`); `reset` сбрасывает snapshot без восстановления. Сущности, созданные/удалённые во время Play, корректно откатываются Stop.
- **Рендер**: эталонные кадры `Docs/baseline/light.png` и `Docs/baseline/heavy.png`, 1550x926.

| Кадр | Байты | SHA-256 |
|---|---:|---|
| `Docs/baseline/light.png` | 31 695 | `70489a3336b297f2eef489e9814c2602c6243dab3e1a13357e9898790a14ed15` |
| `Docs/baseline/heavy.png` | 80 287 | `fc6ad395ada46a19cdd0d71ba4707d41c2728a5553f388e0b210a06f782a00b6` |

## Воспроизведение

```powershell
.\tools\baseline\run.ps1 -Warmup 30 -Frames 300
```

Результаты пишутся в `target/baseline/summary.json`, там же `logs/`, `work/`, `screenshots/` и per-frame CSV. Опции: `-SkipTests`, `-SkipBuild`, `-SkipScreenshots`, `-OutDir <path>`, `-Warmup`, `-Frames`.

## Ограничения текущего baseline

- Свежий проект без `editor.ron`/`engine.ron` не активируется в `--game`; скрипт делает трёхкадровый editor-проход и копирует созданные настройки.
- `frame_ms` включает ожидание GPU-fence; для разделения стоимости используются `cpu_ms` и `gpu_ms`.
- Найдено ~640 аллокаций на кадр в кадровом пути при нулевых аллокациях в штатном fixed tick — цель для последующих фаз оптимизации.
