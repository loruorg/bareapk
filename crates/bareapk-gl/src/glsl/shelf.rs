//! What earlier sessions found out about shaders, so that this one does not check the same texts again.
//!
//! An engine for user interfaces gives all its shaders to the system at each start, and draws with a few of them. The code of a
//! shader is not kept. It comes from the text when somebody draws.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, UNIX_EPOCH};

use parking_lot::Mutex;

use super::{Failure, Shader, Stage, compile};

/// How long there must be no new shader before the file is written.
const QUIET: Duration = Duration::from_secs(1);
/// A file with more bytes than this keeps only what the session has used.
const LARGEST: usize = 1 << 22;
/// Bytes in front of each shader: its key, and its size.
const HEAD: usize = 20;

pub struct Shelf {
    file: PathBuf,
    /// This program. Another build may find other things in a text.
    program: Vec<u8>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// None before the first question. Then it has the file, without its first part.
    bytes: Option<Arc<[u8]>>,
    places: HashMap<u128, Range<usize>>,
    used: Vec<u128>,
    /// Shaders that are in no file.
    fresh: Vec<(u128, Vec<u8>)>,
    /// When the last one came.
    changed: Option<Instant>,
}

impl Shelf {
    /// None when this program cannot be told from another build of it.
    pub fn new(file: PathBuf) -> Option<Self> {
        let own = std::env::current_exe().and_then(std::fs::metadata).ok()?;
        let time = own.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
        let mut program = env!("CARGO_PKG_VERSION").as_bytes().to_vec();
        program.extend(own.len().to_le_bytes());
        program.extend(time.as_nanos().to_le_bytes());
        Some(Self { file, program, state: Mutex::default() })
    }

    /// The same as [`compile`], but the shader has no code yet when an earlier session has checked the text.
    pub fn compile(&self, text: &str, stage: Stage, newest: u32) -> Result<Shader, Failure> {
        let key = key(text, stage, newest);
        if let Some(mut known) = self.find(key) {
            known.code.set_text(text);
            return Ok(known);
        }
        let shader = compile(text, stage, newest)?;
        if let Ok(bytes) = postcard::to_allocvec(&shader) {
            let mut state = self.state.lock();
            state.fresh.push((key, bytes));
            state.changed = Some(Instant::now());
        }
        Ok(shader)
    }

    fn find(&self, key: u128) -> Option<Shader> {
        let mut state = self.state.lock();
        if state.bytes.is_none() {
            let bytes = self.read();
            state.places = places(&bytes);
            state.bytes = Some(bytes.into());
        }
        let place = state.places.get(&key)?.clone();
        state.used.push(key);
        let bytes = state.bytes.clone()?;
        drop(state);
        postcard::from_bytes(&bytes[place]).ok()
    }

    /// The shaders in the file. Nothing when it belongs to another program.
    fn read(&self) -> Vec<u8> {
        let bytes = std::fs::read(&self.file).unwrap_or_default();
        bytes.strip_prefix(&self.program[..]).unwrap_or_default().to_vec()
    }

    /// Writes the file when no new shader came for some time. This is cheap when there is nothing to do.
    pub fn save_later(self: &Arc<Self>) {
        let is_due = self.state.try_lock().is_some_and(|s| s.changed.is_some_and(|at| at.elapsed() > QUIET));
        if is_due {
            let own = self.clone();
            // Without a thread the next session checks the texts again.
            let _ = std::thread::Builder::new().name("shaders".into()).spawn(move || own.save());
        }
    }

