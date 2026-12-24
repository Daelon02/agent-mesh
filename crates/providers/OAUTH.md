# Налаштування OAuth для Agent Mesh

## Вхід у браузері

У **Chats** виберіть агента й натисніть **Login**. У системному браузері
виберіть акаунт і підтвердьте доступ. Дочекайтеся **Signed in**, закрийте
вкладку й виберіть модель в Agent Mesh. Код і токени копіювати не потрібно.
У разі помилки каталогу після входу натисніть **Refresh Models**.

- **ChatGPT** використовує [динамічну реєстрацію OpenAI](https://developers.openai.com/siwc/token-sharing-open-source/sign-in).
  Залиште стандартний шаблон порожнім. Виданий ідентифікатор клієнта
  зберігається в системному сховищі разом із токенами.
- Gemini та Claude в Agent Mesh використовують [локальні клієнти підписок](README.md).
  Поля Gemini і ClaudeDesktop у старих конфігураціях не керують цими підключеннями.

## Ручні налаштування

Перший запуск створює `<app_data>/oauth_providers.json`. Змінна
`AGENT_MESH_OAUTH_CONFIG` задає інший шлях до файлу. Зміни зчитуються
під час наступного запиту. Редагуйте лише записи потрібних провайдерів.
У **Logs & Diagnostics** позначка **Configured** означає, що поля пройшли
локальну перевірку. Видачу дозволів перевіряйте через **Login** і **Refresh Models**.

## Публічний клієнт

Потрібна реєстрація, яка дозволяє Authorization Code з PKCE S256 і локальним
поверненням на `http://127.0.0.1:<port>/callback`. Для динамічного порту залиште
`callback_port` рівним 0. Для фіксованого порту вкажіть таке саме число в реєстрації
та у файлі. Таймаут становить 180 секунд. Протокол відповідає схемі
[нативного входу через браузер](https://datatracker.ietf.org/doc/html/rfc8252).

Публічні параметри стандартних інтеграцій надходять під час збірки через
`AGENT_MESH_PUBLIC_OAUTH_PRESETS` з [конфігурації Cargo](../../.cargo/config.toml).
У файл збірки не додавайте персональних даних, виданих ID чи секретів.
Порожні шаблони попередньої версії також підтримуються. Можна вказати
`callback_port` без заміни решти параметрів.

Для власної інтеграції вкажіть виданий `client_id`, три HTTPS-адреси без параметрів
чи фрагментів, список `scopes` та `protocol`. В `api_base_url` включіть версію
API. `models_path` задається відносно цієї адреси. Для додаткових параметрів
авторизації є `audience` та `extra_auth_params` (рядкові пари). Вміст останніх
потрапляє до URL браузера. Не записуйте сюди паролі, токени або секрети клієнта.

| Запис | Протокол | POST відносно бази |
| --- | --- | --- |
| `ChatGpt` | `OpenAiResponses` | `responses` |
| Сумісний сервіс | `OpenAiChatCompletions` | `chat/completions` |
| `Gemini` | `GeminiGenerateContent` | `models/{model}:streamGenerateContent?alt=sse` |
| `ClaudeDesktop` | `AnthropicMessages` | `messages` |

### ChatGPT

Для [відкритої реєстрації ChatGPT](https://developers.openai.com/siwc/token-sharing-open-source/sign-in)
використайте початковий ідентифікатор реєстрації з документації OpenAI.
Заповніть `authorize_url` як `https://auth.openai.com/api/accounts/authorize`,
`token_url` як `https://auth.openai.com/api/accounts/oauth/token`, а
`oidc_issuer` як `https://auth.openai.com`. Задайте `https://api.openai.com/v1`
для `api_base_url` і `extra_auth_params.resource`. Додайте
`extra_auth_params.agent_name_hint` зі значенням `Agent Mesh`. Це вмикає
динамічну реєстрацію зі сталим ID інсталяції та перевіркою підпису ID-токена
через OIDC discovery і JWKS. Використовується RS256.

Запитайте `openid`, `profile`, `email`, `offline_access`, `resource.invoke`
та `chatgpt.tokens.use.direct`. Доступ залежить від дозволів конкретного
акаунта. Для цього сценарію використовуйте [Responses та каталог models](https://developers.openai.com/siwc/token-sharing-open-source/models-and-inference).

## Зберігання і вихід

Кожен новий OAuth-агент отримує окремий локальний `account_key`. Під ключем
`oauth_<provider>_<account_key>` у системному сховищі зберігаються токени
та прив’язка до конфігурації. Зміна сервера, клієнта або дозволів потребує
повторного входу. У Linux потрібна запущена служба Secret Service.

**Logout** видаляє локальні токени. Відкликати дозвіл на стороні провайдера
можна в налаштуваннях відповідного акаунта. Перед видаленням агента вийдіть
з нього. Історія зберігається локально в SQLite. Для генерації надсилаються
системна інструкція, завершені пари реплік цього чату та нове повідомлення.
