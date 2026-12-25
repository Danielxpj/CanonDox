//! `ajustes listar|ver|poner`.
use super::camera::done;
use crate::{
    args::ConfigCommand,
    client::Client,
    failure::{OK, Outcome},
    format::{self, Align},
    output::Output,
    values,
};
use canondox_core::{
    ConfigKind, ConfigNode, ConfigValue,
    session::{Command, Event},
};
use serde::Serialize;

pub fn run(client: &mut Client, out: &mut Output, command: &ConfigCommand) -> Outcome {
    let root = client.config()?;
    match command {
        ConfigCommand::Listar { text, modificables } => {
            list(out, &root, text.as_deref(), *modificables)
        }
        ConfigCommand::Ver { key } => show(out, values::find(&root, key)?),
        ConfigCommand::Poner { key, value } => {
            let node = values::find(&root, key)?;
            let value = values::parse(node, value)?;
            set(client, &node.name, &value)?;
            let text = match &value {
                ConfigValue::Text(v) | ConfigValue::Choice(v) => v.clone(),
                ConfigValue::Range(v) => v.to_string(),
                ConfigValue::Toggle(v) => format::yes_no(*v).into(),
                ConfigValue::Date(v) => v.to_string(),
            };
            done(
                out,
                &serde_json::json!({ "name": node.name, "value": value }),
                &format!("{} = {text}", node.name),
            )
        }
    }
}

pub fn set(client: &mut Client, name: &str, value: &ConfigValue) -> Outcome<()> {
    let command = Command::SetConfig {
        name: name.into(),
        value: value.clone(),
    };
    client.request(command, |event| match event {
        Event::ConfigChanged { name: changed } if changed == name => Some(()),
        _ => None,
    })
}

fn list(out: &mut Output, root: &ConfigNode, text: Option<&str>, writable: bool) -> Outcome {
    #[derive(Serialize)]
    struct Setting<'a> {
        section: &'a str,
        #[serde(flatten)]
        node: &'a ConfigNode,
    }
    let wanted = text.unwrap_or_default().to_lowercase();
    let leaves: Vec<_> = format::config_leaves(root)
        .into_iter()
        .filter(|(_, n)| !writable || !n.read_only)
        .filter(|(_, n)| {
            n.name.to_lowercase().contains(&wanted) || n.label.to_lowercase().contains(&wanted)
        })
        .collect();
    if out.json {
        let settings: Vec<_> = leaves
            .iter()
            .map(|(section, node)| Setting { section, node })
            .collect();
        out.document(&settings)?;
        return Ok(OK);
    }
    let rows: Vec<_> = leaves
        .iter()
        .filter_map(|(section, node)| {
            Some(vec![
                node.name.clone(),
                format::config_value(node)?,
                if node.read_only { "no" } else { "sí" }.into(),
                node.label.clone(),
                (*section).to_owned(),
            ])
        })
        .collect();
    out.text(&format::table(
        &[
            ("CLAVE", Align::Left),
            ("VALOR", Align::Left),
            ("EDITABLE", Align::Left),
            ("NOMBRE", Align::Left),
            ("SECCIÓN", Align::Left),
        ],
        &rows,
    ))?;
    Ok(OK)
}

fn show(out: &mut Output, node: &ConfigNode) -> Outcome {
    if out.json {
        out.document(node)?;
        return Ok(OK);
    }
    let mut text = format!(
        "Clave:    {}\nNombre:   {}\nEditable: {}\nValor:    {}\n",
        node.name,
        node.label,
        format::yes_no(!node.read_only),
        format::config_value(node).unwrap_or_else(|| "—".into()),
    );
    match &node.kind {
        ConfigKind::Choice { value, choices } => {
            text += "Valores posibles:\n";
            for choice in choices {
                let mark = if choice == value { "*" } else { " " };
                text += &format!("  {mark} {choice}\n");
            }
        }
        ConfigKind::Range { min, max, step, .. } => {
            text += &format!("Intervalo: de {min} a {max}, en pasos de {step}\n");
        }
        _ => {}
    }
    out.text(&text)?;
    Ok(OK)
}
