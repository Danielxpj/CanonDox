//! Conversión de los valores de la cámara a pasos de luz (EV) y cálculos de secuencias.
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Dial {
    Shutter,
    Aperture,
    Iso,
    Compensation,
}

impl Dial {
    pub const ALL: [Self; 4] = [Self::Shutter, Self::Aperture, Self::Iso, Self::Compensation];

    pub fn title(self) -> &'static str {
        match self {
            Self::Shutter => "Obturación",
            Self::Aperture => "Diafragma",
            Self::Iso => "ISO",
            Self::Compensation => "Compensación",
        }
    }

    /// Nombres posibles en libgphoto2, por orden de preferencia.
    pub fn keys(self) -> &'static [&'static str] {
        match self {
            Self::Shutter => &["shutterspeed", "eos-shutterspeed", "shutterspeed2"],
            Self::Aperture => &["aperture", "f-number"],
            Self::Iso => &["iso", "isospeed"],
            Self::Compensation => &["exposurecompensation", "expcompensation"],
        }
    }

    /// Valor tal como lo leería un fotógrafo.
    pub fn format(self, value: &str) -> String {
        let special = crate::config_page::labels::choice(value);
        if special != value {
            return if is_auto(value) {
                "Auto".into()
            } else if is_bulb(value) {
                "Bulb".into()
            } else {
                special
            };
        }
        match self {
            Self::Shutter if !value.contains('/') && seconds(value).is_some() => {
                format!("{}″", value.replace('.', ","))
            }
            Self::Aperture if aperture(value).is_some() => {
                format!("f/{}", value.trim_start_matches("f/").replace('.', ","))
            }
            Self::Compensation => match number(value) {
                Some(0.0) => "±0".into(),
                Some(v) => format!(
                    "{}{}",
                    if v > 0.0 { "+" } else { "−" },
                    value.trim_start_matches(['+', '-']).replace('.', ",")
                ),
                None => value.into(),
            },
            _ => value.into(),
        }
    }

    /// Luz relativa en pasos; más alto es más claro. None en valores como Auto o Bulb.
    pub fn stops(self, value: &str) -> Option<f64> {
        match self {
            Self::Shutter => seconds(value).map(f64::log2),
            Self::Aperture => aperture(value).map(|n| -2.0 * n.log2()),
            Self::Iso => number(value)
                .filter(|v| *v > 0.0)
                .map(|v| (v / 100.0).log2()),
            Self::Compensation => number(value),
        }
    }
}

fn is_auto(value: &str) -> bool {
    let v = value.to_ascii_lowercase();
    v == "auto" || v == "implicit auto"
}

pub fn is_bulb(value: &str) -> bool {
    value.to_ascii_lowercase().starts_with("bulb")
}

/// Número decimal o mixto: `5.6`, `-0.3`, `+1 1/3`, `1/125`.
fn number(value: &str) -> Option<f64> {
    let text = value.trim().replace(',', ".");
    let (sign, text) = match text.strip_prefix('-') {
        Some(rest) => (-1.0, rest.to_string()),
        None => (1.0, text.trim_start_matches('+').to_string()),
    };
    let mut total = 0.0;
    let mut parts = 0;
    for part in text.split_whitespace() {
        parts += 1;
        total += match part.split_once('/') {
            Some((a, b)) => {
                let (a, b): (f64, f64) = (a.parse().ok()?, b.parse().ok()?);
                if b == 0.0 {
                    return None;
                }
                a / b
            }
            None => part.parse().ok()?,
        };
    }
    (parts > 0 && total.is_finite()).then_some(sign * total)
}

/// Segundos de una velocidad de obturación.
pub fn seconds(value: &str) -> Option<f64> {
    let text = value
        .trim()
        .trim_end_matches("sec")
        .trim_end_matches(['s', '"', '″'])
        .trim();
    number(&text.replace('"', ".")).filter(|v| *v > 0.0)
}

