//! Ctrl+C y confirmaciones.
use crate::{
    failure::{CANCELLED, Failure, Outcome},
    output::note,
};
use std::{
    io::{self, IsTerminal, Write},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::Duration,
};

/// Cuenta de pulsaciones de Ctrl+C.
#[derive(Debug, Clone, Default)]
pub struct Interrupt(Arc<AtomicUsize>);

impl Interrupt {
    /// La primera pulsación pide un cierre ordenado; la segunda termina el proceso.
    pub fn install() -> Outcome<Self> {
        let interrupt = Self::default();
        let shared = interrupt.clone();
        ctrlc::set_handler(move || {
            if shared.0.fetch_add(1, Ordering::SeqCst) == 0 {
                note("\nCerrando de forma ordenada... Ctrl+C otra vez para forzar.");
            } else {
                std::process::exit(CANCELLED.into());
            }
        })
        .map_err(|e| Failure::general(format!("no se pudo atender Ctrl+C: {e}")))?;
        Ok(interrupt)
    }
    pub fn is_set(&self) -> bool {
        self.0.load(Ordering::SeqCst) > 0
    }
    /// Da por atendida la pulsación, para seguir con un trabajo que se puede volver a cancelar.
    pub fn clear(&self) {
        self.0.store(0, Ordering::SeqCst);
    }
    #[cfg(test)]
    pub fn trigger(&self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

/// Pide confirmación; sin terminal exige `--si` para no borrar nada por accidente.
pub fn confirm(question: &str, yes: bool, interrupt: &Interrupt) -> Outcome<()> {
    if yes {
        return Ok(());
    }
    if !io::stdin().is_terminal() {
        return Err(Failure::usage(format!(
            "{question} No hay una terminal para confirmarlo: agrega --si."
        )));
    }
    let mut stderr = io::stderr();
    let _ = write!(stderr, "{question} [s/N] ");
    let _ = stderr.flush();
    // La lectura va en otro hilo para que Ctrl+C no quede esperando un Intro.
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let _ = tx.send(io::stdin().read_line(&mut line).map(|_| line));
    });
    loop {
        if interrupt.is_set() {
            return Err(Failure::cancelled());
        }
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(Ok(line)) if accepts(&line) => return Ok(()),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            _ => return Err(Failure::cancelled()),
        }
    }
}

fn accepts(line: &str) -> bool {
    matches!(
        line.trim().to_lowercase().as_str(),
        "s" | "si" | "sí" | "y" | "yes"
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_explicit_answers_accept() {
        assert!(super::accepts(" Sí\n") && super::accepts("s\n"));
        assert!(!super::accepts("\n") && !super::accepts("no") && !super::accepts(""));
    }
}
