//! Expressions.

use super::Parser;
use super::ast::{At, Binary, Bound, Call, Exclude, Expr, FrameUnit, OrderTerm, Select, Unary, Window};
use super::token::{self, Kind};
use crate::error::{Error, OnConflict, Result};
use crate::number;
use crate::value::Value;

/// How strong operators bind.
mod level {
    pub const OR: u8 = 1;
    pub const AND: u8 = 2;
    pub const NOT: u8 = 3;
    pub const EQUAL: u8 = 4;
    pub const COMPARE: u8 = 5;
    pub const ESCAPE: u8 = 6;
    pub const BITS: u8 = 7;
    pub const ADD: u8 = 8;
    pub const MULTIPLY: u8 = 9;
    pub const CONCAT: u8 = 10;
    pub const COLLATE: u8 = 11;
    pub const UNARY: u8 = 12;
}

/// `?` can have no higher number.
const MAX_PARAMS: usize = 32766;

fn boxed(expr: Expr) -> Box<Expr> {
    Box::new(expr)
}

fn negate(not: bool, expr: Expr) -> Expr {
    if not { Expr::Unary(Unary::Not, boxed(expr)) } else { expr }
}

fn call(name: &str, args: Vec<Expr>) -> Expr {
    Expr::Call(Box::new(Call { name: name.to_owned(), shown: name.to_owned(), args, ..Call::default() }))
}

