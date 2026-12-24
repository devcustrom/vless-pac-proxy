# Плагины и расширение

`wireproxy-control` — один бинарник, но внутренние функции разделены на плагины.
Плагин — это модуль бэкенда + флаг в SQLite (`wireproxy.db`, `settings`) +
карточка/вкладка в панели.
Выключенный плагин не запускает свои слушатели и не влияет на трафик.

## Существующие плагины

| Плагин | Что делает | Флаг в настройках |
| --- | --- | --- |
| Локальные домены | HTTP :80 / HTTPS :443, SNI, WebSocket, свой CA | `localDomainsEnabled` (по умолчанию `false`) |
| Telegram-прокси | MTProto → WS/WireGuard/VLESS/direct, tg-ws-proxy sidecar | `telegramEnabled` (по умолчанию `false`) |
| WireGuard-канал | wireproxy, несколько конфигов | `wireguardEnabled` (по умолчанию `true`) |
| Xray-канал | VLESS/VMess/Trojan/SS | `xrayEnabled` (по умолчанию `true`) |
| Умный прокси | маршрутизация по доменам на :8081 | всегда включён (ядро) |
| Списки доменов | itdog + Re-filter RKN, PAC | всегда включён (ядро) |
| Пул VLESS/VMess/Trojan/SS | подписки, live-проверка, ротация | всегда включён (ядро) |

Отключить плагин можно в панели: вкладка **«Настройки»** → «Плагины»,
либо через API:

```bash
curl -X POST -H "X-WPC: 1" -H "Content-Type: application/json" \
  -d '{"localDomains": false}' http://127.0.0.1:8080/api/plugins
```

При включении можно сразу задать домен панели (он привязывается к порту
панели и заменяет прежнюю привязку):

```bash
curl -X POST -H "X-WPC: 1" -H "Content-Type: application/json" \
  -d '{"localDomains": true, "panelDomain": "panel.localhost"}' \
  http://127.0.0.1:8080/api/plugins
```

Ответ содержит `panelDomain`, `caTrusted`, `httpError`, `httpsError`.
Первый запуск предлагает включить плагин; отказ сохраняется в
`onboardingDone`, чтобы мастер не появлялся снова. Старые установки с уже
включённым плагином помечаются пройденными автоматически.

Текущее состояние плагинов есть в `/api/status` → `plugins`.

## Обход DPI (ByeDPI)

Отдельный плагин Zapret удалён. Обход DPI — часть ядра: единый каталог
стратегий Zaprett `byedpi`, движок `ciadpi` (ByeDPI) через платформенный
адаптер, автоподбор под проблемный домен и глобальный fallback. Включается
глобальным выключателем `dpiEnabled` во вкладке «Обход DPI» / конфиге роутера;
ручной выбор стратегии из основного UI убран. API `/api/zapret` отвечает `410
Gone`. Подробности — [docs/PRODUCT.md](docs/PRODUCT.md) и
[docs/PLATFORMS.md](docs/PLATFORMS.md).

## Telegram-прокси

Плагин управляет headless-sidecar `tgws-proxy` (vendored MIT-ядро
`Flowseal/tg-ws-proxy`) и отдельным MTProto-listener’ом на `127.0.0.1:1443`.
Внутри sidecar порядок путей задаёт менеджер:

- `direct` — WS/TCP напрямую к DC Telegram (явный пункт «Пробовать напрямую»);
- `wg` — HTTP CONNECT через wireproxy `127.0.0.1:25345`;
- `vless` — HTTP CONNECT через xray `127.0.0.1:25346`.

Пресеты: `auto` (`direct → WireGuard → VLESS` при включённом direct),
`vpn-first`, `direct-only`, `vpn-only`. При выключенном direct используются
только VPN-пути; прямой TCP-пробник в панели показывает доступность DC без
TLS/WS.

API: `GET /api/telegram`, `POST /api/telegram` (`enable`, `disable`,
`restart`, `set`, `probe`, `probe-direct`, `check-update`, `ensure-sidecar`,
`rotate-secret`), `POST /api/telegram/link` (полная `tg://`-ссылка, только с
`X-WPC: 1`). Автообновление sidecar проверяет манифест раз в 6 часов,
скачивает с проверкой sha256 и перезапускает прокси. Секрет хранится в
`wireproxy.db`, маскируется в статусе и вырезается из логов sidecar. Сборка
sidecar и ограничения — в [TELEGRAM.md](TELEGRAM.md).

## Как устроен плагин локальных доменов

1. `src/net/local_proxy.rs` — HTTP/HTTPS-слушатели, разбор `Host`/SNI,
   реверс-прокси на loopback, WebSocket.
2. `src/local_tls.rs` — локальный CA и сертификаты (rcgen).
3. `src/local_hosts.rs` — `hosts-entries.txt` и скрипты синхронизации hosts.
4. `AppState.local_domains`, `local_http_error`, `local_https_error`,
   `tls_config`, `local_proxy_stop`.
5. API: `/api/local-domains`, `/probe`, `/hosts`, `/api/plugins`.
6. UI: `web/src/components/LocalDomainsCard.vue`, раздел
   «Локальные домены» (`/domains/local`). Маршрутизация доменов — отдельный
   постоянный раздел ядра `/routing` (`DomainRoutingCard.vue`), не часть
   этого плагина.

Запуск/остановка:

```rust
crate::net::local_proxy::start(&state); // идемпотентно
crate::net::local_proxy::stop(&state);  // закрывает слушатели, освобождает порты
```

При включении плагин добавляет домены в исключения системного прокси,
чтобы браузер не отправлял их в :8081.

## Как добавить новый плагин

