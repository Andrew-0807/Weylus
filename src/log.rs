use std::io::Write;
use std::path::Path;
use std::sync::{mpsc, Mutex};
use tracing_subscriber::layer::SubscriberExt;

struct GuiTracingWriter {
    gui_sender: mpsc::SyncSender<String>,
}

impl Write for GuiTracingWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.gui_sender
            .try_send(String::from_utf8_lossy(buf).trim_start().into())
            .ok();
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct GuiTracingWriterFactory {
    sender: mpsc::SyncSender<String>,
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for GuiTracingWriterFactory {
    type Writer = GuiTracingWriter;
    fn make_writer(&'a self) -> Self::Writer {
        Self::Writer {
            gui_sender: self.sender.clone(),
        }
    }
}

pub fn get_log_level() -> tracing::Level {
    #[cfg(debug_assertions)]
    let mut level = tracing::Level::DEBUG;

    #[cfg(not(debug_assertions))]
    let mut level = tracing::Level::INFO;

    if let Ok(var) = std::env::var("WEYLUS_LOG_LEVEL") {
        let l: Result<tracing::Level, _> = var.parse();
        if let Ok(l) = l {
            level = l;
        }
    }
    level
}

struct SafeStdout;

impl Write for SafeStdout {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match std::io::stdout().write(buf) {
            Ok(n) => Ok(n),
            Err(e)
                if e.kind() == std::io::ErrorKind::BrokenPipe || e.raw_os_error() == Some(232) =>
            {
                Ok(buf.len())
            }
            Err(e) => Err(e),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        let _ = std::io::stdout().flush();
        Ok(())
    }
}

struct SafeStderr;

impl Write for SafeStderr {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match std::io::stderr().write(buf) {
            Ok(n) => Ok(n),
            Err(e)
                if e.kind() == std::io::ErrorKind::BrokenPipe || e.raw_os_error() == Some(232) =>
            {
                Ok(buf.len())
            }
            Err(e) => Err(e),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        let _ = std::io::stderr().flush();
        Ok(())
    }
}

/// Logs to `weylus.log` in `dir`, for the desktop app, which has no console. The previous run's
/// log is kept as `weylus.old.log`.
pub fn setup_file_logging(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join("weylus.log");
    let _ = std::fs::rename(&path, dir.join("weylus.old.log"));
    let logger = tracing_subscriber::fmt()
        .with_max_level(get_log_level())
        .with_ansi(false)
        .with_writer(Mutex::new(std::fs::File::create(path)?))
        .finish();
    tracing::subscriber::set_global_default(logger).expect("Failed to setup logger!");
    Ok(())
}

pub fn setup_logging(sender: mpsc::SyncSender<String>) {
    if std::env::var("WEYLUS_LOG_JSON").is_ok() {
        let logger = tracing_subscriber::fmt()
            .json()
            .with_max_level(get_log_level())
            .with_writer(|| SafeStdout)
            .finish()
            .with(
                tracing_subscriber::fmt::Layer::default()
                    .with_ansi(false)
                    .without_time()
                    .with_target(false)
                    .compact()
                    .with_writer(GuiTracingWriterFactory { sender }),
            );
        tracing::subscriber::set_global_default(logger).expect("Failed to setup logger!");
    } else {
        let logger = tracing_subscriber::fmt()
            .with_max_level(get_log_level())
            .with_writer(|| SafeStderr)
            .finish()
            .with(
                tracing_subscriber::fmt::Layer::default()
                    .with_ansi(false)
                    .without_time()
                    .with_target(false)
                    .compact()
                    .with_writer(GuiTracingWriterFactory { sender }),
            );
        tracing::subscriber::set_global_default(logger).expect("Failed to setup logger!");
    }
}
