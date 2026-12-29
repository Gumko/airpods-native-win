# <img src="docs/logo.svg" width="32" height="32" align="absmiddle" alt="AirPods Native для Windows" /> AirPods Native для Windows

[English](README.md) | **Русский**

[![Release](https://img.shields.io/github/v/release/Gumko/airpods-native-win?style=flat-square&color=38bdf8)](https://github.com/Gumko/airpods-native-win/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/Gumko/airpods-native-win/total?style=flat-square&color=0ea5e9)](https://github.com/Gumko/airpods-native-win/releases)
[![CI](https://img.shields.io/github/actions/workflow/status/Gumko/airpods-native-win/ci.yml?style=flat-square&label=CI)](https://github.com/Gumko/airpods-native-win/actions)
[![License: MIT](https://img.shields.io/badge/License-MIT-34d399?style=flat-square)](LICENSE)
[![Platform](https://img.shields.io/badge/Windows%2011-24H2%E2%80%9326H2-0078d4?style=flat-square)](README.ru.md)
[![Pure Rust](https://img.shields.io/badge/Rust-100%25%20Pure%20Rust-f97316?style=flat-square)](Cargo.toml)
[![VirusTotal](https://img.shields.io/badge/VirusTotal-Scan%20Report-22c55e?style=flat-square)](https://www.virustotal.com/gui/file/9730158ea29d627bac34a5d36c95734b6121a2cf8ad6e0bbc50b93ed541f041a)

<p>
  <a href="#быстрый-старт">Быстрый старт</a> •
  <a href="#возможности">Возможности</a> •
  <a href="#сравнение">Сравнение</a> •
  <a href="#модели">Модели</a> •
  <a href="#архитектура">Как работает</a> •
  <a href="#безопасность">Безопасность</a> •
  <a href="#дорожная-карта">Дорожная карта</a> •
  <a href="llms.txt">llms.txt</a>
</p>

**Сверхлёгкая нативная интеграция Apple AirPods на 100% чистом Rust под Windows 11** — на базе нативного **Win32 + Direct2D + WASAPI + WinRT** (без Electron, без WebView2, без Python и без DLL-инъекций в `explorer.exe`).

AirPods Native объединяет виджет прямо на **панели задач левее системного трея (`^`)**, Acrylic-флайаут Windows 11, iOS-попап открытия кейса, полное двустороннее управление **Apple H2 AAP (`0x1001`) без Test Mode и с включённым Secure Boot**, а также встроенную вкладку **Studio** (AAC-ELD HD-микрофон и отслеживание движений головы).

![AirPods Native для Windows — Главная, вкладка H2 и попап кейса](docs/screenshot-showcase-ru.png)

<p align="center">
  <img src="docs/popup-preview.gif" width="360" alt="AirPods Native для Windows — Демонстрация анимированного 3D-попапа открытия кейса" /><br/>
  <sub><i>Живой Direct2D-попап в стиле iOS: 3D-вращение при открытии кейса → плавный переход к раздельному заряду L/R/Кейс при извлечении наушника → мгновенное скрытие при закрытии</i></sub>
</p>

---

<a id="быстрый-старт"></a>
## 🚀 Быстрый старт (меньше минуты)

### Вариант 1: Установка одной командой PowerShell (установщик `.exe`)
Скачай последний релиз напрямую с GitHub и запусти установщик (Rust не нужен):
```powershell
irm https://github.com/Gumko/airpods-native-win/releases/latest/download/AirPods-Setup.exe -OutFile AirPods-Setup.exe; .\AirPods-Setup.exe
```
Или скачай вручную из раздела [**Releases**](https://github.com/Gumko/airpods-native-win/releases/latest) (включая портативный BLE-архив `AirPods-Portable-BLE.zip` без установщика и админ-прав) и сверь `SHA256SUMS.txt` (`Get-FileHash .\AirPods-Setup.exe -Algorithm SHA256`).

> **Требования для полного Tier 1 AAP (`ANC` / `H2` / `< 50 мс` датчики уха / `Studio`):**
> 1. Предварительно сопряги AirPods в параметрах Bluetooth Windows 11.
> 2. Установи подписанный Microsoft [**usbip-win2**](https://github.com/vadimgrn/usbip-win2/releases) *(Secure Boot остаётся включённым, Test Mode не нужен)*.
> 3. *(Опционально, только для Studio HD-микрофона / Spatial Stereo)*: установи [**VB-CABLE**](https://vb-audio.com/Cable/).

**Совместимость.** Для MediaTek `13D3:3563` установщик оставляет родной драйвер и включает базовый режим BLE. Расширенные функции Tier 1 на этом адаптере пока недоступны. Подробности в [отчёте № 1](https://github.com/Gumko/airpods-native-win/issues/1). Без usbip-win2 виджет тоже работает в режиме BLE. После установки usbip-win2 на совместимом ПК запусти установщик повторно.

**Обновления.** При запуске виджет проверяет последний стабильный релиз через API GitHub. Если доступна новая версия, контур кнопки ⓘ переливается. На панели «О программе» можно нажать **Проверить обновления** без перезапуска. Если найдена новая версия, кнопка меняется на **Скачать** и открывает страницу актуального релиза. Установка выполняется вручную. Без сети виджет продолжает работать.

<details>
<summary><b>Вариант 2: Сборка из исходников или демо-просмотр UI (Rust Edition 2024)</b></summary>

```powershell
git clone https://github.com/Gumko/airpods-native-win.git
cd airpods-native-win

# Прогон всех юнит-тестов и строгого Clippy
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings

# Сборка релизных бинарников и установщика (target\installer\AirPods-Setup.exe)
.\scripts\build-installer.ps1
```
Посмотреть интерфейс и анимацию попапа без подключённых наушников:
```powershell
.\target\next\release\airpods.exe --demo
.\target\next\release\airpods.exe --preview-popup --pid=2030 --dark --seated --sequence
```

</details>

---

<a id="возможности"></a>
## ✨ Возможности

- **Виджет на панели задач и нативный UI Windows 11:**
  - **Сменить AirPods.** Нажмите на название наушников вверху панели или выберите **Сменить AirPods** в меню трея. Включите нужные наушники и выберите их в списке. Приложение при необходимости подключит стереовыход и назначит его устройством воспроизведения по умолчанию в Windows. Звук может ненадолго прерваться. При необходимости снова включите Studio.
  - **Стыковка левее системного трея (`^`):** живой заряд `L / R / Кейс`, молнии зарядки (`L⚡ 100% · R 100%`), текущий режим шумоподавления, 3 стиля (`Компактный`, `Минимальный`, `Подробный`), автостыковка рядом с другими виджетами и автоскрытие в полноэкранных играх.
  - **iOS/macOS попап открытия кейса:** плавная карточка Direct2D с картинками под конкретную модель, кольцами заряда и мгновенным скрытием при закрытии крышки.
  - **Acrylic-панель:** 4 вкладки (**Главная**, **H2**, **Studio**, **Настройки**), русский и английский язык, синхронизация с темой и акцентным цветом Windows 11, глобальные хоткеи (`Ctrl+Alt+A` панель, `Ctrl+Alt+P` связь, `Ctrl+Alt+N` шумодав).
- **Полный контроль Apple H2 (AAP L2CAP `0x1001`, Secure Boot ON):**
  - **Датчики уха `< 50 мс` и точность заряда 1%** для левого, правого наушника и кейса.
  - **Шумоподавление:** Выкл, Шумодав (ANC), Прозрачность и Адаптив + живой ползунок **Adaptive Audio (`0x2E`)** (`0%–100%`).
  - **Умные функции H2:** Шумодав на 1 ухо (`0x1B`), Единый режим 1/2 наушников, Распознавание речи (`0x28` + автоприглушение громкости Windows), Персонализированная громкость (`0x26`), Свайп громкости (`0x25`), выбор стороны микрофона (`0x01`).
  - **Настройка ножки и звуков:** цикл режимов при удержании (`0x1A`), скорость клика (`0x17`), длительность удержания (`0x18`), громкость системных звуков (`0x1F`), звуки кейса (`0x31`).
  - **Устройство и переименование:** запись нового имени прямо в память AirPods (`0x001A`) + отображение модели и серийников кейса/L/R (`0x1D`, строго в RAM, не пишутся в логи).
  - **1-клик Безопасный / Игровой режим:** чисто закрывает канал AAP L2CAP (переход на пассивный BLE) для жёстких kernel-античитов без разрыва звука Bluetooth.
- **Встроенный AirPods Studio (чистый Rust, 0% нагрузки в простое):**
  - **HD-микрофон AAC-ELD (`0x58`):** нативный декодер `fdk-aac-rs` без сброса стерео A2DP в глухой 16 кГц HFP, с фильтром 95 Гц, адаптивным шумодавом, AGC, живым уровнем сигнала и мгновенным Mute (через VB-CABLE).
  - **Отслеживание движений головы и Spatial Stereo (`0x17`).** Для AirPods Max 2 (служба RTBuddy 6) Studio запрашивает частоту 50 Гц, а для служб 14–16 — 100 Гц. Данные о положении головы передаются в **OpenTrack** (`UDP 127.0.0.1:4242`) или используются для **Spatial Stereo** (ITD/ILD, ширина сцены `50%–150%`, сброс центра).

![AirPods Studio и Настройки](docs/screenshot-studio-settings-ru.png)

- **Звук, эргономика и стабильность:**
  - **Автопауза SMTC:** ставит браузеры/плееры на паузу при снятии и возобновляет в пределах 5 минут (`Оба сняты / Один снят / Выкл`).
  - **Независимый Mute при снятии наушника:** настраиваемая опция (`Выкл / Оба сняты / Один снят`) для игр и приложений без SMTC.
  - **Защита от HFP:** не даёт Windows переключать звук AirPods в глухое моно Hands-Free, оставляя стерео A2DP и внешний микрофон ПК.
  - **Найти наушник (`L` / `R`):** WASAPI-сигнал поиска строго на стерео-выход AirPods (никогда в колонки ПК) с плавным нарастанием громкости и защитой слуха (автостоп/блокировка, если наушник в ухе).
  - **Уведомления о низком заряде:** системные уведомления Windows при `20%` и `10%` с гистерезисом (работают даже при скрытой иконке трея).
  - **Без заиканий A2DP:** смягчает агрессивный активный BLE-скан Windows во время воспроизведения, устраняя щелчки при вынимании/вставке второго наушника.

---

<a id="сравнение"></a>
## ⚖️ Почему AirPods Native?

| Возможность | AirPods Native (Rust) | MagicPods | wpods | AirPodsDesktop | ntpods |
| :--- | :---: | :---: | :---: | :---: | :---: |
| **Secure Boot ON и без Test Mode** | ✅ | ⚠️ Нюансы драйвера | ✅ | ✅ | ❌ Test Mode |
| **Виджет на панели задач левее `^`** | ✅ | ❌ Только трей | ❌ Только трей | ❌ Только трей | ❌ Только трей |
| **Полный H2 AAP (`0x1001` ANC / Адаптив / Ножка)** | ✅ | ✅ Платно / закрыто | ✅ | ❌ Только BLE | ✅ |
| **Встроенный AAC-ELD HD-мик + отслеживание движений головы** | ✅ | ❌ | ⚠️ Только мик | ❌ | ⚠️ Только мик |
| **100% чистый Rust + Direct2D (без Electron/Qt)** | ✅ | ❌ C#/UWP | ❌ C#/.NET | ❌ C++/Qt | ❌ C++ |
| **1-клик Игровой режим + 3-Strike Watchdog** | ✅ | ❌ | ⚠️ Базовый | N/A | ❌ |
| **100% бесплатный Open Source** | ✅ MIT | ❌ Платные модули | ✅ | ✅ | ✅ |

---

<a id="модели"></a>
## 🎧 Поддерживаемые модели AirPods

| Модель | Product ID | Картинки в попапе | Уровень поддержки |
| :--- | :---: | :---: | :--- |
| **AirPods 5 (Wireless Case)** | `0x2030` | ✅ | **Полный H2** *(проверено на живом железе)* |
| **AirPods 5** | `0x2036` | ✅ | H2 *(без свайпа громкости и динамика кейса)* |
| **AirPods 4 (ANC)** | `0x201B` | ✅ | H2 *(без свайпа громкости)* |
| **AirPods 4** | `0x2019` | ✅ | H2 без ANC |
| **AirPods Pro 3** | `0x2027` | ✅ | Полный H2 *(кроме пульсометра и слухового аппарата)* |
| **AirPods Pro 2 (USB-C / Lightning)** | `0x2024` / `0x2014` | ✅ | Полный H2 |
| **AirPods Pro (1st gen)** | `0x200E` | ✅ | Заряд, датчик уха, ANC / Прозрачность |
| **AirPods (1 / 2 / 3 gen)** | `0x2002` / `0x200F` / `0x2013` | ✅ | Заряд, датчик уха, автопауза, попап |
| **AirPods Max (USB-C / Lightning)** | `0x201F` / `0x200A` | Вектор | Заряд, датчик уха, ANC / Прозрачность |
| **AirPods Max 2** | `0x202D` | Вектор | Заряд гарнитуры, датчик ношения, ANC / Прозрачность, адаптивное аудио, отслеживание движений головы (50 Гц) |

**Заряд AirPods Max.** В режиме BLE гарнитура передаёт заряд с шагом 10%. Виджет помечает приблизительное значение знаком ≈ и показывает переданный процент без округления вверх (например, ≈90%). После получения пакета заряда по AAP значение показывается с точностью до 1% без знака ≈.

---

<a id="дорожная-карта"></a>
## 🗺️ Дорожная карта

- [x] Tier 0 BLE Continuity `0x07` + PnP + CoreAudio Anti-HFP + SMTC автопауза + виджет панели задач
- [x] Tier 1 AAP L2CAP `0x1001` без Test Mode (служба Windows SCM `WinUSB` + `usbip-win2` с 3-Strike Watchdog)
- [x] Полный контроль H2 (ANC, Adaptive Noise Level, Распознавание речи, Свайп, Цикл ножки `0x1A`, Скорость `0x17`, Удержание `0x18`, Громкость звуков `0x1F`, Звуки кейса `0x31`, Переименование `0x001A`, Серийники `0x1D`)
- [x] Встроенный AirPods Studio на чистом Rust (AAC-ELD HD-мик `fdk-aac-rs`, RTBuddy 50 или 100 Гц, OpenTrack UDP `:4242`, Spatial Stereo)
- [x] Поиск наушника (`L`/`R`), уведомления о низком заряде, независимый Mute при снятии, установщик Inno Setup и CI
- [ ] Опциональная настройка «Своей прозрачности» (Headphone Accommodations DSP)
- [ ] Настраиваемые глобальные горячие клавиши в Настройках
- [ ] Отдельные PNG-картинки попапа для AirPods Max

---

## 💡 Частые сценарии и FAQ

**Переключение между сопряжёнными наушниками.** Для работы с прокси обновите и приложение, и службу Tier 1. Обе пары должны использовать один адаптер. Служба закрывает прежний канал AAP и меняет наушники без перезапуска адаптера. Studio останавливается. Игровой режим сохраняется. При выключенной службе выбор меняет только источник показаний и вывод звука. Выбор действует в течение текущего сеанса.

Если обнаружены две пары одной модели, до конца сеанса приложение игнорирует анонимные BLE-пакеты этой модели. Для показаний заряда и датчиков ношения нужен канал AAP выбранной пары. Открытие кейса по BLE не вызывает всплывающее окно.

После сопряжения в Windows нажмите **Обновить**. В списке видны модели с подтверждённым Bluetooth-адресом и уникальным контейнером аудиоустройства. Если наушники спят или заняты звонком, включите их или завершите вызов. Для приложений с явно выбранным аудиоустройством может понадобиться сменить выход отдельно.

<details>
<summary><b>Раскрыть частые вопросы, работу в играх и аварийное восстановление Bluetooth</b></summary>

- **Игры с жёсткими kernel-античитами (Vanguard, EAC, FACEIT, BattlEye):** Secure Boot остаётся включённым, Test Mode не используется. Для полной изоляции включи **Безопасный / Игровой режим** во вкладке **H2** — канал AAP закроется в 1 клик (останется только пассивный BLE) без разрыва звука.
- **Внешний микрофон ПК для экономии батареи AirPods:** держи **Защиту от HFP** включённой, а **Studio → HD Микрофон** выключенным. Наушники останутся в чистом стерео A2DP, а Discord/игры будут работать через микрофон ПК.
- **Геймпад Xbox, мышь и клавиатура на том же Bluetooth-адаптере:** `airpods-hci-service` перехватывает только ACL-соединение AirPods и приватный CID `0x7F01`; остальные Bluetooth-устройства проходят байт-в-байт без изменений.
- **Аварийное восстановление штатного Bluetooth вручную:** при остановке службы OEM-драйвер возвращается автоматически. Для ручного отката запусти PowerShell от имени Администратора:
  ```powershell
  & 'C:\Program Files\AirPodsWin\airpods-hci-service.exe' --setup restore
  # или из репозитория:
  .\scripts\EMERGENCY-RESTORE-BLUETOOTH.ps1
  ```
- **Для AI-агентов и краулеров:** см. [llms.txt](llms.txt).

</details>

---

<a id="архитектура"></a>
## ⚙️ Как это работает

Проект разделён на два изолированных Rust-бинарника (фоновая служба HCI-прокси и настольный UI), общающихся через защищённый Named Pipe (`\\.\pipe\airpods-aap-v1`).

```mermaid
flowchart LR
  BT["USB Bluetooth адаптер<br/>(штатный winusb.inf)"] <-->|"WinUSB + 3-Strike Watchdog"| SVC["airpods-hci-service<br/>(Служба Windows SCM)"]
  SVC <-->|"USB/IP 127.0.0.1:3240<br/>(подписанный usbip-win2)"| WIN["Стек Bluetooth Windows<br/>(A2DP, Xbox, Мыши, BLE)"]
  SVC <-->|"Канал AAP L2CAP 0x1001<br/>Named Pipe IPC (SDDL)"| APP["airpods.exe<br/>(Win32 + Direct2D UI)"]
  APP --> UI["Виджет · Панель · iOS Попап"]
  APP --> AUD["WASAPI · SMTC · Anti-HFP · Поиск L/R"]
  APP --> STU["AirPods Studio<br/>(AAC-ELD Мик · RTBuddy 50/100 Гц · Spatial)"]
```

1. **Tier 0 (`BleOnly` — без драйверов):** работает сразу через WinRT BLE Continuity `0x07`, Windows PnP, CoreAudio и SMTC.
2. **Tier 1 (`UsbIpHci` — полный AAP):** `airpods-hci-service` временно привязывает USB-Bluetooth к встроенному в Windows `winusb.inf`, проксирует USB-трафик локально на `127.0.0.1:3240` в подписанный Microsoft `usbip-win2` и мультиплексирует только приватный канал AAP L2CAP (`PSM 0x1001`).
3. **3-Strike Watchdog:** при остановке службы или 3 аварийных завершениях за 10 минут автоматически возвращает оригинальный OEM-драйвер Bluetooth (`oem*.inf` / `BTHUSB`).

---

<a id="безопасность"></a>
## 🛡️ Безопасность и отчёты антивирусов

> Подробности: **[SECURITY.md](SECURITY.md)** — каждый GitHub Release автоматически публикует `SHA256SUMS.txt`, ссылку на отчёт VirusTotal и ссылку на песочницу Hybrid Analysis в [**Releases**](https://github.com/Gumko/airpods-native-win/releases/latest).

| Критерий | Статус | Подробности |
| :--- | :--- | :--- |
| **Microsoft Defender (`MpCmdRun.exe`)** | ✅ **0 угроз** | Чистая локальная проверка `AirPods-Setup.exe` (нативный Rust `--setup`, без PowerShell) |
| **VirusTotal** | ✅ **[Открыть отчёт (`v0.4.18`)](https://www.virustotal.com/gui/file/9730158ea29d627bac34a5d36c95734b6121a2cf8ad6e0bbc50b93ed541f041a)** | Автоматическая отправка из `release.yml` для каждого релиза |
| **Hybrid Analysis** | ✅ **[Отчёт песочницы (`v0.4.18`)](https://hybrid-analysis.com/sample/9730158ea29d627bac34a5d36c95734b6121a2cf8ad6e0bbc50b93ed541f041a)** | Автоматический анализ в Falcon Sandbox на странице каждого релиза |
| **Secure Boot и целостность ядра** | ✅ **Secure Boot ON** | Без самоподписных драйверов ядра и без Test Signing Mode |
| **SHA-256 (`AirPods-Setup.exe`)** | ✅ **Авто-проверка** | Точный хэш в `SHA256SUMS.txt` на странице каждого [**Релиза**](https://github.com/Gumko/airpods-native-win/releases/latest) |
| **Приватность** | Без телеметрии | При запуске виджет запрашивает версию на GitHub. Звук и идентификаторы устройств не отправляются. |
| **Доступ к Named Pipe** | ✅ **Жёсткий SDDL** | Только активный интерактивный пользователь + LocalSystem/Admin (`IU`/`SY`/`BA`) |
| **Исходный код и тесты** | ✅ **123/пройдены** | 100% открытый Rust workspace, `cargo clippy -- -D warnings` (0 предупреждений) на Windows CI |

*Примечание:* поскольку open-source установщик `AirPods-Setup.exe` не подписан платным коммерческим EV-сертификатом, Windows SmartScreen может показать предупреждение о неизвестном издателе. Можно сверить `SHA256SUMS.txt` или собрать бинарники локально из исходников (`.\scripts\build-installer.ps1`).

---

## ⭐ Star History

[![Star History Chart](https://api.star-history.com/svg?repos=Gumko/airpods-native-win&type=Date)](https://www.star-history.com/#Gumko/airpods-native-win&Date)

---

## 🤝 Участие в разработке

Пулл-реквесты, тесты на других моделях AirPods и баг-репорты приветствуются!
- Прочитай [CONTRIBUTING.md](CONTRIBUTING.md) и [Code of Conduct](CODE_OF_CONDUCT.md)
- Создай [Bug Report](https://github.com/Gumko/airpods-native-win/issues/new?template=bug_report.yml) или [Feature Request](https://github.com/Gumko/airpods-native-win/issues/new?template=feature_request.yml)

### 🐞 Нашёл баг? Приложи лог
1. Открой `%LOCALAPPDATA%\AirPodsWin\airpods.log` (ротация на 2 МБ; серийники и Bluetooth MAC-адреса в лог не попадают).
2. Если проблема в службе, приложи также `%ProgramData%\AirPodsWin\last-service-error.txt` и вывод `airpods-hci-service --status`.
3. Создай [Bug Report](https://github.com/Gumko/airpods-native-win/issues/new?template=bug_report.yml), указав модель AirPods, сборку Windows 11 и модель Bluetooth-адаптера.

> Если **AirPods Native для Windows** сделал твои AirPods по-настоящему удобными на ПК — поставь репозиторию ⭐, это поможет другим найти проект!

---

## 🙏 Благодарности и открытые источники

<details>
<summary><b>Open-source проекты, исследования протокола и библиотеки</b></summary>

- [kavishdevar/librepods](https://github.com/kavishdevar/librepods) · [FPNDev/wpods](https://github.com/FPNDev/wpods) · [SpriteOvO/AirPodsDesktop](https://github.com/SpriteOvO/AirPodsDesktop)
- [steam3d/MagicPods-Windows](https://github.com/steam3d/MagicPods-Windows) · [arctumn/ntpods](https://github.com/arctumn/ntpods) · [renanleonel/windows-taskbar-battery](https://github.com/renanleonel/windows-taskbar-battery)
- [vadimgrn/usbip-win2](https://github.com/vadimgrn/usbip-win2) · [elementarystream/fdk-aac-rs](https://github.com/elementarystream/fdk-aac-rs)

</details>

---

## ☕ Поддержать проект

AirPods Native для Windows — 100% бесплатный open-source проект. Если он оказался полезен, добровольные донаты всегда приветствуются:

| Монета / Сеть | Адрес |
| :--- | :--- |
| **USDT (TRC-20)** | `TATdZicvZd18KQ3L8MqtNuw2t9cLL4WmKu` |
| **TON / GRAM** | `UQApB3sRWs_IygkQLdPznIDHQcECTC6AC2oW_wUp1YZPibsx` |
| **Bitcoin (BTC)** | `bc1qa9p2t2fckj7u2ld22yk6xye5du0pg9r80c6n43` |
| **Ethereum (ETH)** | `0xCF6d5504aBb02763bc150011015baDCcfd70FBbd` |

---

## 📄 Лицензия

MIT — см. [LICENSE](LICENSE). Сторонние лицензии (`fdk-aac-rs` Fraunhofer FDK AAC) и источники графики попапа описаны в [`crates/airpods-app/assets/NOTICE.md`](crates/airpods-app/assets/NOTICE.md).

*Apple и AirPods являются торговыми марками Apple Inc. Проект является независимой open-source утилитой и не аффилирован с Apple Inc.*
