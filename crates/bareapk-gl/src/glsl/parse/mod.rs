//! Reads the tokens of a shader and checks what they mean.

mod declare;
mod expression;
mod finish;
mod operator;
mod qualifier;
mod statement;

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

use super::builtin::{self, Scope};
use super::names::{Names, Words};
use super::preprocess::Processed;
use super::token::{Kind, Token};
use super::tree::{
    Expr, ExprKind, Function, FunctionId, Geometry, Layout, Packing, Shader, Storage, Tessellation, Variable,
    VariableId,
};
use super::types::{Precision, Scalar, Struct, Type};
use super::{Failure, Stage};

/// What a name stands for.
#[derive(Clone)]
enum Symbol {
    Variable(VariableId),
    /// A member of a block that has no name of its own.
    Member(VariableId, u32),
    Struct(Arc<Struct>),
    /// All functions of this name.
    Functions(Vec<FunctionId>),
    /// The name of a block, which has no other use.
    Block,
}

/// Brackets and lists inside each other at most. Deeper ones would need too much stack.
const DEEPEST: u32 = 200;

struct Parser {
    tokens: Vec<Token>,
    at: usize,
    stage: Stage,
    version: u32,
    extensions: Vec<&'static str>,
    scopes: Vec<Names<Arc<str>, Symbol>>,
    /// The precisions of types that have one, for each scope. The name of the type is the key.
    precisions: Vec<Names<String, Precision>>,
    variables: Vec<Variable>,
    functions: Vec<Function>,
    start: Vec<(VariableId, Expr)>,
    warnings: Vec<Failure>,
    structs: u32,
    depth: u32,
    /// Of the function that is being read.
    result: Type,
    loops: u32,
    switches: u32,
    /// Conditions and loops around the present place.
    branches: u32,
    /// The present place is in `main`, before any `return`.
    may_wait: bool,
    local_size: Option<[u32; 3]>,
    early_tests: bool,
    geometry: Geometry,
    tessellation: Tessellation,
    blends: u32,
    /// The offset of the next counter in each buffer.
    counters: HashMap<u32, u32>,
    /// `row_major` and the packing of blocks that do not say it themselves: for uniforms, then for storage buffers.
    defaults: [(bool, Packing); 2],
}

type Parsed<T> = Result<T, Failure>;

pub fn parse(processed: Processed, stage: Stage) -> Parsed<Shader> {
    let own = processed.version;
    // Version 3.20 is 3.10 with these extensions. A shader that asks for one of them gets all of it.
    let more = ["extension_pack", "geometry_", "tessellation_"];
    let more = processed.extensions.iter().any(|e| more.iter().any(|m| e.contains(m)));
    let mut parser = Parser {
        tokens: processed.tokens,
        at: 0,
        stage,
        version: if own == 310 && more { 320 } else { own },
        extensions: processed.extensions,
        scopes: vec![Names::default()],
        precisions: vec![Names::default()],
        variables: Vec::new(),
        functions: Vec::new(),
        start: Vec::new(),
        warnings: processed.warnings,
        structs: 0,
        depth: 0,
        result: Type::Void,
        loops: 0,
        switches: 0,
        branches: 0,
        may_wait: false,
        local_size: None,
        early_tests: false,
        geometry: Geometry { invocations: 1, ..Geometry::default() },
        tessellation: Tessellation::default(),
        blends: 0,
        counters: HashMap::new(),
        defaults: [(false, Packing::Shared), (false, Packing::Shared)],
    };
    parser.set_precisions();
    let middle = matches!(stage, Stage::Geometry | Stage::TessControl | Stage::TessEvaluation);
    if middle && parser.version < 320 {
        return parser.fail("this kind of shader needs version 3.20, or an extension for it");
    }
    while !parser.ends() {
        parser.external()?;
    }
    let shader = parser.finish()?;
    Ok(Shader { version: own, ..shader })
}

/// Words that later versions or other dialects use. No shader may use them as names.
const RESERVED: &str = " attribute varying coherent volatile restrict readonly writeonly resource atomic_uint \
    noperspective patch sample subroutine common partition active asm class union enum typedef template this goto \
    inline noinline public static extern external interface long short double half fixed unsigned superp input \
    output hvec2 hvec3 hvec4 dvec2 dvec3 dvec4 fvec2 fvec3 fvec4 sampler3DRect filter image1D iimage1D uimage1D \
    image1DArray iimage1DArray uimage1DArray sampler1D sampler1DShadow sampler1DArray sampler1DArrayShadow \
    isampler1D isampler1DArray usampler1D usampler1DArray sampler2DRect sampler2DRectShadow isampler2DRect \
    usampler2DRect sizeof cast namespace using packed ";

