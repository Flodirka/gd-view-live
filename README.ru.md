<p align="center">
  <img src="assets/readme/hero.svg" alt="GD View Live. Весь стрим в одном окне. Мультичат, оверлеи для OBS, боты и автоматизация." width="1200">
</p>

<p align="center">
  <strong>Одно окно для чата, оверлеев и автоматизации стрима.</strong><br>
  Читайте чаты Twitch и YouTube в одной ленте, отвечайте в оба и выводите оформленный чат в OBS.
</p>

<p align="center">
  <a href="https://github.com/Flodirka/gd-view-live/releases/tag/v0.2.5"><img src="assets/readme/download.svg" alt="Скачать GD View Live для Windows" height="36"></a>
  <a href="#начало-работы"><img src="assets/readme/documentation.svg" alt="Документация" height="36"></a>
  <a href="#поддержать-проект"><img src="assets/readme/support.svg" alt="Поддержать проект" height="36"></a>
</p>

<p align="center">
  <a href="#один-чат-для-всех-платформ">Как это работает</a> ·
  <a href="#возможности">Возможности</a> ·
  <a href="#оверлей-чата">Оверлей чата</a> ·
  <a href="#данные-и-ограничения">Данные и ограничения</a> ·
  <a href="#сборка-из-исходников">Сборка</a> ·
  <a href="README.md">English</a>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/Windows-x64-23074B?style=flat-square" alt="Windows x64">
  <img src="https://img.shields.io/badge/Electron-44-23074B?style=flat-square" alt="Electron 44">
  <a href="https://github.com/Flodirka/gd-view-live/releases/tag/v0.2.5"><img src="https://img.shields.io/badge/Release-0.2.5-EE9A3A?style=flat-square" alt="Релиз 0.2.5"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-GPL--3.0-EE9A3A?style=flat-square" alt="Лицензия GPL-3.0"></a>
</p>

## Один чат для всех платформ

Подключите каналы в разделе **Setup** и нажмите **Start session**. В разделе **Stream** появится общий чат. Отвечайте из поля ввода, выводите сообщение на оверлей или открывайте меню действий у сообщения. В разделе **Overlays** собраны виджеты, которые добавляются в OBS как источники «Браузер». В разделе **Automation** — боты, команды, счётчики, цитаты и Event Flow.

<p align="center">
  <img src="assets/readme/stream-preview.png" alt="Раздел Stream в GD View Live с примерами сообщений с нескольких платформ" width="1200">
</p>

_Интерфейс версии для Windows с тестовыми сообщениями. Имена и тексты — демонстрационные._

**0.2.5 — первый релиз из этого репозитория.** GD View Live активно разрабатывается и ещё не дошёл до версии 1.0.

## Возможности

- Чат Twitch и YouTube в одной ленте. Другие платформы из исходного движка доступны, но проверены меньше.
- Один ответ уходит во все подключённые чаты. Ваш ответ или сообщение бота показывается в ленте один раз.
- Оверлей чата, выделенное сообщение, оповещения о событиях, опрос, таймер, бегущая строка, розыгрыш и другие виджеты выводятся в OBS как источники «Браузер».
- Ответы на команды чата: счётчики и цитаты. У бота свой язык, а его сообщения можно задать своими шаблонами.
- Сценарии Event Flow из триггеров и действий; подключение OBS, Stream Deck, MIDI и вебхуков.
- Озвучка сообщений системными голосами или локальными голосовыми моделями.
- Интерфейс на английском и русском.

## Оверлей чата

У оверлея чата один отрисовщик. Превью в редакторе и OBS загружают одну и ту же страницу, поэтому превью совпадает с тем, что видят зрители.

<p align="center">
  <img src="assets/readme/overlay-preview.png" alt="Редактор оверлея чата в GD View Live с настройками стиля и живым превью" width="1200">
</p>

- Начните с пресета стиля. Ваши правки сохраняются поверх него, а **Reset to preset** их сбрасывает.
- Сообщение рисуется строкой или диалоговым окном. Панель можно залить картинкой и обрамить рамкой: растянутой или 9-slice.
- Портрет: аватар зрителя или картинка из вашего набора. Правило выбора: одна для всех, случайная для каждого сообщения, закреплённая за зрителем или по платформе.
- Картинки — локальные медиафайлы. Они остаются на вашем компьютере, а локальный сервер отдаёт их в OBS.

## Начало работы

1. Скачайте `GDViewLive-setup-0.2.5.exe` со [страницы релиза](https://github.com/Flodirka/gd-view-live/releases/tag/v0.2.5) и запустите. Портативный `GDViewLive-portable.exe` хранит данные в папке рядом с EXE.
2. Откройте **Setup**, нажмите **Add platform** и добавьте канал Twitch или YouTube. Чтобы отправлять сообщения, войдите в аккаунт платформы.
3. Нажмите **Start session**. Чат появится в разделе **Stream**.
4. Откройте **Overlays**, выберите **Chat overlay**, настройте стиль и скопируйте адрес источника в OBS.
5. По желанию: нажмите **Connect OBS** в **Setup**, чтобы сессия начиналась и заканчивалась вместе с трансляцией в OBS.

Установщик рассчитан на Windows 10 и 11 x64. Он может добавить правило брандмауэра для локального сервера оверлеев и спрашивает разрешения перед этим.

## Данные и ограничения

Настройки, сессии браузера для платформ, история чата и локальные медиафайлы хранятся на вашем компьютере. Обычный экспорт настроек не содержит паролей и токенов. Облачные сервисы ИИ, перевода и озвучки используются, только если вы их настроили.

Проверено на живом стриме: чат Twitch и YouTube в режиме Website, чтение и отправка. Ещё не проверено на живом стриме: режим Platform API, другие платформы, TikTok и большинство исходных страниц оверлеев, кроме оверлея чата. Часть страниц Automation и Settings — прототипы, и это указано на самой странице. Подпись WebSocket для TikTok не входит в сборку, поэтому TikTok подключается через сайт.

## Сборка из исходников

Установите Node.js 20.9 или новее и Git. В PowerShell выполните:

```powershell
git clone https://github.com/Flodirka/gd-view-live.git
cd gd-view-live\desktop
npm install
npm run start2
```

`npm run start2` запускает приложение из исходников. Сборка установщика и портативного EXE для Windows:

```powershell
npx electron-builder --win --publish never
```

Результат появится в `desktop\dist`. Проверки, которым не нужен рабочий стол:

```powershell
npm run test:i18n
npm run test:local-media
```

### Структура репозитория

| Папка | Содержимое |
|---|---|
| `app/` | Страницы и движок: фоновый хаб, страницы оверлеев для OBS, скрипты захвата чатов в `app/sources/`, общие библиотеки, звуки и шрифты |
| `desktop/` | Оболочка Electron: окно, главный процесс, локальный сервер, скрипты установщика и переводы интерфейса |
| `assets/` | Картинки для README и бренда |
| `docs/` | Заметки к релизам |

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
