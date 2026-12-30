#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod tools;

use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use tao::{
    dpi::LogicalSize,
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy},
    window::WindowBuilder,
};
use wry::{WebContext, WebViewBuilder};

#[cfg(windows)]
use std::os::windows::process::CommandExt;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const UI: &str = include_str!("ui.html");

/// Mensajes que el hilo de trabajo envía a la interfaz.
type Proxy = EventLoopProxy<Value>;

#[derive(Default)]
struct Jobs {
    pids: HashMap<u64, u32>,
    cancelled: HashSet<u64>,
}

fn app_dir(base: Option<PathBuf>) -> PathBuf {
    let base = base.unwrap_or_else(std::env::temp_dir);
    let d = base.join("Downloader");
    // La app se llamaba "Descarga": conserva la configuración existente.
    let old = base.join("Descarga");
    if !d.exists() && old.is_dir() {
        let _ = std::fs::rename(&old, &d);
    }
    let _ = std::fs::create_dir_all(&d);
    d
}

fn config_path() -> PathBuf {
    app_dir(dirs::config_dir()).join("config.json")
}

fn load_config() -> Value {
    std::fs::read_to_string(config_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| json!({}))
}

fn save_config(cfg: &Value) {
    let _ = std::fs::write(config_path(), serde_json::to_string_pretty(cfg).unwrap());
}

fn default_folder() -> String {
    dirs::download_dir()
        .or_else(dirs::home_dir)
        .unwrap_or_else(|| PathBuf::from("."))
        .to_string_lossy()
        .into_owned()
}

/// Busca un ejecutable (yt-dlp, ffmpeg) junto al .exe, en PATH y en las rutas típicas de winget/scoop.
fn find_tool(name: &str) -> Option<PathBuf> {
    let file = if cfg!(windows) { format!("{name}.exe") } else { name.to_string() };
    let mut dirs_list: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(p) = exe.parent() {
            dirs_list.push(p.to_path_buf());
            dirs_list.push(p.join("bin"));
        }
    }
    dirs_list.push(app_dir(dirs::data_local_dir()).join("bin"));
    if let Some(path) = std::env::var_os("PATH") {
        dirs_list.extend(std::env::split_paths(&path));
    }
    if let Some(local) = dirs::data_local_dir() {
        dirs_list.push(local.join("Microsoft").join("WinGet").join("Links"));
    }
    if let Some(home) = dirs::home_dir() {
        dirs_list.push(home.join("scoop").join("shims"));
    }
    for d in &dirs_list {
        let p = d.join(&file);
        if p.is_file() {
            return Some(p);
        }
    }
    // Paquetes de winget recién instalados (antes de que PATH se refresque)
    if let Some(local) = dirs::data_local_dir() {
        let pkgs = local.join("Microsoft").join("WinGet").join("Packages");
        if let Some(p) = search_dir(&pkgs, &file, 4) {
            return Some(p);
        }
    }
    None
}

fn search_dir(dir: &Path, file: &str, depth: u32) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut subdirs = Vec::new();
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            subdirs.push(p);
        } else if p.file_name().map(|n| n.eq_ignore_ascii_case(file)).unwrap_or(false) {
            return Some(p);
        }
    }
    if depth == 0 {
        return None;
    }
    subdirs.into_iter().find_map(|d| search_dir(&d, file, depth - 1))
}

