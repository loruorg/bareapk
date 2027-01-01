use serde_json::Value;

/// Type of an argument, as far as the packages tell types apart.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Type {
    Text,
    Bool,
    Integer,
    Number,
    /// Two numbers: x and y.
    Point,
    Texts,
    /// Text with a fixed set of values.
    Choice(Vec<String>),
    /// Names with values of different types.
    Map,
}

#[derive(Clone)]
pub struct Argument {
    pub name: String,
    pub kind: Type,
    pub required: bool,
    pub help: String,
}

/// Shape of a result, for typed languages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Output {
    Nothing,
    Png,
    Info,
    Stats,
    View,
    Views,
    Notifications,
    Shortcuts,
    LogLines,
    Clipboard,
    Shell,
    Package,
    Platform,
    License,
    /// The only field of the result, which is true or false.
    Flag(&'static str),
}

pub struct Action {
    pub name: String,
    pub help: String,
    pub arguments: Vec<Argument>,
    pub output: Output,
    /// It takes long and sends events meanwhile.
    pub has_events: bool,
}

impl Action {
    pub fn required(&self) -> impl Iterator<Item = &Argument> {
        self.arguments.iter().filter(|argument| argument.required)
    }

    pub fn optional(&self) -> impl Iterator<Item = &Argument> {
        self.arguments.iter().filter(|argument| !argument.required)
    }
}

pub struct Api {
    pub start: Vec<Argument>,
    pub actions: Vec<Action>,
    /// What needs no app.
    pub methods: Vec<Action>,
    /// The schema of the option `device`.
    pub device: Value,
}

impl Api {
    pub fn parse(json: &[u8]) -> Result<Self, String> {
        let root: Value =
            serde_json::from_slice(json).map_err(|error| format!("the actions are not JSON: {error}"))?;
        let all = |name: &str| {
            let list = root[name].as_array().ok_or(format!("there are no {name}"))?;
            list.iter().map(action).collect::<Result<_, String>>()
        };
        Ok(Self {
            start: arguments(&root["start"])?,
            actions: all("actions")?,
            methods: all("methods")?,
            device: root["device"].clone(),
        })
    }
}

fn action(value: &Value) -> Result<Action, String> {
    let name = text(&value["name"]);
    let output = match name.as_str() {
        "screenshot" | "icon" => Output::Png,
        "info" => Output::Info,
        "stats" => Output::Stats,
        "wait_for" => Output::View,
        "view_tree" | "find" => Output::Views,
        "notifications" => Output::Notifications,
        "shortcuts" => Output::Shortcuts,
        "logs" => Output::LogLines,
        "get_clipboard" => Output::Clipboard,
        "shell" => Output::Shell,
        "inspect" => Output::Package,
        "platform" | "setup" => Output::Platform,
        "license" => Output::License,
        "cancel_setup" => Output::Flag("cancelled"),
        "forget" => Output::Flag("forgotten"),
        _ => Output::Nothing,
    };
    let arguments = arguments(&value["arguments"]).map_err(|error| format!("{name}: {error}"))?;
    let has_events = value["has_events"] == true;
    Ok(Action { help: text(&value["description"]), name, arguments, output, has_events })
}

/// Required arguments first, in the order of the schema. Then the others by name.
fn arguments(schema: &Value) -> Result<Vec<Argument>, String> {
    let empty = serde_json::Map::new();
    let fields = schema["properties"].as_object().unwrap_or(&empty);
    let required: Vec<&str> =
        schema["required"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let others = fields.keys().map(String::as_str).filter(|name| !required.contains(name));
    let names = required.iter().copied().chain(others);
    names
        .map(|name| {
            let field = &fields[name];
            let kind =
                kind(field).ok_or_else(|| format!("the type of `{name}` is not known here: {field}"))?;
            let help = text(&field["description"]).replace('\n', " ");
            Ok(Argument { name: name.to_owned(), kind, required: required.contains(&name), help })
        })
        .collect()
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

fn kind(field: &Value) -> Option<Type> {
    if let Some(values) = field["enum"].as_array() {
        // An optional one has null as one more value.
        return Some(Type::Choice(values.iter().filter(|value| !value.is_null()).map(text).collect()));
    }
    let name = match &field["type"] {
        Value::Array(names) => names.iter().filter_map(Value::as_str).find(|name| *name != "null")?,
        name => name.as_str()?,
    };
    Some(match name {
        "string" => Type::Text,
        "boolean" => Type::Bool,
        "integer" => Type::Integer,
        "number" => Type::Number,
        "array" if field["prefixItems"].is_array() => Type::Point,
        "array" => Type::Texts,
        "object" => Type::Map,
        _ => return None,
    })
}

/// `set_time_zone` as `setTimeZone`.
pub fn camel(name: &str) -> String {
    let mut parts = name.split('_');
    let first = parts.next().unwrap_or_default().to_owned();
    parts.fold(first, |all, part| all + &capital(part))
}

/// `set_time_zone` as `SetTimeZone`.
pub fn pascal(name: &str) -> String {
    name.split('_').map(capital).collect()
}

fn capital(part: &str) -> String {
    let mut letters = part.chars();
    letters.next().map_or_else(String::new, |first| first.to_uppercase().chain(letters).collect())
}
