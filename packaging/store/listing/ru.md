# Wakeshot Store listing: Russian (ru-ru)

What Haik pastes into Partner Center for this listing language, field by field, for the first submission. Haik reviews
this file before it is pasted. A full translation of `en.md`, written to read naturally, not word for word. The app
itself is in English, so its menu words (Keep awake, Automatic, Quit and so on) stay in English, and the description
says the interface is English (Store Policies 10.7).

Field names and limits are Learn's ("Add and edit Store listing info for MSIX app", "Add additional information for MSIX
app", "App screenshots, images, and trailers for MSIX app", read 2026-11-21). The lengths at the end were counted by
script on 2026-11-21, in characters; recount a field after editing it. Copy what is inside each box, without the box.

Partner Center: the package declares only `en-us`, so add this language under Store listings > **Add/remove languages**
> **Manage additional languages** (Learn: "You can also create Store listings in additional languages which aren't
supported by your packages").

If the Store build ships without `wakeshot run`, delete feature 6 and the "Any command" line of the description before
pasting.

## Product name

```text
Wakeshot
```

## Description

Plain text: Learn asks for no HTML, code or URLs here; the links have their own fields.

```text
Wakeshot не даёт компьютеру с Windows уснуть, пока он чем-то занят, а потом отпускает его спать как обычно.

ИИ-агент за работой, долгая сборка или любая другая команда, или Keep awake в меню в трее: пока идёт хоть что-то из этого, компьютер не засыпает, даже если крышка ноутбука закрыта. Когда работа закончена, возвращаются ваши собственные настройки питания. Маленькое приложение в трее: не нужно разбираться в окнах и ничего доустанавливать.

Интерфейс приложения на английском языке.

ЧТО НЕ ДАЁТ КОМПЬЮТЕРУ УСНУТЬ
- ИИ-агенты: Claude Code, Codex CLI, Copilot CLI, Copilot in VS Code и OpenCode. Компьютер не засыпает, пока агент работает над вашей задачей или выполняет работу, которую сам запустил в фоне. Каждый агент проверен вживую. Wakeshot читает небольшие служебные файлы агента и никогда не меняет его настройки.
- Любая команда: запустите сборку, тесты или резервное копирование через команду wakeshot run, и компьютер не уснёт, пока команда не завершится. Код выхода команды сохраняется.
- Любой скрипт: небольшой файл удержания (hold file) не даёт компьютеру уснуть, пока работает указанный в нём процесс.
- Вы сами: пункт Keep awake в меню, на 30 минут, 1, 2 или 4 часа или пока не выключите, и Keep screen on, если экран тоже не должен гаснуть.

Переключатель Automatic в меню, включённый по умолчанию, отвечает за агентов, команды и файлы удержания. Keep awake работает в любом случае.

НОЧЬ С WAKESHOT
1. Вы даёте ИИ-агенту долгую задачу и уходите. В значке в трее загорается огонёк. Экран гаснет по своему обычному таймеру, ждёт только сон.
2. Вы закрываете крышку. Короткий сигнал сообщает, что ноутбук продолжает работать, и Wakeshot блокирует его: закрытый ноутбук никогда не работает разблокированным.
3. Ночью работа заканчивается. Wakeshot сразу возвращает ваши настройки крышки и сна. Через 5 минут без нажатий и движений мыши звучит тихий сигнал, и Wakeshot отправляет ноутбук в сон.
4. Утро. Вы открываете крышку и входите в систему. Уведомление сообщает, сколько компьютер проработал с закрытой крышкой и что его держало.
5. А если раньше села батарея? Когда заряд опускается ниже уровня, на котором Windows включает экономию энергии, Wakeshot отступает и возвращает ваши настройки.

ЧТО МЕНЯЕТСЯ НА КОМПЬЮТЕРЕ
Пока ничто не держит компьютер, Wakeshot ничего не меняет. Пока что-то держит, он просит Windows не усыплять систему и меняет три настройки активной схемы питания: действие при закрытии крышки (от сети и от батареи) на «Действие не требуется», а переход в спящий режим от батареи на «Никогда». Ваши значения возвращаются, когда работа закончена, при выходе из Wakeshot (Quit), при выходе из системы, при следующем запуске и при удалении. Если вы сами измените одну из этих настроек во время удержания, сразу победит ваше значение. Пункт Restore my power settings в меню возвращает всё сразу. Права администратора не нужны, другие приложения Wakeshot не трогает.

КОНФИДЕНЦИАЛЬНОСТЬ
Без учётной записи, без телеметрии и без сетевых запросов. Обновления приходят из Microsoft Store и ждут следующего запуска Wakeshot. Журнал остаётся на вашем компьютере и никогда не хранит ваши промпты и текст переписки.

ОГРАНИЧЕНИЯ
Пока не поддерживаются Cursor, Antigravity и локальные чаты самого VS Code: каждый из них может остановиться, не оставив признака, что работа закончена, а Wakeshot никогда не гадает по таймеру. Если во время удержания Windows аварийно завершит работу или пропадёт питание, ваши настройки вернутся при следующем запуске Wakeshot.

КАК НАЧАТЬ
После установки откройте Wakeshot один раз из меню «Пуск». Дальше он будет запускаться сам при каждом входе в систему. Значок может прятаться под стрелкой ^ на панели задач; первое уведомление подскажет, как оставить его на виду.

ТРЕБОВАНИЯ
Windows 11 версии 24H2 или новее, x64 или ARM64. Бесплатно, с открытым исходным кодом (MIT).
```

## What's new in this version

Leave it blank for the first submission (Learn: "If this is the first time you're submitting your app, leave this field
blank"). Kept for the first update, or if Partner Center asks:

```text
Первая версия в Microsoft Store. Тот же Wakeshot, что и на GitHub, только обновляет его Store. Обновление ждёт следующего запуска Wakeshot.
```

## Product features

One feature per box line, each into its own field (no bullets: the Store adds them).

```text
Компьютер не засыпает, пока Claude Code, Codex CLI, Copilot CLI, Copilot in VS Code или OpenCode работает над вашей задачей
Когда работа закончена, компьютер засыпает как обычно, а ваши настройки питания возвращаются
Ноутбук продолжает работать с закрытой крышкой, пока что-то его держит, и при этом блокируется
Keep awake из меню в трее: 30 минут, 1, 2 или 4 часа или пока не выключите
Keep screen on, если экран тоже не должен гаснуть
Команда wakeshot run не даёт компьютеру уснуть, пока идёт любая команда: сборка, тесты, резервное копирование
Файлы удержания позволяют любому скрипту не давать компьютеру уснуть, пока работает его процесс
Значок в трее показывает состояние, а подсказка называет, что держит компьютер
Настройки питания меняются только на время удержания, потом возвращаются ваши значения
Ваше собственное изменение настройки сразу побеждает
После окончания работы отправляет закрытый ноутбук в сон
Отступает, когда батарея садится ниже уровня экономии энергии Windows
Утром уведомление сообщает, сколько компьютер проработал с закрытой крышкой и что его держало
Меню следует светлой или тёмной теме панели задач
Без прав администратора, без учётной записи, без телеметрии
Бесплатно и с открытым исходным кодом (MIT)
```

## Screenshots

Upload from `packaging/store/screenshots/` in this order, each with its caption. Every language needs its own upload of
the same files (Learn).

| # | File | Caption |
|---|---|---|
| 1 | `1-tooltip-and-menu-light.png` | Пока работают два агента, подсказка называет обоих. Щелчок по значку открывает меню. |
| 2 | `2-keep-awake-dark.png` | Keep awake в меню: 30 минут, 1, 2 или 4 часа или пока не выключите. |
| 3 | `3-not-holding-then-holding-light.png` | Пока что-то держит компьютер, в значке горит огонёк. |
| 4 | `4-tooltip-and-menu-dark.png` | То же в тёмной теме: подсказка называет, что держит компьютер, а в меню все настройки. |
| 5 | `5-not-holding-then-holding-dark.png` | Ничто не держит: компьютер засыпает как обычно. Что-то держит: он не засыпает. |

The captions as plain text, one per line:

```text
Пока работают два агента, подсказка называет обоих. Щелчок по значку открывает меню.
Keep awake в меню: 30 минут, 1, 2 или 4 часа или пока не выключите.
Пока что-то держит компьютер, в значке горит огонёк.
То же в тёмной теме: подсказка называет, что держит компьютер, а в меню все настройки.
Ничто не держит: компьютер засыпает как обычно. Что-то держит: он не засыпает.
```

## Store logos and trailer

Logos come from `packaging/store/images/`. Trailer: leave it out of the first submission; why and what to upload later
are in `packaging/store/certification.md`, "The trailer". Its title, when it goes in:

```text
Wakeshot за 38 секунд
```

## Short description

Under "Supplemental fields". Learn: best under 270 characters.

```text
Компьютер не засыпает, пока работает ваш ИИ-агент. Потом он засыпает как обычно, а ваши настройки питания возвращаются. Не давать ему уснуть вручную можно в том же меню в трее, так что второе приложение не понадобится.
```

## Additional system requirements: Minimum hardware

One item per line, each into its own field. The Store also shows the Windows version from the package (`MinVersion`
10.0.26100.0).

```text
Windows 11 версии 24H2 (сборка 26100) или новее
Процессор x64 или ARM64
Для функций с крышкой нужен ноутбук
```

Recommended hardware: leave empty.

## Keywords

Up to 7, each up to 40 characters, at most 21 words in all (Learn). Store Policies 10.1.3: relevant, no pricing words,
no other product's name, so no agent names here.

```text
не засыпать
отключить спящий режим
не спать
закрытая крышка
ИИ-агент
агент для кода
не выключать экран
```

## Copyright and trademark info

```text
Copyright (c) 2026 Haik Asatryan. Названия продуктов являются товарными знаками их владельцев; Wakeshot с ними не связан.
```

## Additional license terms, Developed by

Leave both blank. Blank license terms mean the Store's Standard Application License Terms; the MIT license covers the
source on GitHub. Published by already shows Haik Asatryan.

## Properties (one set for all languages)

| Field | Value |
|---|---|
| Privacy policy URL | `https://haikasatryan.github.io/wakeshot/privacy.html` |
| Website | `https://haikasatryan.github.io/wakeshot/` |
| Support contact info | `https://github.com/HaikAsatryan/wakeshot/issues` |
| Category | Utilities + tools (Learn's name; the form may write it Utilities & tools), no subcategory |
| Secondary category | Developer tools (optional: it is where people look for tools that work beside builds and coding agents) |

## Lengths

Keywords: 7 of 7, 16 words of 21.

| Field | Limit | Length |
|---|---|---|
| Product name | picked from the reserved name | 8 |
| Description | 10000 | 3836 |
| What's new in this version | 1500 | 139 |
| Product feature 1 | 200 | 123 |
| Product feature 2 | 200 | 92 |
| Product feature 3 | 200 | 94 |
| Product feature 4 | 200 | 74 |
| Product feature 5 | 200 | 49 |
| Product feature 6 | 200 | 109 |
| Product feature 7 | 200 | 95 |
| Product feature 8 | 200 | 78 |
| Product feature 9 | 200 | 86 |
| Product feature 10 | 200 | 52 |
| Product feature 11 | 200 | 56 |
| Product feature 12 | 200 | 69 |
| Product feature 13 | 200 | 93 |
| Product feature 14 | 200 | 49 |
| Product feature 15 | 200 | 59 |
| Product feature 16 | 200 | 43 |
| Screenshot caption 1 | 200 | 84 |
| Screenshot caption 2 | 200 | 67 |
| Screenshot caption 3 | 200 | 52 |
| Screenshot caption 4 | 200 | 86 |
| Screenshot caption 5 | 200 | 78 |
| Trailer title | 255 | 21 |
| Short description | 1000 | 218 |
| Minimum hardware item 1 | 200 | 47 |
| Minimum hardware item 2 | 200 | 23 |
| Minimum hardware item 3 | 200 | 35 |
| Keyword 1 | 40 | 11 |
| Keyword 2 | 40 | 22 |
| Keyword 3 | 40 | 8 |
| Keyword 4 | 40 | 15 |
| Keyword 5 | 40 | 8 |
| Keyword 6 | 40 | 14 |
| Keyword 7 | 40 | 18 |
| Copyright and trademark info | 200 | 121 |

Short description: Learn shows the first 270 characters in some views.
