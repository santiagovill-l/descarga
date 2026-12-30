//! Descarga e instala yt-dlp, ffmpeg y Deno desde sus releases oficiales, sin permisos de administrador.

use sha2::{Digest, Sha256};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread::sleep;
use std::time::Duration;

pub struct Tool {
    pub name: &'static str,
    url: &'static str,
    /// Archivo publicado junto a la descarga que contiene su SHA-256.
    sums: &'static str,
    /// Ejecutables que aporta.
    pub files: &'static [&'static str],
}

pub const TOOLS: &[Tool] = &[
    Tool {
        name: "yt-dlp",
        url: "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe",
        sums: "https://github.com/yt-dlp/yt-dlp/releases/latest/download/SHA2-256SUMS",
        files: &["yt-dlp"],
    },
    Tool {
        name: "ffmpeg",
        url: "https://github.com/yt-dlp/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-gpl.zip",
        sums: "https://github.com/yt-dlp/FFmpeg-Builds/releases/download/latest/checksums.sha256",
        files: &["ffprobe", "ffmpeg"],
    },
    Tool {
        name: "Deno",
        url: "https://github.com/denoland/deno/releases/latest/download/deno-x86_64-pc-windows-msvc.zip",
        sums: "https://github.com/denoland/deno/releases/latest/download/deno-x86_64-pc-windows-msvc.zip.sha256sum",
        files: &["deno"],
    },
];

/// Proceso auxiliar en curso (0 si no hay), para detenerlo al cerrar la app.
pub static CHILD: AtomicU32 = AtomicU32::new(0);

/// curl y tar vienen con Windows 10 (1803) y posteriores.
fn system(name: &str) -> Command {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let mut c = Command::new(Path::new(&root).join("System32").join(format!("{name}.exe")));
    crate::hidden(&mut c).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    c
}

fn curl() -> Command {
    let mut c = system("curl");
    c.args(["-fsSL", "--retry", "3", "--connect-timeout", "20", "--speed-limit", "1000", "--speed-time", "30"]);
    c
}

fn run(mut cmd: Command, mut tick: impl FnMut()) -> io::Result<bool> {
    let mut child = cmd.spawn()?;
    CHILD.store(child.id(), Ordering::SeqCst);
    let result = loop {
        match child.try_wait() {
            Ok(None) => {
                tick();
                sleep(Duration::from_millis(200));
            }
            other => break other,
        }
    };
    CHILD.store(0, Ordering::SeqCst);
    Ok(result?.is_some_and(|s| s.success()))
}

fn remote_size(url: &str) -> Option<u64> {
    let out = curl().arg("-I").arg(url).stdout(Stdio::piped()).output().ok()?;
    // Con redirecciones hay varias cabeceras: vale la última.
    String::from_utf8_lossy(&out.stdout).lines().rev().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.eq_ignore_ascii_case("content-length").then(|| v.trim().parse().ok())?
    })
}

/// Baja `url` a `dest` e informa del porcentaje.
pub fn fetch(url: &str, dest: &Path, progress: &dyn Fn(f64)) -> Result<(), String> {
    let total = remote_size(url).filter(|t| *t > 0);
    let mut cmd = curl();
    cmd.arg("-o").arg(dest).arg(url);
    let ok = run(cmd, || {
        if let (Some(t), Ok(m)) = (total, fs::metadata(dest)) {
            progress((m.len() as f64 / t as f64 * 100.0).min(100.0));
        }
    })
    .map_err(|e| format!("No se pudo iniciar la descarga: {e}"))?;
    if ok { Ok(()) } else { Err("Se interrumpió la descarga. Revisa tu conexión a internet.".into()) }
}

/// Busca el SHA-256 de `file`, ya sea en una lista ("hash  archivo") o en un informe de un solo archivo.
fn parse_sum(text: &str, file: &str) -> Option<String> {
    let is_hash = |w: &&str| w.len() == 64 && w.bytes().all(|b| b.is_ascii_hexdigit());
    let in_list = text.lines().find_map(|l| {
        let mut w = l.split_whitespace();
        let hash = w.next().filter(is_hash)?;
        (w.next()?.trim_start_matches('*') == file).then_some(hash)
    });
    in_list
        .or_else(|| {
            let mut all = text.split_whitespace().filter(is_hash);
            let only = all.next()?;
            all.next().is_none().then_some(only)
        })
        .map(str::to_ascii_lowercase)
}

fn sha256(path: &Path) -> io::Result<String> {
    let mut hasher = Sha256::new();
    io::copy(&mut fs::File::open(path)?, &mut hasher)?;
    Ok(format!("{:x}", hasher.finalize()))
}

fn find_file(dir: &Path, name: &str) -> Option<PathBuf> {
    for e in fs::read_dir(dir).ok()?.flatten() {
        let p = e.path();
        if p.is_dir() {
            if let Some(f) = find_file(&p, name) {
                return Some(f);
            }
        } else if e.file_name().eq_ignore_ascii_case(name) {
            return Some(p);
        }
    }
    None
}

/// El antivirus puede retener unos segundos un archivo recién escrito.
fn move_file(from: &Path, to: &Path) -> io::Result<()> {
    let mut tries = 0;
    loop {
        match fs::rename(from, to) {
            Err(_) if tries < 20 => {
                tries += 1;
                sleep(Duration::from_millis(500));
            }
            r => return r,
        }
    }
}

