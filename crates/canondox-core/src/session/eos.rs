//! Control de la cámara mediante las claves de configuración de libgphoto2 para Canon EOS.
use super::{
    Event, FocusStep,
    worker::{BUSY_SEQUENCE, Step, Worker},
};
use crate::{ConfigKind, ConfigNode, ConfigValue, Error, FileId, Result};
use std::time::{Duration, Instant};

const AF_HOLD: Duration = Duration::from_millis(1500);

impl FocusStep {
    fn choice(self) -> (&'static str, usize) {
        match self {
            Self::Near1 => ("Near 1", 0),
            Self::Near2 => ("Near 2", 1),
            Self::Near3 => ("Near 3", 2),
            Self::Far1 => ("Far 1", 4),
            Self::Far2 => ("Far 2", 5),
            Self::Far3 => ("Far 3", 6),
        }
    }
}

/// Un ajuste concreto que pulsa o suelta el disparador.
pub(super) type Action = (&'static str, ConfigValue);

impl Worker {
    /// Nodo de configuración, releyendo una vez si no estaba (depende del modo de la cámara).
    pub(super) fn node(&mut self, key: &str) -> Result<ConfigNode> {
        if let Some(node) = self.config.as_ref().and_then(|c| c.find(key)) {
            return Ok(node.clone());
        }
        self.load_config()?;
        self.config
            .as_ref()
            .and_then(|c| c.find(key))
            .cloned()
            .ok_or_else(|| Error::Unsupported(format!("ajuste «{key}»")))
    }

    /// Escribe un ajuste y refleja el cambio en la copia local.
    pub(super) fn apply(&mut self, key: &str, value: &ConfigValue) -> Result<()> {
        self.backend.set_config(key, value)?;
        if let Some(node) = self.config.as_mut().and_then(|c| find_mut(c, key)) {
            store(node, value);
        }
        Ok(())
    }

    fn choose(&mut self, key: &str, names: &[&str], index: (usize, usize)) -> Result<ConfigValue> {
        let node = self.node(key)?;
        pick(&node, names, index)
            .map(ConfigValue::Choice)
            .ok_or_else(|| Error::Unsupported(format!("{} en «{key}»", names.join(" / "))))
    }

    pub(super) fn set_config(&mut self, name: String, value: ConfigValue) -> Step {
        let label = self
            .config
            .as_ref()
            .and_then(|c| c.find(&name))
            .map_or_else(|| name.clone(), |node| node.label.clone());
        if self.sequence.as_ref().is_some_and(|s| s.uses(&name)) {
            self.out.failed(format!("Cambiar «{label}»"), BUSY_SEQUENCE);
            self.schedule_reload(Duration::ZERO, true);
            return Ok(());
        }
        let result = self.apply(&name, &value);
        // Un ajuste puede alterar otros; si falló, así la interfaz recupera el valor real.
        self.schedule_reload(Duration::from_millis(500), true);
        match result {
            Ok(()) => {
                self.target_checked |= name == "capturetarget";
                self.out.emit(Event::ConfigChanged { name });
                Ok(())
            }
            Err(error) => self.fail(format!("Cambiar «{label}»"), error),
        }
    }

    /// De fábrica libgphoto2 deja los disparos remotos en la RAM de la cámara, donde se pierden
    /// si nadie los baja. Se cambia una vez, salvo que el usuario haya elegido otra cosa.
    pub(super) fn ensure_capture_target(&mut self) -> Step {
        if self.target_checked {
            return Ok(());
        }
        let result = self.node("capturetarget").and_then(|node| {
            let card = pick(&node, &["Memory card", "card"], (2, 1))
                .ok_or_else(|| Error::Unsupported("guardar en la tarjeta".into()))?;
            let current = matches!(&node.kind, ConfigKind::Choice { value, .. } if *value == card);
            if !current {
                self.apply("capturetarget", &ConfigValue::Choice(card))?;
            }
            Ok(!current)
        });
        match result {
            Ok(changed) => {
                self.target_checked = true;
                if changed {
                    self.out.emit(Event::ConfigChanged {
                        name: "capturetarget".into(),
                    });
                    self.out.notice(
                        "Los disparos desde el PC se guardarán en la tarjeta de memoria de la cámara",
                    );
                }
                Ok(())
            }
            Err(Error::Disconnected) => self.lost(),
            // Sin ese ajuste la cámara decide; no es motivo para no disparar.
            Err(Error::Unsupported(_)) => {
                self.target_checked = true;
                Ok(())
            }
            Err(error) => {
                self.out.notice(format!(
                    "No se pudo elegir la tarjeta como destino de los disparos: {error}"
                ));
                Ok(())
            }
        }
    }

    pub(super) fn capture_command(&mut self) -> Step {
        if self.exclusive() {
            self.out.failed("Disparar", BUSY_SEQUENCE);
            return Ok(());
        }
        match self.shoot()? {
            Ok(_) => Ok(()),
            Err(error) => self.fail("Disparar", error),
        }
    }

    /// Dispara una foto. El error interior no termina la sesión.
    pub(super) fn shoot(&mut self) -> Step<Result<Option<FileId>>> {
        self.ensure_capture_target()?;
        self.release_autofocus()?;
        match self.backend.capture_image() {
            Ok(id) => {
                self.out.emit(Event::Captured(id.clone()));
                self.add_file(id.clone(), true, 0)?;
                Ok(Ok(Some(id)))
            }
            Err(Error::Disconnected) => self.lost(),
            // El archivo llegará después como aviso de la cámara.
            Err(Error::Unsupported(_)) if self.info.capabilities.trigger_capture => {
                match self.backend.trigger_capture() {
                    Err(Error::Disconnected) => self.lost(),
                    other => Ok(other.map(|()| None)),
                }
            }
            Err(error) => Ok(Err(error)),
        }
    }

    pub(super) fn autofocus(&mut self) -> Step {
        if self.exclusive() {
            self.out.failed("Enfocar", BUSY_SEQUENCE);
            return Ok(());
        }
        let result = self
            .node("autofocusdrive")
            .and_then(|_| self.apply("autofocusdrive", &ConfigValue::Toggle(true)));
        match result {
            Ok(()) => {
                self.af_release = Some(Instant::now() + AF_HOLD);
                Ok(())
            }
            Err(error) => self.fail("Enfocar", error),
        }
    }

    /// La orden de enfoque queda activa hasta anularla, y bloquea el enfoque manual.
    pub(super) fn release_autofocus(&mut self) -> Step {
        if self.af_release.take().is_none() {
            return Ok(());
        }
        match self.apply("autofocusdrive", &ConfigValue::Toggle(false)) {
            Err(Error::Disconnected) => self.lost(),
            Err(error) => {
                tracing::debug!(%error, "no se pudo soltar el autofoco");
                Ok(())
            }
            Ok(()) => Ok(()),
        }
    }

    pub(super) fn focus(&mut self, step: FocusStep) -> Step {
        let message = if self.exclusive() {
            BUSY_SEQUENCE
        } else if !self.live.on {
            "activa primero la vista en vivo"
        } else {
            self.release_autofocus()?;
            return match self.drive_focus(step) {
                Ok(()) => Ok(()),
                Err(error) => self.fail("Mover el enfoque", error),
            };
        };
        self.out.failed("Mover el enfoque", message);
        Ok(())
    }

    pub(super) fn drive_focus(&mut self, step: FocusStep) -> Result<()> {
        let (name, index) = step.choice();
        let value = self.choose("manualfocusdrive", &[name], (7, index))?;
        self.backend.set_config("manualfocusdrive", &value)
    }

    /// Sin esta clave la vista en vivo se activa sola al pedir el primer fotograma.
    pub(super) fn toggle_viewfinder(&mut self, on: bool) -> Step {
        match self.apply("viewfinder", &ConfigValue::Toggle(on)) {
            Err(Error::Disconnected) => self.lost(),
            Err(error) => {
                tracing::debug!(%error, on, "no se pudo cambiar el visor");
                Ok(())
            }
            Ok(()) => Ok(()),
        }
    }

    pub(super) fn set_movie(&mut self, on: bool) -> Step {
        let choice = if on {
            self.choose("movierecordtarget", &["Card"], (3, 2))
        } else {
            self.choose("movierecordtarget", &["None"], (3, 0))
        };
        let value = match choice {
            Ok(value) => value,
            Err(error) => {
                self.out.emit(Event::MovieState(self.movie));
                return self.fail("Grabar vídeo", error);
            }
        };
        if on && !self.live.on {
            self.toggle_viewfinder(true)?;
        }
        let result = self.apply("movierecordtarget", &value);
        if result.is_ok() {
            self.movie = on;
        }
        if !self.movie && !self.live.on {
            self.toggle_viewfinder(false)?;
        }
        self.out.emit(Event::MovieState(self.movie));
        match result {
            Err(error) if on && !matches!(error, Error::Disconnected) => {
                self.out.failed(
                    "Grabar vídeo",
                    format!("{error}. Comprueba que la cámara esté en modo de vídeo"),
                );
                Ok(())
            }
            Err(error) => self.fail("Detener la grabación", error),
            Ok(()) => Ok(()),
        }
    }

    pub(super) fn sync_clock(&mut self) -> Step {
        match self.write_clock() {
            Ok(text) => {
                self.out.notice(text);
                self.schedule_reload(Duration::from_millis(500), true);
                Ok(())
            }
            Err(error) => self.fail("Sincronizar el reloj", error),
        }
    }

    fn write_clock(&mut self) -> Result<&'static str> {
        let now = ConfigValue::Date(chrono::Utc::now().timestamp());
        let on = ConfigValue::Toggle(true);
        // `syncdatetime` escribe la hora UTC como si fuera local (config.c de libgphoto2), así
        // que solo se usa si no hay nada mejor.
        let options = [
            (
                "syncdatetimeutc",
                &on,
                "Reloj sincronizado con el PC, según la zona horaria configurada en la cámara",
            ),
            ("datetime", &now, "Reloj sincronizado con el PC"),
            (
                "syncdatetime",
                &on,
                "Reloj sincronizado con el PC; revisa la hora, la cámara puede mostrarla en UTC",
            ),
        ];
        let mut failure = Error::Unsupported("sincronizar el reloj".into());
        for (key, value, text) in options {
            match self.node(key) {
                Ok(node) if node.read_only => continue,
                Ok(_) => {}
                Err(Error::Unsupported(_)) => continue,
                Err(error) => return Err(error),
            }
            match self.apply(key, value) {
                Ok(()) => return Ok(text),
                Err(Error::Disconnected) => return Err(Error::Disconnected),
                Err(error) => failure = error,
            }
        }
        Err(failure)
    }

    /// Formas de abrir el obturador, con las de cerrarlo que corresponden a cada una.
    /// libgphoto2 2.5.34 llama «Press Full MF» (sin autofoco) a lo que antes era «Press Full».
    pub(super) fn bulb_actions(&mut self) -> Result<Vec<(Action, Vec<Action>)>> {
        const REMOTE: &str = "eosremoterelease";
        let mut actions = Vec::new();
        match self.node(REMOTE) {
            Ok(node) => {
                let modern = choice_count(&node) == 8;
                let press = pick(
                    &node,
                    &["Press Full MF", "Press Full"],
                    if modern { (8, 4) } else { (11, 2) },
                );
                let releases: Vec<Action> = [("Release Full", 6), ("Release", 7)]
                    .into_iter()
                    .filter_map(|(name, index)| {
                        pick(&node, &[name], if modern { (8, index) } else { (11, 4) })
                    })
                    .map(|value| (REMOTE, ConfigValue::Choice(value)))
                    .collect();
                if let (Some(press), false) = (press, releases.is_empty()) {
                    actions.push(((REMOTE, ConfigValue::Choice(press)), releases));
                }
            }
            Err(Error::Unsupported(_)) => {}
            Err(error) => return Err(error),
        }
        match self.node("bulb") {
            Ok(_) => actions.push((
                ("bulb", ConfigValue::Toggle(true)),
                vec![("bulb", ConfigValue::Toggle(false))],
            )),
            Err(Error::Unsupported(_)) => {}
            Err(error) => return Err(error),
        }
        if actions.is_empty() {
            return Err(Error::Unsupported("exposición bulb desde el PC".into()));
        }
        Ok(actions)
    }
}

