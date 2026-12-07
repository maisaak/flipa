# Flipa

Flipa — нативное приложение для Windows, которое возвращает на iPhone
приложения, ранее купленные на Apple ID, и устанавливает их по кабелю.

Интерфейс минималистичный, чёрно-бело-серый, открывается в собственном окне.
Работа с аккаунтом и устройством идёт через `ipatool` и `libimobiledevice`.

## Возможности

| Возможность | Статус |
|---|---|
| Вход в Apple ID с кодом 2FA (через `ipatool`) | ✅ |
| Каталог приложений, категории, маскировки | ✅ |
| Поиск: опечатки, раскладка, латиница → кириллица | ✅ |
| Поиск по ссылке App Store, списку ID, iTunes и через `ipatool search` | ✅ |
| Скачивание IPA, `--purchase`, имя файла `<имя> (<id>).ipa` | ✅ |
| Библиотека IPA, метаданные из `Info.plist` (XML и binary) | ✅ |
| Устройство: `idevice_id`, `ideviceinfo`, `ideviceinstaller list/install` | ✅ |
| Мои покупки (`list-purchases`), версии (`list-versions`), `purchase` | ✅ |
| Журнал с вырезанием секретов, ASCII-путь для утилит | ✅ |
| Автообновление приложения | ⛔ пока нет |
| Импорт своих IPA через системный диалог, ярлык на рабочем столе | ⛔ пока нет |
| Отчёт в Telegram | ⛔ отключён по умолчанию |

## Безопасность

Пароль Apple ID передаётся только `ipatool` через stdin и нигде не
сохраняется; в журнале он вырезается (`crates/core/src/secret.rs`). Приложение
не читает браузерные профили, куки, кошельки и ключи.

## Сборка

Нужен Rust 1.75+ и линкер.

```powershell
# вариант A: MSVC (рекомендуется)
rustup default stable-x86_64-pc-windows-msvc
cargo build --release

# вариант B: MinGW, если нет Visual Studio
rustup toolchain install stable-x86_64-pc-windows-gnu
cargo +stable-x86_64-pc-windows-gnu build --release
```

Готовый файл: `target/release/flipa.exe` (Linux/macOS — `flipa`).

Тесты доменной логики:

```powershell
cargo test -p flipa-core
```

## Запуск

```powershell
.\flipa.exe            # откроет нативное окно приложения
.\flipa.exe --port 8080 --no-browser   # только сервер, без окна
```

Интерфейс показывается в нативном окне WebView2 (без браузера и адресной
строки). Сервер слушает только loopback и требует одноразовый токен
(`X-Token`), который подставляется в URL. Токен также лежит в
`%APPDATA%\flipa\instance.json`.

Рядом с исполняемым файлом нужны `WebView2Loader.dll` и папка `bin` с утилитами:

```
flipa.exe
WebView2Loader.dll
bin\ipatool.exe
bin\idevice_id.exe
bin\ideviceinfo.exe
bin\ideviceinstaller.exe
bin\libimobiledevice-1.0.dll
bin\libplist-2.0.dll
```

Утилиты можно собрать из [libimobiledevice](https://libimobiledevice.org/) и
[ipatool](https://github.com/majd/ipatool). На Linux нужен `usbmuxd`.

## Где лежат файлы

- Библиотека: `Документы\flipa\Моя библиотека IPA`
- Журнал: `Документы\flipa\Журнал`
- Настройки и кэш каталога: `%APPDATA%\flipa`

## Устройство проекта

```
crates/core   — чистая логика: каталог, поиск, IPA, библиотека, пути, секреты
crates/app    — HTTP-сервер (axum), задания, запуск ipatool/idevice*, вход
ui            — интерфейс: index.html + app.css + app.js, вшивается в бинарник
```

## Лицензия

MIT.
