# gf

CLI `gf` и локальный MCP-сервер `gf-mcp` для работы с запросами на слияние в GitFlic Cloud. Оба написаны на Rust и используют Git из `PATH`.

## Использование

Утилита читает существующий `~/.config/gitflic/api-header`. В файле должна быть одна строка формата `Authorization: token <токен>`. На Windows `~` соответствует домашнему каталогу пользователя (`%USERPROFILE%`). Заголовок отправляется только на `https://api.gitflic.ru`. HTTP-перенаправления отключены.

Запускайте команды из рабочей копии. Проект определяется по `origin` в формате `git@gitflic.ru:owner/project.git`, `ssh://git@gitflic.ru/owner/project.git` или `https://gitflic.ru/project/owner/project.git`.

```text
gf project check
gf mr list
gf mr list --state all --limit 100
gf mr view 9
gf mr create
gf mr create --title "Исправить фильтр" --body "Описание изменений"
gf mr create --base release --title "Исправить фильтр"
```

`gf mr list` по умолчанию показывает до 30 открытых запросов. Поддерживаются `open`, `closed`, `merged` и `all`. Результаты собираются по страницам GitFlic до достижения лимита или конца списка.

`gf mr create` использует текущую локальную ветку и ветку проекта по умолчанию. Флаг `--base` задаёт другую целевую ветку. Если открытый MR между этими ветками уже есть, команда выводит его ссылку. Для нового MR локальный `HEAD` должен совпадать с опубликованным коммитом. Исходная ветка сохраняется после слияния.

При запуске без `--title` в терминале команда предлагает заголовок последнего коммита и запрашивает описание. Для скриптов передайте `--title` и при необходимости `--body`.

## MCP-сервер

Добавьте сервер в конфигурацию MCP-клиента. Путь в `--repo` указывает на рабочую копию GitFlic, с которой будет работать сервер.

```json
{
  "mcpServers": {
    "gitflic": {
      "command": "/absolute/path/to/gf-mcp",
      "args": ["--repo", "/absolute/path/to/my-repository"]
    }
  }
}
```

На Windows укажите абсолютный путь к `gf-mcp.exe`. На Linux используйте `gf-mcp`. Сервер общается с клиентом через `stdio` и читает тот же файл авторизации, что и CLI.

| Инструмент | Аргументы |
| --- | --- |
| `project_check` | Без аргументов |
| `mr_list` | `state` и `limit` по желанию, максимум 100 записей |
| `mr_view` | `number` |
| `mr_create` | `title`, опционально `body` и `base` |

По умолчанию доступны первые три инструмента. Чтобы разрешить создание MR, добавьте `--allow-write` в `args`. `mr_create` использует опубликованный коммит текущей ветки и возвращает ссылку на созданный или существующий открытый MR.

## Сборка

Для сборки требуется Rust с Cargo и нативный C-компилятор для выбранной платформы.

```text
cargo test --locked
cargo build --locked --release --bins
```

Исполняемые файлы `gf` и `gf-mcp` находятся в `target/release/`. На Windows у них расширение `.exe`. Тесты создания используют временный Git-репозиторий и локальный HTTP-сервер.

Справочники интерфейса и API — [GitFlic Cloud REST API](https://docs.gitflic.ru/latest/api/intro/), [методы запросов на слияние](https://docs.gitflic.ru/latest/api/mergeRequest/), [GitHub CLI `gh pr`](https://cli.github.com/manual/gh_pr), [MCP Rust SDK](https://github.com/modelcontextprotocol/rust-sdk).