fn choice_count(node: &ConfigNode) -> usize {
    match &node.kind {
        ConfigKind::Choice { choices, .. } => choices.len(),
        _ => 0,
    }
}

/// Busca una opción por su nombre en inglés. libgphoto2 puede traducirlas según el idioma del
/// sistema; entonces se recurre a su posición, si la lista tiene el tamaño conocido.
pub(super) fn pick(
    node: &ConfigNode,
    names: &[&str],
    (len, index): (usize, usize),
) -> Option<String> {
    let ConfigKind::Choice { choices, .. } = &node.kind else {
        return None;
    };
    names
        .iter()
        .find_map(|name| choices.iter().find(|c| c.eq_ignore_ascii_case(name)))
        .or_else(|| choices.get(index).filter(|_| choices.len() == len))
        .cloned()
}

/// Valor actual de un nodo, listo para volver a escribirlo.
pub(super) fn value_of(node: &ConfigNode) -> Option<ConfigValue> {
    Some(match &node.kind {
        ConfigKind::Text { value } => ConfigValue::Text(value.clone()),
        ConfigKind::Range { value, .. } => ConfigValue::Range(*value),
        ConfigKind::Toggle { value } => ConfigValue::Toggle((*value)?),
        ConfigKind::Choice { value, .. } => ConfigValue::Choice(value.clone()),
        ConfigKind::Date { value } => ConfigValue::Date(*value),
        ConfigKind::Section { .. } | ConfigKind::Button => return None,
    })
}

