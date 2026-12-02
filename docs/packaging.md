# Пакеты SkyNet Signal

Готовые файлы публикуются вместе на [GitHub Releases](https://github.com/Zunk29/skynet-signal-client/releases).
Сборка каждого пакета выполняется на его ОС. Скрипт проверяет SHA-256 исходных
компонентов, вкладывает Vosk 0.3.45 и `vosk-model-small-ru-0.22`, проверяет
загрузку модели и создание распознавателя. Записывающий микрофон для сборки не нужен.

## Linux AppImage

Сборочная среда CI — Ubuntu 22.04 x64 (glibc 2.35). Для запуска нужны
графический сеанс X11 или Wayland с OpenGL/EGL, рабочий ввод
через ALSA (в том числе через настроенный ALSA-плагин PipeWire) и ALSA runtime.
Библиотеки раскладки клавиатуры XKB/X11 входят в AppImage.
Для зашифрованной очереди нужен доступ к **Secret Service** в пользовательском
сеансе D-Bus (например, GNOME Keyring) и разблокированная связка ключей.
Статистику можно открыть и без Secret Service, а запись требует шифрования.

```bash
chmod +x SkyNet-Signal-linux-x86_64.AppImage
./SkyNet-Signal-linux-x86_64.AppImage
```

Если не установлен FUSE или он недоступен, запустите тот же файл с
`--appimage-extract-and-run`. Это AppImage для Linux x64 на glibc. Alpine/musl,
старые glibc и Linux ARM64 не входят в область этой поставки. Ubuntu, Debian
и Fedora требуют отдельных проверок реального микрофона и хранилища ключей.

## Локальная упаковка

Нужны Rust stable и Python 3.11+. Для Linux на Ubuntu 22.04 установите
`libasound2-dev`, `libxkbcommon0`, `libxkbcommon-x11-0`, `libxcb-xkb1`,
`pkg-config` и стандартные C/C++ build tools. Для macOS
установите Xcode Command Line Tools; задайте `MACOSX_DEPLOYMENT_TARGET=13.0`.
Для Windows см. [сборку из исходников](local-build.md).

```console
cargo test --locked
cargo build --locked --release
python3 scripts/package.py --binary target/release/skynet-signal-client
```

На Windows последняя команда — `python scripts/package.py --binary target/release/skynet-signal-client.exe`.
Готовый файл появится в `dist/`. Локальная упаковка macOS без Developer ID
использует подпись ad hoc для проверки сборки. Образ для распространения
подписывается Developer ID и нотарифицируется Apple.

## GitHub Releases

Запустите **Desktop client** в GitHub Actions на ветке `main`:

- Без `release_tag` создаются артефакты CI.
- С `release_tag` и выключенным `publish` создаётся черновик с тремя пакетами
  и `SHA256SUMS.txt`. Для публикации используйте новый тег.
- `publish` публикует предварительный релиз только после сборки и нотарификации
  macOS. Нужны secrets `MACOS_CERTIFICATE_P12` (base64 от PKCS#12),
  `MACOS_CERTIFICATE_PASSWORD`, `MACOS_SIGN_IDENTITY` (имя Developer ID Application),
  `APPLE_ID`, `APPLE_APP_PASSWORD` и `APPLE_TEAM_ID`.

Перед публикацией пройдите [приёмку](integration.md#приёмка-на-рабочем-месте)
на целевых машинах. Закрытие окна на macOS и Linux завершает захват и приложение;
для фоновой работы нужно сворачивать окно. Windows сохраняет поведение трея.
