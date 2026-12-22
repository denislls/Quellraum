#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use tauri::Manager;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

struct ReplSession {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

struct AppState {
    py_child: Arc<Mutex<Option<Child>>>,
    java_child: Arc<Mutex<Option<Child>>>,
    cpp_child: Arc<Mutex<Option<Child>>>,
    repl: Arc<Mutex<Option<ReplSession>>>,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            py_child: Arc::new(Mutex::new(None)),
            java_child: Arc::new(Mutex::new(None)),
            cpp_child: Arc::new(Mutex::new(None)),
            repl: Arc::new(Mutex::new(None)),
        }
    }
}

struct JavaTools {
    javac: String,
    java: String,
    label: String,
}

struct CppTools {
    bin: String,
    is_zig: bool,
    label: String,
}

fn no_window(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

fn clean_path(p: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let s = p.to_string_lossy();
        if let Some(stripped) = s.strip_prefix(r"\\?\") {
            if !stripped.starts_with("UNC\\") {
                return PathBuf::from(stripped);
            }
        }
    }
    p
}

fn bundled_runtimes_dir(app: &tauri::AppHandle) -> Option<PathBuf> {
    let res = app.path().resource_dir().ok()?;
    let direct = clean_path(res.join("runtimes"));
    if direct.exists() {
        return Some(direct);
    }
    let nested = clean_path(res.join("_up_").join("runtimes"));
    if nested.exists() {
        return Some(nested);
    }
    None
}

fn probe_tool(candidates: &[&str], arg: &str) -> Option<(String, String)> {
    for &bin in candidates {
        let mut cmd = Command::new(bin);
        no_window(&mut cmd);
        if let Ok(out) = cmd
            .arg(arg)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
        {
            if out.status.success() {
                let text = format!(
                    "{}\n{}",
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr)
                );
                let first = text
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or(bin)
                    .trim()
                    .to_string();
                if !first.to_lowercase().contains("microsoft store") {
                    return Some((bin.to_string(), first));
                }
            }
        }
    }
    None
}

fn find_python(app: &tauri::AppHandle) -> Option<(String, String)> {
    if let Some(rt) = bundled_runtimes_dir(app) {
        #[cfg(windows)]
        let cand = rt.join("python").join("python.exe");
        #[cfg(not(windows))]
        let cand = rt.join("python").join("bin").join("python3");
        if cand.is_file() {
            return Some((
                cand.to_string_lossy().to_string(),
                "Python 3 (integriert)".to_string(),
            ));
        }
    }
    #[cfg(windows)]
    let cands = ["python", "py", "python3"];
    #[cfg(not(windows))]
    let cands = ["python3", "python"];
    probe_tool(&cands, "--version")
}

fn find_java(app: &tauri::AppHandle) -> Option<JavaTools> {
    if let Some(rt) = bundled_runtimes_dir(app) {
        #[cfg(windows)]
        let (jc, jv) = (
            rt.join("java").join("bin").join("javac.exe"),
            rt.join("java").join("bin").join("java.exe"),
        );
        #[cfg(not(windows))]
        let (jc, jv) = (
            rt.join("java").join("bin").join("javac"),
            rt.join("java").join("bin").join("java"),
        );
        if jc.is_file() && jv.is_file() {
            return Some(JavaTools {
                javac: jc.to_string_lossy().to_string(),
                java: jv.to_string_lossy().to_string(),
                label: "Java 21 (integriert)".to_string(),
            });
        }
    }
    let (jc, ver) = probe_tool(&["javac"], "-version")?;
    let (jv, _) = probe_tool(&["java"], "-version")?;
    Some(JavaTools {
        javac: jc,
        java: jv,
        label: ver.replace("javac ", "Java "),
    })
}

