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

Descarga `downloader-windows-x64.zip` desde [Releases](../../releases/latest), descomprímelo y abre `downloader.exe`. No necesita instalador; mantén juntos los archivos del zip.

## Requisitos

- Windows 10/11 (WebView2 viene incluido en Windows 11).
- yt-dlp y ffmpeg:

```powershell
winget install -e --id yt-dlp.yt-dlp
winget install -e --id Gyan.FFmpeg
```

- Opcional, para todas las calidades de YouTube: `winget install -e --id DenoLand.Deno`

La app busca estas herramientas junto al `.exe`, en `PATH` y en las carpetas de winget y scoop.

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
- `src/ui.html`: interfaz (HTML/CSS/JS), embebida en el binario.