const KEYWORDS: &str = " const uniform layout centroid flat smooth break continue do for while switch case default \
    if else in out inout true false invariant discard return struct precision highp mediump lowp buffer shared \
    attribute varying void ";

/// Those of both lists that version 1.00 does not know, so its shaders may use them as names.
const LATER: &str = " layout centroid smooth case coherent restrict readonly writeonly resource atomic_uint \
    noperspective patch sample subroutine common partition active filter image1D iimage1D uimage1D image1DArray \
    iimage1DArray uimage1DArray sampler1DArray sampler1DArrayShadow isampler1D isampler1DArray usampler1D \
    usampler1DArray isampler2DRect usampler2DRect buffer shared ";

/// Those that only version 3.10 and later ones know.
const LATEST: &str = " buffer shared ";

fn words(lists: &[&'static str]) -> Words {
    lists.iter().flat_map(|list| list.split_ascii_whitespace()).collect()
}

/// Words that no shader may use as names, and those that only later versions have.
static OWN_WORDS: LazyLock<Words> = LazyLock::new(|| words(&[RESERVED, KEYWORDS]));
static LATER_WORDS: LazyLock<Words> = LazyLock::new(|| words(&[LATER]));
static LATEST_WORDS: LazyLock<Words> = LazyLock::new(|| words(&[LATEST]));

impl Parser {
    fn scope(&self) -> Scope<'_> {
        Scope { stage: self.stage, version: self.version, extensions: &self.extensions }
    }

    fn ends(&self) -> bool {
        self.at >= self.tokens.len()
    }

    fn line(&self) -> u32 {
        self.tokens.get(self.at).or(self.tokens.last()).map_or(1, |t| t.line)
    }

    fn fail<T>(&self, text: impl Into<String>) -> Parsed<T> {
        Err(Failure::new(self.line(), text))
    }

    fn kind(&self) -> &Kind {
        self.tokens.get(self.at).map_or(&Kind::End, |t| &t.kind)
    }

    /// The word at this place, or an empty text.
    fn word(&self) -> &str {
        self.word_at(0)
    }

    fn word_at(&self, ahead: usize) -> &str {
        self.tokens.get(self.at + ahead).and_then(Token::name).map_or("", |n| n)
    }

    fn is(&self, op: &str) -> bool {
        self.is_at(0, op)
    }

    fn is_at(&self, ahead: usize, op: &str) -> bool {
        self.tokens.get(self.at + ahead).is_some_and(|t| t.is(op))
    }

    fn take(&mut self, op: &str) -> bool {
        let yes = self.is(op);
        self.at += usize::from(yes);
        yes
    }

    fn take_word(&mut self, word: &str) -> bool {
        let yes = self.word() == word;
        self.at += usize::from(yes);
        yes
    }

    fn expect(&mut self, op: &str) -> Parsed<()> {
        if self.take(op) { Ok(()) } else { self.fail(format!("'{op}' is missing before {}", self.kind())) }
    }

    /// Reads a name that the shader gives to something.
    fn new_name(&mut self) -> Parsed<Arc<str>> {
        let Kind::Name(name) = self.kind() else {
            return self.fail(format!("a name is missing before {}", self.kind()));
        };
        let name = name.clone();
        let is_type = Type::from_word(&name, self.version).is_some() || self.is_future_type(&name);
        let is_late = &*name == "precise" && self.has_precise();
        if self.is_own_word(&name) || is_type || is_late {
            return self.fail(format!("'{name}' is a word of the language and cannot be a name"));
        }
        if name.len() > 1024 {
            return self.fail("a name is too long");
        }
        self.at += 1;
        Ok(name)
    }

    /// Whether the version of the shader keeps a word for itself.
    fn is_own_word(&self, word: &str) -> bool {
        let is_free = match self.version {
            ..300 => LATER_WORDS.contains(word),
            300..310 => LATEST_WORDS.contains(word),
            _ => false,
        };
        !is_free && OWN_WORDS.contains(word)
    }

    fn has_precise(&self) -> bool {
        self.version >= 320 || self.scope().has_either("gpu_shader5")
    }

    /// Whether the word is a type of a later version. Version 1.00 reserves only some of them.
    fn is_future_type(&self, word: &str) -> bool {
        self.version >= 300 && Type::from_word(word, 320).is_some()
            || matches!(word, "sampler2DShadow" | "sampler3D")
    }

    fn refuse_own_names(&self, name: &str) -> Parsed<()> {
        if name.starts_with("gl_") {
            return self.fail(format!("'{name}' starts with gl_, which is reserved"));
        }
        Ok(())
    }

    fn find(&self, name: &str) -> Option<&Symbol> {
        self.scopes.iter().rev().find_map(|s| s.get(name))
    }

    fn open_scope(&mut self) {
        self.scopes.push(Names::default());
        self.precisions.push(Names::default());
    }

    fn close_scope(&mut self) {
        self.scopes.pop();
        self.precisions.pop();
    }

    fn is_global(&self) -> bool {
        self.scopes.len() == 1
    }

    /// Gives a name to something in the innermost scope.
    fn name(&mut self, name: &Arc<str>, symbol: Symbol) -> Parsed<()> {
        let known = self.scopes.last().is_some_and(|s| s.contains_key(name));
        if known {
            return self.fail(format!("'{name}' has another meaning already"));
        }
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name.clone(), symbol);
        }
        Ok(())
    }

    fn add_variable(&mut self, name: Arc<str>, ty: Type, storage: Storage, layout: Layout) -> VariableId {
        let line = self.line();
        let id = self.variables.len() as VariableId;
        let (block, known, value) = (None, None, None);
        self.variables.push(Variable { name, ty, storage, layout, block, known, value, used: false, line });
        id
    }

    /// The variable of the language with this name. It is made when the shader first uses it.
    fn known_variable(&mut self, name: &str) -> Option<VariableId> {
        if let Some(Symbol::Variable(id)) = self.scopes[0].get(name) {
            return Some(*id);
        }
        if !name.starts_with("gl_") {
            return None;
        }
        let (mut ty, storage, known) = builtin::variable(name, &self.scope())?;
        let corners = match known {
            builtin::Variable::PerVertexOut => self.tessellation.vertices,
            builtin::Variable::PerVertexIn => self.geometry.input.map(|p| p.corners()),
            _ => None,
        };
        if let (Type::Array(of, _), Some(count)) = (&ty, corners) {
            ty = Type::Array(of.clone(), Some(count));
        }
        let id = self.add_variable(name.into(), ty, storage, Layout::default());
        let variable = &mut self.variables[id as usize];
        variable.known = Some(known);
        if known == builtin::Variable::WorkGroupSize {
            variable.value = self.local_size.map(|s| s.to_vec());
        }
        self.scopes[0].insert(name.into(), Symbol::Variable(id));
        Some(id)
    }

    /// The value of an expression that is a constant.
    fn known(&self, e: &Expr) -> Option<Vec<u32>> {
        match &e.kind {
            ExprKind::Constant(values) => Some(values.clone()),
            ExprKind::Variable(id) => {
                let v = &self.variables[*id as usize];
                v.value.clone().filter(|_| v.storage == Storage::Const)
            }
            _ => None,
        }
    }

    /// Reads an expression that must be one whole number that is known.
    fn constant_int(&mut self) -> Parsed<u32> {
        let e = self.conditional()?;
        let whole = e.ty == Type::INT || e.ty == Type::UINT;
        match self.known(&e).filter(|_| whole) {
            Some(v) => Ok(v[0]),
            None => self.fail("a constant whole number is missing"),
        }
    }

    fn deeper<T>(&mut self, f: impl FnOnce(&mut Self) -> Parsed<T>) -> Parsed<T> {
        if self.depth >= DEEPEST {
            return self.fail("too many brackets inside each other");
        }
        self.depth += 1;
        let done = f(self);
        self.depth -= 1;
        done
    }

    fn set_precisions(&mut self) {
        let fragment = self.stage == Stage::Fragment;
        let mut own = vec![
            ("int", if fragment { Precision::Medium } else { Precision::High }),
            ("sampler2D", Precision::Low),
            ("samplerCube", Precision::Low),
            ("samplerExternalOES", Precision::Low),
            ("atomic_uint", Precision::High),
        ];
        if !fragment {
            own.push(("float", Precision::High));
        }
        self.precisions[0].extend(own.into_iter().map(|(ty, p)| (ty.to_owned(), p)));
    }

    /// Checks that a type without a precision word gets one from an earlier line.
    fn check_precision(&self, ty: &Type) -> Parsed<()> {
        if self.precision_of(ty, Precision::None).is_some() {
            return Ok(());
        }
        self.fail(format!("the type {} has no precision here", ty.innermost().0))
    }

    /// The precision of a variable: its own one, or that of its type. None when a precision is missing.
    fn precision_of(&self, ty: &Type, own: Precision) -> Option<Precision> {
        let (inner, _) = ty.innermost();
        let key = match inner {
            Type::Value(s) if s.scalar == Scalar::Float => Cow::Borrowed("float"),
            Type::Value(s) if s.scalar == Scalar::Bool => return Some(Precision::None),
            Type::Value(_) => "int".into(),
            Type::Void | Type::Struct(_) | Type::Array(..) => return Some(Precision::None),
            _ => inner.to_string().into(),
        };
        if own != Precision::None {
            return Some(own);
        }
        self.precisions.iter().rev().find_map(|p| p.get(&*key)).copied()
    }
}

#[cfg(test)]
mod tests;
