# sky-panel — правила проекта

Верхняя панель стола владельца на Rust (`sky-panel.service`): полоса на каждом экране, док, полоса областей, трей,
свои меню, OSD, окна настроек. Отдельный проект с 27.11.2026; до этого — `setup/rust/sky-panel` (история перенесена).

## Что где
- `src/`, `tests/`, `examples/`, `protocols/` — крейт (библиотека `sky_panel` + программа `sky-panel`).
- `bench/` — стенд панели на отдельном KWin (`bench/run.sh <сценарий>`, описание в `bench/README.md`).
- `units/sky-panel.service` — юнит; ставит его `make install` этого проекта.
- `make test` — проверки стенда без экрана, `cargo test`, `cargo clippy -D warnings`. `make install` — сборка release,
  программа в `~/.local/bin/sky-panel` (прежняя — в `.backup/<время>/`), юнит. Работающая панель остаётся старой до
  `systemctl --user restart sky-panel.service`; перезапуск — только по слову владельца.

## Связи с setup (`../setup`, папки лежат рядом)
- Программа собирается без setup (с 01.12.2026, для сборки на GitHub): файлы setup, с которыми она строится, лежат копиями в
  `vendor/setup/` — тема `theme.json`, переводы, шрифты Diablo, рамка диалогов, картинки погоды, крейт `sky-testbus` (список —
  `vendor/setup/FILES`, коммит setup — `vendor/setup/ORIGIN`). Хозяин этих файлов — setup: менять их там, сюда брать `make vendor`;
  тест `tests/vendor_fresh.rs` падает, пока копия отстала. Читалка переводов — свой модуль `src/data/strings.rs` (у setup свой
  крейт `sky-strings`; общий у них только формат файлов).
- Только на машине владельца, из `../setup`: образцы тестов в `work/…` (картинки-оракулы, снимки настроек), шрифт Consolas
  (`desktop/share/fonts`, в открытый репозиторий не кладётся), маска значка GPU. Стенду нужны `tools/kwin-bench` и сборки соседних
  демонов в `setup/rust/target`.
- Библиотеку `sky_panel` по пути берут: календарь `../light-year` и два крейта setup — `rust/sky-genmond`,
  `rust/open-path`. Смена публичных функций `settingswin`, `settings`, `dbus`, `render::text`,
  `wayland::{surfaces,protocols}`, `data::{strings,sessionconfig}`, `theme::BUILT_IN` ломает их сборку; смена зависимостей в `Cargo.toml` требует обновить `Cargo.lock`
  в `setup/rust` и в `light-year` (там сборка идёт с `--locked`). О такой правке сообщать этим проектам.
- Общий реестр находок и вопросов — `../setup/REGISTER.md`.
