//! Molang: the expression language of Bedrock resource packs.
//!
//! Implemented: numbers and `'strings'`; `query.`/`q.`, `variable.`/`v.`,
//! `temp.`/`t.`, `context.`/`c.` names (case-insensitive); `math.*`
//! functions; arithmetic, comparison, logical, `?:`, `??` and unary
//! operators; assignment; `;`-separated statements with `return`; `{}`
//! blocks; render-controller arrays (`Array.x[i]`, positive indices wrap and
//! negative ones clamp to 0, as documented); resource references such as
//! `Geometry.default`, which evaluate to their own (lower-case) name.
//!
//! Not implemented: `loop`, `for_each`, `break`/`continue`, `->` (other
//! entities), structs. Expressions using them fail to parse and the caller
//! decides what to do (it must not guess). `this` reads [`Env::this`].
//!
//! Queries come from the caller through [`Env::query`]. As in the game,
//! unknown queries and unset variables read as 0; unknown query names are
//! recorded in [`Env::unknown`] so callers can report them.

use std::collections::{BTreeSet, HashMap};

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Num(f32),
    Str(String),
}

impl Value {
    pub fn num(&self) -> f32 {
        match self {
            Value::Num(n) => *n,
            Value::Str(_) => 0.0,
        }
    }

    pub fn truthy(&self) -> bool {
        match self {
            Value::Num(n) => *n != 0.0,
            Value::Str(s) => !s.is_empty(),
        }
    }

    fn bool(b: bool) -> Value {
        Value::Num(if b { 1.0 } else { 0.0 })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Op {
    Add,
    Sub,
    Mul,
    Div,
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
    And,
    Or,
    Coalesce,
}

#[derive(Clone, Debug, PartialEq)]
enum Node {
    Num(f32),
    Str(String),
    /// Lower-case dotted name with the short prefixes expanded.
    Name(String),
    Call(String, Vec<Node>),
    Index(String, Box<Node>),
    Neg(Box<Node>),
    Not(Box<Node>),
    Bin(Op, Box<Node>, Box<Node>),
    Cond(Box<Node>, Box<Node>, Box<Node>),
    Assign(String, Box<Node>),
    Return(Box<Node>),
    /// Statements; the value is the first `return`'s, else 0.
    Block(Vec<Node>),
}

/// A parsed expression.
#[derive(Clone, Debug, PartialEq)]
pub struct Expr(Node);

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Num(f32),
    Str(String),
    Name(String),
    P(&'static str),
}

fn tokenize(s: &str) -> Result<Vec<Tok>, String> {
    let b = s.as_bytes();
    let mut i = 0;
    let mut out = Vec::new();
    const PUNCT: [&str; 23] = [
        "??", "&&", "||", "==", "!=", "<=", ">=", "->", "(", ")", "[", "]", "{", "}", ",", ";",
        "?", ":", "!", "<", ">", "=", "+",
    ];
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_whitespace() {
            i += 1;
        } else if c.is_ascii_digit() || (c == b'.' && b.get(i + 1).is_some_and(u8::is_ascii_digit))
        {
            let start = i;
            while i < b.len() && (b[i].is_ascii_digit() || b[i] == b'.') {
                i += 1;
            }
            let n: f32 = s[start..i]
                .parse()
                .map_err(|_| format!("bad number {:?}", &s[start..i]))?;
            // Optional float suffix.
            if i < b.len() && (b[i] == b'f' || b[i] == b'F') {
                i += 1;
            }
            out.push(Tok::Num(n));
        } else if c.is_ascii_alphabetic() || c == b'_' {
            let start = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'.') {
                i += 1;
            }
            out.push(Tok::Name(s[start..i].to_ascii_lowercase()));
        } else if c == b'\'' {
            let end = s[i + 1..].find('\'').ok_or("unterminated string")? + i + 1;
            out.push(Tok::Str(s[i + 1..end].to_string()));
            i = end + 1;
        } else if let Some(p) = PUNCT
            .iter()
            .chain(["-", "*", "/"].iter())
            .find(|p| s[i..].starts_with(**p))
        {
            out.push(Tok::P(p));
            i += p.len();
        } else {
            return Err(format!("unexpected character {:?}", c as char));
        }
    }
    Ok(out)
}

