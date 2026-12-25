//! Statement-local scalar expressions. Never persist these as checkpoint CHECK rules.
use super::*;
use crate::query::{project_value, test};

fn binary(token: &str) -> Option<(&str, u8)> {
    let rank = match token {
        "or" => 1,
        "and" => 2,
        "=" | "!=" | "<>" | "<" | ">" | "<=" | ">=" | "is" => 3,
        "+" | "-" => 4,
        "*" | "/" | "%" => 5,
        // The SQL lexer keeps a leading minus with numeric literals.
        s if s.starts_with('-') && s.len() > 1 => return Some(("+", 4)),
        _ => return None,
    };
    Some((token, rank))
}

pub(super) fn literal(token: &str) -> bool {
    token.starts_with(['@', '\''])
        || token.starts_with(|c: char| c.is_ascii_digit() || c == '-')
        || matches!(token, "true" | "false" | "null")
}

impl Parser<'_> {
    pub(super) fn scalar_start(&self) -> bool {
        let first = self.peek();
        let next = self.words.get(self.pos + 1).map_or("", String::as_str);
        first != "*"
            && (literal(first)
                || first == "("
                || first == "coalesce" && next == "("
                || first == "case" && !matches!(next, "," | "from" | "as")
                || binary(next).is_some())
    }

    pub(super) fn scalar_expr(&mut self, min: u8, depth: u8) -> Result<V> {
        if depth >= 16 {
            fail!("scalar expression depth")
        }
        let mut left = if self.eat("(") {
            let item = self.scalar_expr(0, depth + 1)?;
            self.need(")")?;
            item
        } else if self.eat("case") {
            let simple = self.peek() != "when";
            let mut args = vec![json!(if simple { "switch" } else { "case" })];
            if simple {
                args.push(self.scalar_expr(0, depth + 1)?);
            }
            self.need("when")?;
            loop {
                args.push(self.scalar_expr(0, depth + 1)?);
                self.need("then")?;
                args.push(self.scalar_expr(0, depth + 1)?);
                if args.len() > 64 {
                    fail!("too many CASE branches")
                }
                if !self.eat("when") {
                    break;
                }
            }
            args.push(if self.eat("else") {
                self.scalar_expr(0, depth + 1)?
            } else {
                json!(["val", null])
            });
            self.need("end")?;
            V::Array(args)
        } else if matches!(
            self.peek(),
            "coalesce" | "lower" | "upper" | "length" | "octet_length"
        ) && self.words.get(self.pos + 1).is_some_and(|s| s == "(")
        {
            let mut args = vec![V::String(self.next()?)];
            self.need("(")?;
            loop {
                args.push(self.scalar_expr(0, depth + 1)?);
                if args.len() > 65 {
                    fail!("too many function arguments")
                }
                if !self.eat(",") {
                    break;
                }
            }
            self.need(")")?;
            V::Array(args)
        } else if self.eat("-") {
            V::Array(vec![
                json!("-"),
                json!(["val", 0]),
                self.scalar_expr(6, depth + 1)?,
            ])
        } else if self.eat("not") {
            V::Array(vec![json!("not"), self.scalar_expr(3, depth + 1)?])
        } else if literal(self.peek()) {
            V::Array(vec![json!("val"), self.val()?])
        } else {
            json!(["field", self.identifier()?])
        };
        let mut steps = 0;
        while let Some((op, rank)) = binary(self.peek()) {
            if rank < min {
                break;
            }
            steps += 1;
            if steps + depth >= 16 {
                fail!("scalar expression too long")
            }
            let op = op.to_owned();
            if op == self.peek() {
                self.pos += 1;
            }
            left = if op == "is" {
                let negated = self.eat("not");
                self.need("null")?;
                V::Array(vec![json!(if negated { "present" } else { "null" }), left])
            } else {
                let right = self.scalar_expr(rank + 1, depth + steps)?;
                V::Array(vec![V::String(op), left, right])
            };
        }
        Ok(left)
    }
}

type Field = (bool, String);
pub(crate) enum Bound<'a> {
    Field(Field),
    Value(&'a V),
    Call(&'a str, Vec<Bound<'a>>),
}

