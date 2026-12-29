//! The tree of a shader program and the parser that makes it.

use super::CompileError;
use super::lex::{Token, tokens};

/// A type. `half` and `float` are the same here.
#[derive(Clone, Debug, PartialEq)]
pub enum Ty {
    Void,
    Bool(u8),
    Int(u8),
    Float(u8),
    /// Square, the number is the count of columns.
    Mat(u8),
    Shader,
    ColorFilter,
    Blender,
    Array(Box<Ty>, usize),
    Struct(usize),
}

impl Ty {
    pub fn is_child(&self) -> bool {
        matches!(self, Ty::Shader | Ty::ColorFilter | Ty::Blender)
    }

    /// Count of components of scalars, vectors and matrices.
    pub fn width(&self) -> Option<usize> {
        match self {
            Ty::Bool(n) | Ty::Int(n) | Ty::Float(n) => Some(*n as usize),
            Ty::Mat(n) => Some(*n as usize * *n as usize),
            _ => None,
        }
    }

    pub fn is_scalar(&self) -> bool {
        self.width() == Some(1)
    }

    /// The same kind of number with another count.
    pub fn resized(&self, n: u8) -> Ty {
        match self {
            Ty::Bool(_) => Ty::Bool(n),
            Ty::Int(_) => Ty::Int(n),
            _ => Ty::Float(n),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    Float(f32),
    Int(i32),
    Bool(bool),
    Var(String),
    Unary(&'static str, Box<Expr>),
    Binary(&'static str, Box<Expr>, Box<Expr>),
    /// `=` has no operator, `+=` has one.
    Assign(Option<&'static str>, Box<Expr>, Box<Expr>),
    /// `++` or `--`, before or after the value.
    Step {
        by: i32,
        before: bool,
        target: Box<Expr>,
    },
    Choose(Box<Expr>, Box<Expr>, Box<Expr>),
    Call(String, Vec<Expr>),
    /// `float[2](1, 2)`.
    ArrayOf(Ty, Vec<Expr>),
    Method(Box<Expr>, String, Vec<Expr>),
    Field(Box<Expr>, String),
    Index(Box<Expr>, Box<Expr>),
}

#[derive(Clone, Debug)]
pub struct Declared {
    pub ty: Ty,
    pub name: String,
    pub init: Option<Expr>,
}

#[derive(Clone, Debug)]
pub enum Stmt {
    Expr(Expr, u32),
    Declare(Vec<Declared>, u32),
    If(Expr, Box<Stmt>, Option<Box<Stmt>>, u32),
    /// `while` is a `for` without start and step. `do` checks the condition at the end.
    Loop {
        init: Option<Box<Stmt>>,
        cond: Option<Expr>,
        step: Option<Expr>,
        body: Box<Stmt>,
        check_last: bool,
        line: u32,
    },
    Return(Option<Expr>, u32),
    Break,
    Continue,
    Block(Vec<Stmt>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pass {
    In,
    Out,
    InOut,
}

#[derive(Clone, Debug)]
pub struct Function {
    pub name: String,
    pub result: Ty,
    pub params: Vec<(Ty, String, Pass)>,
    pub body: Stmt,
}

#[derive(Clone, Debug)]
pub struct UniformDecl {
    pub ty: Ty,
    pub name: String,
    /// `layout(color)`: converted to the colour space of the target.
    pub color: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Module {
    pub uniforms: Vec<UniformDecl>,
    pub globals: Vec<(Declared, u32)>,
    pub functions: Vec<Function>,
    /// Names and fields.
    pub structs: Vec<(String, Vec<(Ty, String)>)>,
}

pub fn parse(text: &str) -> Result<Module, CompileError> {
    let mut p = Parser { tokens: tokens(text)?, at: 0, module: Module::default(), depth: 0 };
    while *p.peek() != Token::End {
        p.item()?;
    }
    Ok(p.module)
}

struct Parser {
    tokens: Vec<(Token, u32)>,
    at: usize,
    module: Module,
    depth: u32,
}

/// Deeper nesting than this is no real shader. It protects the stack.
const MAX_DEPTH: u32 = 128;

impl Parser {
    fn peek(&self) -> &Token {
        &self.tokens[self.at.min(self.tokens.len() - 1)].0
    }

    fn peek_at(&self, n: usize) -> &Token {
        &self.tokens[(self.at + n).min(self.tokens.len() - 1)].0
    }

    fn line(&self) -> u32 {
        self.tokens[self.at.min(self.tokens.len() - 1)].1
    }

    fn next(&mut self) -> Token {
        let t = self.peek().clone();
        self.at += 1;
        t
    }

    fn error<T>(&self, text: impl Into<String>) -> Result<T, CompileError> {
        Err(CompileError::new(self.line(), text))
    }

    fn is(&self, mark: &str) -> bool {
        matches!(self.peek(), Token::Mark(m) if *m == mark)
    }

    fn eat(&mut self, mark: &str) -> bool {
        let yes = self.is(mark);
        if yes {
            self.at += 1;
        }
        yes
    }

    fn expect(&mut self, mark: &str) -> Result<(), CompileError> {
        if self.eat(mark) {
            Ok(())
        } else {
            self.error(format!("expected '{mark}', but found {:?}", self.peek()))
        }
    }

    fn is_word(&self, word: &str) -> bool {
        matches!(self.peek(), Token::Name(n) if n == word)
    }

    fn eat_word(&mut self, word: &str) -> bool {
        let yes = self.is_word(word);
        if yes {
            self.at += 1;
        }
        yes
    }

    fn name(&mut self) -> Result<String, CompileError> {
        match self.next() {
            Token::Name(n) => Ok(n),
            t => self.error(format!("expected a name, but found {t:?}")),
        }
    }

    fn type_named(&self, name: &str) -> Option<Ty> {
        if let Some(i) = self.module.structs.iter().position(|s| s.0 == name) {
            return Some(Ty::Struct(i));
        }
        basic_type(name)
    }

    /// A type at the current place, without going on.
    fn peek_type(&self) -> Option<Ty> {
        match self.peek() {
            Token::Name(n) => self.type_named(n),
            _ => None,
        }
    }

    fn ty(&mut self) -> Result<Ty, CompileError> {
        while ["highp", "mediump", "lowp"].iter().any(|w| self.eat_word(w)) {}
        let Some(t) = self.peek_type() else {
            return self.error(format!("expected a type, but found {:?}", self.peek()));
        };
        self.at += 1;
        self.array_suffix(t)
    }

    fn array_suffix(&mut self, t: Ty) -> Result<Ty, CompileError> {
        if !self.is("[") || matches!(self.peek_at(1), Token::Mark("]")) {
            return Ok(t);
        }
        self.at += 1;
        let n = match self.next() {
            Token::Int(n) if (1..=4096).contains(&n) => n as usize,
            Token::Name(name) => match self.constant(&name) {
                Some(n) if (1..=4096).contains(&n) => n as usize,
                _ => return self.error("the size of an array must be a constant"),
            },
            _ => return self.error("the size of an array must be a constant"),
        };
        self.expect("]")?;
        Ok(Ty::Array(Box::new(t), n))
    }

    /// The value of a global `const int`.
    fn constant(&self, name: &str) -> Option<i32> {
        self.module.globals.iter().find(|g| g.0.name == name).and_then(|g| match g.0.init {
            Some(Expr::Int(v)) => Some(v),
            _ => None,
        })
    }

    fn item(&mut self) -> Result<(), CompileError> {
        if self.eat(";") {
            return Ok(());
        }
        let line = self.line();
        let mut color = false;
        let mut uniform = false;
        loop {
            if self.eat_word("layout") {
                self.expect("(")?;
                while !self.eat(")") {
                    match self.next() {
                        Token::Name(n) if n == "color" => color = true,
                        Token::End => return self.error("layout without an end"),
                        _ => {}
                    }
                }
            } else if self.eat_word("uniform") {
                uniform = true;
            } else if !(self.eat_word("const") || self.eat_word("in") || self.eat_word("inline")) {
                break;
            }
        }
        if self.eat_word("precision") {
            while !self.eat(";") {
                if self.next() == Token::End {
                    return self.error("expected ';'");
                }
            }
            return Ok(());
        }
        if self.eat_word("struct") {
            let name = self.name()?;
            self.expect("{")?;
            let mut fields = Vec::new();
            while !self.eat("}") {
                let base = self.ty()?;
                loop {
                    let name = self.name()?;
                    fields.push((self.array_suffix(base.clone())?, name));
                    if !self.eat(",") {
                        break;
                    }
                }
                self.expect(";")?;
            }
            self.module.structs.push((name, fields));
            return self.expect(";");
        }
        let base = self.ty()?;
        let name = self.name()?;
        if !uniform && self.is("(") {
            return self.function(base, name);
        }
        let mut name = name;
        loop {
            let ty = self.array_suffix(base.clone())?;
            if uniform {
                self.module.uniforms.push(UniformDecl { ty, name, color });
            } else {
                let init = if self.eat("=") { Some(self.assignment()?) } else { None };
                self.module.globals.push((Declared { ty, name, init }, line));
            }
            if !self.eat(",") {
                break;
            }
            name = self.name()?;
        }
        self.expect(";")
    }

    fn function(&mut self, result: Ty, name: String) -> Result<(), CompileError> {
        self.expect("(")?;
        let mut params = Vec::new();
        if !(self.is_word("void") && matches!(self.peek_at(1), Token::Mark(")"))) {
            while !self.is(")") {
                let mut pass = Pass::In;
                loop {
                    if self.eat_word("inout") {
                        pass = Pass::InOut;
                    } else if self.eat_word("out") {
                        pass = Pass::Out;
                    } else if !(self.eat_word("in") || self.eat_word("const")) {
                        break;
                    }
                }
                let ty = self.ty()?;
                let name = if self.is(",") || self.is(")") { String::new() } else { self.name()? };
                params.push((self.array_suffix(ty)?, name, pass));
                if !self.eat(",") {
                    break;
                }
            }
        } else {
            self.at += 1;
        }
        self.expect(")")?;
        if self.eat(";") {
            // A declaration without a body. All functions are looked up at the end anyway.
            return Ok(());
        }
        let body = self.block()?;
        self.module.functions.push(Function { name, result, params, body });
        Ok(())
    }

    fn block(&mut self) -> Result<Stmt, CompileError> {
        self.expect("{")?;
        let mut list = Vec::new();
        while !self.eat("}") {
            if *self.peek() == Token::End {
                return self.error("expected '}'");
            }
            list.push(self.statement()?);
        }
        Ok(Stmt::Block(list))
    }

    fn deeper<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T, CompileError>) -> Result<T, CompileError> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return self.error("too deeply nested");
        }
        let r = f(self);
        self.depth -= 1;
        r
    }

    fn statement(&mut self) -> Result<Stmt, CompileError> {
        self.deeper(Parser::statement_inner)
    }

    fn statement_inner(&mut self) -> Result<Stmt, CompileError> {
        let line = self.line();
        if self.is("{") {
            return self.block();
        }
        if self.eat(";") {
            return Ok(Stmt::Block(Vec::new()));
        }
        if self.eat_word("if") {
            self.expect("(")?;
            let cond = self.expression()?;
            self.expect(")")?;
            let yes = Box::new(self.statement()?);
            let no = if self.eat_word("else") { Some(Box::new(self.statement()?)) } else { None };
            return Ok(Stmt::If(cond, yes, no, line));
        }
        if self.eat_word("for") {
            self.expect("(")?;
            let init = if self.eat(";") { None } else { Some(Box::new(self.simple_statement()?)) };
            let cond = if self.is(";") { None } else { Some(self.expression()?) };
            self.expect(";")?;
            let step = if self.is(")") { None } else { Some(self.expression()?) };
            self.expect(")")?;
            let body = Box::new(self.statement()?);
            return Ok(Stmt::Loop { init, cond, step, body, check_last: false, line });
        }
        if self.eat_word("while") {
            self.expect("(")?;
            let cond = Some(self.expression()?);
            self.expect(")")?;
            let body = Box::new(self.statement()?);
            return Ok(Stmt::Loop { init: None, cond, step: None, body, check_last: false, line });
        }
        if self.eat_word("do") {
            let body = Box::new(self.statement()?);
            if !self.eat_word("while") {
                return self.error("expected 'while'");
            }
            self.expect("(")?;
            let cond = Some(self.expression()?);
            self.expect(")")?;
            self.expect(";")?;
            return Ok(Stmt::Loop { init: None, cond, step: None, body, check_last: true, line });
        }
        if self.eat_word("return") {
            let value = if self.is(";") { None } else { Some(self.expression()?) };
            self.expect(";")?;
            return Ok(Stmt::Return(value, line));
        }
        if self.eat_word("break") {
            self.expect(";")?;
            return Ok(Stmt::Break);
        }
        if self.eat_word("continue") {
            self.expect(";")?;
            return Ok(Stmt::Continue);
        }
        self.simple_statement()
    }

    /// A declaration or an expression with its semicolon.
    fn simple_statement(&mut self) -> Result<Stmt, CompileError> {
        let line = self.line();
        while ["const", "highp", "mediump", "lowp"].iter().any(|w| self.eat_word(w)) {}
        let declares = self.peek_type().is_some()
            && match self.peek_at(1) {
                Token::Name(_) => true,
                // `float[2] a` declares, `float[2](1, 2)` is a value.
                Token::Mark("[") => matches!(self.peek_at(4), Token::Name(_)),
                _ => false,
            };
        if !declares {
            let e = self.expression()?;
            self.expect(";")?;
            return Ok(Stmt::Expr(e, line));
        }
        let base = self.ty()?;
        let mut list = Vec::new();
        loop {
            let name = self.name()?;
            let ty = self.array_suffix(base.clone())?;
            let init = if self.eat("=") { Some(self.assignment()?) } else { None };
            list.push(Declared { ty, name, init });
            if !self.eat(",") {
                break;
            }
        }
        self.expect(";")?;
        Ok(Stmt::Declare(list, line))
    }

    fn expression(&mut self) -> Result<Expr, CompileError> {
        let mut e = self.assignment()?;
        while self.eat(",") {
            e = Expr::Binary(",", Box::new(e), Box::new(self.assignment()?));
        }
        Ok(e)
    }

    fn assignment(&mut self) -> Result<Expr, CompileError> {
        self.deeper(|p| {
            let left = p.ternary()?;
            let op = match p.peek() {
                Token::Mark("=") => None,
                Token::Mark("+=") => Some("+"),
                Token::Mark("-=") => Some("-"),
                Token::Mark("*=") => Some("*"),
                Token::Mark("/=") => Some("/"),
                _ => return Ok(left),
            };
            p.at += 1;
            let right = p.assignment()?;
            Ok(Expr::Assign(op, Box::new(left), Box::new(right)))
        })
    }

    fn ternary(&mut self) -> Result<Expr, CompileError> {
        let cond = self.binary(0)?;
        if !self.eat("?") {
            return Ok(cond);
        }
        let yes = self.assignment()?;
        self.expect(":")?;
        let no = self.assignment()?;
        Ok(Expr::Choose(Box::new(cond), Box::new(yes), Box::new(no)))
    }

    fn binary(&mut self, level: usize) -> Result<Expr, CompileError> {
        const LEVELS: [&[&str]; 7] = [
            &["||"],
            &["^^"],
            &["&&"],
            &["==", "!="],
            &["<", ">", "<=", ">="],
            &["+", "-"],
            &["*", "/", "%"],
        ];
        let Some(ops) = LEVELS.get(level) else { return self.unary() };
        let mut left = self.binary(level + 1)?;
        loop {
            let op = match self.peek() {
                Token::Mark(m) if ops.contains(m) => *m,
                _ => return Ok(left),
            };
            self.at += 1;
            let right = self.binary(level + 1)?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
    }

    fn unary(&mut self) -> Result<Expr, CompileError> {
        self.deeper(|p| {
            let op = match p.peek() {
                Token::Mark(m @ ("-" | "+" | "!" | "++" | "--")) => *m,
                _ => return p.postfix(),
            };
            p.at += 1;
            let e = Box::new(p.unary()?);
            Ok(match op {
                "+" => *e,
                "++" => Expr::Step { by: 1, before: true, target: e },
                "--" => Expr::Step { by: -1, before: true, target: e },
                _ => match *e {
                    // Folded here, so that negative numbers are constants everywhere.
                    Expr::Float(v) if op == "-" => Expr::Float(-v),
                    Expr::Int(v) if op == "-" => Expr::Int(v.wrapping_neg()),
                    e => Expr::Unary(op, Box::new(e)),
                },
            })
        })
    }

    fn postfix(&mut self) -> Result<Expr, CompileError> {
        let mut e = self.primary()?;
        loop {
            if self.eat("[") {
                let i = self.expression()?;
                self.expect("]")?;
                e = Expr::Index(Box::new(e), Box::new(i));
            } else if self.eat(".") {
                let name = self.name()?;
                if self.is("(") {
                    let args = self.arguments()?;
                    e = Expr::Method(Box::new(e), name, args);
                } else {
                    e = Expr::Field(Box::new(e), name);
                }
            } else if self.eat("++") {
                e = Expr::Step { by: 1, before: false, target: Box::new(e) };
            } else if self.eat("--") {
                e = Expr::Step { by: -1, before: false, target: Box::new(e) };
            } else {
                return Ok(e);
            }
        }
    }

    fn arguments(&mut self) -> Result<Vec<Expr>, CompileError> {
        self.expect("(")?;
        let mut args = Vec::new();
        if self.eat(")") {
            return Ok(args);
        }
        if self.is_word("void") && matches!(self.peek_at(1), Token::Mark(")")) {
            self.at += 2;
            return Ok(args);
        }
        loop {
            args.push(self.assignment()?);
            if self.eat(")") {
                return Ok(args);
            }
            self.expect(",")?;
        }
    }

    fn primary(&mut self) -> Result<Expr, CompileError> {
        match self.next() {
            Token::Float(v) => Ok(Expr::Float(v)),
            Token::Int(v) => Ok(Expr::Int(v)),
            Token::Mark("(") => {
                let e = self.expression()?;
                self.expect(")")?;
                Ok(e)
            }
            Token::Name(n) if n == "true" => Ok(Expr::Bool(true)),
            Token::Name(n) if n == "false" => Ok(Expr::Bool(false)),
            Token::Name(n) => {
                if self.is("[")
                    && let Some(t) = self.type_named(&n)
                {
                    let ty = if matches!(self.peek_at(1), Token::Mark("]")) {
                        self.at += 2;
                        Ty::Array(Box::new(t), 0)
                    } else {
                        self.array_suffix(t)?
                    };
                    let args = self.arguments()?;
                    let ty = match ty {
                        Ty::Array(t, 0) => Ty::Array(t, args.len()),
                        t => t,
                    };
                    return Ok(Expr::ArrayOf(ty, args));
                }
                if self.is("(") {
                    let args = self.arguments()?;
                    return Ok(Expr::Call(n, args));
                }
                Ok(Expr::Var(n))
            }
            t => {
                self.at -= 1;
                self.error(format!("unexpected {t:?}"))
            }
        }
    }
}

pub fn basic_type(name: &str) -> Option<Ty> {
    Some(match name {
        "void" => Ty::Void,
        "bool" => Ty::Bool(1),
        "int" | "short" | "uint" | "ushort" => Ty::Int(1),
        "float" | "half" => Ty::Float(1),
        "shader" => Ty::Shader,
        "colorFilter" => Ty::ColorFilter,
        "blender" => Ty::Blender,
        _ => {
            let n = (*name.as_bytes().last()?).checked_sub(b'0').filter(|n| (2..=4).contains(n))?;
            match &name[..name.len() - 1] {
                "float" | "half" | "vec" => Ty::Float(n),
                "int" | "short" | "ivec" | "uint" | "ushort" => Ty::Int(n),
                "bool" | "bvec" => Ty::Bool(n),
                "mat" => Ty::Mat(n),
                "float2x" | "half2x" | "mat2x" if n == 2 => Ty::Mat(2),
                "float3x" | "half3x" | "mat3x" if n == 3 => Ty::Mat(3),
                "float4x" | "half4x" | "mat4x" if n == 4 => Ty::Mat(4),
                _ => return None,
            }
        }
    })
}