/// Borra lo que quedara de una instalación interrumpida.
pub fn clean(bin: &Path) {
    for e in fs::read_dir(bin).into_iter().flatten().flatten() {
        if e.file_name().to_string_lossy().starts_with(".tmp-") {
            let _ = fs::remove_dir_all(e.path());
        }
    }
}

/// Instala una herramienta en `bin`. Los ejecutables solo aparecen allí completos y verificados.
pub fn install(tool: &Tool, bin: &Path, progress: &dyn Fn(f64)) -> Result<(), String> {
    let tmp = bin.join(format!(".tmp-{}-{}", std::process::id(), tool.name));
    let result = install_in(tool, bin, &tmp, progress);
    let _ = fs::remove_dir_all(&tmp);
    result.map_err(|e| format!("{}: {e}", tool.name))
}

fn install_in(tool: &Tool, bin: &Path, tmp: &Path, progress: &dyn Fn(f64)) -> Result<(), String> {
    let disk = |e: io::Error| format!("No se pudo guardar en el disco: {e}");
    let _ = fs::remove_dir_all(tmp);
    fs::create_dir_all(tmp).map_err(disk)?;

    let file = tool.url.rsplit('/').next().unwrap();
    let download = tmp.join(file);
    let sums = tmp.join("sums.txt");
    fetch(tool.sums, &sums, &|_| {})?;
    fetch(tool.url, &download, progress)?;

    let text = fs::read(&sums).map_err(disk)?;
    let expected = parse_sum(&String::from_utf8_lossy(&text), file).ok_or("No se encontró la suma de verificación.")?;
    if sha256(&download).map_err(disk)? != expected {
        return Err("La descarga no superó la verificación. Inténtalo de nuevo.".into());
    }

    if file.ends_with(".zip") {
        let mut tar = system("tar");
        tar.arg("-xf").arg(&download).arg("-C").arg(tmp);
        if !run(tar, || {}).map_err(disk)? {
            return Err("No se pudo descomprimir. Comprueba que haya espacio en el disco.".into());
        }
    }
    for name in tool.files {
        let exe = format!("{name}.exe");
        let from = find_file(tmp, &exe).ok_or_else(|| format!("Falta {exe} en la descarga."))?;
        move_file(&from, &bin.join(&exe)).map_err(disk)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "4ecf269cf8d492df9a1e5c8b52658a2b531bb18cb7739045229707fa3d8c76b6";
    const B: &str = "A450F28DE01BCAD49005EB4A1963883E871C19A0A1F642292882E5D079F3482D";

    #[test]
    fn suma_en_lista() {
        let list = format!("{B}  yt-dlp\n{A}  yt-dlp.exe\n");
        assert_eq!(parse_sum(&list, "yt-dlp.exe").as_deref(), Some(A));
        assert_eq!(parse_sum(&list, "otro.exe"), None);
    }

    #[test]
    fn suma_en_informe() {
        let report = format!("\r\nAlgorithm : SHA256\r\nHash      : {B}\r\nPath      : C:\\deno.zip\r\n");
        assert_eq!(parse_sum(&report, "deno.zip"), Some(B.to_lowercase()));
    }

    /// Usa la red: instala todo y convierte un video real a MP3 y MP4 con los argumentos de la app.
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn instala_y_descarga() {
        let dir = std::env::temp_dir().join("downloader-test");
        let _ = fs::remove_dir_all(&dir);
        let bin = dir.join("bin");
        for t in TOOLS {
            install(t, &bin, &|_| {}).unwrap();
            for f in t.files {
                assert!(bin.join(format!("{f}.exe")).is_file(), "falta {f}");
            }
        }
        assert_eq!(fs::read_dir(&bin).unwrap().count(), 4, "quedaron archivos temporales");
        assert!(Command::new(bin.join("deno.exe")).arg("--version").status().unwrap().success());

        let sample = dir.join("muestra.mp4");
        let ok = Command::new(bin.join("ffmpeg.exe"))
            .args(["-v", "error", "-f", "lavfi", "-i", "testsrc=d=2:s=320x240", "-f", "lavfi", "-i", "sine=d=2", "-pix_fmt", "yuv420p"])
            .arg(&sample).status().unwrap().success();
        assert!(ok);
        let mut server = Command::new("python").args(["-m", "http.server", "8765", "--bind", "127.0.0.1"]).current_dir(&dir).spawn().unwrap();
        sleep(Duration::from_secs(3));
        let out = dir.join("salida");
        let results: Vec<bool> = ["mp3", "mp4"].iter().map(|f| {
            Command::new(bin.join("yt-dlp.exe"))
                .arg("--ffmpeg-location").arg(bin.join("ffmpeg.exe"))
                .arg("-P").arg(&out).args(["-o", "%(title)s.%(ext)s"])
                .args(crate::format_args(f, "best"))
                .args(["--", "http://127.0.0.1:8765/muestra.mp4"])
                .status().unwrap().success()
        }).collect();
        let _ = server.kill();
        assert_eq!(results, [true, true]);
        assert!(out.join("muestra.mp3").is_file() && out.join("muestra.mp4").is_file());
        let _ = fs::remove_dir_all(&dir);
    }
}
