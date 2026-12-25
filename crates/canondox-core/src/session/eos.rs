//! Control de la cámara mediante las claves de configuración de libgphoto2 para Canon EOS.
use super::{
    Event, FocusStep,
    worker::{BUSY_SEQUENCE, Step, Worker},
};
use crate::{ConfigKind, ConfigNode, ConfigValue, Error, FileId, Result};
use std::time::{Duration, Instant};

const AF_HOLD: Duration = Duration::from_millis(1500);
const TARGET_ATTEMPTS: u32 = 10;
const STOP_ATTEMPTS: u32 = 10;
const RETRY_PAUSE: Duration = Duration::from_millis(200);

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
/// Pulsar el disparador y las formas de soltarlo.
pub(super) type Release = (Action, Vec<Action>);

const SHOT_MARGIN: Duration = Duration::from_secs(15);
const REMOTE: &str = "eosremoterelease";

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

    /// De fábrica libgphoto2 pone la cámara, con solo conectarla, a guardar en la memoria del PC:
    /// también las fotos hechas con su propio botón, que se pierden si nadie las baja. Se cambia al
    /// abrir la sesión, salvo que el usuario elija después otra cosa.
    pub(super) fn ensure_capture_target(&mut self) -> Step {
        self.retry_target(false);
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
                        "Las fotos se guardarán en la tarjeta de memoria de la cámara, también las que dispares desde el PC",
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
                self.target_retries += 1;
                match self.target_retries {
                    ..TARGET_ATTEMPTS => self.retry_target(true),
                    TARGET_ATTEMPTS => self.out.notice(format!(
                        "No se pudo elegir la tarjeta como destino de las fotos: {error}"
                    )),
                    _ => {}
                }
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
        self.settle_capture()?;
        self.unnamed_shot = false;
        match self.backend.capture_image() {
            Ok(id) => {
                self.shot_taken();
                self.out.emit(Event::Captured(id.clone()));
                self.add_file(id.clone(), true, 0)?;
                Ok(Ok(Some(id)))
            }
            Err(Error::Disconnected) => self.lost(),
            // El archivo llegará después como aviso de la cámara.
            Err(Error::Unsupported(_)) if self.info.capabilities.trigger_capture => {
                match self.backend.trigger_capture() {
                    Err(Error::Disconnected) => self.lost(),
                    Ok(()) => {
                        self.expect_shot(self.shot_limit());
                        Ok(Ok(None))
                    }
                    Err(error) => Ok(Err(error)),
                }
            }
            Err(error) => Ok(Err(error)),
        }
    }

    /// Dispara sin que el objetivo vuelva a enfocar. `capture_image` siempre pulsa antes a medias
    /// con autofoco. Devuelve `false` si el usuario interrumpió la espera.
    pub(super) fn shoot_as_focused(&mut self, (press, releases): &Release) -> Step<Result<bool>> {
        self.ensure_capture_target()?;
        self.release_autofocus()?;
        self.settle_capture()?;
        let limit = self.shot_limit();
        self.expect_shot(limit);
        let pressed = self.backend.set_config(press.0, &press.1);
        // También si dio error: pudo haberse ejecutado a medias.
        self.release_shutter(releases, &[], pressed.is_ok())?;
        match pressed {
            Ok(()) => self.wait_for_shot(limit),
            Err(error) => {
                self.no_shot();
                if matches!(error, Error::Disconnected) {
                    return self.lost();
                }
                Ok(Err(error))
            }
        }
    }

    /// Lo que puede tardar en aparecer el archivo de un disparo con la velocidad elegida.
    fn shot_limit(&self) -> Duration {
        let node = self.config.as_ref().and_then(|c| c.find("shutterspeed"));
        let exposure = match node.map(|n| &n.kind) {
            Some(ConfigKind::Choice { value, .. }) => seconds(value).unwrap_or_default(),
            _ => Duration::ZERO,
        };
        // La reducción de ruido en exposiciones largas dura otro tanto.
        SHOT_MARGIN + exposure * 2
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
        if on {
            self.start_movie()
        } else {
            self.stop_movie()
        }
    }

    // El fallo se comunica antes que el estado: quien espera el estado no debe darlo por bueno.

    fn start_movie(&mut self) -> Step {
        let value = match self.choose("movierecordtarget", &["Card"], (3, 2)) {
            Ok(value) => value,
            Err(error) => {
                self.fail("Grabar vídeo", error)?;
                self.out.emit(Event::MovieState(self.movie));
                return Ok(());
            }
        };
        if !self.live.on {
            self.toggle_viewfinder(true)?;
        }
        match self.apply("movierecordtarget", &value) {
            Ok(()) => self.movie = true,
            Err(Error::Disconnected) => return self.lost(),
            Err(error) => {
                if !self.movie && !self.live.on {
                    self.toggle_viewfinder(false)?;
                }
                self.out.failed(
                    "Grabar vídeo",
                    format!("{error}. Comprueba que la cámara esté en modo de vídeo"),
                );
            }
        }
        self.out.emit(Event::MovieState(self.movie));
        Ok(())
    }

    /// Insiste: si no se detiene, la cámara graba hasta llenar la tarjeta o agotar la batería.
    fn stop_movie(&mut self) -> Step {
        let mut attempt = 0;
        let error = loop {
            attempt += 1;
            let result = self
                .choose("movierecordtarget", &["None"], (3, 0))
                .and_then(|value| self.apply("movierecordtarget", &value));
            match result {
                Ok(()) => {
                    self.movie = false;
                    if !self.live.on {
                        self.toggle_viewfinder(false)?;
                    }
                    self.out.emit(Event::MovieState(false));
                    return Ok(());
                }
                Err(Error::Disconnected) => return self.lost(),
                Err(error @ Error::Unsupported(_)) => break error,
                Err(error) if attempt >= STOP_ATTEMPTS => break error,
                Err(_) => std::thread::sleep(RETRY_PAUSE),
            }
        };
        self.out.failed(
            "Detener la grabación",
            format!("{error}. Detenla desde la cámara si sigue grabando"),
        );
        // Si la grabación no la empezó esta sesión, no se sabe en qué quedó.
        if self.movie {
            self.out.emit(Event::MovieState(true));
        }
        Ok(())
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
    pub(super) fn bulb_actions(&mut self) -> Result<Vec<Release>> {
        let mut actions: Vec<Release> = self.manual_release()?.into_iter().collect();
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

    /// Disparador remoto sin autofoco, si la cámara lo ofrece.
    pub(super) fn manual_release(&mut self) -> Result<Option<Release>> {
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
                Ok(press
                    .filter(|_| !releases.is_empty())
                    .map(|press| ((REMOTE, ConfigValue::Choice(press)), releases)))
            }
            Err(Error::Unsupported(_)) => Ok(None),
            Err(error) => Err(error),
        }
    }
}

/// Interpreta una velocidad como `1/125`, `0.3` o `30`.
fn seconds(speed: &str) -> Option<Duration> {
    let value = match speed.split_once('/') {
        Some((top, bottom)) => {
            top.trim().parse::<f64>().ok()? / bottom.trim().parse::<f64>().ok()?
        }
        None => speed.trim().parse().ok()?,
    };
    Duration::try_from_secs_f64(value).ok()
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
