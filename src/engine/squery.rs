// English comments: SQL-lite analyzer over parsed log records (no new deps).
// Subset dialect (documented honestly in UI + README, NOT full SQL):
//   SELECT <item>[, <item>...] [FROM x] [WHERE <expr>]
//          [GROUP BY <f>[, <f>...]] [HAVING <expr>]
//          [ORDER BY <key> [ASC|DESC][, ...]] [LIMIT <n>]
//   item: * | field [AS alias]
//         | COUNT(*) | COUNT(f) | COUNT(DISTINCT f) | SUM(f) | AVG(f)
//         | MIN(f) | MAX(f)                                  [AS alias]
// WHERE / HAVING expr: AND / OR / NOT, parentheses and
//   f = v, f != v (case-insensitive), f ~ v / f !~ v (contains),
//   f > < >= <= v (numeric, else timestamp, else text),
//   f [NOT] LIKE 'a%b_', f [NOT] IN (v, ...), f [NOT] REGEXP 're',
//   f IS [NOT] EMPTY, f BETWEEN a AND b.
// Virtual fields: line, file, ts, date, hour, minute, level, msg, len.
// Without SELECT the whole input is a WHERE expression (SELECT * implied).
// `-- comment` runs to end of line; a trailing `;` is ignored.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

#[derive(Clone, Debug, PartialEq)]
pub enum CmpOp {
    Eq,
    Ne,
    Contains,
    NotContains,
    Gt,
    Lt,
    Ge,
    Le,
}

/// Compiled regex compared by pattern text (keeps `Expr: PartialEq`).
#[derive(Clone, Debug)]
pub struct Re(pub regex::Regex);