fn expand(name: &str) -> String {
    for (short, long) in [
        ("q.", "query."),
        ("v.", "variable."),
        ("t.", "temp."),
        ("c.", "context."),
    ] {
        if let Some(rest) = name.strip_prefix(short) {
            return format!("{long}{rest}");
        }
    }
    name.to_string()
}

struct Parser {
    toks: Vec<Tok>,
    pos: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }

    fn eat(&mut self, p: &str) -> bool {
        if matches!(self.peek(), Some(Tok::P(q)) if *q == p) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn expect(&mut self, p: &str) -> Result<(), String> {
        if self.eat(p) {
            Ok(())
        } else {
            Err(format!("expected {p:?} at token {}", self.pos))
        }
    }

    fn statements(&mut self, until: Option<&str>) -> Result<Node, String> {
        let mut list = Vec::new();
        let mut semicolons = false;
        loop {
            while self.eat(";") {
                semicolons = true;
            }
            match (self.peek(), until) {
                (None, None) => break,
                (Some(Tok::P(p)), Some(u)) if *p == u => break,
                (None, Some(u)) => return Err(format!("missing {u:?}")),
                _ => {}
            }
            list.push(self.statement()?);
            if !self.eat(";") {
                if until.is_none() && self.peek().is_some() {
                    return Err(format!("unexpected token at {}", self.pos));
                }
                if until.is_some() && !matches!(self.peek(), Some(Tok::P(p)) if Some(*p) == until) {
                    return Err(format!("unexpected token at {}", self.pos));
                }
            } else {
                semicolons = true;
            }
        }
        // A single expression without `;` is its own value.
        if !semicolons && until.is_none() && list.len() == 1 {
            return Ok(list.pop().unwrap());
        }
        Ok(Node::Block(list))
    }

    fn statement(&mut self) -> Result<Node, String> {
        if matches!(self.peek(), Some(Tok::Name(n)) if n == "return") {
            self.pos += 1;
            return Ok(Node::Return(Box::new(self.expr()?)));
        }
        if let (Some(Tok::Name(n)), Some(Tok::P("="))) =
            (self.toks.get(self.pos), self.toks.get(self.pos + 1))
        {
            let name = expand(n);
            self.pos += 2;
            return Ok(Node::Assign(name, Box::new(self.expr()?)));
        }
        self.expr()
    }

    fn expr(&mut self) -> Result<Node, String> {
        let c = self.binary(0)?;
        if self.eat("?") {
            let a = self.expr()?;
            // `a ? b` without `:` yields 0 when false.
            let b = if self.eat(":") {
                self.expr()?
            } else {
                Node::Num(0.0)
            };
            return Ok(Node::Cond(Box::new(c), Box::new(a), Box::new(b)));
        }
        Ok(c)
    }

    fn binary(&mut self, level: usize) -> Result<Node, String> {
        const LEVELS: [&[(&str, Op)]; 7] = [
            &[("??", Op::Coalesce)],
            &[("||", Op::Or)],
            &[("&&", Op::And)],
            &[("==", Op::Eq), ("!=", Op::Ne)],
            &[("<=", Op::Le), (">=", Op::Ge), ("<", Op::Lt), (">", Op::Gt)],
            &[("+", Op::Add), ("-", Op::Sub)],
            &[("*", Op::Mul), ("/", Op::Div)],
        ];
        if level == LEVELS.len() {
            return self.unary();
        }
        let mut lhs = self.binary(level + 1)?;
        'outer: loop {
            for (p, op) in LEVELS[level] {
                if self.eat(p) {
                    let rhs = self.binary(level + 1)?;
                    lhs = Node::Bin(*op, Box::new(lhs), Box::new(rhs));
                    continue 'outer;
                }
            }
            return Ok(lhs);
        }
    }

    fn unary(&mut self) -> Result<Node, String> {
        if self.eat("-") {
            return Ok(Node::Neg(Box::new(self.unary()?)));
        }
        if self.eat("!") {
            return Ok(Node::Not(Box::new(self.unary()?)));
        }
        if self.eat("+") {
            return self.unary();
        }
        self.primary()
    }

    fn primary(&mut self) -> Result<Node, String> {
        let t = self.peek().cloned().ok_or("unexpected end")?;
        self.pos += 1;
        match t {
            Tok::Num(n) => Ok(Node::Num(n)),
            Tok::Str(s) => Ok(Node::Str(s)),
            Tok::P("(") => {
                let e = self.expr()?;
                self.expect(")")?;
                Ok(e)
            }
            Tok::P("{") => self.statements(Some("}")).and_then(|b| {
                self.expect("}")?;
                Ok(b)
            }),
            Tok::Name(n) => {
                if matches!(n.as_str(), "loop" | "for_each" | "break" | "continue") {
                    return Err(format!("{n} is not supported"));
                }
                let name = expand(&n);
                if self.eat("(") {
                    let mut args = Vec::new();
                    if !self.eat(")") {
                        loop {
                            args.push(self.expr()?);
                            if self.eat(")") {
                                break;
                            }
                            self.expect(",")?;
                        }
                    }
                    return Ok(Node::Call(name, args));
                }
                if self.eat("[") {
                    let i = self.expr()?;
                    self.expect("]")?;
                    return Ok(Node::Index(name, Box::new(i)));
                }
                if matches!(self.peek(), Some(Tok::P("->"))) {
                    return Err("-> is not supported".into());
                }
                Ok(Node::Name(name))
            }
            Tok::P(p) => Err(format!("unexpected {p:?}")),
        }
    }
}

