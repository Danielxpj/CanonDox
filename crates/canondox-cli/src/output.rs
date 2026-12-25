//! Escritura en stdout y stderr sin pánicos si el otro extremo se cierra.
use crate::failure::{BROKEN_PIPE, Failure, Outcome};
use serde::Serialize;
use std::io::{self, IsTerminal, Write};

pub struct Output {
    writer: Box<dyn Write>,
    pub json: bool,
    pub terminal: bool,
}

fn closed(error: io::Error) -> Failure {
    if error.kind() == io::ErrorKind::BrokenPipe {
        Failure::new(BROKEN_PIPE, "")
    } else {
        Failure::general(format!("no se pudo escribir la salida: {error}"))
    }
}

impl Output {
    pub fn stdout(json: bool) -> Self {
        Self {
            writer: Box::new(io::stdout()),
            json,
            terminal: io::stdout().is_terminal(),
        }
    }
    #[cfg(test)]
    pub fn to(writer: impl Write + 'static, json: bool) -> Self {
        Self {
            writer: Box::new(writer),
            json,
            terminal: false,
        }
    }
    pub fn text(&mut self, text: &str) -> Outcome<()> {
        let end = if text.ends_with('\n') || text.is_empty() {
            ""
        } else {
            "\n"
        };
        self.bytes(format!("{text}{end}").as_bytes())
    }
    pub fn bytes(&mut self, bytes: &[u8]) -> Outcome<()> {
        self.writer
            .write_all(bytes)
            .and_then(|()| self.writer.flush())
            .map_err(closed)
    }
    /// Documento único, legible.
    pub fn document(&mut self, value: &impl Serialize) -> Outcome<()> {
        self.serialized(serde_json::to_string_pretty(value))
    }
    /// Un objeto por línea, para los comandos que informan a medida que avanzan.
    pub fn record(&mut self, value: &impl Serialize) -> Outcome<()> {
        self.serialized(serde_json::to_string(value))
    }
    fn serialized(&mut self, text: serde_json::Result<String>) -> Outcome<()> {
        let text = text.map_err(|e| Failure::general(format!("no se pudo generar JSON: {e}")))?;
        self.text(&text)
    }
}

/// Mensaje para la persona, en stderr. Si stderr ya no existe no hay a quién avisar.
pub fn note(message: &str) {
    let _ = writeln!(io::stderr(), "{message}");
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Broken;
    impl Write for Broken {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::ErrorKind::BrokenPipe.into())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn broken_pipe_is_a_silent_failure() {
        let failure = Output::to(Broken, false).text("hola").unwrap_err();
        assert_eq!(failure, Failure::new(BROKEN_PIPE, ""));
    }
}