/// Interpreta un texto según el tipo del ajuste.
pub(super) fn parse_value(node: &ConfigNode, text: &str) -> Result<ConfigValue> {
    let invalid = || Error::Settings(format!("«{text}» no es válido para «{}»", node.label));
    match &node.kind {
        ConfigKind::Choice { choices, .. } => choices
            .iter()
            .find(|choice| *choice == text)
            .cloned()
            .map(ConfigValue::Choice)
            .ok_or_else(invalid),
        ConfigKind::Range { min, max, .. } => text
            .parse::<f32>()
            .ok()
            .filter(|value| (*min..=*max).contains(value))
            .map(ConfigValue::Range)
            .ok_or_else(invalid),
        ConfigKind::Text { .. } => Ok(ConfigValue::Text(text.to_owned())),
        _ => Err(invalid()),
    }
}

fn find_mut<'a>(node: &'a mut ConfigNode, name: &str) -> Option<&'a mut ConfigNode> {
    if node.name == name {
        return Some(node);
    }
    match &mut node.kind {
        ConfigKind::Section { children } => children.iter_mut().find_map(|c| find_mut(c, name)),
        _ => None,
    }
}

fn store(node: &mut ConfigNode, new: &ConfigValue) {
    match (&mut node.kind, new) {
        (ConfigKind::Text { value }, ConfigValue::Text(new)) => value.clone_from(new),
        (ConfigKind::Range { value, .. }, ConfigValue::Range(new)) => *value = *new,
        (ConfigKind::Toggle { value }, ConfigValue::Toggle(new)) => *value = Some(*new),
        (ConfigKind::Choice { value, .. }, ConfigValue::Choice(new)) => value.clone_from(new),
        (ConfigKind::Date { value }, ConfigValue::Date(new)) => *value = *new,
        _ => {}
    }
}