impl PartialEq for Re {
    fn eq(&self, o: &Self) -> bool {
        self.0.as_str() == o.0.as_str()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    True,
    Cmp { field: String, op: CmpOp, value: String },
    /// LIKE (compiled to an anchored regex) and REGEXP.
    Match { field: String, re: Re, neg: bool },
    In { field: String, values: Vec<String>, neg: bool },
    Empty { field: String, neg: bool },
    Not(Box<Expr>),
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AggFn {
    Count,
    CountDistinct,
    Sum,
    Avg,
    Min,
    Max,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SelItem {
    Field { name: String, alias: Option<String> },
    Agg { func: AggFn, field: Option<String>, alias: Option<String> },
}

impl SelItem {
    /// Output column label (alias wins; `COUNT(*)` stays `count` for
    /// backward compatibility with older queries/ORDER BY count).
    pub fn label(&self) -> String {
        match self {
            SelItem::Field { name, alias } => alias.clone().unwrap_or_else(|| name.to_ascii_lowercase()),
            SelItem::Agg { func, field, alias } => {
                if let Some(a) = alias {
                    return a.clone();
                }
                let f = field.clone().unwrap_or_default().to_ascii_lowercase();
                match func {
                    AggFn::Count if field.is_none() => "count".to_string(),
                    AggFn::Count => format!("count({})", f),
                    AggFn::CountDistinct => format!("count_distinct({})", f),
                    AggFn::Sum => format!("sum({})", f),
                    AggFn::Avg => format!("avg({})", f),
                    AggFn::Min => format!("min({})", f),
                    AggFn::Max => format!("max({})", f),
                }
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Select {
    All,
    Items(Vec<SelItem>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Query {
    pub select: Select,
    pub where_expr: Expr,
    pub group_by: Vec<String>,
    pub having: Expr,
    /// (output column label / field, descending)
    pub order_by: Vec<(String, bool)>,
    pub limit: usize,
}

impl Default for Query {
    fn default() -> Self {
        Self {
            select: Select::All,
            where_expr: Expr::True,
            group_by: Vec::new(),
            having: Expr::True,
            order_by: Vec::new(),
            limit: 1000,
        }
    }
}

impl Query {
    fn aggs(&self) -> Vec<(AggFn, Option<String>)> {
        match &self.select {
            Select::Items(items) => items
                .iter()
                .filter_map(|i| match i {
                    SelItem::Agg { func, field, .. } => Some((*func, field.clone())),
                    _ => None,
                })
                .collect(),
            Select::All => Vec::new(),
        }
    }

    pub fn is_grouped(&self) -> bool {
        !self.group_by.is_empty() || !self.aggs().is_empty()
    }

    /// Group keys: explicit GROUP BY, plus plain fields selected next to
    /// aggregates (friendly auto-grouping instead of an error).
    fn group_keys(&self) -> Vec<String> {
        let mut keys: Vec<String> = self.group_by.iter().map(|k| k.to_ascii_lowercase()).collect();
        if !self.aggs().is_empty() {
            if let Select::Items(items) = &self.select {
                for i in items {
                    if let SelItem::Field { name, .. } = i {
                        let n = name.to_ascii_lowercase();
                        if !keys.contains(&n) {
                            keys.push(n);
                        }
                    }
                }
            }
        }
        keys
    }
}

/// SQL keywords for the editor highlighter (UI) and the parser.
pub const KEYWORDS: &[&str] = &[
    "SELECT", "FROM", "WHERE", "GROUP", "BY", "HAVING", "ORDER", "LIMIT", "AND", "OR", "NOT", "ASC",
    "DESC", "AS", "LIKE", "IN", "REGEXP", "IS", "EMPTY", "BETWEEN", "DISTINCT",
];
pub const FUNCTIONS: &[&str] = &["COUNT", "SUM", "AVG", "MIN", "MAX"];
/// Built-in / virtual fields (editor chips, docs).
pub const BUILTIN_FIELDS: &[&str] = &["line", "file", "ts", "date", "hour", "minute", "level", "msg", "len"];

// ---------- lexer ----------

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Ident(String),
    Str(String),
    Num(String),
    Op(String),
    LParen,
    RParen,
    Comma,
    Star,
    End,
}

/// UTF-8 safe lexer (iterates chars, never bytes: `'café'` stays intact).
fn lex(s: &str) -> Result<Vec<Tok>, String> {
    let cs: Vec<char> = s.chars().collect();
    let mut toks = Vec::new();
    let mut i = 0usize;
    while i < cs.len() {
        let c = cs[i];
        if c.is_whitespace() || c == ';' {
            i += 1;
            continue;
        }
        if c == '-' && cs.get(i + 1) == Some(&'-') {
            while i < cs.len() && cs[i] != '\n' {
                i += 1;
            }
            continue;
        }
        match c {
            '(' => {
                toks.push(Tok::LParen);
                i += 1;
            }
            ')' => {
                toks.push(Tok::RParen);
                i += 1;
            }
            ',' => {
                toks.push(Tok::Comma);
                i += 1;
            }
            '*' => {
                toks.push(Tok::Star);
                i += 1;
            }
            '\'' | '"' => {
                let q = c;
                let mut j = i + 1;
                let mut lit = String::new();
                let mut closed = false;
                while j < cs.len() {
                    let d = cs[j];
                    if d == q {
                        if cs.get(j + 1) == Some(&q) {
                            lit.push(q);
                            j += 2;
                            continue;
                        }
                        closed = true;
                        j += 1;
                        break;
                    }
                    lit.push(d);
                    j += 1;
                }
                if !closed {
                    return Err(String::from("String tidak ditutup (tambah kutip akhir)."));
                }
                toks.push(Tok::Str(lit));
                i = j;
            }
            '!' | '=' | '<' | '>' | '~' => {
                let rest: String = cs[i..cs.len().min(i + 2)].iter().collect();
                let mut hit = None;
                for op in ["!~", "!=", "<>", ">=", "<=", "=", ">", "<", "~"] {
                    if rest.starts_with(op) {
                        hit = Some(op);
                        break;
                    }
                }
                match hit {
                    Some(op) => {
                        toks.push(Tok::Op(op.to_string()));
                        i += op.chars().count();
                    }
                    None => {
                        let tail: String = cs[i..].iter().take(20).collect();
                        return Err(format!("Operator tak dikenal di: {}", tail));
                    }
                }
            }
            _ => {
                let mut j = i;
                while j < cs.len() {
                    let d = cs[j];
                    if d.is_whitespace() || "()',\"*!<>~=;".contains(d) {
                        break;
                    }
                    j += 1;
                }
                if j == i {
                    return Err(format!("Karakter tak dikenal: '{}'", c));
                }
                let word: String = cs[i..j].iter().collect();
                let numeric = !word.is_empty()
                    && word.chars().all(|c| c.is_ascii_digit() || c == '.')
                    && word.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false);
                if numeric {
                    toks.push(Tok::Num(word));
                } else {
                    toks.push(Tok::Ident(word));
                }
                i = j;
            }
        }
    }
    toks.push(Tok::End);
    Ok(toks)
}

// ---------- parser ----------

struct P {
    toks: Vec<Tok>,
    pos: usize,
}

impl P {
    fn peek(&self) -> &Tok {
        &self.toks[self.pos]
    }
    fn peek_at(&self, k: usize) -> &Tok {
        &self.toks[(self.pos + k).min(self.toks.len() - 1)]
    }
    fn next(&mut self) -> Tok {
        let t = self.toks[self.pos].clone();
        if self.pos + 1 < self.toks.len() {
            self.pos += 1;
        }
        t
    }
    fn is_kw(&self, word: &str) -> bool {
        matches!(self.peek(), Tok::Ident(w) if w.eq_ignore_ascii_case(word))
    }
    fn kw(&mut self, word: &str) -> bool {
        if self.is_kw(word) {
            self.next();
            true
        } else {
            false
        }
    }
    fn expect_kw(&mut self, word: &str) -> Result<(), String> {
        if self.kw(word) {
            Ok(())
        } else {
            Err(format!("Perlu kata kunci {}, dapat {}", word, show(self.peek())))
        }
    }
    fn ident(&mut self) -> Result<String, String> {
        match self.next() {
            Tok::Ident(w) => Ok(w),
            Tok::Str(s) => Ok(s),
            t => Err(format!("Perlu nama kolom, dapat {}", show(&t))),
        }
    }
    fn value(&mut self) -> Result<String, String> {
        match self.next() {
            Tok::Str(s) => Ok(s),
            Tok::Ident(w) => Ok(w),
            Tok::Num(n) => Ok(n),
            t => Err(format!("Perlu nilai, dapat {}", show(&t))),
        }
    }
}

fn show(t: &Tok) -> String {
    match t {
        Tok::Ident(w) => format!("'{}'", w),
        Tok::Str(s) => format!("'{}'", s),
        Tok::Num(n) => n.clone(),
        Tok::Op(o) => o.clone(),
        Tok::LParen => "(".into(),
        Tok::RParen => ")".into(),
        Tok::Comma => ",".into(),
        Tok::Star => "*".into(),
        Tok::End => "akhir query".into(),
    }
}

fn is_reserved(w: &str) -> bool {
    let u = w.to_ascii_uppercase();
    KEYWORDS.contains(&u.as_str()) || FUNCTIONS.contains(&u.as_str())
}

fn parse_or(p: &mut P) -> Result<Expr, String> {
    let mut e = parse_and(p)?;
    while p.kw("OR") {
        let r = parse_and(p)?;
        e = Expr::Or(Box::new(e), Box::new(r));
    }
    Ok(e)
}

fn parse_and(p: &mut P) -> Result<Expr, String> {
    let mut e = parse_not(p)?;
    while p.kw("AND") {
        let r = parse_not(p)?;
        e = Expr::And(Box::new(e), Box::new(r));
    }
    Ok(e)
}

fn parse_not(p: &mut P) -> Result<Expr, String> {
    if p.kw("NOT") {
        return Ok(Expr::Not(Box::new(parse_not(p)?)));
    }
    parse_atom(p)
}

/// `LIKE` pattern -> anchored case-insensitive regex (`%` = any, `_` = one).
pub fn like_to_regex(pat: &str) -> Result<regex::Regex, String> {
    let mut r = String::from("(?is)^");
    for c in pat.chars() {
        match c {
            '%' => r.push_str(".*"),
            '_' => r.push('.'),
            _ => r.push_str(&regex::escape(&c.to_string())),
        }
    }
    r.push('$');
    regex::Regex::new(&r).map_err(|e| format!("Pola LIKE tidak valid: {}", e))
}

fn parse_atom(p: &mut P) -> Result<Expr, String> {
    if matches!(p.peek(), Tok::LParen) {
        p.next();
        let e = parse_or(p)?;
        return match p.next() {
            Tok::RParen => Ok(e),
            t => Err(format!("Perlu ), dapat {}", show(&t))),
        };
    }
    // Aggregate reference inside HAVING: COUNT(*) / SUM(x) -> its label.
    let field = if matches!(p.peek(), Tok::Ident(w) if FUNCTIONS.contains(&w.to_ascii_uppercase().as_str()))
        && matches!(p.peek_at(1), Tok::LParen)
    {
        parse_agg(p)?.label()
    } else {
        p.ident()?
    };
    let neg = p.kw("NOT");
    if p.kw("LIKE") {
        let v = p.value()?;
        return Ok(Expr::Match { field, re: Re(like_to_regex(&v)?), neg });
    }
    if p.kw("REGEXP") {
        let v = p.value()?;
        let re = regex::RegexBuilder::new(&v)
            .case_insensitive(true)
            .build()
            .map_err(|e| format!("REGEXP tidak valid: {}", e))?;
        return Ok(Expr::Match { field, re: Re(re), neg });
    }
    if p.kw("IN") {
        if !matches!(p.next(), Tok::LParen) {
            return Err(String::from("IN perlu daftar dalam kurung: IN ('a', 'b')"));
        }
        let mut values = Vec::new();
        loop {
            values.push(p.value()?);
            match p.next() {
                Tok::Comma => continue,
                Tok::RParen => break,
                t => return Err(format!("Daftar IN perlu , atau ), dapat {}", show(&t))),
            }
        }
        return Ok(Expr::In { field, values, neg });
    }
    if neg {
        return Err(String::from("NOT setelah kolom hanya untuk LIKE / IN / REGEXP"));
    }
    if p.kw("IS") {
        let neg = p.kw("NOT");
        p.expect_kw("EMPTY")?;
        return Ok(Expr::Empty { field, neg });
    }
    if p.kw("BETWEEN") {
        let a = p.value()?;
        p.expect_kw("AND")?;
        let b = p.value()?;
        return Ok(Expr::And(
            Box::new(Expr::Cmp { field: field.clone(), op: CmpOp::Ge, value: a }),
            Box::new(Expr::Cmp { field, op: CmpOp::Le, value: b }),
        ));
    }
    let op = match p.next() {
        Tok::Op(o) => match o.as_str() {
            "=" => CmpOp::Eq,
            "!=" | "<>" => CmpOp::Ne,
            "~" => CmpOp::Contains,
            "!~" => CmpOp::NotContains,
            ">" => CmpOp::Gt,
            "<" => CmpOp::Lt,
            ">=" => CmpOp::Ge,
            "<=" => CmpOp::Le,
            _ => return Err(format!("Operator tak dikenal: {}", o)),
        },
        t => {
            return Err(format!(
                "Perlu operator (=, !=, ~, !~, >, <, >=, <=, LIKE, IN, REGEXP, IS, BETWEEN), dapat {}",
                show(&t)
            ))
        }
    };
    let value = p.value()?;
    Ok(Expr::Cmp { field, op, value })
}

fn parse_agg(p: &mut P) -> Result<SelItem, String> {
    let name = match p.next() {
        Tok::Ident(w) => w.to_ascii_uppercase(),
        t => return Err(format!("Perlu fungsi, dapat {}", show(&t))),
    };
    if !matches!(p.next(), Tok::LParen) {
        return Err(format!("{} perlu (", name));
    }
    let distinct = p.kw("DISTINCT");
    let field = if matches!(p.peek(), Tok::Star) {
        p.next();
        None
    } else {
        Some(p.ident()?)
    };
    if !matches!(p.next(), Tok::RParen) {
        return Err(format!("{}(...) perlu )", name));
    }
    let func = match (name.as_str(), distinct) {
        ("COUNT", true) => AggFn::CountDistinct,
        ("COUNT", false) => AggFn::Count,
        ("SUM", _) => AggFn::Sum,
        ("AVG", _) => AggFn::Avg,
        ("MIN", _) => AggFn::Min,
        ("MAX", _) => AggFn::Max,
        _ => return Err(format!("Fungsi tak dikenal: {}", name)),
    };
    if field.is_none() && func != AggFn::Count {
        return Err(format!("{}(*) tidak didukung — sebutkan kolom, mis. {}(durasi)", name, name));
    }
    Ok(SelItem::Agg { func, field, alias: None })
}

/// Parse full query. Without leading SELECT, the whole string is a WHERE expr
/// with `SELECT *` implied (shorthand for quick filtering).
/// All errors share the `Query tidak valid: {detail}` shape so `tr_status`
/// translates them via the existing template pair.
pub fn parse_query(s: &str) -> Result<Query, String> {
    parse_query_inner(s).map_err(|e| format!("Query tidak valid: {}", e))
}

fn parse_query_inner(s: &str) -> Result<Query, String> {
    let toks = lex(s.trim())?;
    if matches!(toks.first(), Some(Tok::End) | None) {
        return Err(String::from("Query kosong."));
    }
    let mut p = P { toks, pos: 0 };
    if !p.is_kw("SELECT") {
        let e = parse_or(&mut p)?;
        if !matches!(p.peek(), Tok::End) {
            return Err(format!("Token berlebih: {}", show(p.peek())));
        }
        return Ok(Query { where_expr: e, ..Query::default() });
    }
    p.expect_kw("SELECT")?;
    let select = if matches!(p.peek(), Tok::Star) {
        p.next();
        Select::All
    } else {
        let mut items = Vec::new();
        loop {
            let mut item = if matches!(p.peek(), Tok::Ident(w) if FUNCTIONS.contains(&w.to_ascii_uppercase().as_str()))
                && matches!(p.peek_at(1), Tok::LParen)
            {
                parse_agg(&mut p)?
            } else {
                let c = p.ident()?;
                if is_reserved(&c) {
                    return Err(format!("'{}' kata kunci, bukan kolom.", c));
                }
                SelItem::Field { name: c, alias: None }
            };
            if p.kw("AS") {
                let a = p.ident()?;
                match &mut item {
                    SelItem::Field { alias, .. } | SelItem::Agg { alias, .. } => *alias = Some(a.to_ascii_lowercase()),
                }
            }
            items.push(item);
            if matches!(p.peek(), Tok::Comma) {
                p.next();
                continue;
            }
            break;
        }
        if items.is_empty() {
            return Err(String::from("SELECT perlu kolom / * / COUNT(*)."));
        }
        Select::Items(items)
    };
    if p.kw("FROM") {
        let _ = p.ident()?;
    }
    let mut q = Query { select, ..Query::default() };
    if p.kw("WHERE") {
        q.where_expr = parse_or(&mut p)?;
    }
    if p.kw("GROUP") {
        p.expect_kw("BY")?;
        loop {
            q.group_by.push(p.ident()?);
            if matches!(p.peek(), Tok::Comma) {
                p.next();
                continue;
            }
            break;
        }
    }
    if p.kw("HAVING") {
        q.having = parse_or(&mut p)?;
    }
    if p.kw("ORDER") {
        p.expect_kw("BY")?;
        loop {
            let key = if matches!(p.peek(), Tok::Ident(w) if FUNCTIONS.contains(&w.to_ascii_uppercase().as_str()))
                && matches!(p.peek_at(1), Tok::LParen)
            {
                parse_agg(&mut p)?.label()
            } else {
                match p.next() {
                    Tok::Ident(w) | Tok::Str(w) => w,
                    Tok::Num(n) => n,
                    t => return Err(format!("ORDER BY perlu kolom, dapat {}", show(&t))),
                }
            };
            let desc = if p.kw("DESC") {
                true
            } else {
                let _ = p.kw("ASC");
                false
            };
            q.order_by.push((key, desc));
            if matches!(p.peek(), Tok::Comma) {
                p.next();
                continue;
            }
            break;
        }
    }
    if p.kw("LIMIT") {
        match p.next() {
            Tok::Num(n) => q.limit = n.parse().unwrap_or(1000).clamp(1, 1_000_000),
            t => return Err(format!("LIMIT perlu angka, dapat {}", show(&t))),
        }
    }
    if !matches!(p.peek(), Tok::End) {
        return Err(format!("Token berlebih: {}", show(p.peek())));
    }
    Ok(q)
}

// ---------- eval ----------

/// One input row for the engine: canonical field map + builtins.
#[derive(Clone, Debug, Default)]
pub struct Row {
    pub fields: HashMap<String, String>,
    pub line: u64,
    pub file: String,
    pub ts: Option<i64>,
    pub ts_raw: String,
}

impl Row {
    pub fn get(&self, name: &str) -> Option<&str> {
        let l = name.to_ascii_lowercase();
        match l.as_str() {
            "line" => None, // handled numerically by caller via format
            "file" => Some(self.file.as_str()),
            "ts" | "timestamp" | "time" => {
                if self.ts_raw.is_empty() {
                    self.fields.get(&l).map(|s| s.as_str())
                } else {
                    Some(self.ts_raw.as_str())
                }
            }
            // Time buckets for GROUP BY (prefixes of the normalized stamp).
            "date" | "hour" | "minute" if !self.ts_raw.is_empty() && self.ts_raw.is_ascii() => {
                let n = match l.as_str() {
                    "date" => 10,
                    "hour" => 13,
                    _ => 16,
                };
                if self.fields.contains_key(&l) {
                    return self.fields.get(&l).map(|s| s.as_str());
                }
                self.ts_raw.get(..n.min(self.ts_raw.len()))
            }
            _ => self.fields.get(&l).map(|s| s.as_str()),
        }
    }

    fn cell(&self, col: &str) -> String {
        if col.eq_ignore_ascii_case("line") {
            return self.line.to_string();
        }
        if col.eq_ignore_ascii_case("len") && !self.fields.contains_key("len") {
            return self.fields.get("msg").map(|m| m.chars().count()).unwrap_or(0).to_string();
        }
        self.get(col).unwrap_or("").to_string()
    }
}

/// Typed compare: numeric, else timestamp, else case-insensitive text.
fn cmp_values(a: &str, b: &str) -> std::cmp::Ordering {
    if let (Ok(x), Ok(y)) = (a.trim().parse::<f64>(), b.trim().parse::<f64>()) {
        return x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal);
    }
    if let (Some(x), Some(y)) = (
        crate::engine::Doc::parse_timestamp_prefix(a.trim()),
        crate::engine::Doc::parse_timestamp_prefix(b.trim()),
    ) {
        if x != y {
            return x.cmp(&y);
        }
    }
    a.to_lowercase().cmp(&b.to_lowercase())
}

fn cmp_text(a: &str, b: &str, op: &CmpOp) -> bool {
    use std::cmp::Ordering as O;
    match op {
        CmpOp::Eq => a.eq_ignore_ascii_case(b) || (!a.is_ascii() && a.to_lowercase() == b.to_lowercase()),
        CmpOp::Ne => !(a.eq_ignore_ascii_case(b) || (!a.is_ascii() && a.to_lowercase() == b.to_lowercase())),
        CmpOp::Contains => contains_ci(a, b),
        CmpOp::NotContains => !contains_ci(a, b),
        CmpOp::Gt => cmp_values(a, b) == O::Greater,
        CmpOp::Lt => cmp_values(a, b) == O::Less,
        CmpOp::Ge => cmp_values(a, b) != O::Less,
        CmpOp::Le => cmp_values(a, b) != O::Greater,
    }
}

fn contains_ci(hay: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    if hay.is_ascii() && needle.is_ascii() {
        let n = needle.as_bytes();
        return hay
            .as_bytes()
            .windows(n.len())
            .any(|w| w.eq_ignore_ascii_case(n));
    }
    hay.to_lowercase().contains(&needle.to_lowercase())
}

pub fn eval_expr(e: &Expr, row: &Row) -> bool {
    match e {
        Expr::True => true,
        Expr::Not(x) => !eval_expr(x, row),
        Expr::And(a, b) => eval_expr(a, row) && eval_expr(b, row),
        Expr::Or(a, b) => eval_expr(a, row) || eval_expr(b, row),
        Expr::Match { field, re, neg } => re.0.is_match(&row.cell(field)) != *neg,
        Expr::In { field, values, neg } => {
            let v = row.cell(field);
            values.iter().any(|x| cmp_text(&v, x, &CmpOp::Eq)) != *neg
        }
        Expr::Empty { field, neg } => row.cell(field).trim().is_empty() != *neg,
        Expr::Cmp { field, op, value } => {
            if field.eq_ignore_ascii_case("line") {
                if let Ok(n) = value.trim().parse::<f64>() {
                    let ln = row.line as f64;
                    return match op {
                        CmpOp::Eq => ln == n,
                        CmpOp::Ne => ln != n,
                        CmpOp::Gt => ln > n,
                        CmpOp::Lt => ln < n,
                        CmpOp::Ge => ln >= n,
                        CmpOp::Le => ln <= n,
                        CmpOp::Contains | CmpOp::NotContains => cmp_text(&row.line.to_string(), value, op),
                    };
                }
            }
            cmp_text(&row.cell(field), value, op)
        }
    }
}

/// Result table for UI + CSV.
#[derive(Clone, Debug, Default)]
pub struct QueryResult {
    pub cols: Vec<String>,
    pub rows: Vec<Vec<String>>,
    pub scanned: u64,
    pub matched: u64,
    pub truncated_scan: bool,
    pub truncated_rows: bool,
    pub is_grouped: bool,
    /// Distinct groups exceeded [`MAX_GROUPS`] (later new keys dropped).
    pub truncated_groups: bool,
    /// Total distinct groups seen (before LIMIT).
    pub groups: u64,
    /// Bytes of input scanned (throughput display).
    pub bytes: u64,
    pub elapsed_ms: u64,
}

impl QueryResult {
    /// Index of the `line` column (click-to-jump in the UI).
    pub fn line_col(&self) -> Option<usize> {
        self.cols.iter().position(|c| c == "line")
    }
}

/// Memory guard for GROUP BY cardinality (documented in the UI).
pub const MAX_GROUPS: usize = 200_000;
/// Detail rows kept for an ORDER BY over raw rows (sorted, then LIMIT).
pub const DETAIL_SORT_CAP: usize = 200_000;

#[derive(Clone, Debug, Default)]
struct AggState {
    count: u64,
    sum: f64,
    num_n: u64,
    min: Option<String>,
    max: Option<String>,
    distinct: Option<HashSet<String>>,
}

impl AggState {
    fn feed(&mut self, func: AggFn, v: Option<&str>) {
        match func {
            AggFn::Count => {
                if v.map(|s| !s.is_empty()).unwrap_or(true) {
                    self.count += 1;
                }
            }
            AggFn::CountDistinct => {
                if let Some(s) = v.filter(|s| !s.is_empty()) {
                    let set = self.distinct.get_or_insert_with(HashSet::new);
                    if set.len() < 100_000 {
                        set.insert(s.to_string());
                    }
                }
            }
            AggFn::Sum | AggFn::Avg => {
                if let Some(x) = v.and_then(parse_num) {
                    self.sum += x;
                    self.num_n += 1;
                }
            }
            AggFn::Min | AggFn::Max => {
                if let Some(s) = v.filter(|s| !s.is_empty()) {
                    let slot = if func == AggFn::Min { &mut self.min } else { &mut self.max };
                    let replace = match slot.as_deref() {
                        None => true,
                        Some(cur) => {
                            let o = cmp_values(s, cur);
                            if func == AggFn::Min {
                                o == std::cmp::Ordering::Less
                            } else {
                                o == std::cmp::Ordering::Greater
                            }
                        }
                    };
                    if replace {
                        *slot = Some(s.to_string());
                    }
                }
            }
        }
    }

    fn merge(&mut self, func: AggFn, o: AggState) {
        self.count += o.count;
        self.sum += o.sum;
        self.num_n += o.num_n;
        if let Some(set) = o.distinct {
            let mine = self.distinct.get_or_insert_with(HashSet::new);
            for s in set {
                if mine.len() >= 100_000 {
                    break;
                }
                mine.insert(s);
            }
        }
        if let Some(m) = o.min {
            self.feed(AggFn::Min, Some(&m));
        }
        if let Some(m) = o.max {
            self.feed(AggFn::Max, Some(&m));
        }
        let _ = func;
    }

    fn value(&self, func: AggFn) -> String {
        match func {
            AggFn::Count => self.count.to_string(),
            AggFn::CountDistinct => self.distinct.as_ref().map(|s| s.len()).unwrap_or(0).to_string(),
            AggFn::Sum => fmt_num(self.sum),
            AggFn::Avg => {
                if self.num_n == 0 {
                    String::new()
                } else {
                    fmt_num(self.sum / self.num_n as f64)
                }
            }
            AggFn::Min => self.min.clone().unwrap_or_default(),
            AggFn::Max => self.max.clone().unwrap_or_default(),
        }
    }
}

/// Number inside a field value ("120ms", "1.5s", "42") -> leading float.
fn parse_num(s: &str) -> Option<f64> {
    let t = s.trim();
    if let Ok(x) = t.parse::<f64>() {
        return Some(x);
    }
    let end = t
        .char_indices()
        .take_while(|(i, c)| c.is_ascii_digit() || *c == '.' || (*i == 0 && (*c == '-' || *c == '+')))
        .map(|(i, c)| i + c.len_utf8())
        .last()?;
    t[..end].parse::<f64>().ok()
}

fn fmt_num(x: f64) -> String {
    if x.fract() == 0.0 && x.abs() < 1e15 {
        format!("{}", x as i64)
    } else {
        let s = format!("{:.3}", x);
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

/// Streaming accumulator shared by the sequential and parallel runners.
/// Mergeable in file order (detail rows keep the first matches).
struct Acc<'q> {
    q: &'q Query,
    keys: Vec<String>,
    aggs: Vec<(AggFn, Option<String>)>,
    grouped: bool,
    detail_cap: usize,
    scanned: u64,
    matched: u64,
    bytes: u64,
    groups: HashMap<Vec<String>, Vec<AggState>>,
    groups_truncated: bool,
    detail: Vec<Row>,
}

impl<'q> Acc<'q> {
    fn new(q: &'q Query) -> Self {
        let grouped = q.is_grouped();
        let mut aggs = q.aggs();
        if grouped && aggs.is_empty() {
            aggs.push((AggFn::Count, None)); // GROUP BY without aggregates = counts
        }
        Self {
            q,
            keys: q.group_keys(),
            aggs,
            grouped,
            detail_cap: if q.order_by.is_empty() { q.limit } else { DETAIL_SORT_CAP.max(q.limit) },
            scanned: 0,
            matched: 0,
            bytes: 0,
            groups: HashMap::new(),
            groups_truncated: false,
            detail: Vec::new(),
        }
    }

    fn feed(&mut self, row: Row) {
        self.scanned += 1;
        if !eval_expr(&self.q.where_expr, &row) {
            return;
        }
        self.matched += 1;
        if self.grouped {
            let key: Vec<String> = self.keys.iter().map(|k| row.cell(k)).collect();
            let n_aggs = self.aggs.len();
            let states = match self.groups.get_mut(&key) {
                Some(s) => s,
                None => {
                    if self.groups.len() >= MAX_GROUPS {
                        self.groups_truncated = true;
                        return;
                    }
                    self.groups.entry(key).or_insert_with(|| vec![AggState::default(); n_aggs])
                }
            };
            for (i, (func, field)) in self.aggs.iter().enumerate() {
                let v = field.as_ref().map(|f| row.cell(f));
                states[i].feed(*func, v.as_deref());
            }
        } else if self.detail.len() < self.detail_cap {
            self.detail.push(row);
        }
    }

    /// Merge `o` (a LATER part of the file) into self.
    fn merge(&mut self, o: Acc<'q>) {
        self.scanned += o.scanned;
        self.matched += o.matched;
        self.bytes += o.bytes;
        self.groups_truncated |= o.groups_truncated;
        for (k, states) in o.groups {
            match self.groups.get_mut(&k) {
                Some(mine) => {
                    for (i, s) in states.into_iter().enumerate() {
                        mine[i].merge(self.aggs[i].0, s);
                    }
                }
                None => {
                    if self.groups.len() >= MAX_GROUPS {
                        self.groups_truncated = true;
                    } else {
                        self.groups.insert(k, states);
                    }
                }
            }
        }
        let room = self.detail_cap.saturating_sub(self.detail.len());
        self.detail.extend(o.detail.into_iter().take(room));
    }

    fn finish(self, extra_cols: &[String], truncated_scan: bool) -> QueryResult {
        let q = self.q;
        let mut res = QueryResult {
            scanned: self.scanned,
            matched: self.matched,
            bytes: self.bytes,
            truncated_scan,
            truncated_groups: self.groups_truncated,
            is_grouped: self.grouped,
            ..QueryResult::default()
        };
        if self.grouped {
            // Output columns: SELECT order when aggregates were named, else
            // keys + count (classic "GROUP BY level" shape).
            enum Src {
                Key(usize),
                Agg(usize),
            }
            let mut cols: Vec<String> = Vec::new();
            let mut srcs: Vec<Src> = Vec::new();
            let named_aggs = !q.aggs().is_empty();
            if named_aggs {
                if let Select::Items(items) = &q.select {
                    let mut agg_i = 0usize;
                    for it in items {
                        match it {
                            SelItem::Field { name, .. } => {
                                let k = self.keys.iter().position(|x| x.eq_ignore_ascii_case(name)).unwrap_or(0);
                                srcs.push(Src::Key(k));
                            }
                            SelItem::Agg { .. } => {
                                srcs.push(Src::Agg(agg_i));
                                agg_i += 1;
                            }
                        }
                        cols.push(it.label());
                    }
                    // GROUP BY keys not selected still show first.
                    for (ki, k) in self.keys.iter().enumerate().rev() {
                        if !srcs.iter().any(|s| matches!(s, Src::Key(x) if *x == ki)) {
                            srcs.insert(0, Src::Key(ki));
                            cols.insert(0, k.clone());
                        }
                    }
                }
            } else {
                for (ki, k) in self.keys.iter().enumerate() {
                    srcs.push(Src::Key(ki));
                    cols.push(k.clone());
                }
                srcs.push(Src::Agg(0));
                cols.push("count".to_string());
            }
            res.groups = self.groups.len() as u64;
            let mut rows: Vec<Vec<String>> = self
                .groups
                .into_iter()
                .map(|(k, states)| {
                    srcs.iter()
                        .map(|s| match s {
                            Src::Key(i) => k.get(*i).cloned().unwrap_or_default(),
                            Src::Agg(i) => states[*i].value(self.aggs[*i].0),
                        })
                        .collect()
                })
                .collect();
            if q.having != Expr::True {
                let lc: Vec<String> = cols.iter().map(|c| c.to_ascii_lowercase()).collect();
                rows.retain(|r| {
                    let mut fields = HashMap::new();
                    for (c, v) in lc.iter().zip(r.iter()) {
                        fields.insert(c.clone(), v.clone());
                    }
                    eval_expr(&q.having, &Row { fields, ..Row::default() })
                });
            }
            let order: Vec<(String, bool)> = if q.order_by.is_empty() {
                // Default: first aggregate, descending (top-N feel).
                let first_agg = srcs.iter().position(|s| matches!(s, Src::Agg(_))).unwrap_or(0);
                vec![(cols[first_agg].clone(), true)]
            } else {
                q.order_by.clone()
            };
            sort_rows(&mut rows, &cols, &order);
            res.truncated_rows = rows.len() > q.limit;
            rows.truncate(q.limit);
            res.cols = cols;
            res.rows = rows;
            return res;
        }
        let cols: Vec<String> = match &q.select {
            Select::All => {
                let mut c: Vec<String> = ["line", "file", "ts", "level", "msg"].iter().map(|s| s.to_string()).collect();
                for x in extra_cols {
                    if !c.iter().any(|e| e.eq_ignore_ascii_case(x)) {
                        c.push(x.to_ascii_lowercase());
                    }
                }
                c
            }
            Select::Items(items) => {
                let mut c = vec!["line".to_string(), "file".to_string()];
                for it in items {
                    let l = it.label();
                    if !c.contains(&l) {
                        c.push(l);
                    }
                }
                c
            }
        };
        let fields: Vec<String> = match &q.select {
            Select::Items(items) => {
                let mut f = vec!["line".to_string(), "file".to_string()];
                for it in items {
                    if let SelItem::Field { name, alias } = it {
                        let l = alias.clone().unwrap_or_else(|| name.to_ascii_lowercase());
                        if l != "line" && l != "file" {
                            f.push(name.clone());
                        }
                    }
                }
                f
            }
            Select::All => cols.clone(),
        };
        let mut rows: Vec<Vec<String>> = self.detail.iter().map(|r| fields.iter().map(|c| r.cell(c)).collect()).collect();
        if !q.order_by.is_empty() {
            sort_rows(&mut rows, &cols, &q.order_by);
        }
        res.truncated_rows = (self.matched as usize) > q.limit.min(rows.len()) || rows.len() > q.limit;
        rows.truncate(q.limit);
        res.cols = cols;
        res.rows = rows;
        res
    }
}

/// Multi-key typed sort over output rows; unknown keys are ignored.
pub fn sort_rows(rows: &mut [Vec<String>], cols: &[String], order: &[(String, bool)]) {
    let keys: Vec<(usize, bool)> = order
        .iter()
        .filter_map(|(k, d)| {
            let kl = k.to_ascii_lowercase();
            cols.iter()
                .position(|c| c.eq_ignore_ascii_case(&kl))
                .or_else(|| if kl == "count" { cols.iter().position(|c| c.starts_with("count")) } else { None })
                .or_else(|| kl.parse::<usize>().ok().filter(|n| *n >= 1 && *n <= cols.len()).map(|n| n - 1))
                .map(|i| (i, *d))
        })
        .collect();
    if keys.is_empty() {
        return;
    }
    rows.sort_by(|a, b| {
        for &(i, desc) in &keys {
            let o = cmp_values(a.get(i).map(|s| s.as_str()).unwrap_or(""), b.get(i).map(|s| s.as_str()).unwrap_or(""));
            if o != std::cmp::Ordering::Equal {
                return if desc { o.reverse() } else { o };
            }
        }
        std::cmp::Ordering::Equal
    });
}

/// Execute query over in-memory rows (bounded by caller).
pub fn execute(rows: &[Row], q: &Query) -> QueryResult {
    let mut acc = Acc::new(q);
    for r in rows {
        acc.feed(r.clone());
    }
    acc.finish(&[], false)
}

/// Build a Row from a parsed record.
pub fn row_from_record(rec: &crate::engine::parser::ParsedRecord, line: u64, file: &str) -> Row {
    let mut fields = HashMap::new();
    for (k, v) in &rec.fields {
        fields.entry(k.to_ascii_lowercase()).or_insert_with(|| v.clone());
    }
    if let Some(l) = &rec.level {
        fields.entry("level".to_string()).or_insert_with(|| l.clone());
    }
    if let Some(m) = &rec.msg {
        fields.entry("msg".to_string()).or_insert_with(|| m.clone());
    }
    Row {
        fields,
        line,
        file: file.to_string(),
        ts: rec.ts,
        ts_raw: rec.ts_raw.clone().unwrap_or_default(),
    }
}

/// Decoded line -> Row (custom parser wins; unparsed lines become {msg}).
fn line_to_row(text: &str, ln: u64, file: &str, custom: Option<&regex::Regex>, extra_cols: &[String]) -> Option<Row> {
    let rec = if let Some(re) = custom {
        crate::engine::parser::parse_with(re, text)?
    } else {
        match crate::engine::parser::auto_parse(text) {
            Some(r) => r,
            None => crate::engine::parser::ParsedRecord {
                fields: vec![("msg".to_string(), text.to_string())],
                msg: Some(text.to_string()),
                ..Default::default()
            },
        }
    };
    let mut row = row_from_record(&rec, ln, file);
    for c in extra_cols {
        row.fields.entry(c.to_ascii_lowercase()).or_default();
    }
    Some(row)
}

/// Max decoded bytes per line for SQL (long JSON lines stay parseable).
pub const SQL_LINE_CAP: usize = 64 * 1024;

/// Scan a Doc through the SQL engine (bounded, sequential).
/// `scan_cap_lines`: max lines scanned (0 = min(total, 2_000_000)).
/// The GUI uses [`run_parallel`] (whole file, cancellable) instead.
pub const SQL_DEFAULT_SCAN_CAP: u64 = 2_000_000;
pub fn run_on_doc(
    doc: &mut crate::engine::Doc,
    custom: Option<&regex::Regex>,
    q: &Query,
    scan_cap_lines: u64,
    extra_cols: &[String],
) -> QueryResult {
    let total = if doc.index.complete { doc.index.total_lines } else { doc.line_count_estimate() };
    let cap = if scan_cap_lines == 0 { total.min(SQL_DEFAULT_SCAN_CAP) } else { total.min(scan_cap_lines) };
    let file = doc.file_name.clone();
    let mut acc = Acc::new(q);
    for ln in 1..=cap {
        let Some((head, _, _)) = doc.get_line_head(ln, SQL_LINE_CAP) else {
            continue;
        };
        if let Some(row) = line_to_row(&head, ln, &file, custom, extra_cols) {
            acc.feed(row);
        }
    }
    acc.scanned = cap;
    acc.finish(extra_cols, cap < total)
}

/// Options for [`run_parallel`].
pub struct RunOpts<'a> {
    pub custom: Option<&'a regex::Regex>,
    pub extra_cols: &'a [String],
    pub file: &'a str,
    pub encoding: crate::engine::decode::Encoding,
    pub bom_len: usize,
}

/// Whole-file SQL over raw bytes: rayon over line-aligned chunks (exact
/// line numbers via a parallel newline pre-count), per-chunk accumulators
/// merged in file order. `progress` receives scanned bytes; `cancel`
/// aborts with Err. RAM: groups (capped) + kept detail rows only.
pub fn run_parallel(
    data: &[u8],
    q: &Query,
    opts: &RunOpts,
    progress: &AtomicU64,
    cancel: &AtomicBool,
) -> Result<QueryResult, String> {
    use rayon::prelude::*;
    let t0 = std::time::Instant::now();
    let enc = opts.encoding;
    let wide = enc.is_wide();
    let le = enc == crate::engine::decode::Encoding::Utf16Le;
    let start = opts.bom_len.min(data.len());
    // Line-aligned chunk bounds (wide: newline unit boundaries).
    const CHUNK: usize = 4 * 1024 * 1024;
    let mut bounds = vec![start];
    let mut pos = start;
    while pos < data.len() {
        let raw = pos + CHUNK;
        if raw >= data.len() {
            break;
        }
        let next = if wide {
            let mut i = raw + ((raw - start) & 1);
            let mut found = None;
            while i + 1 < data.len() {
                let nl = if le { data[i] == 0x0A && data[i + 1] == 0 } else { data[i] == 0 && data[i + 1] == 0x0A };
                if nl {
                    found = Some(i + 2);
                    break;
                }
                i += 2;
            }
            found.unwrap_or(data.len())
        } else {
            memchr::memchr(b'\n', &data[raw..]).map(|r| raw + r + 1).unwrap_or(data.len())
        };
        if next >= data.len() {
            break;
        }
        bounds.push(next);
        pos = next;
    }
    bounds.push(data.len());
    let n = bounds.len() - 1;
    let count_nl = |s: &[u8]| -> u64 {
        if wide {
            let mut c = 0u64;
            let mut i = 0;
            while i + 1 < s.len() {
                let nl = if le { s[i] == 0x0A && s[i + 1] == 0 } else { s[i] == 0 && s[i + 1] == 0x0A };
                if nl {
                    c += 1;
                }
                i += 2;
            }
            c
        } else {
            memchr::memchr_iter(b'\n', s).count() as u64
        }
    };
    let nls: Vec<u64> = (0..n).into_par_iter().map(|i| count_nl(&data[bounds[i]..bounds[i + 1]])).collect();
    let mut bases = Vec::with_capacity(n);
    let mut acc_line = 1u64;
    for c in &nls {
        bases.push(acc_line);
        acc_line += c;
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(String::from("Dibatalkan."));
    }
    let parts: Vec<Acc> = (0..n)
        .into_par_iter()
        .map(|ci| {
            let mut acc = Acc::new(q);
            if cancel.load(Ordering::Relaxed) {
                return acc;
            }
            let (s, e) = (bounds[ci], bounds[ci + 1]);
            let chunk = &data[s..e];
            let mut ln = bases[ci];
            let mut ls = 0usize;
            let emit = |body: &[u8], ln: u64, acc: &mut Acc| {
                let mut b = &body[..body.len().min(SQL_LINE_CAP)];
                if !wide && b.last() == Some(&b'\r') {
                    b = &b[..b.len() - 1];
                }
                if b.is_empty() {
                    acc.scanned += 1;
                    return;
                }
                let text = crate::engine::decode::decode_bytes(b, enc);
                let text = text.trim_end_matches('\r');
                match line_to_row(text, ln, opts.file, opts.custom, opts.extra_cols) {
                    Some(row) => acc.feed(row),
                    None => acc.scanned += 1,
                }
            };
            if wide {
                let mut i = 0usize;
                while i + 1 < chunk.len() {
                    let nl = if le { chunk[i] == 0x0A && chunk[i + 1] == 0 } else { chunk[i] == 0 && chunk[i + 1] == 0x0A };
                    if nl {
                        emit(&chunk[ls..i], ln, &mut acc);
                        ln += 1;
                        ls = i + 2;
                    }
                    i += 2;
                }
            } else {
                for (k, r) in memchr::memchr_iter(b'\n', chunk).enumerate() {
                    emit(&chunk[ls..r], ln, &mut acc);
                    ln += 1;
                    ls = r + 1;
                    if k % 8192 == 0 && cancel.load(Ordering::Relaxed) {
                        return acc;
                    }
                }
            }
            if ls < chunk.len() {
                emit(&chunk[ls..], ln, &mut acc);
            }
            acc.bytes = chunk.len() as u64;
            progress.fetch_add(chunk.len() as u64, Ordering::Relaxed);
            acc
        })
        .collect();
    if cancel.load(Ordering::Relaxed) {
        return Err(String::from("Dibatalkan."));
    }
    let mut it = parts.into_iter();
    let mut total = it.next().unwrap_or_else(|| Acc::new(q));
    for p in it {
        total.merge(p);
    }
    let mut res = total.finish(opts.extra_cols, false);
    res.elapsed_ms = t0.elapsed().as_millis() as u64;
    Ok(res)
}

/// CSV with minimal quoting (quote when needed, double inner quotes).
pub fn to_csv(cols: &[String], rows: &[Vec<String>]) -> String {
    fn cell(s: &str) -> String {
        if s.contains([',', '"', '\n', '\r']) {
            format!("\"{}\"", s.replace('"', "\"\""))
        } else {
            s.to_string()
        }
    }
    let mut out = String::new();
    out.push_str(&cols.iter().map(|c| cell(c)).collect::<Vec<_>>().join(","));
    out.push('\n');
    for r in rows {
        out.push_str(&r.iter().map(|c| cell(c)).collect::<Vec<_>>().join(","));
        out.push('\n');
    }
    out
}

/// Tab-separated text (paste into Excel / Sheets).
pub fn to_tsv(cols: &[String], rows: &[Vec<String>]) -> String {
    let clean = |s: &str| s.replace(['\t', '\n', '\r'], " ");
    let mut out = cols.iter().map(|c| clean(c)).collect::<Vec<_>>().join("\t");
    out.push('\n');
    for r in rows {
        out.push_str(&r.iter().map(|c| clean(c)).collect::<Vec<_>>().join("\t"));
        out.push('\n');
    }
    out
}

pub fn export_csv(path: &std::path::Path, res: &QueryResult) -> Result<(), String> {
    std::fs::write(path, to_csv(&res.cols, &res.rows)).map_err(|e| format!("Gagal menulis CSV: {}", e))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(line: u64, level: &str, msg: &str, extra: &[(&str, &str)]) -> Row {
        let mut fields = HashMap::new();
        fields.insert("level".to_string(), level.to_string());
        fields.insert("msg".to_string(), msg.to_string());
        for (k, v) in extra {
            fields.insert(k.to_string(), v.to_string());
        }
        Row {
            fields,
            line,
            file: "a.log".to_string(),
            ts: None,
            ts_raw: "2026-09-04 10:00:01".to_string(),
        }
    }

    #[test]
    fn parse_select_where_group() {
        let q = parse_query("SELECT level, msg WHERE level = ERROR GROUP BY level ORDER BY count DESC LIMIT 10").unwrap();
        assert_eq!(q.group_by, vec!["level".to_string()]);
        assert_eq!(q.limit, 10);
        let w = parse_query("level ~ timeout AND line > 5").unwrap();
        assert!(matches!(w.select, Select::All));
    }

    #[test]
    fn where_eval() {
        let r = row(7, "ERROR", "timeout boom", &[]);
        assert!(eval_expr(&parse_query("level = error").unwrap().where_expr, &r));
        assert!(eval_expr(&parse_query("msg ~ TIMEOUT").unwrap().where_expr, &r));
        assert!(!eval_expr(&parse_query("level = WARN").unwrap().where_expr, &r));
        assert!(eval_expr(&parse_query("line >= 7 AND NOT level = WARN").unwrap().where_expr, &r));
        assert!(eval_expr(&parse_query("(level = WARN OR level = ERROR) AND line < 10").unwrap().where_expr, &r));
    }

    #[test]
    fn new_operators() {
        let r = row(7, "ERROR", "Timeout talking to db-01", &[("ms", "350ms"), ("user", "")]);
        let t = |s: &str| eval_expr(&parse_query(s).unwrap().where_expr, &r);
        assert!(t("msg LIKE 'timeout%'"));
        assert!(t("msg LIKE '%db-0_'"));
        assert!(!t("msg NOT LIKE '%db%'"));
        assert!(t("level IN ('WARN', 'error')"));
        assert!(t("level NOT IN (INFO, DEBUG)"));
        assert!(t("msg REGEXP 'db-\\d+'"));
        assert!(t("user IS EMPTY"));
        assert!(t("msg IS NOT EMPTY"));
        assert!(t("line BETWEEN 5 AND 10"));
        assert!(t("hour = '2026-09-04 10'"));
        assert!(t("date = 2026-09-04"));
    }

    #[test]
    fn unicode_literal_survives_lexer() {
        let r = row(1, "INFO", "pesanan café dibuat", &[]);
        assert!(eval_expr(&parse_query("msg ~ 'CAFÉ'").unwrap().where_expr, &r));
        assert!(eval_expr(&parse_query("msg ~ 'café' -- komentar").unwrap().where_expr, &r));
    }

    #[test]
    fn group_count() {
        let rows = vec![row(1, "ERROR", "a", &[]), row(2, "ERROR", "b", &[]), row(3, "WARN", "c", &[])];
        let q = parse_query("SELECT COUNT(*) GROUP BY level").unwrap();
        let res = execute(&rows, &q);
        assert!(res.is_grouped);
        assert_eq!(res.cols, vec!["level".to_string(), "count".to_string()]);
        assert_eq!(res.rows[0][1], "2");
    }

    #[test]
    fn aggregates_having_order() {
        let rows = vec![
            row(1, "ERROR", "a", &[("ms", "100"), ("user", "ani")]),
            row(2, "ERROR", "b", &[("ms", "300ms"), ("user", "budi")]),
            row(3, "WARN", "c", &[("ms", "50"), ("user", "ani")]),
            row(4, "ERROR", "d", &[("ms", "200"), ("user", "ani")]),
        ];
        let q = parse_query(
            "SELECT level, COUNT(*) AS n, AVG(ms), MAX(ms), COUNT(DISTINCT user) GROUP BY level HAVING n > 1 ORDER BY n DESC",
        )
        .unwrap();
        let res = execute(&rows, &q);
        assert_eq!(res.cols, vec!["level", "n", "avg(ms)", "max(ms)", "count_distinct(user)"]);
        assert_eq!(res.rows.len(), 1, "HAVING drops WARN");
        assert_eq!(res.rows[0], vec!["ERROR", "3", "200", "300ms", "2"]);
        // Aggregates without GROUP BY: single row.
        let q = parse_query("SELECT COUNT(*), SUM(ms), MIN(line)").unwrap();
        let res = execute(&rows, &q);
        assert_eq!(res.rows, vec![vec!["4".to_string(), "650".to_string(), "1".to_string()]]);
        // Detail ORDER BY is typed (numeric, not lexicographic).
        let q = parse_query("SELECT ms ORDER BY ms DESC LIMIT 2").unwrap();
        let res = execute(&rows, &q);
        assert_eq!(res.rows.iter().map(|r| r[2].clone()).collect::<Vec<_>>(), vec!["300ms", "200"]);
    }

    #[test]
    fn csv_quotes() {
        let csv = to_csv(&["a".to_string(), "b".to_string()], &[vec!["x,y".to_string(), "q\"q".to_string()]]);
        assert_eq!(csv, "a,b\n\"x,y\",\"q\"\"q\"\n");
    }

    #[test]
    fn bad_query_errors_id() {
        assert!(parse_query("").is_err());
        assert!(parse_query("SELECT WHERE").is_err());
        assert!(parse_query("level = ").is_err());
        assert!(parse_query("SELECT SUM(*)").is_err());
        assert!(parse_query("level IN ('a'").is_err());
    }

    #[test]
    fn parallel_matches_sequential() {
        let mut data = Vec::new();
        for i in 0..120_000u64 {
            let lvl = ["INFO", "WARN", "ERROR"][(i % 3) as usize];
            data.extend_from_slice(format!("2026-09-04 10:{:02}:{:02} {} req id={} ms={}\n", (i / 60) % 60, i % 60, lvl, i, i % 997).as_bytes());
        }
        let q = parse_query("SELECT level, COUNT(*), SUM(ms) GROUP BY level ORDER BY level").unwrap();
        let p = AtomicU64::new(0);
        let c = AtomicBool::new(false);
        let opts = RunOpts { custom: None, extra_cols: &[], file: "t", encoding: crate::engine::decode::Encoding::Utf8, bom_len: 0 };
        let par = run_parallel(&data, &q, &opts, &p, &c).unwrap();
        // Oracle: sequential over the same lines.
        let rows: Vec<Row> = data
            .split(|&b| b == b'\n')
            .filter(|l| !l.is_empty())
            .enumerate()
            .filter_map(|(i, l)| line_to_row(std::str::from_utf8(l).unwrap(), i as u64 + 1, "t", None, &[]))
            .collect();
        let seq = execute(&rows, &q);
        assert_eq!(par.rows, seq.rows);
        assert_eq!(par.matched, 120_000);
        assert_eq!(p.load(Ordering::Relaxed), data.len() as u64);
        // Detail rows keep exact line numbers + file order across chunks.
        let q = parse_query("SELECT msg WHERE id = 100000 OR id = 7").unwrap();
        let par = run_parallel(&data, &q, &opts, &p, &c).unwrap();
        assert_eq!(par.rows.iter().map(|r| r[0].clone()).collect::<Vec<_>>(), vec!["8", "100001"]);
        // Cancelled run errors.
        c.store(true, Ordering::Relaxed);
        assert!(run_parallel(&data, &q, &opts, &p, &c).is_err());
    }
}