1. **Модуль.** Создайте `src/my_plugin.rs`, публичные `start(&Arc<AppState>)`
   и `stop(&Arc<AppState>)`. Долгоживущие задачи запускайте через `tokio::spawn`
   и храните `watch`/`oneshot` канал остановки в `AppState`.
2. **Настройки.** Добавьте поле в `src/settings.rs`:

   ```rust
   #[serde(rename = "myPluginEnabled", default = "default_true")]
   pub my_plugin_enabled: bool,
   ```

   `AppState::update_settings` сохраняет настройки в SQLite одной
   транзакцией; старые `settings.json` импортируются один раз при миграции.
3. **Состояние.** При необходимости добавьте поля в `AppState` и инициализацию
   в `AppState::new`.
4. **API.** В `src/api/mod.rs` добавьте маршруты. Все POST требуют заголовок
   `X-WPC: 1`; guard уже проверяет Host и токен. Отдавайте JSON, ошибки —
   `StatusCode::BAD_REQUEST` + `{"error": "..."}`.
5. **Плагины.** В `/api/status` добавьте `plugins.myPlugin`.
   В `/api/plugins` обработайте `myPlugin` так же, как `localDomains`:
   сохраните настройку, вызовите `start`/`stop`. Переключатели живут во
   вкладке «Настройки», а не в карточке самого плагина.
6. **UI.** Создайте карточку в `web/src/components/`, подключите её во вкладке
   `App.vue`, читайте состояние из `store.status.plugins`.
7. **Безопасность.** Внешние запросы — только http/https, проверяйте host через
   `net::dns_guard` (loopback/private/reserved запрещены). Не логируйте ключи и
   пароли. Данные — только через `paths::in_dir` внутри каталога данных.
8. **Тесты.** Добавьте юнит-тесты парсеров/валидаторов в модуль; сетевые
   проверки — вручную или в отдельном интеграционном сценарии.

## Как добавить VPN-протокол

Протоколы живут в `src/vless/link.rs`:

1. Добавьте `parse_<proto>` (валидация полей, `ParsedLink`), ветку в `parse_any`.
2. В `build_outbound` соберите outbound для Xray (или другого движка).
3. Разрешите схему в `parse_subscription_links` (`src/vless/pool.rs`).
4. Добавьте тест: парсинг + `build_outbound` содержит нужный `protocol`.
5. UI-подписи (`VLESS / SS`) обновите в `VlessCard.vue` и README.

Уже поддержаны: `vless://` (Reality/TLS/ws/grpc), `vmess://` (base64 JSON),
`trojan://`, `ss://` (SIP002 и legacy). Новые протоколы автоматически
попадают в общий пул, live-проверку и автопереключение.

## Пул конфигов

В карточке «Пул конфигов» две кнопки импорта из
[igareck/vpn-configs-for-russia](https://github.com/igareck/vpn-configs-for-russia):

- **BLACK** — обычные VLESS/SS-конфиги для обхода блокировок;
- **WHITE (CIDR/SNI)** — конфиги для сетей, где разрешён только белый список
  CIDR/SNI.

Импорт идемпотентен по имени файла: повторное нажатие не дублирует подписки.
После импорта сразу запускается проверка пула. Активный конфиг помечается
бейджем «активен»; перед применением («Использовать») он перепроверяется
живым трафиком.

## Несколько WireGuard-конфигов

Профили лежат в `wireproxy.db`, активный материализуется в `wg.conf`.
API: `GET /api/wg/configs`, `POST /api/wg/configs` с действиями
`add | use | remove | test`. Перед применением тест поднимает временный
wireproxy на :26249/:26250 и проверяет реальный трафик. Тест и выбор — в
карточке WireGuard (вкладка «Конфиги»).

## Отладка

- `manager.log` в каталоге данных — запуск движков, ошибки, переходы каналов.
- `/api/status` — полное состояние (каналы, плагины, пул, списки).
- `npm run dev` в `web/` — панель на :5173 с проксированием `/api` на :8080.


## OpenVPN (ресурсы организаций)

Плагин управляет несколькими OpenVPN-профилями одновременно. Каждый профиль
предназначен для доступа к своим ресурсам организации (например, внутренний
GitLab) и не должен перехватывать чужой трафик.

- Флаг в настройках: `openvpnEnabled` (по умолчанию `false`).
- API: `GET/POST /api/openvpn/configs` (actions: `add|update|remove|start|stop|restart`).
  Переключение плагина — `POST /api/plugins` с полем `openvpn`.
- Данные: профили хранятся в SQLite (`openvpn_profiles`), исходный `.ovpn`
  сохраняется целиком (секреты не логируются и не выводятся в статус).
- Ресурсы профиля: CIDR/хосты, которые должны идти через этот туннель.
  Wireproxy применяет **только** эти ресурсы. Маршруты/redirect-gateway из
  конфига не применяются автоматически (`route-nopull` + управляемые маршруты),
  поэтому два профиля можно запускать одновременно без конфликтов default-route.
- Движок OpenVPN: на Windows wireproxy скачивает официальный MSI OpenVPN,
  проверяет sha256 и извлекает `openvpn.exe` + DLL в каталог данных (как и
  другие движки). Можно указать свой бинарник через `WPC_OPENVPN_BIN`.
  На Linux/NanoPi используется системный пакет `openvpn` (opkg/apt).
- Для старта нужны права на создание TUN/маршрутов (администратор/root).
- NanoPi: тот же механизм (wireproxy управляет профилями сам). Перед выкладкой
  проверять в изолированном netns/тестовом каталоге и не ломать сеть; после
  выкладки проверить доступность `opencode.ai`.