fn find_cpp(app: &tauri::AppHandle) -> Option<CppTools> {
    if let Some(rt) = bundled_runtimes_dir(app) {
        #[cfg(windows)]
        let zig = rt.join("zig").join("zig.exe");
        #[cfg(not(windows))]
        let zig = rt.join("zig").join("zig");
        if zig.is_file() {
            return Some(CppTools {
                bin: zig.to_string_lossy().to_string(),
                is_zig: true,
                label: "C++20 (integriert)".to_string(),
            });
        }
    }
    if let Some((b, _)) = probe_tool(&["g++", "clang++"], "--version") {
        return Some(CppTools {
            label: format!("C++20 ({b})"),
            bin: b,
            is_zig: false,
        });
    }
    if let Some((b, _)) = probe_tool(&["zig"], "version") {
        return Some(CppTools {
            bin: b,
            is_zig: true,
            label: "C++20 (zig)".to_string(),
        });
    }
    None
}

fn make_temp_dir(prefix: &str) -> Result<PathBuf, String> {
    let n = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "quellraum_{}_{}_{}",
        prefix,
        std::process::id(),
        n
    ));
    fs::create_dir_all(&dir)
        .map_err(|e| format!("Temp-Ordner konnte nicht erstellt werden: {e}"))?;
    Ok(dir)
}

fn zig_cache_dir() -> PathBuf {
    let base = dirs::cache_dir().unwrap_or_else(std::env::temp_dir);
    let dir = base.join("Quellraum").join("zig-cache");
    let _ = fs::create_dir_all(&dir);
    dir
}

fn run_tracked_process(
    mut cmd: Command,
    stdin_bytes: Option<Vec<u8>>,
    slot: Arc<Mutex<Option<Child>>>,
    timeout: Duration,
) -> Result<(bool, String, String), String> {
    no_window(&mut cmd);
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Prozess konnte nicht gestartet werden: {e}"))?;

    if let Some(mut child_in) = child.stdin.take() {
        if let Some(data) = stdin_bytes {
            thread::spawn(move || {
                let _ = child_in.write_all(&data);
                let _ = child_in.flush();
            });
        }
    }

    let out_handle = child.stdout.take().map(|mut s| {
        thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = s.read_to_end(&mut buf);
            String::from_utf8_lossy(&buf).to_string()
        })
    });
    let err_handle = child.stderr.take().map(|mut s| {
        thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = s.read_to_end(&mut buf);
            String::from_utf8_lossy(&buf).to_string()
        })
    });

    {
        let mut guard = slot.lock().unwrap();
        if let Some(mut old) = guard.take() {
            let _ = old.kill();
            let _ = old.wait();
        }
        *guard = Some(child);
    }

    let start = Instant::now();
    let mut timed_out = false;
    let mut success = false;
    let mut stopped = false;

    loop {
        {
            let mut guard = slot.lock().unwrap();
            match guard.as_mut() {
                None => {
                    stopped = true;
                    break;
                }
                Some(ch) => match ch.try_wait() {
                    Ok(Some(status)) => {
                        success = status.success();
                        *guard = None;
                        break;
                    }
                    Ok(None) => {
                        if start.elapsed() >= timeout {
                            let _ = ch.kill();
                            let _ = ch.wait();
                            *guard = None;
                            timed_out = true;
                            break;
                        }
                    }
                    Err(_) => {
                        *guard = None;
                        break;
                    }
                },
            }
        }
        thread::sleep(Duration::from_millis(15));
    }

    let stdout_str = out_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let stderr_str = err_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();

    if timed_out {
        return Ok((
            false,
            stdout_str,
            format!(
                "Zeitlimit ({}s) überschritten – mögliche Endlosschleife?",
                timeout.as_secs()
            ),
        ));
    }
    if stopped {
        return Ok((false, stdout_str, "Ausführung gestoppt.".to_string()));
    }
    Ok((success, stdout_str, stderr_str))
}

fn kill_slot(slot: &Arc<Mutex<Option<Child>>>) {
    if let Ok(mut guard) = slot.lock() {
        if let Some(mut ch) = guard.take() {
            let _ = ch.kill();
            let _ = ch.wait();
        }
    }
}

