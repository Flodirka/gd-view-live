<p align="center">
  <img src="assets/readme/hero.svg" alt="GD View Live. Весь стрим в одном окне. Чат Twitch и YouTube, оверлей чата для OBS." width="1200">
</p>

<p align="center">
  <strong>Одно окно для чата стрима и его оверлея в OBS.</strong><br>
  Читайте чаты Twitch и YouTube в одной ленте, отвечайте в оба и выводите оформленный чат в OBS.
</p>

<p align="center">
  <a href="https://github.com/Flodirka/gd-view-live/releases"><img src="assets/readme/download.svg" alt="Скачать GD View Live для Windows" height="36"></a>
  <a href="#начало-работы"><img src="assets/readme/documentation.svg" alt="Документация" height="36"></a>
  <a href="#поддержать-проект"><img src="assets/readme/support.svg" alt="Поддержать проект" height="36"></a>
</p>

<p align="center">
  <a href="#возможности">Возможности</a> ·
  <a href="#начало-работы">Начало работы</a> ·
  <a href="#данные-и-ограничения">Данные и ограничения</a> ·
  <a href="#сборка-из-исходников">Сборка</a> ·
  <a href="README.md">English</a>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/Windows-x64-23074B?style=flat-square" alt="Windows x64">
  <img src="https://img.shields.io/badge/Rust-native-23074B?style=flat-square" alt="Нативное приложение на Rust">
  <a href="https://github.com/Flodirka/gd-view-live/releases"><img src="https://img.shields.io/badge/Release-0.3.0%20RC-EE9A3A?style=flat-square" alt="Релиз 0.3.0 RC"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-GPL--3.0-EE9A3A?style=flat-square" alt="Лицензия GPL-3.0"></a>
</p>

GD View Live 0.3.0 — нативное приложение для Windows на Rust. Оно заменяет приложение на Electron версий 0.2.x. Сейчас это релиз-кандидат: он проходит проверку на живых стримах и ещё не достиг версии 1.0.

## Возможности

- Чаты Twitch и YouTube в одной ленте на экране **Stream**.
- Одно сообщение уходит во все подключённые чаты, в которые можно писать, или в один чат. Ответ на сообщение уходит в чат этого сообщения.
- Каждый канал подключается в режиме Website или API. Режим Website входит через Microsoft Edge, приложение разработчика ему не нужно. Режим API работает через официальный API платформы.
- Название стрима, категория и число зрителей каждого канала. Их можно менять там, где это разрешает платформа.
- Оверлей чата для OBS как источник «Браузер». Вид Cards или Log, оформление для каждой платформы и фильтр сообщений оверлея.
- Подключение к OBS: сессия запускается вместе со стримом в OBS.
- Интерфейс на английском и русском, светлая и тёмная тема.

## Начало работы

1. Скачайте самый новый `GDViewLive-setup-0.3.0-…-x64.exe` со [страницы релизов](https://github.com/Flodirka/gd-view-live/releases) и запустите. Установщик ставит приложение для текущего пользователя Windows. Microsoft WebView2 он ставит, только если его нет в системе.
2. Откройте **Setup** и нажмите **Add platform**. Выберите Twitch или YouTube и режим. Рекомендуется режим Website. Вход открывается в браузере, никогда внутри приложения.
3. Нажмите **Start session**. Чат появится в **Stream**.
4. Откройте **Overlays**, настройте оверлей чата и скопируйте его адрес в источник «Браузер» в OBS.
5. Необязательно: подключите OBS в **Settings**, чтобы сессия запускалась вместе со стримом в OBS.

Приложение работает в Windows 10 и 11 x64.

## Данные и ограничения

Настройки, журналы и входы на платформы хранятся на вашем компьютере, в `%APPDATA%\GD View Live`. Токены и сессии сайтов зашифрованы Windows DPAPI для вашего пользователя Windows. При удалении приложения эта папка остаётся. Данные аккаунта приложение отправляет только той платформе, к которой они относятся. Единственное исключение - вход в YouTube через API, он описан ниже.

Twitch API и YouTube API по умолчанию используют приложения GD View Live, настраивать ничего не нужно. Для YouTube Google выдаёт доступ только с секретом клиента. Небольшой [сервис GD View Live](https://github.com/Flodirka/gd-view-live/blob/develop/services/google-auth/README.md) добавляет его к запросам входа и продления и ничего не хранит. Google ещё не проверил права приложения: на странице входа появляется предупреждение, в нём нужно открыть «Дополнительные настройки» и продолжить. Войти могут до 100 человек. Чтобы входить в Google напрямую, укажите client ID и client secret своего приложения Google для компьютера в разделе **Настройки > Приложения площадок**. У режима Website отдельный вход.

Нет в 0.3.0: автоматизации, виджетов оверлея кроме оверлея чата, платформ кроме Twitch и YouTube.

## Сборка из исходников

До финального релиза 0.3.0 его исходный код лежит в ветке [`develop`](https://github.com/Flodirka/gd-view-live/tree/develop). Установите Rust и Git. В PowerShell выполните:

```powershell
git clone -b develop https://github.com/Flodirka/gd-view-live.git
cd gd-view-live\rust
cargo build --release -p gdv-app
cargo test --workspace
```

Сборка создаёт `gdv-live.exe`. Скрипт установщика — `tools/package/build-installer.ps1`.

### Структура репозитория (`develop`)

| Папка | Содержимое |
|---|---|
| `rust/` | Приложение: ядро, адаптеры платформ, окно и тесты |
| `app/` | Страницы оверлеев для OBS и скрипты захвата чата для режима Website |
| `desktop/locales/` | Тексты интерфейса на английском и русском |
| `tools/package/` | Скрипт установщика |
| `assets/` | Картинки для README и бренда |
| `docs/` | Документы продукта, дизайна и релизов |

## Авторство и лицензия

GD View Live — форк [Social Stream Ninja](https://github.com/steveseguin/social_stream) и [Social Stream Ninja Desktop](https://github.com/steveseguin/ssn_app) Стива Сегина (Steve Seguin). Исходный код остаётся под GPL-3.0 со своими уведомлениями. См. [уведомления о сторонних компонентах](THIRD_PARTY_NOTICES.md) и [desktop/UPSTREAM.md](desktop/UPSTREAM.md).

## Поддержать проект

Если GD View Live помогает вам на стримах, вы можете поддержать время, которое уходит на разработку и поддержку.

<p align="center">
  <a href="https://boosty.to/gdview_gdbrain/donate"><img src="assets/readme/boosty.svg" alt="Поддержать на Boosty" height="36"></a>
  <a href="https://dalink.to/flodirka"><img src="assets/readme/donation-alerts.svg" alt="Поддержать через DonationAlerts" height="36"></a>
  <a href="https://www.patreon.com/15806620/join"><img src="assets/readme/patreon.svg" alt="Поддержать на Patreon" height="36"></a>
</p>

Поддержка добровольная. Выберите удобный внешний сервис.

[Другие проекты GD View](https://github.com/Flodirka) · [Уведомления об ассетах README](assets/readme/NOTICES.md)
