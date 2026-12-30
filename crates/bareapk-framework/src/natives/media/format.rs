//! `MediaFormat` as native methods see it: names with numbers, texts and bytes.

use std::collections::BTreeMap;

use bareapk_media::codec::Colors;
use bareapk_media::container::Track;
use bareapk_native::user;
use bareapk_vm::{Env, Ref, Thrown};

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Value {
    Int(i32),
    Long(i64),
    Float(f32),
    /// Only machine code sets these two. Java code gets a rectangle as four numbers.
    Double(f64),
    Rect([i32; 4]),
    Text(String),
    Bytes(Vec<u8>),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Format(BTreeMap<String, Value>);

impl Format {
    pub fn set(&mut self, name: &str, value: Value) {
        self.0.insert(name.to_owned(), value);
    }

    pub fn get(&self, name: &str) -> Option<&Value> {
        self.0.get(name)
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    pub fn int(&mut self, name: &str, value: impl TryInto<i32>) {
        self.set(name, Value::Int(value.try_into().unwrap_or(i32::MAX)));
    }

    pub fn text(&mut self, name: &str, value: &str) {
        self.set(name, Value::Text(value.to_owned()));
    }

    pub fn get_int(&self, name: &str) -> Option<i32> {
        match self.0.get(name)? {
            Value::Int(v) => Some(*v),
            Value::Long(v) => i32::try_from(*v).ok(),
            Value::Float(v) => Some(*v as i32),
            _ => None,
        }
    }

    /// A number that apps give with or without a point.
    pub fn get_real(&self, name: &str) -> Option<f32> {
        match self.0.get(name)? {
            Value::Float(v) => Some(*v),
            _ => self.get_int(name).map(|v| v as f32),
        }
    }

    pub fn get_text(&self, name: &str) -> Option<&str> {
        match self.0.get(name)? {
            Value::Text(v) => Some(v),
            _ => None,
        }
    }

    /// `csd-0`, `csd-1` and so on.
    pub fn config(&self) -> Vec<Vec<u8>> {
        let part = |n: usize| match self.0.get(&format!("csd-{n}")) {
            Some(Value::Bytes(b)) => Some(b.clone()),
            _ => None,
        };
        (0..).map_while(part).collect()
    }

    /// Reads the two arrays that Java code makes of a format.
    pub fn from_arrays(env: &Env, names: Ref, values: Ref) -> Result<Format, Thrown> {
        let mut out = Format::default();
        if names.is_null() || values.is_null() {
            return Ok(out);
        }
        for (name, value) in env.elements::<Ref>(names)?.iter().zip(env.elements::<Ref>(values)?.iter()) {
            if value.is_null() {
                continue;
            }
            let class = env.class_of(value).name();
            let value = match class.as_str() {
                "java.lang.Integer" => Value::Int(env.field(value, "value")?),
                "java.lang.Long" => Value::Long(env.field(value, "value")?),
                "java.lang.Float" => Value::Float(env.field(value, "value")?),
                "java.lang.String" => Value::Text(env.string(value)?),
                _ => Value::Bytes(buffer_content(env, value)?),
            };
            out.0.insert(env.string(name)?, value);
        }
        Ok(out)
    }

    /// The `HashMap` that Java code makes a `MediaFormat` of.
    pub fn to_map(&self, env: &Env) -> Result<Ref, Thrown> {
        let map = env.new_object("java/util/HashMap", "()V", ())?;
        for (name, value) in self.for_java() {
            let value = match &value {
                Value::Int(v) => env.new_object("java/lang/Integer", "(I)V", (*v,))?,
                Value::Long(v) => env.new_object("java/lang/Long", "(J)V", (*v,))?,
                Value::Float(v) => env.new_object("java/lang/Float", "(F)V", (*v,))?,
                Value::Double(v) => env.new_object("java/lang/Double", "(D)V", (*v,))?,
                Value::Rect(_) => continue,
                Value::Text(v) => env.new_string(v)?,
                Value::Bytes(v) => new_buffer(env, v)?,
            };
            let name = env.new_string(&name)?;
            env.call::<Ref>(
                map,
                "put",
                "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;",
                (name, value),
            )?;
        }
        Ok(map)
    }

    fn for_java(&self) -> Vec<(String, Value)> {
        let mut out = Vec::new();
        for (name, value) in &self.0 {
            match value {
                Value::Rect(sides) => {
                    for (side, v) in ["left", "top", "right", "bottom"].iter().zip(sides) {
                        out.push((format!("{name}-{side}"), Value::Int(*v)));
                    }
                }
                other => out.push((name.clone(), other.clone())),
            }
        }
        out
    }

    pub fn set_colors(&mut self, colors: Colors) {
        // `COLOR_STANDARD_*`, `COLOR_RANGE_*` and `COLOR_TRANSFER_*`.
        let standard = match colors.primaries {
            1 => 1,
            5 => 2,
            6 | 7 => 4,
            9 => 6,
            _ => return,
        };
        self.int("color-standard", standard);
        self.int("color-range", if colors.full { 1 } else { 2 });
        self.int(
            "color-transfer",
            match colors.transfer {
                8 => 1,
                16 => 6,
                18 => 7,
                _ => 3,
            },
        );
    }

    /// The format of a stream in a file.
    pub fn of_track(n: usize, t: &Track) -> Format {
        let mut f = Format::default();
        f.text("mime", &t.mime);
        f.int("track-id", n + 1);
        if let Some(d) = t.duration {
            f.set("durationUs", Value::Long(d));
        }
        if let Some(l) = &t.language {
            f.text("language", l);
        }
        if let Some(b) = t.bit_rate {
            f.int("bitrate", b);
        }
        if t.longest > 0 {
            f.int("max-input-size", t.longest);
        }
        for (n, part) in t.config.iter().enumerate() {
            f.set(&format!("csd-{n}"), Value::Bytes(part.clone()));
        }
        if let Some(s) = t.sound {
            f.int("sample-rate", s.rate);
            f.int("channel-count", s.channels);
            if s.delay > 0 || s.padding > 0 {
                f.int("encoder-delay", s.delay);
                f.int("encoder-padding", s.padding);
            }
            if s.bits > 0 {
                f.int("bits-per-sample", s.bits);
            }
            if t.mime == "audio/raw" {
                f.int(
                    "pcm-encoding",
                    match s.bits {
                        8 => 3,
                        24 => 21,
                        32 => 22,
                        _ => 2,
                    },
                );
            }
            if let (Some(kind), "audio/mp4a-latm") =
                (t.config.first().and_then(|c| c.first()), t.mime.as_str())
            {
                f.int("aac-profile", kind >> 3);
                f.int("profile", kind >> 3);
            }
        }
        if let Some(p) = t.picture {
            f.int("width", p.width);
            f.int("height", p.height);
            f.int("display-width", p.width);
            f.int("display-height", p.height);
            if p.rotation != 0 {
                f.int("rotation-degrees", p.rotation);
            }
            if let Some(r) = p.rate {
                f.int("frame-rate", r.round() as i32);
            }
            if let Some(c) = p.colors {
                f.set_colors(c);
            }
        }
        f
    }
}

/// All names with their values, for a log.
impl std::fmt::Display for Format {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (n, (name, value)) in self.0.iter().enumerate() {
            f.write_str(if n > 0 { ", " } else { "" })?;
            match value {
                Value::Int(v) => write!(f, "{name}: int32({v})"),
                Value::Long(v) => write!(f, "{name}: int64({v})"),
                Value::Float(v) => write!(f, "{name}: float({v})"),
                Value::Double(v) => write!(f, "{name}: double({v})"),
                Value::Rect([l, t, r, b]) => write!(f, "{name}: Rect({l}, {t}, {r}, {b})"),
                Value::Text(v) => write!(f, "{name}: string({v})"),
                Value::Bytes(v) => write!(f, "{name}: data[{}]", v.len()),
            }?;
        }
        Ok(())
    }
}

/// The bytes between position and limit of a `ByteBuffer`, whether it is direct or not.
fn buffer_content(env: &Env, buffer: Ref) -> Result<Vec<u8>, Thrown> {
    let start = env.field::<i32>(buffer, "position")?.max(0) as usize;
    let count = (env.field::<i32>(buffer, "limit")?.max(0) as usize).saturating_sub(start);
    let address = env.field::<i64>(buffer, "address")?;
    let array = env.field::<Ref>(buffer, "hb")?;
    if array.is_null() {
        return Ok(user::read_bytes(address as u64 + start as u64, count).unwrap_or_default());
    }
    let from = env.field::<i32>(buffer, "offset")?.max(0) as usize + start;
    let all: Vec<i8> = env.read_array(array)?;
    Ok(all.iter().skip(from).take(count).map(|b| *b as u8).collect())
}

/// A direct `ByteBuffer` with a copy of some bytes.
pub(super) fn new_buffer(env: &Env, bytes: &[u8]) -> Result<Ref, Thrown> {
    let buffer = env.call_static::<Ref>(
        "java/nio/ByteBuffer",
        "allocateDirect",
        "(I)Ljava/nio/ByteBuffer;",
        (bytes.len() as i32,),
    )?;
    let address = env.field::<i64>(buffer, "address")?;
    // The buffer is new and as long as the bytes.
    let _ = user::write_bytes(address as u64, bytes);
    Ok(buffer)
}

/// A direct `ByteBuffer` over memory that somebody else owns, and keeps as long as the buffer can be used.
pub(super) fn buffer_over(env: &Env, address: u64, size: usize) -> Result<Ref, Thrown> {
    env.new_object("java/nio/DirectByteBuffer", "(JI)V", (address as i64, size as i32))
}