impl Parser<'_> {
    pub(super) fn expr(&mut self) -> Result<Expr> {
        self.expr_from(level::OR)
    }

    fn expr_from(&mut self, least: u8) -> Result<Expr> {
        self.deeper(|p| {
            let mut left = p.prefix()?;
            loop {
                match p.infix(left, least)? {
                    Ok(next) => left = next,
                    Err(done) => return Ok(done),
                }
            }
        })
    }

    fn binary_sign(&self) -> Option<(Binary, u8)> {
        if self.token.kind != Kind::Sign {
            return None;
        }
        Some(match self.text() {
            "=" | "==" => (Binary::Eq, level::EQUAL),
            "<>" | "!=" => (Binary::Ne, level::EQUAL),
            "<" => (Binary::Lt, level::COMPARE),
            "<=" => (Binary::Le, level::COMPARE),
            ">" => (Binary::Gt, level::COMPARE),
            ">=" => (Binary::Ge, level::COMPARE),
            "&" => (Binary::BitAnd, level::BITS),
            "|" => (Binary::BitOr, level::BITS),
            "<<" => (Binary::Left, level::BITS),
            ">>" => (Binary::Right, level::BITS),
            "+" => (Binary::Add, level::ADD),
            "-" => (Binary::Sub, level::ADD),
            "*" => (Binary::Mul, level::MULTIPLY),
            "/" => (Binary::Div, level::MULTIPLY),
            "%" => (Binary::Rem, level::MULTIPLY),
            "||" => (Binary::Concat, level::CONCAT),
            "->" => (Binary::Arrow, level::CONCAT),
            "->>" => (Binary::LongArrow, level::CONCAT),
            _ => return None,
        })
    }

    /// Reads an operator after an expression, with what follows. Gives the expression back if there is no operator that
    /// binds enough.
    fn infix(&mut self, left: Expr, least: u8) -> Result<std::result::Result<Expr, Expr>> {
        if let Some((operator, strength)) = self.binary_sign() {
            if strength < least {
                return Ok(Err(left));
            }
            self.advance()?;
            let right = self.expr_from(strength + 1)?;
            return Ok(Ok(Expr::Binary(operator, boxed(left), boxed(right))));
        }
        if self.token.kind != Kind::Word {
            return Ok(Err(left));
        }
        let word = self.text().to_ascii_uppercase();
        let (strength, is_not) = match word.as_str() {
            "OR" => (level::OR, false),
            "AND" => (level::AND, false),
            "COLLATE" => (level::COLLATE, false),
            "IS" | "IN" | "LIKE" | "GLOB" | "MATCH" | "REGEXP" | "BETWEEN" | "ISNULL" | "NOTNULL" => {
                (level::EQUAL, false)
            }
            "NOT" => {
                let next = self.peek()?.1;
                let follows = ["IN", "LIKE", "GLOB", "MATCH", "REGEXP", "BETWEEN", "NULL"];
                if !follows.iter().any(|w| next.eq_ignore_ascii_case(w)) {
                    return Ok(Err(left));
                }
                (level::EQUAL, true)
            }
            _ => return Ok(Err(left)),
        };
        if strength < least {
            return Ok(Err(left));
        }
        self.advance()?;
        let word = if is_not {
            let word = self.text().to_ascii_uppercase();
            self.advance()?;
            word
        } else {
            word
        };
        let left = boxed(left);
        Ok(Ok(match word.as_str() {
            "OR" => Expr::Binary(Binary::Or, left, boxed(self.expr_from(level::OR + 1)?)),
            "AND" => Expr::Binary(Binary::And, left, boxed(self.expr_from(level::AND + 1)?)),
            "COLLATE" => {
                if self.token.kind != Kind::Text && !self.is_name() {
                    return Err(self.unexpected());
                }
                Expr::Collate(left, self.name()?)
            }
            "NULL" | "NOTNULL" => Expr::IsNull { expr: left, not: true },
            "ISNULL" => Expr::IsNull { expr: left, not: false },
            "IS" => {
                let mut not = self.eat("NOT")?;
                if self.is("DISTINCT") && self.peek()?.1.eq_ignore_ascii_case("FROM") {
                    self.eat_all(&["DISTINCT", "FROM"])?;
                    not = !not;
                }
                let right = self.expr_from(level::EQUAL + 1)?;
                match right {
                    Expr::Literal(Value::Null) => Expr::IsNull { expr: left, not },
                    right => Expr::Binary(if not { Binary::IsNot } else { Binary::Is }, left, boxed(right)),
                }
            }
            "BETWEEN" => {
                let low = self.expr_from(level::EQUAL + 1)?;
                self.expect("AND")?;
                let high = self.expr_from(level::EQUAL + 1)?;
                Expr::Between { expr: left, low: boxed(low), high: boxed(high), not: is_not }
            }
            "IN" => self.in_set(left, is_not)?,
            function => {
                let pattern = self.expr_from(level::EQUAL + 1)?;
                let mut args = vec![pattern, *left];
                if self.eat("ESCAPE")? {
                    args.push(self.expr_from(level::ESCAPE + 1)?);
                }
                negate(is_not, call(&function.to_ascii_lowercase(), args))
            }
        }))
    }

    fn in_set(&mut self, expr: Box<Expr>, not: bool) -> Result<Expr> {
        if self.eat_sign("(")? {
            if self.eat_sign(")")? {
                return Ok(Expr::InList { expr, list: Vec::new(), not });
            }
            if self.is_select() {
                let select = Box::new(self.select()?);
                self.expect_sign(")")?;
                return Ok(Expr::InSelect { expr, select, not });
            }
            let list = self.commas(Self::expr)?;
            self.expect_sign(")")?;
            return Ok(Expr::InList { expr, list, not });
        }
        let select = Box::new(Select::of_table(self.table_item()?));
        Ok(Expr::InSelect { expr, select, not })
    }

    fn prefix(&mut self) -> Result<Expr> {
        match self.token.kind {
            Kind::Sign => match self.text() {
                "-" => {
                    self.advance()?;
                    if self.token.kind == Kind::Integer
                        && self.text().replace('_', "") == "9223372036854775808"
                    {
                        self.advance()?;
                        return Ok(Expr::Literal(Value::Int(i64::MIN)));
                    }
                    Ok(Expr::Unary(Unary::Minus, boxed(self.expr_from(level::UNARY)?)))
                }
                "+" => {
                    self.advance()?;
                    Ok(Expr::Unary(Unary::Plus, boxed(self.expr_from(level::UNARY)?)))
                }
                "~" => {
                    self.advance()?;
                    Ok(Expr::Unary(Unary::BitNot, boxed(self.expr_from(level::UNARY)?)))
                }
                "(" => {
                    self.advance()?;
                    let expr = if self.is_select() {
                        Expr::Subquery(Box::new(self.select()?))
                    } else {
                        let mut all = self.commas(Self::expr)?;
                        if all.len() == 1 { all.remove(0) } else { Expr::Row(all) }
                    };
                    self.expect_sign(")")?;
                    Ok(expr)
                }
                _ => Err(self.unexpected()),
            },
            Kind::Integer | Kind::Real => {
                let text = self.text().replace('_', "");
                self.advance()?;
                Ok(Expr::Literal(number_of(&text)?))
            }
            Kind::Text => {
                let text = token::unquote(self.text());
                self.advance()?;
                Ok(Expr::Literal(text.into()))
            }
            Kind::Blob => {
                let digits = &self.text()[2..self.text().len() - 1];
                let bytes: Vec<u8> = (0..digits.len() / 2)
                    .filter_map(|i| u8::from_str_radix(&digits[i * 2..i * 2 + 2], 16).ok())
                    .collect();
                self.advance()?;
                Ok(Expr::Literal(Value::blob(&bytes)))
            }
            Kind::Param => self.param(),
            Kind::Quoted => self.column(),
            Kind::Word => self.word(),
            Kind::End => Err(self.unexpected()),
        }
    }

    /// A constant, or None if something else follows.
    pub(super) fn prefix_literal(&mut self) -> Result<Option<Expr>> {
        let is_constant = match self.token.kind {
            Kind::Integer | Kind::Real | Kind::Text | Kind::Blob => true,
            Kind::Word => self.is("NULL") || self.text().to_ascii_uppercase().starts_with("CURRENT_"),
            _ => false,
        };
        if is_constant { self.prefix().map(Some) } else { Ok(None) }
    }

    fn param(&mut self) -> Result<Expr> {
        let text = self.text();
        self.advance()?;
        let number = if text == "?" {
            self.params.push(None);
            self.params.len()
        } else if let Some(number) = text.strip_prefix('?') {
            let number = number.parse().ok().filter(|n| (1..=MAX_PARAMS).contains(n));
            let number = number
                .ok_or_else(|| Error::sql(format!("variable number must be between ?1 and ?{MAX_PARAMS}")))?;
            if self.params.len() < number {
                self.params.resize(number, None);
            }
            self.params[number - 1] = Some(text.to_owned());
            number
        } else if let Some(i) = self.params.iter().position(|p| p.as_deref() == Some(text)) {
            i + 1
        } else {
            self.params.push(Some(text.to_owned()));
            self.params.len()
        };
        if number > MAX_PARAMS {
            return Err(Error::sql("too many SQL variables"));
        }
        Ok(Expr::Param(number))
    }

    fn word(&mut self) -> Result<Expr> {
        let word = self.text().to_ascii_uppercase();
        let is_call = self.peek()?.1 == "(";
        match word.as_str() {
            "NULL" => {
                self.advance()?;
                return Ok(Expr::Literal(Value::Null));
            }
            "NOT" => {
                self.advance()?;
                return Ok(Expr::Unary(Unary::Not, boxed(self.expr_from(level::NOT)?)));
            }
            "EXISTS" if is_call => {
                self.advance()?;
                self.expect_sign("(")?;
                let select = self.select()?;
                self.expect_sign(")")?;
                return Ok(Expr::Exists(Box::new(select)));
            }
            "CASE" => return self.case(),
            "CAST" if is_call => {
                self.advance()?;
                self.expect_sign("(")?;
                let expr = self.expr()?;
                self.expect("AS")?;
                let name = self.type_name()?;
                self.expect_sign(")")?;
                return Ok(Expr::Cast(boxed(expr), name));
            }
            "RAISE" if is_call => return self.raise(),
            "CURRENT_TIME" | "CURRENT_DATE" | "CURRENT_TIMESTAMP" => {
                self.advance()?;
                return Ok(call(&word.to_ascii_lowercase(), Vec::new()));
            }
            _ if token::is_reserved(&word) => return Err(self.unexpected()),
            _ => {}
        }
        if is_call { self.function() } else { self.column() }
    }

    fn column(&mut self) -> Result<Expr> {
        let quoted = self.token.kind == Kind::Quoted;
        if quoted && self.peek()?.1 == "(" {
            return self.function();
        }
        let mut at = At(self.token.start);
        let mut names = vec![self.name()?];
        while names.len() < 3 && self.eat_sign(".")? {
            at = At(self.token.start);
            names.push(self.name()?);
        }
        let name = names.pop().unwrap_or_default();
        let quoted = quoted && names.is_empty();
        let table = names.pop();
        if let Some(table) = &table {
            // The place of the table name is needed when it is renamed.
            let before = self.sql[..at.0].trim_end().trim_end_matches('.').trim_end();
            let len = self.token_before(before);
            self.table_names.push(super::TableName {
                at: before.len() - len,
                name: table.clone(),
                is_source: false,
            });
        }
        Ok(Expr::Column { schema: names.pop(), table, name, quoted, at })
    }

    /// The length of the name at the end of a text.
    fn token_before(&self, text: &str) -> usize {
        let last = text.chars().next_back().unwrap_or(' ');
        let start = match last {
            ']' => text.rfind('['),
            '"' | '`' | '\'' => text[..text.len() - 1].rfind(last),
            _ => text
                .rfind(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$' || c >= '\u{80}'))
                .map(|i| i + text[i..].chars().next().map_or(1, char::len_utf8)),
        };
        text.len() - start.unwrap_or(0)
    }

    fn case(&mut self) -> Result<Expr> {
        self.expect("CASE")?;
        let operand = if self.is("WHEN") { None } else { Some(boxed(self.expr()?)) };
        let mut whens = Vec::new();
        while self.eat("WHEN")? {
            let when = self.expr()?;
            self.expect("THEN")?;
            whens.push((when, self.expr()?));
        }
        if whens.is_empty() {
            return Err(self.unexpected());
        }
        let otherwise = if self.eat("ELSE")? { Some(boxed(self.expr()?)) } else { None };
        self.expect("END")?;
        Ok(Expr::Case { operand, whens, otherwise })
    }

    fn raise(&mut self) -> Result<Expr> {
        self.advance()?;
        self.expect_sign("(")?;
        let action = match self.text().to_ascii_uppercase().as_str() {
            "IGNORE" => None,
            "ROLLBACK" => Some(OnConflict::Rollback),
            "ABORT" => Some(OnConflict::Abort),
            "FAIL" => Some(OnConflict::Fail),
            _ => return Err(self.unexpected()),
        };
        self.advance()?;
        let message = if action.is_some() {
            self.expect_sign(",")?;
            Some(boxed(self.expr()?))
        } else {
            None
        };
        self.expect_sign(")")?;
        Ok(Expr::Raise(action, message))
    }

    fn function(&mut self) -> Result<Expr> {
        let shown = token::unquote(self.text());
        let mut call = Call { name: shown.to_ascii_lowercase(), shown, ..Call::default() };
        self.advance()?;
        self.expect_sign("(")?;
        if self.eat_sign("*")? {
            call.star = true;
        } else if !self.is_sign(")") {
            if self.eat("DISTINCT")? {
                call.distinct = true;
            } else {
                self.eat("ALL")?;
            }
            call.args = self.commas(Self::expr)?;
            if self.eat_all(&["ORDER", "BY"])? {
                call.order = self.commas(Self::order_term)?;
            }
        }
        self.expect_sign(")")?;
        if self.is("FILTER") && self.peek()?.1 == "(" {
            self.advance()?;
            self.expect_sign("(")?;
            self.expect("WHERE")?;
            call.filter = Some(self.expr()?);
            self.expect_sign(")")?;
        }
        if self.is("OVER") {
            let (next, text) = self.peek()?;
            let is_name = matches!(next.kind, Kind::Word | Kind::Quoted) && !token::is_reserved(text);
            if text == "(" {
                self.advance()?;
                self.expect_sign("(")?;
                call.over = Some(self.window()?);
                self.expect_sign(")")?;
            } else if is_name {
                self.advance()?;
                call.over = Some(Window { base: Some(self.name()?), is_name: true, ..Window::default() });
            }
        }
        Ok(Expr::Call(Box::new(call)))
    }

    /// The inside of `OVER (...)`.
    pub(super) fn window(&mut self) -> Result<Window> {
        let mut window = Window::default();
        let starts = ["PARTITION", "ORDER", "ROWS", "RANGE", "GROUPS"];
        if self.is_name() && !starts.iter().any(|w| self.is(w)) {
            window.base = Some(self.name()?);
        }
        if self.eat_all(&["PARTITION", "BY"])? {
            window.partition = self.commas(Self::expr)?;
        }
        if self.eat_all(&["ORDER", "BY"])? {
            window.order = self.commas(Self::order_term)?;
        }
        let unit = match self.text().to_ascii_uppercase().as_str() {
            "ROWS" => FrameUnit::Rows,
            "RANGE" => FrameUnit::Range,
            "GROUPS" => FrameUnit::Groups,
            _ => return Ok(window),
        };
        self.advance()?;
        let (start, end) = if self.eat("BETWEEN")? {
            let start = self.bound()?;
            self.expect("AND")?;
            (start, self.bound()?)
        } else {
            (self.bound()?, Bound::Current)
        };
        let wrong = matches!(start, Bound::Last)
            || matches!(end, Bound::First)
            || matches!(
                (&start, &end),
                (Bound::Current, Bound::Before(_)) | (Bound::After(_), Bound::Before(_) | Bound::Current)
            );
        if wrong {
            return Err(Error::sql("unsupported frame specification"));
        }
        let mut exclude = Exclude::Nothing;
        if self.eat("EXCLUDE")? {
            exclude = if self.eat_all(&["NO", "OTHERS"])? {
                Exclude::Nothing
            } else if self.eat_all(&["CURRENT", "ROW"])? {
                Exclude::Current
            } else if self.eat("GROUP")? {
                Exclude::Group
            } else {
                self.expect("TIES")?;
                Exclude::Ties
            };
        }
        window.frame = Some((unit, start, end, exclude));
        Ok(window)
    }

    fn bound(&mut self) -> Result<Bound> {
        if self.eat("UNBOUNDED")? {
            if self.eat("PRECEDING")? {
                return Ok(Bound::First);
            }
            self.expect("FOLLOWING")?;
            return Ok(Bound::Last);
        }
        if self.is("CURRENT") && self.peek()?.1.eq_ignore_ascii_case("ROW") {
            self.eat_all(&["CURRENT", "ROW"])?;
            return Ok(Bound::Current);
        }
        let expr = self.expr()?;
        if self.eat("PRECEDING")? {
            return Ok(Bound::Before(expr));
        }
        self.expect("FOLLOWING")?;
        Ok(Bound::After(expr))
    }

    pub(super) fn order_term(&mut self) -> Result<OrderTerm> {
        let expr = self.expr()?;
        let descending = if self.eat("DESC")? {
            true
        } else {
            self.eat("ASC")?;
            false
        };
        let mut nulls_first = None;
        if self.eat("NULLS")? {
            nulls_first = Some(self.eat("FIRST")?);
            if nulls_first == Some(false) {
                self.expect("LAST")?;
            }
        }
        Ok(OrderTerm { expr, descending, nulls_first })
    }

    /// The type of a column or a cast. It can be empty, and have several words and numbers in parentheses.
    pub(super) fn type_name(&mut self) -> Result<String> {
        let mut out = String::new();
        let ends = ["CONSTRAINT", "GENERATED", "AS"];
        while self.is_name() && !ends.iter().any(|w| self.is(w)) {
            if !out.is_empty() {
                out.push(' ');
            }
            out += &token::unquote(self.text());
            self.advance()?;
        }
        if !out.is_empty() && self.is_sign("(") {
            let start = self.token.start;
            self.advance()?;
            self.commas(|p| {
                if !p.eat_sign("-")? {
                    p.eat_sign("+")?;
                }
                if !matches!(p.token.kind, Kind::Integer | Kind::Real) && !p.is_name() {
                    return Err(p.unexpected());
                }
                p.advance().map(|_| ())
            })?;
            self.expect_sign(")")?;
            out += &self.sql[start..self.last_end];
        }
        Ok(out)
    }
}

/// The value of a number in SQL text.
fn number_of(text: &str) -> Result<Value> {
    if let Some(digits) = text.strip_prefix("0x").or(text.strip_prefix("0X")) {
        let digits = digits.trim_start_matches('0');
        if digits.len() > 16 {
            return Err(Error::sql(format!("hex literal too big: {text}")));
        }
        return Ok(Value::Int(u64::from_str_radix(digits, 16).unwrap_or(0) as i64));
    }
    Ok(number::parse(text.as_bytes()).unwrap_or(Value::Null))
}
