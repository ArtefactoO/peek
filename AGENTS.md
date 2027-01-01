# peek

peek строит карту исходников и проверяет документацию, архитектуру, UI и локализацию.

- Начинайте с [карты кода](docs/CODEMAP.md) и [руководства CLI](README.md).
- Сохраняйте совместимость форматов CLI, проверок и опциональных настроек.
- Переиспользуйте общие парсеры и добавляйте регрессионные тесты при изменении поведения.
- Обновляйте карту кода через `sync` после правок в исходниках.

Проверки из корня репозитория

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --offline
cargo run --locked --offline -- sync
cargo run --locked --offline -- check
```