pub fn hidden(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

/// Construye los argumentos de yt-dlp para el formato y la calidad elegidos.
fn format_args(format: &str, quality: &str) -> Vec<String> {
    let s = |v: &str| v.to_string();
    let height: Option<u32> = quality.trim_end_matches('p').parse().ok();
    match format {
        "mp4" | "webm" | "mkv" => {
            let res = height.map(|h| format!("res:{h}")).unwrap_or_else(|| s("res"));
            let pref = match format {
                "mp4" => "ext:mp4:m4a",
                "webm" => "ext:webm:webm",
                _ => "ext",
            };
            vec![
                s("-f"), s("bv*+ba/b"),
                s("-S"), format!("{res},{pref}"),
                s("--merge-output-format"), s(format),
            ]
        }
        audio => {
            let q = match quality {
                "best" | "" => s("0"),
                kbps => format!("{}K", kbps.trim_end_matches('k')),
            };
            let mut v = vec![s("-f"), s("ba/b"), s("-x"), s("--audio-format"), s(audio)];
            if !matches!(audio, "wav" | "flac") {
                v.extend([s("--audio-quality"), q]);
            }
            if matches!(audio, "mp3" | "m4a") {
                v.extend([s("--embed-thumbnail"), s("--embed-metadata")]);
            }
            v
        }
    }
}

fn send(proxy: &Proxy, v: Value) {
    let _ = proxy.send_event(v);
}

fn status(proxy: &Proxy, cfg: &Value, installing: bool) {
    send(proxy, json!({
        "type": "init",
        "folder": cfg["folder"].as_str().map(String::from).unwrap_or_else(default_folder),
        "format": cfg["format"].as_str().unwrap_or("mp4"),
        "quality": cfg["quality"].as_str().unwrap_or("best"),
        "ytdlp": find_tool("yt-dlp").is_some(),
        "ffmpeg": find_tool("ffmpeg").is_some(),
        "installing": installing,
    }));
}

/// Informa del estado y, si falta alguna herramienta, la instala.
fn prepare(proxy: &Proxy, cfg: &Mutex<Value>) {
    static BUSY: AtomicBool = AtomicBool::new(false);
    let current = || cfg.lock().unwrap().clone();
    let missing: Vec<_> = tools::TOOLS.iter()
        .filter(|t| t.files.iter().any(|f| find_tool(f).is_none()))
        .collect();
    if missing.is_empty() || !cfg!(windows) {
        status(proxy, &current(), false);
        return;
    }
    if BUSY.swap(true, Ordering::SeqCst) {
        return;
    }
    status(proxy, &current(), true);
    let bin = app_dir(dirs::data_local_dir()).join("bin");
    tools::clean(&bin);
    let result = missing.iter().enumerate().try_for_each(|(i, t)| {
        let report = |percent: f64| send(proxy, json!({
            "type":"install","name":t.name,"step":i + 1,"steps":missing.len(),"percent":percent,
        }));
        report(0.0);
        tools::install(t, &bin, &report)
    });
    BUSY.store(false, Ordering::SeqCst);
    status(proxy, &current(), false);
    if let Err(message) = result {
        send(proxy, json!({"type":"install_error","message":message}));
    }
}

/// La ventana usa WebView2. Windows 11 lo incluye; en Windows 10 puede faltar.
#[cfg(windows)]
fn ensure_webview() -> bool {
    use rfd::{MessageButtons, MessageDialog, MessageDialogResult, MessageLevel};
    if wry::webview_version().is_ok() {
        return true;
    }
    let dialog = |level, text: &str, buttons| MessageDialog::new()
        .set_level(level).set_title("Downloader").set_description(text).set_buttons(buttons).show();
    let answer = dialog(
        MessageLevel::Info,
        "Falta Microsoft Edge WebView2, necesario para mostrar la ventana.\n\n¿Descargarlo e instalarlo ahora? Puede tardar unos minutos.",
        MessageButtons::OkCancel,
    );
    if answer != MessageDialogResult::Ok {
        return false;
    }
    let setup = app_dir(dirs::data_local_dir()).join("MicrosoftEdgeWebview2Setup.exe");
    let result = tools::fetch("https://go.microsoft.com/fwlink/p/?LinkId=2124703", &setup, &|_| {})
        .and_then(|_| Command::new(&setup).args(["/silent", "/install"]).status().map_err(|e| e.to_string()));
    let _ = std::fs::remove_file(&setup);
    if wry::webview_version().is_ok() {
        return true;
    }
    let detail = result.err().unwrap_or_else(|| "El instalador no terminó correctamente.".into());
    dialog(MessageLevel::Error, &format!("No se pudo instalar WebView2.\n\n{detail}"), MessageButtons::Ok);
    false
}

fn start_download(proxy: Proxy, jobs: Arc<Mutex<Jobs>>, id: u64, url: String, format: String, quality: String, folder: String) {
    thread::spawn(move || {
        let Some(ytdlp) = find_tool("yt-dlp") else {
            send(&proxy, json!({"type":"error","id":id,"message":"No se encontró yt-dlp"}));
            return;
        };
        let mut cmd = Command::new(&ytdlp);
        cmd.args([
            "--newline", "--progress", "--no-playlist", "--no-mtime",
            "--concurrent-fragments", "8",
            "--progress-template",
            "download:[dl]%(progress._percent_str)s|%(progress._speed_str)s|%(progress._eta_str)s|%(info.title)s",
            "--print", "before_dl:[title]%(title)s",
            "--print", "after_move:[file]%(filepath)s",
            "-P", &folder,
            "-o", "%(title)s.%(ext)s",
        ]);
        if let Some(ff) = find_tool("ffmpeg") {
            cmd.arg("--ffmpeg-location").arg(ff);
        }
        if let Some(deno) = find_tool("deno") {
            cmd.arg("--js-runtimes").arg(format!("deno:{}", deno.display()));
        }
        cmd.args(format_args(&format, &quality));
        cmd.arg("--").arg(&url);
        cmd.env("PYTHONIOENCODING", "utf-8").env("PYTHONUTF8", "1");
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).stdin(Stdio::null());
        hidden(&mut cmd);

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                send(&proxy, json!({"type":"error","id":id,"message":format!("No se pudo iniciar yt-dlp: {e}")}));
                return;
            }
        };
        jobs.lock().unwrap().pids.insert(id, child.id());

        let stderr = child.stderr.take().unwrap();
        let err_lines: Arc<Mutex<Vec<String>>> = Arc::default();
        let err_clone = err_lines.clone();
        let err_thread = thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                let mut v = err_clone.lock().unwrap();
                v.push(line);
                if v.len() > 20 { v.remove(0); }
            }
        });

        let mut file: Option<String> = None;
        let stdout = child.stdout.take().unwrap();
        for raw in BufReader::new(stdout).split(b'\n').map_while(Result::ok) {
            let line = String::from_utf8_lossy(&raw).trim().to_string();
            if let Some(rest) = line.strip_prefix("[dl]") {
                let p: Vec<&str> = rest.splitn(4, '|').collect();
                let pct = p.first().map(|x| x.trim().trim_end_matches('%').trim()).and_then(|x| x.parse::<f64>().ok());
                send(&proxy, json!({
                    "type":"progress","id":id,
                    "percent": pct,
                    "speed": p.get(1).map(|x| x.trim()).unwrap_or(""),
                    "eta": p.get(2).map(|x| x.trim()).unwrap_or(""),
                }));
            } else if let Some(t) = line.strip_prefix("[title]") {
                send(&proxy, json!({"type":"title","id":id,"title":t}));
            } else if let Some(f) = line.strip_prefix("[file]") {
                file = Some(f.to_string());
            } else if line.starts_with("[Merger]") || line.starts_with("[ExtractAudio]") || line.starts_with("[VideoConvertor]") {
                send(&proxy, json!({"type":"processing","id":id}));
            }
        }
        let ok = child.wait().map(|s| s.success()).unwrap_or(false);
        let _ = err_thread.join();
        let cancelled = {
            let mut j = jobs.lock().unwrap();
            j.pids.remove(&id);
            j.cancelled.remove(&id)
        };
        if cancelled {
            send(&proxy, json!({"type":"cancelled","id":id}));
        } else if ok {
            send(&proxy, json!({"type":"done","id":id,"file":file}));
        } else {
            let errs = err_lines.lock().unwrap();
            let msg = errs.iter().rev().find(|l| l.contains("ERROR"))
                .or(errs.last())
                .map(|l| l.replace("ERROR: ", ""))
                .unwrap_or_else(|| "La descarga falló".into());
            send(&proxy, json!({"type":"error","id":id,"message":msg}));
        }
    });
}

