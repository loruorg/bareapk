//! What statements say, before names have a meaning.

use crate::error::OnConflict;
use crate::value::Value;

/// A place in the SQL text. It does not count when two expressions are compared.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct At(pub usize);

impl PartialEq for At {
    fn eq(&self, _: &At) -> bool {
        true
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Unary {
    Minus,
    Plus,
    Not,
    BitNot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Binary {
    Or,
    And,
    Eq,
    Ne,
    Is,
    IsNot,
    Lt,
    Le,
    Gt,
    Ge,
    BitAnd,
    BitOr,
    Left,
    Right,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Concat,
    Arrow,
    LongArrow,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Expr {
    Literal(Value),
    /// A name, with the table and the schema before it. `quoted` names can also be texts.
    Column {
        schema: Option<String>,
        table: Option<String>,
        name: String,
        quoted: bool,
        at: At,
    },
    Param(usize),
    Unary(Unary, Box<Expr>),
    Binary(Binary, Box<Expr>, Box<Expr>),
    IsNull {
        expr: Box<Expr>,
        not: bool,
    },
    Between {
        expr: Box<Expr>,
        low: Box<Expr>,
        high: Box<Expr>,
        not: bool,
    },
    InList {
        expr: Box<Expr>,
        list: Vec<Expr>,
        not: bool,
    },
    InSelect {
        expr: Box<Expr>,
        select: Box<Select>,
        not: bool,
    },
    Exists(Box<Select>),
    Subquery(Box<Select>),
    Case {
        operand: Option<Box<Expr>>,
        whens: Vec<(Expr, Expr)>,
        otherwise: Option<Box<Expr>>,
    },
    Cast(Box<Expr>, String),
    Collate(Box<Expr>, String),
    Call(Box<Call>),
    Row(Vec<Expr>),
    Raise(Option<OnConflict>, Option<Box<Expr>>),
}

/// A call of a function.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Call {
    /// In lower case.
    pub name: String,
    /// As it is in the text, for messages.
    pub shown: String,
    pub args: Vec<Expr>,
    /// `count(*)`
    pub star: bool,
    pub distinct: bool,
    pub order: Vec<OrderTerm>,
    pub filter: Option<Expr>,
    pub over: Option<Window>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum FrameUnit {
    #[default]
    Range,
    Rows,
    Groups,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Bound {
    First,
    Before(Expr),
    Current,
    After(Expr),
    Last,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Exclude {
    #[default]
    Nothing,
    Current,
    Group,
    Ties,
}

/// `OVER (...)`, or an entry of `WINDOW`.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Window {
    /// The window that this one starts from.
    pub base: Option<String>,
    /// `OVER name` without parentheses.
    pub is_name: bool,
    pub partition: Vec<Expr>,
    pub order: Vec<OrderTerm>,
    pub frame: Option<(FrameUnit, Bound, Bound, Exclude)>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct OrderTerm {
    pub expr: Expr,
    pub descending: bool,
    /// `NULLS FIRST` is true.
    pub nulls_first: Option<bool>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ResultColumn {
    /// `*`, or `table.*`
    All(Option<String>),
    /// `text` is the source, which names the column if there is no alias.
    Expr { expr: Expr, alias: Option<String>, text: String },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Join {
    #[default]
    Inner,
    /// The order of the tables stays as written.
    Cross,
    Left,
    Right,
    Full,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum IndexHint {
    Use(String),
    NoIndex,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Source {
    Table { schema: Option<String>, name: String, args: Option<Vec<Expr>>, hint: Option<IndexHint> },
    Select(Box<Select>),
    Join(Vec<FromItem>),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FromItem {
    pub source: Source,
    pub alias: Option<String>,
    /// How it is joined to those before it.
    pub join: Join,
    pub natural: bool,
    pub on: Option<Expr>,
    pub using: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Compound {
    Union,
    UnionAll,
    Intersect,
    Except,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Core {
    pub distinct: bool,
    pub columns: Vec<ResultColumn>,
    pub from: Vec<FromItem>,
    pub filter: Option<Expr>,
    pub group: Vec<Expr>,
    pub having: Option<Expr>,
    pub windows: Vec<(String, Window)>,
    /// `VALUES (...), (...)` in place of all others.
    pub values: Vec<Vec<Expr>>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Cte {
    pub name: String,
    pub columns: Vec<String>,
    pub select: Select,
    pub materialized: Option<bool>,
    /// How often the statement reads it.
    pub uses: usize,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Select {
    pub with: Vec<Cte>,
    pub recursive: bool,
    pub first: Core,
    pub rest: Vec<(Compound, Core)>,
    pub order: Vec<OrderTerm>,
    pub limit: Option<Expr>,
    pub offset: Option<Expr>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum InsertSource {
    Select(Box<Select>),
    Default,
}

/// `ON CONFLICT ... DO ...`
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Upsert {
    pub target: Vec<OrderTerm>,
    pub target_filter: Option<Expr>,
    /// None is `DO NOTHING`.
    pub update: Option<(Vec<Assignment>, Option<Expr>)>,
}

/// `a = 1`, or `(a, b) = (1, 2)`
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Assignment {
    pub columns: Vec<String>,
    pub value: Expr,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Insert {
    pub with: Vec<Cte>,
    pub recursive: bool,
    pub action: Option<OnConflict>,
    pub schema: Option<String>,
    pub table: String,
    pub alias: Option<String>,
    pub columns: Vec<String>,
    pub source: InsertSource,
    pub upserts: Vec<Upsert>,
    pub returning: Vec<ResultColumn>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Update {
    pub with: Vec<Cte>,
    pub recursive: bool,
    pub action: Option<OnConflict>,
    pub schema: Option<String>,
    pub table: String,
    pub alias: Option<String>,
    pub hint: Option<IndexHint>,
    pub set: Vec<Assignment>,
    pub from: Vec<FromItem>,
    pub filter: Option<Expr>,
    pub returning: Vec<ResultColumn>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Delete {
    pub with: Vec<Cte>,
    pub recursive: bool,
    pub schema: Option<String>,
    pub table: String,
    pub alias: Option<String>,
    pub hint: Option<IndexHint>,
    pub filter: Option<Expr>,
    pub returning: Vec<ResultColumn>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum KeyAction {
    #[default]
    Nothing,
    Restrict,
    SetNull,
    SetDefault,
    Cascade,
}

/// `REFERENCES`
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ForeignKey {
    /// Columns of the table itself. Empty at a column, which is then the one.
    pub columns: Vec<String>,
    pub table: String,
    pub parent_columns: Vec<String>,
    pub on_delete: KeyAction,
    pub on_update: KeyAction,
    pub deferred: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ColumnDef {
    pub name: String,
    pub type_name: String,
    pub primary_key: Option<PrimaryKey>,
    pub not_null: Option<OnConflict>,
    pub unique: Option<OnConflict>,
    pub checks: Vec<(Option<String>, Expr, String)>,
    /// The value and its text.
    pub default: Option<(Expr, String)>,
    pub collation: Option<String>,
    pub references: Vec<ForeignKey>,
    /// The expression, and whether the value is in the file.
    pub generated: Option<(Expr, bool)>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PrimaryKey {
    pub descending: bool,
    pub conflict: OnConflict,
    pub autoincrement: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum TableConstraint {
    PrimaryKey(Vec<OrderTerm>, OnConflict, bool),
    Unique(Vec<OrderTerm>, OnConflict),
    Check(Option<String>, Expr, String),
    ForeignKey(ForeignKey),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum TableBody {
    Columns { columns: Vec<ColumnDef>, constraints: Vec<TableConstraint>, without_rowid: bool, strict: bool },
    Select(Box<Select>),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CreateTable {
    pub temporary: bool,
    pub if_not_exists: bool,
    pub schema: Option<String>,
    pub name: String,
    pub body: TableBody,
    /// The place in the text where the name starts.
    pub text_from: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CreateIndex {
    pub unique: bool,
    pub if_not_exists: bool,
    pub schema: Option<String>,
    pub name: String,
    pub table: String,
    pub terms: Vec<OrderTerm>,
    pub filter: Option<Expr>,
    pub text_from: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CreateView {
    pub temporary: bool,
    pub if_not_exists: bool,
    pub schema: Option<String>,
    pub name: String,
    pub columns: Vec<String>,
    pub select: Select,
    pub text_from: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TriggerTime {
    Before,
    After,
    Instead,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum TriggerEvent {
    Insert,
    Delete,
    /// The columns of `UPDATE OF`. None are all.
    Update(Vec<String>),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CreateTrigger {
    pub temporary: bool,
    pub if_not_exists: bool,
    pub schema: Option<String>,
    pub name: String,
    pub time: TriggerTime,
    pub event: TriggerEvent,
    pub table_schema: Option<String>,
    pub table: String,
    pub when: Option<Expr>,
    pub body: Vec<Statement>,
    pub text_from: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CreateVirtual {
    pub if_not_exists: bool,
    pub schema: Option<String>,
    pub name: String,
    pub module: String,
    pub args: Vec<String>,
    pub text_from: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ObjectKind {
    Table,
    Index,
    View,
    Trigger,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum AlterAction {
    RenameTable(String),
    RenameColumn(String, String),
    /// The definition and its text.
    AddColumn(Box<ColumnDef>, String),
    DropColumn(String),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Begin {
    #[default]
    Deferred,
    Immediate,
    Exclusive,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Statement {
    Select(Box<Select>),
    Insert(Box<Insert>),
    Update(Box<Update>),
    Delete(Box<Delete>),
    CreateTable(Box<CreateTable>),
    CreateIndex(Box<CreateIndex>),
    CreateView(Box<CreateView>),
    CreateTrigger(Box<CreateTrigger>),
    CreateVirtual(Box<CreateVirtual>),
    Drop {
        kind: ObjectKind,
        if_exists: bool,
        schema: Option<String>,
        name: String,
    },
    Alter {
        schema: Option<String>,
        table: String,
        action: AlterAction,
    },
    Begin(Begin),
    Commit,
    Rollback(Option<String>),
    Savepoint(String),
    Release(String),
    /// The value is the text of a name, a number or a string.
    Pragma {
        schema: Option<String>,
        name: String,
        value: Option<String>,
    },
    Attach {
        file: Expr,
        name: Expr,
    },
    Detach(Expr),
    Vacuum {
        schema: Option<String>,
        into: Option<Expr>,
    },
    Reindex {
        schema: Option<String>,
        name: Option<String>,
    },
    Analyze {
        schema: Option<String>,
        name: Option<String>,
    },
    Explain {
        query_plan: bool,
        statement: Box<Statement>,
    },
}
