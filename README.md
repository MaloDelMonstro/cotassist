
# Искра

Локальный офлайн-голосовой ассистент для Arch/CachyOS, KDE Plasma 6 и Wayland.
Резидентный бинарник написан на Rust и ограниченно управляет приложениями, PipeWire,
таймерами, заметками и локальной моделью. Облачных API, ключей и телеметрии нет.

## Архитектура

```text
горячая клавиша KDE / iskra CLI
          |
          v
Unix-сокет $XDG_RUNTIME_DIR/iskra.sock (mode 0600)
          |
          v
+--------------------------------------+
| iskra daemon (единый Rust-процесс)  |
| таймеры, экраны, конфиг, IPC        |
+---------+------------------+---------+
          |                  |
          | start/stop       | on demand
          v                  v
pw-record (16 kHz)     llama-cli / whisper-cli / piper
          |                  |
          +--> wav в tmp      +--> процесс завершается
                             |
                             v
                         notify-send / TTS
```

* IPC: Unix-сокет в runtime-directory, не TCP и не сетевой localhost-порт.
* Горячая клавиша KDE: выполнить `iskra ptt`; повторное выполнение остановит запись.
* Командная строка: `iskra chat "..."`, `iskra status`, `iskra settings`.
* Настройки: вызов KDialog в отдельном процессе. Выбираются GGUF-модель, модель Whisper и Piper `*.onnx`.
* Конфигурация: `$XDG_CONFIG_HOME/iskra/iskra.conf`.
* Запись и временный TTS: `$XDG_RUNTIME_DIR`.

### Бюджет памяти

| Компонент | RSS/VRAM | Состояние |
|---|---:|---|
| Rust-демон | ~8–12 MB | постоянно |
| Unix-сокет и потоки | ~2 MB | постоянно |
| `pw-record` | ~15–25 MB | только запись |
| Whisper STT | ~300–800 MB RAM/CPU | только распознавание |
| llama.cpp GGUF | ≤1 GB VRAM | только запрос |
| Piper TTS | ~100–300 MB RAM | только озвучивание |
| Пиковая резидентная сумма демона | **≤50 MB RAM** | не включает временные процессы |

Для ассистента на 8 GB достаточен GGUF ≤1 GB, например 3–4 bit Q4 около 700–900 MB.
GPU-настройка `-ngl 20` ограничивает использование GTX 1060 по слою и должна быть уменьшена,
если модель выходит за VRAM 6 GB. Тяжёлые процессы завершаются после вывода.

## Почему это принципиально отличается от канона

1. **Нет llama-server и постоянного сервера.** Отдельный процесс `llama-cli` живёт только на время
   запроса. Это устраняет постоянный RPC-сервис и серверный overhead.
2. **Нет TCP-порта.** Unix-сокет с правами `0600` недоступен из LAN или контейнера.
3. **Единый lifecycle push-to-talk.** Один CLI-вызов переключает запись, второй прекращает запись,
   запускает Whisper и освобождает процесс. Для активации нет отдельного аудио-демона.
4. **Piper вместо espeak-ng.** Нейросетевой TTS запускается по требованию; espeak-ng — аварийный fallback.
5. **Настройки отдельным короткоживущим GUI-процессом.** GUI не увеличивает RSS демона.
   Модель выбирается в графическом диалоге; ключи не используются.

## Сборка и установка

```bash
sudo pacman -S --needed rust cargo pipewire pipewire-pulse kde-cli-tools
git clone https://github.com/MaloDelMonstro/cotassist.git
cd cotassist
cargo build --release
sudo install -Dm0755 target/release/iskra /usr/bin/iskra
install -Dm0644 packaging/iskra.desktop ~/.config/autostart/iskra.desktop
install -Dm0644 packaging/iskra.service ~/.config/systemd/user/iskra.service
systemctl --user daemon-reload
systemctl --user enable --now iskra.service
```

Или пакет Pacman:

```bash
cd cotassist
makepkg -si
```

AppImage для x86_64 (требуется `appimagetool` из AppImageKit; если его runtime не скачивается
автоматически, передайте путь к `runtime-x86_64` из `AppImage/type2-runtime`):

```bash
APPIMAGE_RUNTIME=/путь/к/runtime-x86_64 \
packaging/build-appimage.sh
```

Файл появится в `target/iskra-<версия>-x86_64.AppImage`. В образ включено само приложение,
но не внешние offline-движки; `llama-cli`, `whisper-cli`, PipeWire и необязательные TTS-пакеты
должны быть установлены в системе. Образ собран на glibc-системе и требует совместимую glibc.

Полезные необязательные пакеты:

```bash
sudo pacman -S --needed llama-cpp whisper.cpp piper-tts espeak-ng playerctl grim
```

В KDE добавьте в *Настройки системы → Горячие клавиши* команду:

```text
iskra ptt
```

Первый вызов начинает запись, второй — распознаёт и выполняет запрос.

## Настройка моделей

```bash
iskra settings
```

Модель мозга должна быть GGUF. Формат ключа в конфиге:

```ini
model=/путь/to/model.gguf
whisper_model=/путь/to/ggml-model.bin
piper_voice=/путь/to/ru_RU.onnx
stt_language=ru
```

Запуск:

```bash
iskra daemon
iskra status
```

## Три точных сценария

### 1. Открыть браузер

Фраза: «Искра, открой браузер»

1. `pw-record` пишет PCM 16 kHz во временный WAV.
2. Whisper получает `$XDG_RUNTIME_DIR/iskra-*.wav`, возвращает нормализованный текст.
3. Первый уровень простых правил распознаёт `открой` и слово `браузер`.
4. Действие — `Command::new("firefox").spawn()`.
5. Ответ — голосом, уведомлением и TTY: «Запускаю браузер».

### 2. Таймер

Фраза: «Поставь таймер на 5 минут»

1. Whisper возвращает текст.
2. Детерминированный анализ извлекает число `5` и слово `минут`.
3. Он переводит это в `300` секунд.
4. Фоновый поток ждёт 300 секунд, затем вызывает `notify-send` и системный сигнал.
5. Ответ: «Таймер поставлен на 300 секунд».

### 3. Свободный запрос

Фраза: «Скажи кратко, чем занимается systemd»

1. Текст не попадает ни в одно простое правило.
2. Искра запускает `llama-cli -m model.gguf -n 160` с системной инструкцией.
3. Процесс получает ответ и завершается.
4. Если ответ содержит whitelist JSON-инструмента, ядро выполняет его.
5. Иначе текст озвучивается через Piper или espeak-ng и выводится в уведомлении.

## Слабые места

| Слабое место | Прикладка и защита |
|---|---|
| Whisper не знает границу push-to-talk при задержке | таймаут записи 15 секунд |
| Русский LLM иногда галлюцинирует tool JSON | принимать только строгий JSON whitelist-команд без shell-строк |
| У приложений нет процесса или Wayland-заголовка | маппинг desktop-файлов и KWin-подсказки |
| GGUF может превысить 1 GB VRAM | проверять nvidia-smi и понижать `-ngl` |
| 8 GB RAM при Whisper + модель сложно для системы | разрешать одну тяжёлую модель за раз |
| Замена громкости зависит от WirePlumber | поддержать `pw-cli` fallback |
| Шум/акустика портит распознавание | VAD в Whisper и повторный минимум для коротких клипов |
| PipeWire busy или нет микрофона | диагностировать `pactl list sources short` |
| Piper не является стандартным пакетом во всех репозиториях | оставить espeak-ng fallback |
| Синтаксис `llama-cli` отличается на сборках | проверять `--help` при настройке |