fn strip_java_comments_and_strings(code: &str) -> String {
    let chars: Vec<char> = code.chars().collect();
    let n = chars.len();
    let mut out = String::with_capacity(code.len());
    let mut i = 0;
    while i < n {
        if i + 1 < n && chars[i] == '/' && chars[i + 1] == '/' {
            i += 2;
            while i < n && chars[i] != '\n' {
                i += 1;
            }
            out.push(' ');
        } else if i + 1 < n && chars[i] == '/' && chars[i + 1] == '*' {
            i += 2;
            while i + 1 < n && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i = (i + 2).min(n);
            out.push(' ');
        } else if chars[i] == '"' || chars[i] == '\'' {
            let quote = chars[i];
            i += 1;
            while i < n {
                if chars[i] == '\\' && i + 1 < n {
                    i += 2;
                } else if chars[i] == quote {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
            out.push(' ');
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

fn detect_java_public_class(code: &str) -> String {
    let cleaned = strip_java_comments_and_strings(code);
    let mut prev = "";
    let mut prev2 = "";
    for raw_tok in cleaned.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$')) {
        if raw_tok.is_empty() {
            continue;
        }
        if prev2 == "public"
            && (prev == "class" || prev == "record" || prev == "enum" || prev == "interface")
        {
            return raw_tok.to_string();
        }
        prev2 = prev;
        prev = raw_tok;
    }
    "Main".to_string()
}

fn state_file_path() -> Result<PathBuf, String> {
    let base =
        dirs::data_local_dir().ok_or_else(|| "Kein lokaler Datenordner gefunden".to_string())?;
    let dir = base.join("Quellraum");
    fs::create_dir_all(&dir).map_err(|e| format!("Datenordner fehlgeschlagen: {e}"))?;
    Ok(dir.join("state.json"))
}

#[tauri::command]
fn load_app_state() -> Result<String, String> {
    let path = state_file_path()?;
    if !path.exists() {
        return Ok("{}".to_string());
    }
    fs::read_to_string(&path).map_err(|e| format!("Laden fehlgeschlagen: {e}"))
}

#[tauri::command]
fn save_app_state(state_json: String) -> Result<(), String> {
    let path = state_file_path()?;
    fs::write(&path, state_json).map_err(|e| format!("Speichern fehlgeschlagen: {e}"))
}

#[tauri::command]
fn save_export_file(filename: String, content: String, is_base64: bool) -> Result<String, String> {
    let safe_name = PathBuf::from(&filename)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("export.txt")
        .to_string();
    let dir = dirs::download_dir()
        .or_else(dirs::desktop_dir)
        .or_else(dirs::home_dir)
        .ok_or_else(|| "Kein Zielordner gefunden".to_string())?;
    let target = dir.join(&safe_name);
    if is_base64 {
        let bytes = BASE64
            .decode(content.trim())
            .map_err(|e| format!("Base64-Fehler: {e}"))?;
        fs::write(&target, bytes).map_err(|e| format!("Schreibfehler: {e}"))?;
    } else {
        fs::write(&target, content.as_bytes()).map_err(|e| format!("Schreibfehler: {e}"))?;
    }
    Ok(target.to_string_lossy().to_string())
}

#[tauri::command]
fn detect_python(app: tauri::AppHandle) -> Result<bool, String> {
    Ok(find_python(&app).is_some())
}

#[tauri::command]
fn detect_runtimes(app: tauri::AppHandle) -> Result<String, String> {
    let py = find_python(&app);
    let jv = find_java(&app);
    let cp = find_cpp(&app);
    let info = json!({
        "python": {
            "ok": py.is_some(),
            "label": py.as_ref().map(|(_, v)| v.clone()).unwrap_or_else(|| "Python (Browser)".to_string())
        },
        "java": {
            "ok": jv.is_some(),
            "label": jv.as_ref().map(|t| t.label.clone()).unwrap_or_else(|| "JDK fehlt".to_string())
        },
        "cpp": {
            "ok": cp.is_some(),
            "label": cp.as_ref().map(|t| t.label.clone()).unwrap_or_else(|| "C++-Compiler fehlt".to_string())
        }
    });
    Ok(info.to_string())
}

const PY_BRIDGE_RUNNER: &str = r#"
import sys, json
payload = json.loads(sys.stdin.read())
ns = {}
exec(payload["enginePy"], ns)
op = payload.get("op")
if op == "exec":
    res = ns["_exec_plain"](payload.get("code", ""), payload.get("inputs", None), bool(payload.get("echoInput", False)))
elif op == "validate":
    res = ns["_validate_chapter"](payload.get("vid", ""), payload.get("code", ""))
elif op == "trace":
    res = ns["_trace_python"](payload.get("code", ""), payload.get("inputs", None))
else:
    res = {"raw": "", "error": True, "err": f"Unbekannte Operation: {op}"}
sys.stdout.write(json.dumps(res, ensure_ascii=False))
"#;

const PY_REPL_LOOP: &str = r#"
import sys, json
init_line = sys.stdin.readline()
if not init_line:
    sys.exit(0)
ns = {}
exec(json.loads(init_line)["enginePy"], ns)
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    op = req.get("op")
    if op == "repl_reset":
        ns["_repl_reset"]()
        res = {"ok": True}
    elif op == "repl_push":
        res = ns["_repl_push"](req.get("line", ""))
    elif op == "repl_exec":
        res = ns["_repl_exec"](req.get("code", ""))
    else:
        res = {"out": "Unbekannter Befehl", "error": True}
    sys.stdout.write(json.dumps(res, ensure_ascii=False) + "\n")
    sys.stdout.flush()
"#;

#[tauri::command]
async fn run_python_task(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    payload_json: String,
) -> Result<String, String> {
    let slot = Arc::clone(&state.py_child);
    let py_found = find_python(&app);
    tauri::async_runtime::spawn_blocking(move || {
        let (py_bin, _) =
            py_found.ok_or_else(|| "Kein lokales oder integriertes Python gefunden.".to_string())?;
        let dir = make_temp_dir("py")?;
        let mut cmd = Command::new(&py_bin);
        cmd.arg("-u").arg("-c").arg(PY_BRIDGE_RUNNER);
        cmd.current_dir(&dir);
        cmd.env("PYTHONIOENCODING", "utf-8");
        cmd.env("PYTHONUTF8", "1");
        let (ok, out, err) = run_tracked_process(
            cmd,
            Some(payload_json.into_bytes()),
            slot,
            Duration::from_secs(12),
        )?;
        let _ = fs::remove_dir_all(&dir);
        if ok && !out.trim().is_empty() {
            Ok(out)
        } else {
            Ok(json!({
                "raw": out,
                "error": true,
                "err": if err.trim().is_empty() { "Python-Ausführung abgebrochen.".to_string() } else { err }
            })
            .to_string())
        }
    })
    .await
    .map_err(|e| format!("Task-Fehler: {e}"))?
}

#[tauri::command]
fn stop_python_task(state: tauri::State<'_, AppState>) {
    kill_slot(&state.py_child);
}

#[tauri::command]
async fn repl_python(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    engine_py: String,
    request_json: String,
) -> Result<String, String> {
    let repl_arc = Arc::clone(&state.repl);
    let py_found = find_python(&app);
    tauri::async_runtime::spawn_blocking(move || {
        let mut guard = repl_arc.lock().unwrap();
        let needs_spawn = match guard.as_mut() {
            Some(sess) => sess.child.try_wait().ok().flatten().is_some(),
            None => true,
        };
        if needs_spawn {
            let (py_bin, _) = py_found
                .ok_or_else(|| "Kein lokales oder integriertes Python gefunden.".to_string())?;
            let mut cmd = Command::new(&py_bin);
            no_window(&mut cmd);
            let repl_dir = std::env::temp_dir().join("quellraum_repl");
            let _ = fs::create_dir_all(&repl_dir);
            cmd.arg("-u")
                .arg("-c")
                .arg(PY_REPL_LOOP)
                .current_dir(&repl_dir)
                .env("PYTHONIOENCODING", "utf-8")
                .env("PYTHONUTF8", "1")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            let mut child = cmd
                .spawn()
                .map_err(|e| format!("REPL konnte nicht gestartet werden: {e}"))?;
            let mut stdin = child.stdin.take().ok_or("REPL stdin fehlt")?;
            let stdout = child.stdout.take().ok_or("REPL stdout fehlt")?;
            let init_msg = json!({ "enginePy": engine_py }).to_string() + "\n";
            stdin
                .write_all(init_msg.as_bytes())
                .and_then(|_| stdin.flush())
                .map_err(|e| format!("REPL Init fehlgeschlagen: {e}"))?;
            *guard = Some(ReplSession {
                child,
                stdin,
                stdout: BufReader::new(stdout),
            });
        }
        let sess = guard.as_mut().unwrap();
        let line_req = request_json.replace('\n', " ") + "\n";
        if sess
            .stdin
            .write_all(line_req.as_bytes())
            .and_then(|_| sess.stdin.flush())
            .is_err()
        {
            *guard = None;
            return Err("REPL-Verbindung unterbrochen.".to_string());
        }
        let mut resp = String::new();
        match sess.stdout.read_line(&mut resp) {
            Ok(0) | Err(_) => {
                *guard = None;
                Err("REPL wurde beendet.".to_string())
            }
            Ok(_) => Ok(resp.trim().to_string()),
        }
    })
    .await
    .map_err(|e| format!("REPL-Fehler: {e}"))?
}

#[tauri::command]
async fn run_java_task(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    payload_json: String,
) -> Result<String, String> {
    let slot = Arc::clone(&state.java_child);
    let java_tools = find_java(&app);
    tauri::async_runtime::spawn_blocking(move || {
        let Some(tools) = java_tools else {
            return Ok(json!({
                "raw": "",
                "error": true,
                "err": "Kein Java JDK gefunden (weder integriert noch im System-PATH)."
            })
            .to_string());
        };
        let payload: Value =
            serde_json::from_str(&payload_json).map_err(|e| format!("Ungültige Anfrage: {e}"))?;
        let code = payload["code"].as_str().unwrap_or("");
        let inputs: Vec<String> = payload["inputs"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|v| v.as_str().unwrap_or("").to_string())
                    .collect()
            })
            .unwrap_or_default();

        let dir = make_temp_dir("java")?;
        let cls = detect_java_public_class(code);
        let src_path = dir.join(format!("{cls}.java"));
        fs::write(&src_path, code)
            .map_err(|e| format!("Java-Datei konnte nicht geschrieben werden: {e}"))?;

        let mut compile_cmd = Command::new(&tools.javac);
        compile_cmd
            .arg("-encoding")
            .arg("UTF-8")
            .arg(&src_path)
            .current_dir(&dir);

        let (c_ok, c_out, c_err) = run_tracked_process(
            compile_cmd,
            None,
            Arc::clone(&slot),
            Duration::from_secs(20),
        )?;
        if !c_ok {
            let _ = fs::remove_dir_all(&dir);
            let msg = if c_err.trim().is_empty() { c_out } else { c_err };
            return Ok(json!({ "raw": "", "error": true, "err": msg.trim() }).to_string());
        }

        let stdin_str = if inputs.is_empty() {
            String::new()
        } else {
            inputs.join("\n") + "\n"
        };
        let mut run_cmd = Command::new(&tools.java);
        run_cmd
            .arg("-Dfile.encoding=UTF-8")
            .arg("-cp")
            .arg(&dir)
            .arg(&cls)
            .current_dir(&dir);

        let (r_ok, r_out, r_err) = run_tracked_process(
            run_cmd,
            Some(stdin_str.into_bytes()),
            slot,
            Duration::from_secs(12),
        )?;
        let _ = fs::remove_dir_all(&dir);

        Ok(json!({
            "raw": r_out,
            "error": !r_ok,
            "err": r_err.trim()
        })
        .to_string())
    })
    .await
    .map_err(|e| format!("Java-Task-Fehler: {e}"))?
}

#[tauri::command]
fn stop_java_task(state: tauri::State<'_, AppState>) {
    kill_slot(&state.java_child);
}

#[tauri::command]
async fn run_cpp_task(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    payload_json: String,
) -> Result<String, String> {
    let slot = Arc::clone(&state.cpp_child);
    let cpp_tools = find_cpp(&app);
    tauri::async_runtime::spawn_blocking(move || {
        let Some(tools) = cpp_tools else {
            return Ok(json!({
                "raw": "",
                "error": true,
                "err": "Kein C++20-Compiler gefunden (weder integriert noch im System-PATH)."
            })
            .to_string());
        };

        let payload: Value =
            serde_json::from_str(&payload_json).map_err(|e| format!("Ungültige Anfrage: {e}"))?;
        let code = payload["code"].as_str().unwrap_or("");
        let inputs: Vec<String> = payload["inputs"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|v| v.as_str().unwrap_or("").to_string())
                    .collect()
            })
            .unwrap_or_default();

        let dir = make_temp_dir("cpp")?;
        let src_path = dir.join("main.cpp");
        #[cfg(windows)]
        let bin_path = dir.join("app.exe");
        #[cfg(not(windows))]
        let bin_path = dir.join("app");

        fs::write(&src_path, code)
            .map_err(|e| format!("C++-Datei konnte nicht geschrieben werden: {e}"))?;

        let mut compile_cmd = Command::new(&tools.bin);
        if tools.is_zig {
            let cache_dir = zig_cache_dir();
            compile_cmd
                .arg("c++")
                .arg("-std=c++20")
                .arg("-O0")
                .arg(&src_path)
                .arg("-o")
                .arg(&bin_path)
                .env("ZIG_GLOBAL_CACHE_DIR", &cache_dir)
                .env("ZIG_LOCAL_CACHE_DIR", &cache_dir)
                .current_dir(&dir);
        } else {
            compile_cmd
                .arg("-std=c++20")
                .arg("-O0")
                .arg(&src_path)
                .arg("-o")
                .arg(&bin_path)
                .current_dir(&dir);
        }
        #[cfg(target_os = "linux")]
        compile_cmd.arg("-pthread");

        // Erster Zig-Lauf baut libc++ einmalig in den Cache (danach < 0.5s)
        let compile_timeout = if tools.is_zig {
            Duration::from_secs(60)
        } else {
            Duration::from_secs(20)
        };

        let (c_ok, c_out, c_err) =
            run_tracked_process(compile_cmd, None, Arc::clone(&slot), compile_timeout)?;
        if !c_ok {
            let _ = fs::remove_dir_all(&dir);
            let msg = if c_err.trim().is_empty() { c_out } else { c_err };
            return Ok(json!({ "raw": "", "error": true, "err": msg.trim() }).to_string());
        }

        let stdin_str = if inputs.is_empty() {
            String::new()
        } else {
            inputs.join("\n") + "\n"
        };
        let mut run_cmd = Command::new(&bin_path);
        run_cmd.current_dir(&dir);

        let (r_ok, r_out, r_err) = run_tracked_process(
            run_cmd,
            Some(stdin_str.into_bytes()),
            slot,
            Duration::from_secs(12),
        )?;
        let _ = fs::remove_dir_all(&dir);

        Ok(json!({
            "raw": r_out,
            "error": !r_ok,
            "err": r_err.trim()
        })
        .to_string())
    })
    .await
    .map_err(|e| format!("C++-Task-Fehler: {e}"))?
}

#[tauri::command]
fn stop_cpp_task(state: tauri::State<'_, AppState>) {
    kill_slot(&state.cpp_child);
}

fn main() {
    tauri::Builder::default()
        .manage(AppState::default())
        .invoke_handler(tauri::generate_handler![
            load_app_state,
            save_app_state,
            save_export_file,
            detect_python,
            detect_runtimes,
            run_python_task,
            stop_python_task,
            repl_python,
            run_java_task,
            stop_java_task,
            run_cpp_task,
            stop_cpp_task
        ])
        .run(tauri::generate_context!())
        .expect("Fehler beim Starten von Quellraum");
}
