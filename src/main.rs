// Искра — лёгкий локальный голосовой ассистент для KDE/Wayland.
// Тяжёлые STT/LLM/TTS-процессоры запускаются только по запросу и сразу завершаются.

use std::collections::HashMap;
use std::env;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Clone, Default)]
struct Config {
    model: Option<String>,
    whisper_model: Option<String>,
    piper_voice: Option<String>,
    stt_language: String,
}

impl Config {
    fn load() -> Self {
        let mut c = Self {
            stt_language: "ru".into(),
            ..Self::default()
        };
        let path = config_path();
        if let Ok(text) = fs::read_to_string(path) {
            for raw in text.lines() {
                let line = raw.trim();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                if let Some((key, value)) = line.split_once('=') {
                    let value = value.trim().trim_matches('"').trim().to_string();
                    match key.trim() {
                        "model" => c.model = (!value.is_empty()).then_some(value),
                        "whisper_model" => c.whisper_model = (!value.is_empty()).then_some(value),
                        "piper_voice" => c.piper_voice = (!value.is_empty()).then_some(value),
                        "stt_language" => c.stt_language = value,
                        _ => {}
                    }
                }
            }
        }
        c
    }

    fn save(&self) -> std::io::Result<()> {
        let path = config_path();
        fs::create_dir_all(path.parent().unwrap_or(Path::new(".")))?;
        fs::write(
            path,
            format!(
                "model={}\nwhisper_model={}\npiper_voice={}\nstt_language={}\n",
                self.model.as_deref().unwrap_or(""),
                self.whisper_model.as_deref().unwrap_or(""),
                self.piper_voice.as_deref().unwrap_or(""),
                self.stt_language
            ),
        )
    }
}

struct DaemonState {
    recording: Option<Child>,
    recording_path: Option<PathBuf>,
    recording_started: Option<Instant>,
    config: Config,
}

fn home_dir() -> PathBuf {
    env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"))
}

fn runtime_dir() -> PathBuf {
    env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".cache"))
}

fn config_path() -> PathBuf {
    env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".config"))
        .join("iskra")
        .join("iskra.conf")
}

fn socket_path() -> PathBuf {
    runtime_dir().join("iskra.sock")
}