impl Expr {
    pub fn parse(src: &str) -> Result<Expr, String> {
        let toks = tokenize(src)?;
        let mut p = Parser { toks, pos: 0 };
        let n = p.statements(None)?;
        Ok(Expr(n))
    }

    /// A constant expression's value, if it is one.
    pub fn constant(&self) -> Option<f32> {
        match &self.0 {
            Node::Num(n) => Some(*n),
            Node::Neg(n) => match **n {
                Node::Num(v) => Some(-v),
                _ => None,
            },
            _ => None,
        }
    }

    pub fn eval(&self, env: &mut Env<'_>) -> Value {
        let mut ret = None;
        let v = eval(&self.0, env, &mut ret);
        match (&self.0, ret) {
            (_, Some(r)) => r,
            (Node::Block(_), None) => Value::Num(0.0),
            _ => v,
        }
    }
}

/// Answers `query.*` calls: name without the `query.` prefix, and the
/// evaluated arguments. `None` means the query is not known.
pub type QueryFn<'a> = dyn Fn(&str, &[Value]) -> Option<Value> + 'a;

/// Evaluation state for one entity.
pub struct Env<'a> {
    pub query: &'a QueryFn<'a>,
    /// `variable.*`, kept between evaluations (keys without the prefix).
    pub variables: HashMap<String, Value>,
    /// `temp.*`, cleared by the caller between scripts.
    pub temps: HashMap<String, Value>,
    /// Render controller arrays: lower-case `array.name` -> elements.
    pub arrays: HashMap<String, Vec<Expr>>,
    /// Unknown query names met so far.
    pub unknown: BTreeSet<String>,
    /// Deterministic per-entity random state for `math.random*`.
    pub seed: u64,
    /// `this`: in animations, the value the channel would have without
    /// this animation.
    pub this: f32,
}

impl<'a> Env<'a> {
    pub fn new(query: &'a QueryFn<'a>, seed: u64) -> Self {
        Env {
            query,
            variables: HashMap::new(),
            temps: HashMap::new(),
            arrays: HashMap::new(),
            unknown: BTreeSet::new(),
            seed,
            this: 0.0,
        }
    }

    fn random(&mut self) -> f32 {
        // splitmix64
        self.seed = self.seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.seed;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        (z >> 40) as f32 / (1u64 << 24) as f32
    }
}

