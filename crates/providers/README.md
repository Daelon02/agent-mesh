# Провайдери Agent Mesh

Усі провайдери реалізують `AgentProvider`. Провайдер отримує вже обраний
транспорт. Помилка локального моста не перемикає чат на інший акаунт.

## Потік відповіді

`ChatRequest::new(prompt)` починає окрему розмову. Для продовження передайте
`external_thread_id` з попереднього `StreamOutput` цього чату. Поле `model`
приймає `ModelId` із `list_models()`. Для браузера та CLI непорожня
`system_prompt` додається до тексту запиту як звичайна інструкція.

Для живих оновлень передайте `Some(tx)` у `request.events` і читайте
обмежений канал Tokio одночасно з виконанням `stream_reply`. Подія
`ExternalThreadBound` повідомляє про новий ID. Додавайте `Delta` до чернетки.
Коли надійде `Done`, замініть чернетку значенням `full_text`, оскільки
браузер іноді переформатовує попередній фрагмент Markdown. Без каналу
метод поверне підсумковий текст і ID розмови після завершення.

Для скасування викличте `cancel.cancel()` і дочекайтесь результату
`Err(AppError::Cancelled)`. Це дає CDP час натиснути Stop і закрити
вкладку. HTTP-клієнт припиняє читання, а міст має зупиняти генерацію
після відключення клієнта. Процес CLI завершується при скиданні запиту.

## Локальний міст

`AntigravityProvider::new(&auth_mode)` читає `AuthMode::LocalDesktop.endpoint`.
Для `None` використовується `AGENT_MESH_ANTIGRAVITY_URL`.
`ClaudeDesktopProvider::new(ClaudeTransport::LocalDesktop { endpoint })`
використовує вказану адресу. Обидва варіанти очікують локальний HTTP-міст
із наведеним нижче контрактом Agent Mesh. Сервер моста запускається окремо.
Базовий URL може містити префікс шляху. Дозволено loopback без облікових
даних, параметрів запиту та фрагмента. Проксі й перенаправлення вимкнені.

| Метод і відносний шлях | Призначення |
| --- | --- |
| `GET models` | Перевірка доступності й перелік моделей |
| `POST conversations` | Створення розмови й передача першого запиту |
| `POST conversations/{external_thread_id}/messages` | Наступний запит у цій розмові |

Приклад списку моделей

```json
{"models":[{"id":"example","display_name":"Example","tier_hint":null}]}
```

Обидва POST приймають JSON. Для наступного запиту вкажіть ID також у тілі.

```json
{"prompt":"Привіт","system_prompt":null,"model":"example","external_thread_id":null}
```

Відповідь передається як NDJSON або SSE з одним JSON-об’єктом на рядок
`data:`. Нова розмова обов’язково отримує ID до завершення потоку.
Без `done` чи SSE-маркера `[DONE]` відповідь вважається обірваною.

```jsonl
{"type":"external_thread_bound","external_thread_id":"thread-1"}
{"type":"delta","text":"Вітаю"}
{"type":"delta","text":"!"}
{"type":"done","full_text":"Вітаю!"}
```

## Antigravity CLI

Якщо встановлено [agy з підтримкою headless mode](https://antigravity.google/docs/cli/headless/),
можна явно обрати `AntigravityProvider::from_cli(executable, project)`.
Передайте абсолютні шляхи до довіреного виконуваного файла `agy` і каталогу
проєкту. Адаптер читає `agy models`, передає запит через stdin у форматі
`stream-json` і використовує `--conversation` для продовження. Повноваження
CLI на роботу з проєктом визначаються налаштуваннями самого CLI.

## Chrome

Створіть `ChatGptChromeProvider::new(app_data, profile_name)` або оберіть
`ClaudeTransport::Chrome { app_data, profile_name }`. За потреби вкажіть
виконуваний файл через `AGENT_MESH_CHROME_PATH`. Викличте
`open_login_browser()`, увійдіть вручну з OAuth/2FA і залиште вікно
відкритим. Використовуйте окремі назви профілів для різних акаунтів.

Дані Chrome зберігаються у `<app_data>/chrome-profiles/{chatgpt|claude}/<profile_name>`.
Chrome призначає вільний порт. Клієнт звіряє ідентифікатор браузера
з файлом профілю та працює тільки з власною новою вкладкою.

При першому зверненні створюється `<app_data>/chrome_selectors.json`.
Зміни CSS-селекторів застосовуються з наступної операції. Для перевірки
моделей адаптер відкриває меню та підменю і читає доступні для вибору
опції. Фактичний список залежить від акаунта й версії вебінтерфейсу.

Для перевірки DOM без входу в акаунт виконайте
`cargo test --release -p providers --features chrome-smoke --lib`.
Ця перевірка запускає headless Chrome із тимчасовим профілем і локальним HTML.