fn notify(title: &str, body: &str) {
    let _ = Command::new("notify-send")
        .arg("--app-name=Искра")
        .arg(title)
        .arg(body)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

fn say(text: &str) {
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    println!("Искра: {text}");
    notify("Искра", text);

    let config = Config::load();
    let wav = runtime_dir().join(format!("iskra-tts-{}.wav", std::process::id()));
    let piper_result = match config.piper_voice {
        Some(ref voice) => Command::new("piper")
            .args(["--model", voice, "--output_file"])
            .arg(&wav)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok(),
        None => None,
    };

    if let Some(mut piper) = piper_result {
        if let Some(mut stdin) = piper.stdin.take() {
            let _ = stdin.write_all(text.as_bytes());
        }
        if piper.wait().is_ok() {
            let _ = Command::new("pw-play").arg(&wav).spawn();
        }
    } else {
        let _ = Command::new("espeak-ng").args(["-v", "ru", text]).spawn();
    }
}

fn run_capture(path: &Path) -> Option<Child> {
    Command::new("pw-record")
        .args(["--format=s16", "--rate=16000", "--channels=1"])
        .arg(path)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()
}

fn stt(path: &Path) -> Option<String> {
    let config = Config::load();
    let model = config.whisper_model.as_deref()?;
    let exe = ["whisper-cli", "whisper-main"]
        .iter()
        .find_map(|name| which(name).map(|p| (name, p)))
        .map(|(_, p)| p);
    let exe = exe?;
    let output = Command::new(exe)
        .arg("-m")
        .arg(model)
        .arg("-l")
        .arg(config.stt_language)
        .arg("-nt")
        .arg("-f")
        .arg(path)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if text.is_empty() {
        String::from_utf8_lossy(&output.stderr)
            .lines()
            .filter(|line| !line.trim().starts_with('['))
            .collect::<Vec<_>>()
            .join(" ")
            .trim()
            .to_owned()
            .into()
    } else {
        Some(text)
    }
}

fn which(name: &str) -> Option<PathBuf> {
    env::var_os("PATH").and_then(|paths| {
        env::split_paths(&paths)
            .map(|dir| dir.join(name))
            .find(|path| path.is_file())
    })
}

fn llm(prompt: &str) -> Option<String> {
    let config = Config::load();
    let model = config.model.as_deref()?;
    let output = Command::new("llama-cli")
        .arg("-m")
        .arg(model)
        .arg("--prompt")
        .arg(prompt)
        .args(["-n", "160", "-ngl", "20", "--simple-io"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    // llama-cli может повторить prompt; берём текст после последнего маркера prompt.
    Some(
        text.rsplit("assistant")
            .next()
            .unwrap_or(&text)
            .trim()
            .to_string(),
    )
}

fn open_app(name: &str) -> bool {
    let lower = name.to_lowercase();
    let app = if lower.contains("брауз") || lower.contains("browser") {
        "firefox"
    } else if lower.contains("термин") || lower.contains("консол") {
        "konsole"
    } else if lower.contains("файл") || lower.contains("проводник") || lower.contains("dolphin")
    {
        "dolphin"
    } else if lower.contains("замет") || lower.contains("kate") {
        "kate"
    } else if lower.contains("калькуля") {
        "kcalc"
    } else if lower.contains("discord") {
        "discord"
    } else {
        name.trim().split_whitespace().next().unwrap_or(name)
    };
    !app.is_empty()
        && Command::new(app)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
}

fn close_app(name: &str) -> bool {
    let lower = name.to_lowercase();
    let process = if lower.contains("брауз") || lower.contains("browser") {
        "firefox"
    } else if lower.contains("термин") || lower.contains("консол") {
        "konsole"
    } else if lower.contains("файл") || lower.contains("проводник") {
        "dolphin"
    } else if lower.contains("замет") || lower.contains("kate") {
        "kate"
    } else if lower.contains("калькуля") {
        "kcalc"
    } else {
        name.trim().split_whitespace().next().unwrap_or(name)
    };
    if process.is_empty() {
        return false;
    }
    Command::new("pkill")
        .arg("-TERM")
        .arg("-x")
        .arg(process)
        .status()
        .is_ok_and(|s| s.success())
}

fn open_file(path: &str) -> bool {
    let path = path.trim();
    if path.is_empty() {
        return false;
    }
    let expanded = if let Some(rest) = path.strip_prefix("~/") {
        home_dir().join(rest)
    } else {
        PathBuf::from(path)
    };
    Command::new("xdg-open")
        .arg(expanded)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_ok()
}

fn volume(text: &str) -> String {
    let lower = text.to_lowercase();
    let arg = if lower.contains("тише") || lower.contains("уменьш") {
        "-5%"
    } else if lower.contains("громче") || lower.contains("увелич") {
        "+5%"
    } else if lower.contains("выкл") || lower.contains("без зв") {
        "0%"
    } else if lower.contains("вкл") {
        "50%"
    } else {
        return "Не понял уровень громкости".into();
    };
    if Command::new("wpctl")
        .args(["set-volume", "@DEFAULT_AUDIO_SINK@", arg])
        .status()
        .is_ok()
    {
        "Громкость изменена".into()
    } else {
        "Нет доступа к PipeWire".into()
    }
}

fn media(text: &str) -> String {
    let lower = text.to_lowercase();
    let cmd = if lower.contains("след") {
        "next"
    } else if lower.contains("пред") {
        "previous"
    } else if lower.contains("пауза") || lower.contains("останов") {
        "pause"
    } else if lower.contains("играй") || lower.contains("воспроиз") {
        "play"
    } else {
        "play-pause"
    };
    if Command::new("playerctl").arg(cmd).status().is_ok() {
        "Команда медиа выполнена".into()
    } else {
        "Нет активного медиаплеера".into()
    }
}

fn timer(text: &str) -> String {
    let lower = text.to_lowercase();
    let mut number = 0u64;
    let mut digits = String::new();
    for ch in lower.chars() {
        if ch.is_ascii_digit() {
            digits.push(ch);
        } else if !digits.is_empty() {
            number = digits.parse().unwrap_or(0);
            break;
        }
    }
    if number == 0 {
        return "Назовите таймер в секундах или минутах".into();
    }
    let seconds = if lower.contains("мин") || lower.contains("мину") {
        number * 60
    } else if lower.contains("сек") || lower.contains("секунд") {
        number
    } else {
        number * 60
    };
    if seconds == 0 {
        return "Назовите таймер в секундах или минутах".into();
    }
    thread::spawn(move || {
        thread::sleep(Duration::from_secs(seconds));
        notify("Искра", "Таймер завершён");
        let _ = Command::new("pw-play")
            .arg("/usr/share/sounds/freedesktop/stereo/complete.oga")
            .spawn();
    });
    format!("Таймер поставлен на {} секунд", seconds)
}

fn note(text: &str) -> String {
    let content = text.trim();
    if content.is_empty() {
        return "Скажите текст заметки".into();
    }
    let dir = home_dir().join("Documents").join("Искра");
    if fs::create_dir_all(&dir).is_err() {
        return "Не удалось создать папку заметок".into();
    }
    let path = dir.join("заметки.txt");
    let line = format!("{}\n{}\n\n", chrono_now(), content);
    if fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .and_then(|mut f| f.write_all(line.as_bytes()))
        .is_ok()
    {
        "Заметка сохранена".into()
    } else {
        "Не удалось сохранить заметку".into()
    }
}

fn chrono_now() -> String {
    use std::process::Command;
    String::from_utf8_lossy(
        &Command::new("date")
            .arg("+%Y-%m-%d %H:%M")
            .output()
            .map(|o| o.stdout)
            .unwrap_or_default(),
    )
    .trim()
    .to_string()
}

fn screenshot() -> String {
    let dir = home_dir().join("Pictures");
    let _ = fs::create_dir_all(&dir);
    let name = format!(
        "{}/iskra-{}.png",
        dir.display(),
        chrono_now().replace(':', "-").replace(' ', "-")
    );
    if Command::new("grim").arg(&name).status().is_ok() {
        format!("Скриншот сохранён: {name}")
    } else {
        "Не удалось сделать скриншот; проверьте grim".into()
    }
}

fn lock_screen() -> String {
    if Command::new("loginctl")
        .args(["lock-session"])
        .status()
        .is_ok()
    {
        "Экран заблокирован".into()
    } else {
        "Не удалось заблокировать экран".into()
    }
}

fn system_status() -> String {
    let load = fs::read_to_string("/proc/loadavg").unwrap_or_else(|_| "н/д".into());
    let load = load
        .split_whitespace()
        .take(3)
        .collect::<Vec<_>>()
        .join(", ");
    let meminfo = fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let mut mem = HashMap::new();
    for line in meminfo.lines() {
        if let Some((key, rest)) = line.split_once(':') {
            mem.insert(
                key.trim(),
                rest.split_whitespace()
                    .next()
                    .unwrap_or("0")
                    .parse::<u64>()
                    .unwrap_or(0),
            );
        }
    }
    let total = *mem.get("MemTotal").unwrap_or(&0);
    let avail = *mem.get("MemAvailable").unwrap_or(&0);
    let used = total.saturating_sub(avail) / 1024;
    format!("Средняя нагрузка: {load}. Используется памяти: {used} МБ.")
}

fn execute_simple(text: &str) -> Option<String> {
    let lower = text.to_lowercase();
    if lower.contains("громк")
        || lower.contains("тише")
        || lower.contains("громче")
        || lower.contains("звук")
    {
        return Some(volume(&lower));
    }
    if lower.contains("пауза")
        || lower.contains("следующ")
        || lower.contains("предыдущ")
        || lower.contains("воспроизвед")
    {
        return Some(media(&lower));
    }
    if lower.contains("таймер") {
        return Some(timer(&lower));
    }
    if lower.contains("заметк") {
        let marker = if let Some(i) = lower.find("заметк") {
            i
        } else {
            0
        };
        let original = text.chars().skip(marker).collect::<String>();
        let original = original
            .split_once(char::is_whitespace)
            .map(|(_, rest)| rest)
            .unwrap_or(&original);
        return Some(note(original));
    }
    if lower.contains("скриншот") {
        return Some(screenshot());
    }
    if lower.contains("заблок") {
        return Some(lock_screen());
    }
    if lower.contains("статус") || lower.contains("загрузк") || lower.contains("нагрузк")
    {
        return Some(system_status());
    }
    if lower.starts_with("открой") || lower.starts_with("запусти") {
        let rest = text
            .trim_start_matches(|c: char| c.is_whitespace())
            .replacen("открой", "", 1)
            .replacen("запусти", "", 1);
        if rest.to_lowercase().contains(".") || rest.starts_with('/') || rest.starts_with("~/") {
            return Some(if open_file(rest.trim()) {
                format!("Открыл: {}", rest.trim())
            } else {
                "Не удалось открыть файл".into()
            });
        }
        return Some(if open_app(rest.trim()) {
            format!("Запускаю {}", rest.trim())
        } else {
            "Не удалось запустить приложение".into()
        });
    }
    if lower.starts_with("закрой") {
        let rest = text.replacen("Закрой", "", 1).replacen("закрой", "", 1);
        return Some(if close_app(rest.trim()) {
            format!("Закрыл {}", rest.trim())
        } else {
            "Не удалось закрыть приложение".into()
        });
    }
    None
}

fn parse_tool_and_execute(text: &str) -> Option<String> {
    let start = text.find('{')?;
    let end = text[start..].find('}')? + start + 1;
    let json = &text[start..end];
    let tool = json_match(json, "\"tool\"")?;
    let args = json_match(json, "\"args\"").unwrap_or_default();
    match tool.as_str() {
        "open_app" => open_app(&args)
            .then(|| "Приложение запущено".into())
            .or_else(|| Some("Не удалось запустить".into())),
        "close_app" => close_app(&args)
            .then(|| "Приложение закрыто".into())
            .or_else(|| Some("Не удалось закрыть".into())),
        "volume" => Some(volume(&args)),
        "media" => Some(media(&args)),
        "timer" => Some(timer(&args)),
        "note" => Some(note(&args)),
        "screenshot" => Some(screenshot()),
        "lock" => Some(lock_screen()),
        "status" => Some(system_status()),
        "open_file" => open_file(&args)
            .then(|| "Файл открыт".into())
            .or_else(|| Some("Не удалось открыть файл".into())),
        _ => None,
    }
}

fn json_match(json: &str, key: &str) -> Option<String> {
    let pos = json.find(key)?;
    let rest = &json[pos + key.len()..];
    let rest = rest.trim_start().strip_prefix(':')?.trim_start();
    if rest.starts_with('"') {
        let rest = &rest[1..];
        let end = rest.find('"')?;
        Some(rest[..end].to_string())
    } else {
        let rest = rest.strip_prefix('{')?;
        rest.find('}')?;
        Some(rest[..rest.len()].trim().to_string())
    }
}

fn process_voice_request(state: &mut DaemonState) -> String {
    if let (Some(path), Some(model)) = (&state.recording_path, &state.config.whisper_model) {
        if path.exists() && model.len() > 0 {
            if let Some(text) = stt(path) {
                let text = text.trim().to_string();
                if text.is_empty() {
                    return "Не расслышала".into();
                }
                println!("Распознано: {text}");
                if let Some(answer) = execute_simple(&text) {
                    say(&answer);
                    return answer;
                }
                let prompt = format!(
                    "Ты — локальный помощник на русском. Выполняй только простые действия. Доступные tool: open_app, close_app, open_file, volume, media, timer, note, screenshot, lock, status.\nОтветь обычным русским текстом или одним JSON вида {{\"tool\":\"open_app\",\"args\":\"firefox\"}}.\nЗапрос пользователя: {text}\nОтвет:"
                );
                if let Some(answer) = llm(&prompt) {
                    if let Some(action) = parse_tool_and_execute(&answer) {
                        say(&action);
                        return action;
                    }
                    say(&answer);
                    return answer;
                }
                let answer = "Локальная модель не настроена или не отвечает";
                say(answer);
                return answer.into();
            }
        }
    }
    let answer = "Модель распознавания речи не настроена";
    say(answer);
    answer.into()
}

fn handle_client(state: &mut DaemonState, mut stream: UnixStream) {
    let mut buf = [0u8; 4096];
    let n = match stream.read(&mut buf) {
        Ok(n) => n,
        Err(_) => return,
    };
    let request = String::from_utf8_lossy(&buf[..n]).trim().to_string();
    let response = if request == "ptt" || request == "push-to-talk" {
        if state.recording.is_none() {
            let path = runtime_dir().join(format!("iskra-{}.wav", std::process::id()));
            let _ = fs::remove_file(&path);
            if let Some(child) = run_capture(&path) {
                state.recording = Some(child);
                state.recording_path = Some(path);
                state.recording_started = Some(Instant::now());
                notify("Искра", "Запись начата");
                "recording_started".into()
            } else {
                "pw-record недоступен".into()
            }
        } else {
            if let Some(mut child) = state.recording.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
            let duration = state
                .recording_started
                .take()
                .map(|t| t.elapsed())
                .unwrap_or_default();
            if duration < Duration::from_millis(250) {
                state.recording_path = None;
                "Запись была слишком короткой".into()
            } else {
                process_voice_request(state)
            }
        }
    } else if let Some(text) = request.strip_prefix("chat ") {
        if let Some(answer) = execute_simple(text) {
            say(&answer);
            answer
        } else if let Some(answer) = llm(&format!(
            "Ты — локальный помощник на русском. Отвечай кратко и безопасно: {text}"
        )) {
            say(&answer);
            answer
        } else {
            "Локальная модель не настроена".into()
        }
    } else if let Some(text) = request.strip_prefix("say ") {
        say(text);
        "spoken".into()
    } else if request == "status" {
        format!(
            "recording={} model={} whisper={} piper={}",
            state.recording.is_some(),
            state.config.model.as_deref().unwrap_or("не настроена"),
            state
                .config
                .whisper_model
                .as_deref()
                .unwrap_or("не настроена"),
            state.config.piper_voice.as_deref().unwrap_or("espeak-ng")
        )
    } else if request == "stop" {
        "stopping".into()
    } else if request == "settings" {
        "settings".into()
    } else {
        "unknown command".into()
    };
    let _ = stream.write_all(response.as_bytes());
    if request == "stop" {
        notify("Искра", "Демон остановлен");
        std::process::exit(0);
    }
}

fn send_cli(request: &str) -> Result<String, String> {
    let mut stream =
        UnixStream::connect(socket_path()).map_err(|_| "Демон Искры не запущен".to_string())?;
    stream.set_read_timeout(Some(Duration::from_secs(15))).ok();
    stream
        .write_all(request.as_bytes())
        .map_err(|e| e.to_string())?;
    let mut response = String::new();
    stream
        .read_to_string(&mut response)
        .map_err(|e| e.to_string())?;
    Ok(response)
}

fn settings_menu() -> i32 {
    let mut config = Config::load();
    let model = choose_file("GGUF-модель мозга", &["*.gguf"]);
    if let Some(model) = model {
        config.model = Some(model);
    }
    let whisper = choose_file("Модель Whisper для распознавания", &["*.bin", "*.ggml"]);
    if let Some(whisper) = whisper {
        config.whisper_model = Some(whisper);
    }
    let piper = choose_file("Модель Piper голоса (.onnx)", &["*.onnx"]);
    if let Some(piper) = piper {
        config.piper_voice = Some(piper);
    }
    match config.save() {
        Ok(_) => notify("Искра", "Настройки сохранены"),
        Err(e) => notify("Искра", &format!("Ошибка настройки: {e}")),
    }
    0
}

fn choose_file(title: &str, _patterns: &[&str]) -> Option<String> {
    let home = home_dir();
    let mut args = vec!["--getopenfilename", home.to_str().unwrap_or("")];
    args.push("--title");
    args.push(title);
    let output = Command::new("kdialog").args(&args).output().ok()?;
    if output.status.success() {
        let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
        (!path.is_empty()).then_some(path)
    } else {
        None
    }
}

fn run_daemon() -> i32 {
    let socket = socket_path();
    if let Some(parent) = socket.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::remove_file(&socket);
    let listener = match UnixListener::bind(&socket) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("Не могу открыть локальный сокет: {e}");
            return 1;
        }
    };
    fs::set_permissions(&socket, std::os::unix::fs::PermissionsExt::from_mode(0o600)).ok();

    let state = Arc::new(Mutex::new(DaemonState {
        recording: None,
        recording_path: None,
        recording_started: None,
        config: Config::load(),
    }));

    thread::spawn({
        let state = Arc::clone(&state);
        move || loop {
            thread::sleep(Duration::from_secs(30));
            let mut state = state.lock().unwrap();
            state.config = Config::load();
        }
    });

    for stream in listener.incoming().flatten() {
        let mut state = state.lock().unwrap();
        handle_client(&mut state, stream);
    }
    0
}

fn usage() {
    println!("Искра — локальный голосовой ассистент\n\nКоманды:\n  iskra daemon      — запустить резидентное ядро\n  iskra ptt         — начать/закончить запись\n  iskra chat \"...\"  — текстовый запрос\n  iskra say \"...\"   — озвучить текст\n  iskra status      — состояние демона\n  iskra settings    — графические настройки KDE\n  iskra stop        — остановить демона");
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        usage();
        return;
    }
    let code = match args[1].as_str() {
        "daemon" => run_daemon(),
        "settings" => settings_menu(),
        "ptt" => match send_cli("ptt") {
            Ok(r) => {
                println!("{r}");
                0
            }
            Err(e) => {
                eprintln!("{e}");
                1
            }
        },
        "chat" => {
            let text = args.get(2).cloned().unwrap_or_else(|| "привет".into());
            match send_cli(&format!("chat {text}")) {
                Ok(r) => {
                    println!("{r}");
                    0
                }
                Err(e) => {
                    eprintln!("{e}");
                    1
                }
            }
        }
        "say" => {
            let text = args.get(2).cloned().unwrap_or_default();
            match send_cli(&format!("say {text}")) {
                Ok(r) => {
                    println!("{r}");
                    0
                }
                Err(e) => {
                    eprintln!("{e}");
                    1
                }
            }
        }
        "status" => match send_cli("status") {
            Ok(r) => {
                println!("{r}");
                0
            }
            Err(e) => {
                eprintln!("{e}");
                1
            }
        },
        "stop" => match send_cli("stop") {
            Ok(r) => {
                println!("{r}");
                0
            }
            Err(e) => {
                eprintln!("{e}");
                1
            }
        },
        "-h" | "--help" | "help" => {
            usage();
            0
        }
        _ => {
            usage();
            1
        }
    };
    std::process::exit(code);
}