fn eval(n: &Node, env: &mut Env<'_>, ret: &mut Option<Value>) -> Value {
    if ret.is_some() {
        return Value::Num(0.0);
    }
    match n {
        Node::Num(v) => Value::Num(*v),
        Node::Str(s) => Value::Str(s.clone()),
        Node::Name(name) => lookup(name, env),
        Node::Call(name, args) => {
            let a: Vec<Value> = args.iter().map(|x| eval(x, env, ret)).collect();
            call(name, &a, env)
        }
        Node::Index(name, i) => {
            let idx = eval(i, env, ret).num();
            let Some(arr) = env.arrays.get(name).cloned() else {
                return Value::Num(0.0);
            };
            if arr.is_empty() {
                return Value::Num(0.0);
            }
            let k = if idx < 0.0 {
                0
            } else {
                (idx as usize) % arr.len()
            };
            arr[k].eval(env)
        }
        Node::Neg(x) => Value::Num(-eval(x, env, ret).num()),
        Node::Not(x) => Value::bool(!eval(x, env, ret).truthy()),
        Node::Bin(op, a, b) => {
            let av = eval(a, env, ret);
            match op {
                Op::And => return Value::bool(av.truthy() && eval(b, env, ret).truthy()),
                Op::Or => return Value::bool(av.truthy() || eval(b, env, ret).truthy()),
                // Unset names read as 0, so `??` falls back on 0 as well.
                Op::Coalesce => {
                    return if av.truthy() || matches!(av, Value::Str(_)) {
                        av
                    } else {
                        eval(b, env, ret)
                    };
                }
                _ => {}
            }
            let bv = eval(b, env, ret);
            match op {
                Op::Eq => Value::bool(av == bv),
                Op::Ne => Value::bool(av != bv),
                _ => {
                    let (x, y) = (av.num(), bv.num());
                    match op {
                        Op::Add => Value::Num(x + y),
                        Op::Sub => Value::Num(x - y),
                        Op::Mul => Value::Num(x * y),
                        Op::Div => Value::Num(if y == 0.0 { 0.0 } else { x / y }),
                        Op::Lt => Value::bool(x < y),
                        Op::Le => Value::bool(x <= y),
                        Op::Gt => Value::bool(x > y),
                        Op::Ge => Value::bool(x >= y),
                        _ => unreachable!(),
                    }
                }
            }
        }
        Node::Cond(c, a, b) => {
            if eval(c, env, ret).truthy() {
                eval(a, env, ret)
            } else {
                eval(b, env, ret)
            }
        }
        Node::Assign(name, x) => {
            let v = eval(x, env, ret);
            if let Some(k) = name.strip_prefix("variable.") {
                env.variables.insert(k.to_string(), v);
            } else if let Some(k) = name.strip_prefix("temp.") {
                env.temps.insert(k.to_string(), v);
            }
            Value::Num(0.0)
        }
        Node::Return(x) => {
            let v = eval(x, env, ret);
            *ret = Some(v.clone());
            v
        }
        Node::Block(list) => {
            for s in list {
                eval(s, env, ret);
                if ret.is_some() {
                    break;
                }
            }
            Value::Num(0.0)
        }
    }
}

fn lookup(name: &str, env: &mut Env<'_>) -> Value {
    if let Some(k) = name.strip_prefix("variable.") {
        return env.variables.get(k).cloned().unwrap_or(Value::Num(0.0));
    }
    if let Some(k) = name.strip_prefix("temp.") {
        return env.temps.get(k).cloned().unwrap_or(Value::Num(0.0));
    }
    if let Some(k) = name.strip_prefix("query.") {
        return call(&format!("query.{k}"), &[], env);
    }
    match name {
        "math.pi" => Value::Num(std::f32::consts::PI),
        "this" => Value::Num(env.this),
        "true" => Value::Num(1.0),
        "false" => Value::Num(0.0),
        // Resource references (`geometry.default`, `texture.x`,
        // `material.y`, `array.z`) evaluate to their name.
        _ if name.contains('.') && !name.starts_with("context.") => Value::Str(name.to_string()),
        _ => Value::Num(0.0),
    }
}