fn aperture(value: &str) -> Option<f64> {
    number(value.trim().trim_start_matches("f/")).filter(|v| *v > 0.0)
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct BracketPlan {
    /// De más oscuro a más claro.
    pub values: Vec<String>,
    /// Tomas pedidas que la cámara no puede ofrecer.
    pub missing: usize,
}

/// Valores de `choices` que mejor cubren `shots` tomas separadas `step` EV y centradas en `current`.
pub fn bracket(
    dial: Dial,
    choices: &[String],
    current: &str,
    shots: u32,
    step: f64,
) -> Option<BracketPlan> {
    let center = dial.stops(current)?;
    let options: Vec<(f64, &String)> = choices
        .iter()
        .filter_map(|c| Some((dial.stops(c)?, c)))
        .collect();
    let mut plan = BracketPlan::default();
    for i in 0..shots {
        let target = center + (f64::from(i) - f64::from(shots - 1) / 2.0) * step;
        let best = options
            .iter()
            .min_by(|a, b| (a.0 - target).abs().total_cmp(&(b.0 - target).abs()))
            // Los valores nominales redondean; más de un cuarto de paso ya es otro valor.
            .filter(|(stops, _)| (stops - target).abs() <= 0.25);
        match best {
            Some((_, value)) if !plan.values.contains(value) => plan.values.push((*value).clone()),
            _ => plan.missing += 1,
        }
    }
    Some(plan)
}

/// Desde que se inicia hasta la última foto.
pub fn timelapse_length(interval: Duration, count: u32, delay: Duration) -> Duration {
    delay + interval * count.saturating_sub(1)
}

pub fn clock(duration: Duration) -> String {
    let s = duration.as_secs();
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{:02}:{:02}", s / 60, s % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(values: &[&str]) -> Vec<String> {
        values.iter().map(|v| v.to_string()).collect()
    }

    #[test]
    fn parses_camera_notations() {
        assert_eq!(seconds("1/125"), Some(0.008));
        assert_eq!(seconds("0.3"), Some(0.3));
        assert_eq!(seconds("0\"3"), Some(0.3));
        assert_eq!(seconds("30\""), Some(30.0));
        assert_eq!(seconds("bulb"), None);
        assert_eq!(seconds("auto"), None);
        assert_eq!(seconds("1/0"), None);
        assert_eq!(number("-1 1/2"), Some(-1.5));
        assert_eq!(number("+0.3"), Some(0.3));
        assert_eq!(number(""), None);
        assert_eq!(Dial::Aperture.stops("implicit auto"), None);
    }

    #[test]
    fn brighter_is_always_higher() {
        assert!(Dial::Shutter.stops("1/60") > Dial::Shutter.stops("1/125"));
        assert!(Dial::Aperture.stops("2.8") > Dial::Aperture.stops("f/5.6"));
        assert!(Dial::Iso.stops("400") > Dial::Iso.stops("100"));
        assert!(Dial::Compensation.stops("+1") > Dial::Compensation.stops("-1"));
        let two = Dial::Aperture.stops("2.8").unwrap() - Dial::Aperture.stops("5.6").unwrap();
        assert!((two - 2.0).abs() < 0.01);
    }

    #[test]
    fn formats_like_a_camera() {
        assert_eq!(Dial::Shutter.format("1/125"), "1/125");
        assert_eq!(Dial::Shutter.format("0.3"), "0,3″");
        assert_eq!(Dial::Shutter.format("bulb"), "Bulb");
        assert_eq!(Dial::Aperture.format("5.6"), "f/5,6");
        assert_eq!(Dial::Aperture.format("implicit auto"), "Auto");
        assert_eq!(Dial::Iso.format("Auto"), "Auto");
        assert_eq!(Dial::Iso.format("6400"), "6400");
        assert_eq!(Dial::Compensation.format("0"), "±0");
        assert_eq!(Dial::Compensation.format("-1.3"), "−1,3");
        assert_eq!(Dial::Compensation.format("0.3"), "+0,3");
    }

    #[test]
    fn bracket_uses_real_choices() {
        let speeds = list(&[
            "bulb", "1/15", "1/20", "1/25", "1/30", "1/40", "1/50", "1/60", "1/80", "1/100",
            "1/125", "1/160", "1/200", "1/250", "1/320", "1/400", "1/500",
        ]);
        let plan = bracket(Dial::Shutter, &speeds, "1/125", 5, 1.0).unwrap();
        assert_eq!(plan.values, ["1/500", "1/250", "1/125", "1/60", "1/30"]);
        assert_eq!(plan.missing, 0);
        let apertures = list(&["2.8", "4", "5.6", "8", "11"]);
        let plan = bracket(Dial::Aperture, &apertures, "5.6", 3, 2.0).unwrap();
        assert_eq!(plan.values, ["11", "5.6", "2.8"]);
    }

    #[test]
    fn bracket_reports_what_is_out_of_reach() {
        let iso = list(&["Auto", "100", "200", "400"]);
        let plan = bracket(Dial::Iso, &iso, "100", 3, 1.0).unwrap();
        assert_eq!(
            (plan.values.as_slice(), plan.missing),
            (&list(&["100", "200"])[..], 1)
        );
        assert_eq!(bracket(Dial::Iso, &iso, "Auto", 3, 1.0), None);
        // Saltos de un paso no pueden dar tercios: no se inventan valores.
        let plan = bracket(Dial::Iso, &iso, "200", 3, 1.0 / 3.0).unwrap();
        assert_eq!((plan.values.len(), plan.missing), (1, 2));
    }

    #[test]
    fn times() {
        let s = Duration::from_secs;
        assert_eq!(timelapse_length(s(5), 121, s(10)), s(610));
        assert_eq!(timelapse_length(s(5), 0, s(0)), s(0));
        assert_eq!(clock(s(59)), "00:59");
        assert_eq!(clock(s(3725)), "1:02:05");
    }
}