    /// Writes the file now, if there are new shaders. When that is not possible, the next session checks the texts again.
    pub fn save(&self) {
        let mut state = self.state.lock();
        if state.changed.take().is_none() {
            return;
        }
        let old = state.bytes.clone().unwrap_or_default();
        let is_full = old.len() > LARGEST;
        let mut out = self.program.clone();
        let kept = state.places.iter().filter(|(key, _)| !is_full || state.used.contains(key));
        let all = kept.map(|(key, place)| (key, &old[place.clone()]));
        for (key, shader) in all.chain(state.fresh.iter().map(|(key, shader)| (key, &shader[..]))) {
            out.extend(key.to_le_bytes());
            out.extend((shader.len() as u32).to_le_bytes());
            out.extend(shader);
        }
        if write(&self.file, &out).is_ok() {
            let bytes = out.split_off(self.program.len());
            state.places = places(&bytes);
            state.bytes = Some(bytes.into());
        }
        state.fresh.clear();
    }

    /// Gives the memory of the file back. It is read again when a shader comes.
    pub fn rest(&self) {
        self.save();
        let mut state = self.state.lock();
        (state.bytes, state.places) = (None, HashMap::new());
    }
}

/// A new file takes the place of the old one as a whole.
fn write(file: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let new = file.with_extension("new");
    std::fs::write(&new, bytes)?;
    std::fs::rename(&new, file)
}

fn key(text: &str, stage: Stage, newest: u32) -> u128 {
    let half = |number: u8| {
        let mut hasher = DefaultHasher::new();
        (number, stage, newest, text).hash(&mut hasher);
        u128::from(hasher.finish())
    };
    half(0) << 64 | half(1)
}

/// Where the shaders are. The list ends at the first place that makes no sense.
fn places(bytes: &[u8]) -> HashMap<u128, Range<usize>> {
    let (mut all, mut at) = (HashMap::new(), 0);
    while let Some(head) = bytes.get(at..at + HEAD) {
        let (Ok(key), Ok(len)) = (head[..16].try_into(), head[16..].try_into()) else { break };
        let start = at + HEAD;
        at = start.saturating_add(u32::from_le_bytes(len) as usize);
        if at > bytes.len() {
            break;
        }
        all.insert(u128::from_le_bytes(key), start..at);
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "#version 300 es\nprecision highp float;\n\
        layout(std140) uniform Info { vec4 color; mat3 turn[2]; } info; uniform sampler2D map; in vec2 at; out vec4 result;\n\
        const float half_of = 0.5; vec4 half_color(vec4 c) { return c * half_of; }\n\
        void main() { vec3 p = info.turn[1] * vec3(at, 1.0); result = half_color(info.color) + texture(map, p.xy); }";

    #[test]
    fn a_later_session_knows_the_shader() {
        let folder = std::env::temp_dir().join(format!("bareapk-shelf-{}", std::process::id()));
        let file = folder.join("shaders");
        let open = || Shelf::new(file.clone()).unwrap();
        let first = open();
        let made = first.compile(TEXT, Stage::Fragment, 300).unwrap();
        assert!(first.compile("void main() { float x = 1; }", Stage::Vertex, 300).is_err());
        assert!(!file.exists());
        first.save();
        // The same without a look at the text, until somebody wants the code.
        let later = open();
        let known = later.compile(TEXT, Stage::Fragment, 300).unwrap();
        assert_eq!(later.state.lock().fresh.len(), 0);
        assert_eq!(format!("{:?}", known.variables), format!("{:?}", made.variables));
        assert_eq!((known.version, known.main, known.stage), (made.version, made.main, made.stage));
        let code = |s: &Shader| format!("{:?}", s.code.get(s.stage).unwrap());
        assert_eq!(code(&known), code(&made));
        // Another version of the context can refuse the same text.
        assert!(later.compile(TEXT, Stage::Fragment, 100).is_err());
        // A file that is cut has only the shaders that are whole, and one of another program has none.
        let whole = std::fs::read(&file).unwrap();
        std::fs::write(&file, &whole[..whole.len() - 1]).unwrap();
        assert!(open().find(key(TEXT, Stage::Fragment, 300)).is_none());
        std::fs::write(&file, &whole[1..]).unwrap();
        assert!(open().find(key(TEXT, Stage::Fragment, 300)).is_none());
        std::fs::remove_dir_all(folder).unwrap();
    }
}
