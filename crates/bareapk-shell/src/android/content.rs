//! `content`: asks content providers.

use crate::device::Content;
use crate::io::Done;
use crate::run::Env;

fn read(arguments: &[String]) -> Result<Content, String> {
    let Some((command, rest)) = arguments.split_first() else { return Err("no command".into()) };
    let (mut uri, mut columns, mut selection, mut order) = (None, Vec::new(), None, None);
    let (mut values, mut method, mut argument) = (Vec::new(), None, None);
    let mut words = rest.iter();
    while let Some(word) = words.next() {
        let value = words.next().cloned().ok_or_else(|| format!("no value for {word}"))?;
        match word.as_str() {
            "--uri" => uri = Some(value),
            "--user" => {}
            "--projection" => columns = value.split(':').map(str::to_owned).collect(),
            "--where" => selection = Some(value),
            "--sort" => order = Some(value),
            "--method" => method = Some(value),
            "--arg" => argument = Some(value),
            "--bind" | "--extra" => {
                let mut parts = value.splitn(3, ':');
                let (Some(name), Some(kind), Some(value)) = (parts.next(), parts.next(), parts.next()) else {
                    return Err(format!("bad binding '{value}'"));
                };
                let kind = kind.chars().next().filter(|k| "silfdbn".contains(*k));
                values.push((
                    name.to_owned(),
                    kind.ok_or(format!("bad type in '{name}'"))?,
                    value.to_owned(),
                ));
            }
            other => return Err(format!("Unsupported argument: {other}")),
        }
    }
    let uri = uri.ok_or("Content provider URI not specified. Did you specify --uri argument?")?;
    Ok(match command.as_str() {
        "query" => Content::Query { uri, columns, selection, order },
        "insert" => Content::Insert { uri, values },
        "update" => Content::Update { uri, values, selection },
        "delete" => Content::Delete { uri, selection },
        "call" => Content::Call { uri, method: method.ok_or("no --method")?, argument },
        "gettype" => Content::Type { uri },
        "read" => Content::Read { uri },
        other => return Err(format!("Unsupported operation: {other}")),
    })
}

pub(super) fn content(env: &mut Env, arguments: &[String]) -> Done {
    let question = match read(arguments) {
        Ok(question) => question,
        Err(error) => return env.fail(1, format!("[ERROR] {error}")),
    };
    let is_query = matches!(question, Content::Query { .. });
    let rows = match env.device.content(question.clone()) {
        Ok(rows) => rows,
        Err(error) => return env.fail(1, format!("Error while accessing provider\n{error}")),
    };
    if is_query && rows.is_empty() {
        env.print("No result found.\n")?;
        return Ok(0);
    }
    for (i, row) in rows.iter().enumerate() {
        let text = |value: &Option<String>| value.clone().unwrap_or_else(|| "NULL".into());
        if is_query {
            let cells: Vec<String> =
                row.iter().map(|(name, value)| format!("{name}={}", text(value))).collect();
            env.print(format!("Row: {i} {}\n", cells.join(", ")))?;
            continue;
        }
        let result = row.first().map(|(_, value)| text(value)).unwrap_or_default();
        match question {
            Content::Read { .. } => env.print(result)?,
            Content::Call { .. } | Content::Type { .. } => env.print(format!("Result: {result}\n"))?,
            // The others say nothing when they are done.
            _ => {}
        }
    }
    Ok(0)
}