impl<'a> Bound<'a> {
    // Bind even unreachable branches so CASE cannot bypass column permissions.
    pub(crate) fn bind(
        v: &'a V,
        resolve: &mut impl FnMut(&str) -> Result<Field>,
        depth: u8,
    ) -> Result<Self> {
        if depth > 24 {
            fail!("scalar expression depth")
        }
        let (tag, args) = v
            .as_array()
            .and_then(|a| a.split_first())
            .ok_or_else(|| invalid("expression"))?;
        let op = tag.as_str().ok_or_else(|| invalid("expression operator"))?;
        let n = args.len();
        match op {
            "field" if n == 1 => {
                return Ok(Self::Field(resolve(
                    args[0].as_str().ok_or_else(|| invalid("field"))?,
                )?));
            }
            "val" if n == 1 => return Ok(Self::Value(&args[0])),
            "coalesce" if (1..=64).contains(&n) => {}
            "case" if (3..=65).contains(&n) && n % 2 == 1 => {}
            "switch" if (4..=66).contains(&n) && n % 2 == 0 => {}
            "not" | "null" | "present" | "lower" | "upper" | "length" | "octet_length"
                if n == 1 => {}
            "+" | "-" | "*" | "/" | "%" | "and" | "or" | "=" | "!=" | "<>" | "<" | ">" | "<="
            | ">="
                if n == 2 => {}
            _ => fail!("invalid scalar operator or argument count"),
        }
        Ok(Self::Call(
            op,
            args.iter()
                .map(|arg| Self::bind(arg, resolve, depth + 1))
                .collect::<Result<_>>()?,
        ))
    }

    pub(crate) fn eval(&self, read: &impl Fn(&Field) -> Result<V>) -> Result<V> {
        let (op, args) = match self {
            Self::Field(f) => return read(f),
            Self::Value(v) => return Ok((*v).clone()),
            Self::Call(op, args) => (*op, args),
        };
        if op == "coalesce" {
            for arg in args {
                let value = arg.eval(read)?;
                if !value.is_null() {
                    return Ok(value);
                }
            }
            return Ok(V::Null);
        }
        if matches!(op, "case" | "switch") {
            let (fallback, branches) = args.split_last().ok_or_else(|| invalid("CASE"))?;
            let simple = op == "switch";
            let key = if simple {
                Some(branches[0].eval(read)?)
            } else {
                None
            };
            for pair in branches[usize::from(simple)..].as_chunks::<2>().0 {
                let condition = pair[0].eval(read)?;
                let matched = if let Some(key) = &key {
                    test(key, "=", &condition)?
                } else {
                    truth(&condition)? == Some(true)
                };
                if matched {
                    return pair[1].eval(read);
                }
            }
            return fallback.eval(read);
        }
        let a = args[0].eval(read)?;
        match op {
            "null" => return Ok(json!(a.is_null())),
            "present" => return Ok(json!(!a.is_null())),
            "not" => return Ok(json!(truth(&a)?.map(|b| !b))),
            "and" | "or" => {
                let decisive = op == "or";
                let x = truth(&a)?;
                if x == Some(decisive) {
                    return Ok(a);
                }
                let y = truth(&args[1].eval(read)?)?;
                return Ok(if x.is_some() || y == Some(decisive) {
                    json!(y)
                } else {
                    V::Null
                });
            }
            _ if args.len() == 1 => return project_value(op, a),
            _ => {}
        }
        if a.is_null() {
            return Ok(V::Null);
        }
        let b = args[1].eval(read)?;
        if b.is_null() {
            return Ok(V::Null);
        }
        if !matches!(op, "+" | "-" | "*" | "/" | "%") {
            return Ok(json!(test(&a, op, &b)?));
        }
        let number = |v: &V| dec(v).ok_or_else(|| invalid("expected representable decimal number"));
        let (x, y) = (number(&a)?, number(&b)?);
        if matches!(op, "/" | "%") && y.is_zero() {
            fail!("division by zero")
        }
        let result = match op {
            "+" => x.checked_add(y),
            "-" => x.checked_sub(y),
            "*" => x.checked_mul(y),
            "/" => x.checked_div(y),
            _ => x.checked_rem(y),
        }
        .ok_or_else(|| invalid("arithmetic overflow"))?;
        Ok(serde_json::from_str(&result.normalize().to_string())?)
    }
}

fn truth(v: &V) -> Result<Option<bool>> {
    match v {
        V::Null => Ok(None),
        V::Bool(b) => Ok(Some(*b)),
        _ => fail!("expected boolean condition"),
    }
}
