# sky-panel — правила проекта

Верхняя панель стола владельца на Rust (`sky-panel.service`): полоса на каждом экране, док, полоса областей, трей,
свои меню, OSD, окна настроек. Отдельный проект с 27.11.2026; до этого — `setup/rust/sky-panel` (история перенесена).

## Что где
- `src/`, `tests/`, `examples/`, `protocols/` — крейт (библиотека `sky_panel` + программа `sky-panel`).
- `bench/` — стенд панели на отдельном KWin (`bench/run.sh <сценарий>`, описание в `bench/README.md`).
- `dist/sky-panel.service` — юнит, часть каждой сборки. `xtask/` — инструмент установки и релиза, `install.sh` — первая установка
  опубликованной сборки, `.github/workflows/release.yml` — сборка релиза на GitHub (черновик).
- `make test` — проверки стенда без экрана, `cargo test` с образцами владельца (`--features owner-samples`), `cargo clippy
  -D warnings`. `make install` — сборка release и установка отдельной сборкой в `~/.local/share/sky-panel/versions/<сборка>/`
  (ссылки `current`, `previous`, `~/.local/bin/sky-panel`; юнит — в `~/.local/share/systemd/user/`). Работающая панель остаётся
  старой до `systemctl --user restart sky-panel.service`; перезапуск — только по слову владельца.
- Обновление — общий движок rustam (`rustam-update`, `rustam-build`, `rustam-release` из `github.com/Rustam2704/rustam` по
  номеру коммита; правки движка — в проекте rustam). Сторона панели — `src/update.rs`: `sky-panel update [--check|--back]`
  переключает сборку и перезапускает службу, не поднявшуюся сборку возвращает; `install` не перезапускает никогда. Код за
  feature `update` (по умолчанию включена; тем, кто берёт библиотеку, — `default-features = false`).
- Релиз: ветка `release/<что угодно>` или запуск workflow вручную → черновик на GitHub → на машине владельца
  `cargo run -p xtask -- publish --version <V> --key secrets/<ключ>` (подпись, публикация). Ключи релизов — только в `secrets/`.

## Открытый репозиторий (с 02.12.2026)
- `https://github.com/Rustam2704/sky-panel`, публикуется только `master` (и ветки `release/*` для сборки релиза). История
  `master` переписана под публикацию: автор коммитов `lead <lead@local>` (записан в настройках этого репозитория), в файлах
  нет домашнего пути и почты владельца. Так и продолжать: в код, тесты, тексты коммитов не попадают имя пользователя, его
  домашняя папка, почта; пути — от `CARGO_MANIFEST_DIR` или `$HOME`.
- В этой папке лежат и ветки, которые не публикуются никогда: `old-master`, `night/FX-*`, `unmerged-2026-11-05` — история до
  переписывания. `git push --all`, `--mirror` и отправка этих веток запрещены; на этой машине их останавливает
  `.git/hooks/pre-push`.
- `work/`, `secrets/` (ключи релизов), `private/`, `wt/` в git не входят.
- `private/` — картинки, которые нельзя публиковать (первая Diablo — Blizzard); свой локальный git без адреса отправки. `private/share/bar`
  — значки полосы, `private/share/cursor-diablo.png` — курсор над панелью. `make install` из основной папки копирует `private/share` в
  `~/.local/share/sky-panel/`, оттуда их читает панель (`own_share_dir`). Новые наборы класть сюда, не в setup. Референсы и
  распакованная игра — `work/2026-12-25-refs`, `work/2026-12-25-icons/d1`.
- Набор картинок значка = папка `<характеристика>/<имя>/` с описанием `icon.json`: для кого сделан (`for`), вид, состояния, что двигается.
  Правила — `docs/bar-icons.md`, источник правил — `src/items/art/set.rs`; проверка набора — `sky-panel icons check [<папка>]`. Набор не в
  своей папке или с нарушением панель не надевает, причина видна в окне настроек.
- `~/.local/share/sky-desktop` и `~/.config/sky-desktop` — папки всего стола (проект setup, его старое имя): тема, переводы, погода,
  огонь, настройки; их читают и другие программы. Своё, только панельное, — в `~/.local/share/sky-panel`.

## Связи с setup (`../setup`, папки лежат рядом)
- Программа собирается без setup (с 01.12.2026, для сборки на GitHub): файлы setup, с которыми она строится, лежат копиями в
  `vendor/setup/` — тема `theme.json`, переводы, шрифты Diablo, рамка диалогов, картинки погоды, крейт `sky-testbus` (список —
  `vendor/setup/FILES`, коммит setup — `vendor/setup/ORIGIN`). Хозяин этих файлов — setup: менять их там, сюда брать `make vendor`;
  тест `tests/vendor_fresh.rs` падает, пока копия отстала. Читалка переводов — свой модуль `src/data/strings.rs` (у setup свой
  крейт `sky-strings`; общий у них только формат файлов).
- Только на машине владельца: образцы тестов в `work/samples` самой панели (картинки-оракулы, снимки настроек; путь даёт `build.rs`)
  и из `../setup` — шрифт Consolas
  (`desktop/share/fonts`, в открытый репозиторий не кладётся), маска значка GPU. Стенду нужны `tools/kwin-bench` и сборки соседних
  демонов в `setup/rust/target`.
- Библиотеку `sky_panel` по пути берут: календарь `../light-year` и два крейта setup — `rust/sky-genmond`,
  `rust/open-path`. Смена публичных функций `settingswin`, `settings`, `dbus`, `render::text`,
  `wayland::{surfaces,protocols}`, `data::{strings,sessionconfig}`, `theme::BUILT_IN` ломает их сборку; смена зависимостей в `Cargo.toml` требует обновить `Cargo.lock`
  в `setup/rust` и в `light-year` (там сборка идёт с `--locked`). О такой правке сообщать этим проектам.
- Общий реестр находок и вопросов — `../setup/REGISTER.md`.
