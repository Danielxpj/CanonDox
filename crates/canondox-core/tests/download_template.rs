mod download_support;
use canondox_core::template::{TOKENS, TemplateContext, render, validate};
use download_support::entry;

fn ctx() -> TemplateContext {
    TemplateContext {
        model: "Canon EOS R10".into(),
        session: "Boda".into(),
        counter: 7,
    }
}
fn show(template: &str) -> String {
    text(template, "IMG_0001.JPG", &ctx())
}
fn text(template: &str, name: &str, ctx: &TemplateContext) -> String {
    let path = render(template, &entry("100CANON", name, 1), ctx).unwrap();
    path.to_str().unwrap().to_string()
}
fn undated(template: &str) -> String {
    let mut file = entry("100CANON", "IMG_0001.JPG", 1);
    file.modified = None;
    let path = render(template, &file, &ctx()).unwrap();
    path.to_str().unwrap().to_string()
}
fn with_session(template: &str, session: &str) -> String {
    let ctx = TemplateContext {
        session: session.into(),
        ..ctx()
    };
    text(template, "IMG_0001.JPG", &ctx)
}

#[test]
fn todos_los_tokens() {
    for (token, _) in TOKENS {
        let template = format!("{{{token}}}/{{name}}.{{ext}}");
        validate(&template).unwrap();
        let value = show(&template);
        let expected = match *token {
            "year" => "2026",
            "month" => "03",
            "day" => "14",
            "hour" => "15",
            "minute" => "09",
            "second" => "26",
            "date" => "2026-03-14",
            "time" => "150926",
            "model" => "Canon EOS R10",
            "folder" => "100CANON",
            "name" => "IMG_0001",
            "ext" => "JPG",
            "kind" => "jpeg",
            "session" => "Boda",
            "counter" => "7",
            other => panic!("token sin probar: {other}"),
        };
        assert_eq!(value, format!("{expected}/IMG_0001.JPG"));
    }
    assert_eq!(show("{counter:4}_{name}.{ext}"), "0007_IMG_0001.JPG");
    assert_eq!(show("{{x}}/{name}.{ext}"), "{x}/IMG_0001.JPG");
}

#[test]
fn la_predeterminada_agrupa_por_dia() {
    let template = canondox_core::download::DownloadOptions::default().template;
    assert_eq!(show(&template), "2026_03_14/IMG_0001.JPG");
    assert_eq!(undated(&template), "sin-fecha/IMG_0001.JPG");
}

#[test]
fn rechaza_con_una_explicacion() {
    for (template, hint) in [
        ("", "vacía"),
        ("{foo}/{name}.{ext}", "{foo}"),
        ("{Year}/{name}.{ext}", "¿Quisiste decir {year}?"),
        ("{name:3}.{ext}", "counter"),
        ("{counter:0}.{ext}", "entre 1 y"),
        ("{counter:999999999999999999999}.{ext}", "entre 1 y"),
        ("{counter:x}.{ext}", "entre 1 y"),
        ("{name.{ext}", "cerrar"),
        ("{name", "cerrar"),
        ("name}.{ext}", "sin abrir"),
        ("/{name}.{ext}", "relativa"),
        ("../{name}.{ext}", ".."),
        ("a/ .. /{name}.{ext}", ".."),
        ("{name}/", "nombre del archivo"),
        ("{year}/{name}", ".{ext}"),
        ("{name}{ext}", ".{ext}"),
        ("{ext}/{name}.jpg", ".{ext}"),
        (".{ext}", "falta el nombre"),
        ("{year}/{ext}", ".{ext}"),
    ] {
        let message = validate(template).unwrap_err().to_string();
        assert!(message.contains(hint), "{template}: {message}");
        assert!(render(template, &entry("a", "b.JPG", 1), &ctx()).is_err());
    }
}

#[test]
fn sin_fecha() {
    for (template, expected) in [
        ("{year}/{date}/{name}.{ext}", "sin-fecha/IMG_0001.JPG"),
        (
            "{year}/{year}-{month}-{day}/{name}.{ext}",
            "sin-fecha/IMG_0001.JPG",
        ),
        (
            "Fotos {year}/{month}/{name}.{ext}",
            "Fotos sin-fecha/sin-fecha/IMG_0001.JPG",
        ),
        ("{date}_{time}_{name}.{ext}", "sin-fecha_IMG_0001.JPG"),
        ("{kind}/{name}.{ext}", "jpeg/IMG_0001.JPG"),
    ] {
        assert_eq!(undated(template), expected);
    }
}

#[test]
fn sesion_vacia_se_compacta() {
    for (template, expected) in [
        ("{session}/{name}.{ext}", "IMG_0001.JPG"),
        ("{date} - {session}/{name}.{ext}", "2026-03-14/IMG_0001.JPG"),
        ("{session}_{name}.{ext}", "IMG_0001.JPG"),
        ("{date}_{session}_{name}.{ext}", "2026-03-14_IMG_0001.JPG"),
        ("{session}.{ext}", "IMG_0001.JPG"),
        ("a//{session}/{name}.{ext}", "a/IMG_0001.JPG"),
    ] {
        assert_eq!(with_session(template, ""), expected);
    }
}

#[test]
fn valores_saneados() {
    let t = "{session}/{name}.{ext}";
    for (session, expected) in [
        ("..", "IMG_0001.JPG"),
        ("../../etc", "_.._etc/IMG_0001.JPG"),
        ("/etc", "_etc/IMG_0001.JPG"),
        (".oculta", "oculta/IMG_0001.JPG"),
        ("a\0b\nc", "a_b_c/IMG_0001.JPG"),
        ("Ana: ¿1/2?", "Ana_ ¿1_2_/IMG_0001.JPG"),
        ("fin. ", "fin/IMG_0001.JPG"),
        ("con", "_con/IMG_0001.JPG"),
        ("LPT1.x", "_LPT1.x/IMG_0001.JPG"),
        ("COMO", "COMO/IMG_0001.JPG"),
        ("{year}", "{year}/IMG_0001.JPG"),
    ] {
        assert_eq!(with_session(t, session), expected, "{session:?}");
    }
    assert_eq!(with_session("..{session}/{name}.{ext}", ""), "IMG_0001.JPG");
}

#[test]
fn nombres_raros() {
    let t = "{name}.{ext}";
    assert_eq!(text(t, "LEEME", &ctx()), "LEEME");
    assert_eq!(text(t, "..", &ctx()), "sin-nombre");
    assert_eq!(text(t, "../x/a.JPG", &ctx()), "_x_a.JPG");
    assert_eq!(text(t, "a.b.CR3", &ctx()), "a.b.CR3");
    let long = text(t, &format!("{}.JPG", "ñ".repeat(400)), &ctx());
    assert!(long.len() <= 240 && long.ends_with("ñ.JPG"), "{long}");
}
