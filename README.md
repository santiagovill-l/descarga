# Downloader

Descargador de video y audio minimalista para Windows, escrito en Rust sobre [yt-dlp](https://github.com/yt-dlp/yt-dlp).

- Interfaz limpia: pega un enlace y descarga.
- Formatos: **MP4**, **WEBM**, **MP3**, **M4A**, **WAV**.
- Calidades: video de 360p a 4K, audio de 128 a 320 kbps.
- Elige la carpeta de destino (se recuerda entre sesiones).
- Varias descargas a la vez, con progreso, velocidad, tiempo restante y cancelación.
- Descarga 8 fragmentos en paralelo.
- Ventana nativa con [wry](https://github.com/tauri-apps/wry) + [tao](https://github.com/tauri-apps/tao); ejecutable de menos de 1 MB.

## Instalar

1. Descarga [`Downloader.exe`](../../releases/latest/download/Downloader.exe).
2. Ábrelo.

La primera vez baja lo que falte (yt-dlp, ffmpeg y Deno, unos 280 MB) de sus releases oficiales, comprueba su SHA-256 y lo guarda en `%LOCALAPPDATA%\Downloader\bin`. No necesita permisos de administrador. Si ya tienes esas herramientas junto al `.exe`, en `PATH` o instaladas con winget o scoop, usa las tuyas.

Requiere Windows 10 (1803) o posterior de 64 bits. Si falta WebView2, la app ofrece instalarlo.

> El ejecutable no está firmado digitalmente, así que SmartScreen puede mostrar un aviso la primera vez.

## Compilar

```powershell
cargo build --release
```

El ejecutable queda en `target\release\downloader.exe`.

> Si la ruta del proyecto es muy larga, el enlazador de Windows puede fallar con `LNK1104`. Usa una ruta corta o define `CARGO_TARGET_DIR`.

## Publicar una versión

Sube el número de `version` en `Cargo.toml` y lleva el cambio a `main`. GitHub Actions compila el ejecutable y crea el release.

## Estructura

- `src/main.rs`: ventana, comunicación con la interfaz y ejecución de yt-dlp.
- `src/tools.rs`: instalación automática de yt-dlp, ffmpeg y Deno.
- `src/ui.html`: interfaz (HTML/CSS/JS), embebida en el binario.