fn kill_tree(pid: u32) {
    #[cfg(windows)]
    {
        let _ = hidden(Command::new("taskkill").args(["/T", "/F", "/PID", &pid.to_string()])).status();
    }
    #[cfg(not(windows))]
    {
        let _ = Command::new("kill").arg(pid.to_string()).status();
    }
}

fn main() -> wry::Result<()> {
    #[cfg(windows)]
    if !ensure_webview() {
        return Ok(());
    }

    let event_loop = EventLoopBuilder::<Value>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    let window = WindowBuilder::new()
        .with_title("Downloader")
        .with_inner_size(LogicalSize::new(760.0, 720.0))
        .with_min_inner_size(LogicalSize::new(520.0, 560.0))
        .build(&event_loop)
        .expect("no se pudo crear la ventana");

    let config = Arc::new(Mutex::new(load_config()));
    let jobs: Arc<Mutex<Jobs>> = Arc::default();

    let ipc_proxy = proxy.clone();
    let ipc_cfg = config.clone();
    let ipc_jobs = jobs.clone();
    let handler = move |req: wry::http::Request<String>| {
        let Ok(msg) = serde_json::from_str::<Value>(req.body()) else { return };
        let p = ipc_proxy.clone();
        let str_of = |k: &str| msg[k].as_str().unwrap_or("").to_string();
        match msg["cmd"].as_str().unwrap_or("") {
            "init" => {
                let cfg = ipc_cfg.clone();
                thread::spawn(move || prepare(&p, &cfg));
            }
            "prefs" => {
                let mut cfg = ipc_cfg.lock().unwrap();
                for k in ["format", "quality"] {
                    if let Some(v) = msg[k].as_str() { cfg[k] = json!(v); }
                }
                save_config(&cfg);
            }
            "pick_folder" => {
                let cfg = ipc_cfg.clone();
                let current = str_of("folder");
                thread::spawn(move || {
                    if let Some(dir) = rfd::FileDialog::new().set_directory(&current).set_title("Elegir carpeta de descarga").pick_folder() {
                        let d = dir.to_string_lossy().into_owned();
                        let mut c = cfg.lock().unwrap();
                        c["folder"] = json!(d);
                        save_config(&c);
                        send(&p, json!({"type":"folder","folder":d}));
                    }
                });
            }
            "download" => {
                let id = msg["id"].as_u64().unwrap_or(0);
                start_download(p, ipc_jobs.clone(), id, str_of("url"), str_of("format"), str_of("quality"), str_of("folder"));
            }
            "cancel" => {
                let id = msg["id"].as_u64().unwrap_or(0);
                let mut j = ipc_jobs.lock().unwrap();
                if let Some(pid) = j.pids.get(&id).copied() {
                    j.cancelled.insert(id);
                    drop(j);
                    thread::spawn(move || kill_tree(pid));
                }
            }
            "reveal" => {
                let path = str_of("path");
                #[cfg(windows)]
                {
                    if Path::new(&path).is_file() {
                        let _ = Command::new("explorer").raw_arg(format!("/select,\"{path}\"")).spawn();
                    } else {
                        let _ = Command::new("explorer").arg(&path).spawn();
                    }
                }
            }
            "update" => {
                thread::spawn(move || {
                    if let Some(y) = find_tool("yt-dlp") {
                        let out = hidden(Command::new(y).arg("-U")).output();
                        let text = out.map(|o| String::from_utf8_lossy(&o.stdout).lines().last().unwrap_or("").to_string()).unwrap_or_default();
                        send(&p, json!({"type":"toast","message": if text.is_empty() { "yt-dlp revisado".into() } else { text }}));
                    }
                });
            }
            _ => {}
        }
    };

    let mut ctx = WebContext::new(Some(app_dir(dirs::data_local_dir()).join("webview")));
    let webview = WebViewBuilder::new_with_web_context(&mut ctx)
        .with_html(UI)
        .with_background_color((255, 255, 255, 255))
        .with_devtools(cfg!(debug_assertions))
        .with_ipc_handler(handler)
        .build(&window)?;

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(v) => {
                let _ = webview.evaluate_script(&format!("window.onRust({v})"));
            }
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
                for pid in jobs.lock().unwrap().pids.values() {
                    kill_tree(*pid);
                }
                let installer = tools::CHILD.load(Ordering::SeqCst);
                if installer != 0 {
                    kill_tree(installer);
                }
                *control_flow = ControlFlow::Exit;
            }
            _ => {}
        }
    });
}