fn call(name: &str, a: &[Value], env: &mut Env<'_>) -> Value {
    if let Some(q) = name.strip_prefix("query.") {
        return match (env.query)(q, a) {
            Some(v) => v,
            None => {
                env.unknown.insert(q.to_string());
                Value::Num(0.0)
            }
        };
    }
    let n = |i: usize| a.get(i).map_or(0.0, Value::num);
    let r = match name {
        "math.abs" => n(0).abs(),
        "math.sin" => n(0).to_radians().sin(),
        "math.cos" => n(0).to_radians().cos(),
        "math.asin" => n(0).asin().to_degrees(),
        "math.acos" => n(0).acos().to_degrees(),
        "math.atan" => n(0).atan().to_degrees(),
        "math.atan2" => n(0).atan2(n(1)).to_degrees(),
        "math.clamp" => n(0).clamp(n(1).min(n(2)), n(2).max(n(1))),
        "math.ceil" => n(0).ceil(),
        "math.floor" => n(0).floor(),
        "math.round" => n(0).round(),
        "math.trunc" => n(0).trunc(),
        "math.exp" => n(0).exp(),
        "math.ln" => n(0).ln(),
        "math.sqrt" => n(0).sqrt(),
        "math.pow" => n(0).powf(n(1)),
        "math.max" => n(0).max(n(1)),
        "math.min" => n(0).min(n(1)),
        "math.mod" => {
            if n(1) == 0.0 {
                0.0
            } else {
                n(0) % n(1)
            }
        }
        "math.lerp" => n(0) + (n(1) - n(0)) * n(2),
        "math.lerprotate" => {
            let d = (n(1) - n(0) + 180.0).rem_euclid(360.0) - 180.0;
            n(0) + d * n(2)
        }
        "math.hermite_blend" => {
            let t = n(0);
            3.0 * t * t - 2.0 * t * t * t
        }
        "math.sign" => {
            if n(0) < 0.0 {
                -1.0
            } else {
                1.0
            }
        }
        "math.random" => {
            let r = env.random();
            n(0) + (n(1) - n(0)) * r
        }
        "math.random_integer" => {
            let r = env.random();
            (n(0) + (n(1) - n(0) + 1.0) * r).floor()
        }
        "math.die_roll" => (0..n(0).max(0.0) as u32)
            .map(|_| n(1) + (n(2) - n(1)) * env.random())
            .sum(),
        "math.die_roll_integer" => (0..n(0).max(0.0) as u32)
            .map(|_| (n(1) + (n(2) - n(1) + 1.0) * env.random()).floor())
            .sum(),
        _ => {
            env.unknown.insert(name.to_string());
            0.0
        }
    };
    Value::Num(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(src: &str, q: &QueryFn<'_>) -> Value {
        let mut env = Env::new(q, 1);
        Expr::parse(src).unwrap().eval(&mut env)
    }

    #[test]
    fn evaluates_vanilla_style_expressions() {
        let q = |name: &str, a: &[Value]| match name {
            "is_baby" => Some(Value::Num(0.0)),
            "variant" => Some(Value::Num(12.0)),
            "property" if a.first() == Some(&Value::Str("minecraft:climate_variant".into())) => {
                Some(Value::Str("warm".into()))
            }
            _ => None,
        };
        assert_eq!(run("query.is_baby ? 2.0 : 1.0", &q), Value::Num(1.0));
        assert_eq!(run("Q.Variant * 2 + 1", &q), Value::Num(25.0));
        assert_eq!(run("-(2 - 5) * 3 >= 9 && !q.is_baby", &q), Value::Num(1.0));
        assert_eq!(run("1 + 2 * 3 - 4 / 2", &q), Value::Num(5.0));
        assert_eq!(
            run("Geometry.default", &q),
            Value::Str("geometry.default".into())
        );
        assert_eq!(
            run("math.clamp(5, 0, 3) + math.cos(180)", &q),
            Value::Num(2.0)
        );
        let mut env = Env::new(&q, 1);
        for s in [
            "t.variant = query.property('minecraft:climate_variant');",
            "v.index = (t.variant == 'temperate') ? 0 : ((t.variant == 'warm') ? 1 : 2);",
        ] {
            Expr::parse(s).unwrap().eval(&mut env);
        }
        assert_eq!(env.variables["index"], Value::Num(1.0));
        assert_eq!(
            Expr::parse("v.x = 3; return v.x * 2;")
                .unwrap()
                .eval(&mut env),
            Value::Num(6.0)
        );
        assert_eq!(
            Expr::parse("query.unknown_thing").unwrap().eval(&mut env),
            Value::Num(0.0)
        );
        assert!(env.unknown.contains("unknown_thing"));
    }

    #[test]
    fn arrays_wrap_positive_and_clamp_negative_indices() {
        let q = |_: &str, _: &[Value]| None;
        let mut env = Env::new(&q, 1);
        env.arrays.insert(
            "array.skins".into(),
            ["Texture.a", "Texture.b", "Texture.c"]
                .iter()
                .map(|s| Expr::parse(s).unwrap())
                .collect(),
        );
        let at = |i: &str, env: &mut Env<'_>| {
            Expr::parse(&format!("Array.skins[{i}]")).unwrap().eval(env)
        };
        assert_eq!(at("1", &mut env), Value::Str("texture.b".into()));
        assert_eq!(at("4.7", &mut env), Value::Str("texture.b".into()));
        assert_eq!(at("-2", &mut env), Value::Str("texture.a".into()));
    }

    #[test]
    fn unsupported_constructs_are_errors() {
        assert!(Expr::parse("loop(3, { v.x = v.x + 1; })").is_err());
        assert!(Expr::parse("v.target->q.health").is_err());
    }
}
