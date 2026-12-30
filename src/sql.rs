use crate::rules::Expr;
use crate::{Result, fail, model::*};
use serde_json::{Value as V, json};
#[path = "scalar.rs"]
pub(crate) mod scalar;

struct Parser<'a> {
    words: Vec<String>,
    pos: usize,
    args: Option<&'a V>,
}
pub fn parse(sql: &str, args: &V) -> Result<V> {
    compile(sql, Some(args))
}

fn as_set(q: &mut V) {
    if q["op"] == "increment" {
        let column = q["column"].take();
        let amount = q["amount"].take();
        q["row"] = json!({});
        q["add"] = json!({(column.as_str().unwrap()):amount});
        q.as_object_mut().unwrap().remove("column");
        q.as_object_mut().unwrap().remove("amount");
    }
    q["op"] = json!(if q["op"] == "delete" {
        "delete_set"
    } else {
        "update_set"
    });
}

// Resolve against the executing session, including prepared statements.
// Preserve exact indexed lookups. A conjunction without a matching index
// is an ordinary predicate, including when a prepared plan is rebound.
pub(crate) fn bind_target(q: &mut V, state: &State, db: &str) {
    if !matches!(
        q["op"].as_str(),
        Some("update" | "delete" | "increment" | "update_set")
    ) {
        return;
    }
    let Some(t) = q["table"].as_str().and_then(|t| table(db, t).ok()) else {
        return;
    };
    let Ok(tab) = state.get(&t) else {
        return;
    };
    if tab.schema.collection {
        return;
    }
    let decimal = |c: &str| {
        matches!(
            tab.schema.fields.get(c).map(String::as_str),
            Some("decimal" | "double")
        )
    };
    let scalar_add = q["op"] == "increment" && q["column"].as_str().is_some_and(decimal);
    if let Some(by) = q["by"].as_object()
        && (scalar_add
            || !std::iter::once(&tab.schema.pk)
                .chain(tab.idx.keys())
                .any(|cols| {
                    cols.split(',').count() == by.len()
                        && cols.split(',').all(|c| by.contains_key(c))
                }))
    {
        let terms = by.iter().map(|(col, v)| json!([col, "=", v])).collect();
        q.as_object_mut().unwrap().remove("by");
        q["where"] = V::Array(terms);
        as_set(q);
    } else if let Some(field) = q["pk"].as_str()
        && (field != tab.schema.pk || scalar_add)
    {
        let obj = q.as_object_mut().unwrap();
        let field = obj.remove("pk").unwrap();
        let value = obj.remove("id").unwrap();
        q["where"] = json!([[field, "=", value]]);
        as_set(q);
    }
    // The integer increment fast path cannot represent decimal arithmetic.
    if let Some(add) = q["add"].as_object() {
        let cols = add
            .keys()
            .filter(|c| decimal(c))
            .cloned()
            .collect::<Vec<_>>();
        for col in cols {
            let value = q["add"].as_object_mut().unwrap().remove(&col).unwrap();
            q["computed"][&col] = json!(["+", ["field", col], ["val", value]]);
        }
    }
}
// Compare direct and prepared parsing against whitespace variants of the
// same input. A parse result is never dispatched to an engine here.
#[cfg(any(test, feature = "decoder-checks"))]
pub fn check_sql(sql: &str) -> bool {
    assert!(sql.len() <= 4096);
    let args = json!({"id":7,"n":11,"label":"item"});
    let padded = format!(" \t{sql}\n ");
    let mut accepted = true;
    for mode in [Some(&args), None] {
        let parsed = compile(sql, mode).ok();
        assert_eq!(parsed, compile(&padded, mode).ok());
        accepted &= parsed.is_some();
    }
    accepted
}

#[test]
fn sql_parser_direct_and_prepared_regressions() {
    for sql in [
        "select id from d.t where id=@id order by id limit 1",
        "update d.t set n=@n where id=@id",
        "insert into d.t(id,label) values(@id,'it''s λ')",
        "explain select count(*) from d.t",
        "create table d.t(id int primary key,n int check(n>=0))",
    ] {
        assert!(check_sql(sql));
        for (i, _) in sql.char_indices() {
            check_sql(&sql[..i]);
        }
    }
    assert!(!check_sql("select id from d.t where label='unterminated"));
}

pub(crate) fn compile(sql: &str, args: Option<&V>) -> Result<V> {
    compile_inner(sql, args, None)
}

pub(crate) fn observed(
    sql: &str,
    args: Option<&V>,
    preview: &mut Option<std::sync::Arc<str>>,
) -> Result<V> {
    compile_inner(sql, args, Some((preview, 508)))
}

// MCP statements with multiple joins can exceed the short Sessions preview.
// Both displays use the same validated tokens and never see bound parameters.
#[cfg(feature = "network")]
pub(crate) fn observed_mcp(sql: &str, args: &V) -> Result<(V, Option<std::sync::Arc<str>>)> {
    let mut preview = None;
    let q = compile_inner(sql, Some(args), Some((&mut preview, 4092)))?;
    Ok((q, preview))
}

fn compile_inner(
    sql: &str,
    args: Option<&V>,
    preview: Option<(&mut Option<std::sync::Arc<str>>, usize)>,
) -> Result<V> {
    if sql.len() > 1048576 {
        fail!("SQL too large")
    }
    let mut it = sql.chars().peekable();
    let mut words = vec![];
    while let Some(c) = it.next() {
        if c.is_whitespace() {
            continue;
        }
        let mut s = c.to_string();
        if c == '\'' {
            loop {
                match it.next() {
                    Some('\'') if it.peek() == Some(&'\'') => {
                        it.next();
                        s.push('\'');
                    }
                    Some('\'') => break,
                    Some(x) => s.push(x),
                    None => fail!("unclosed string"),
                }
            }
        } else if c == '"' {
            // Preserve quotation as a token marker until an identifier is
            // expected. A quoted word must never become a verb or literal.
            loop {
                match it.next() {
                    Some('"') => break,
                    Some(ch)
                        if ch.is_ascii_lowercase()
                            || ch == '_'
                            || s.len() > 1 && ch.is_ascii_digit() =>
                    {
                        s.push(ch)
                    }
                    _ => fail!("expected simple lowercase quoted identifier"),
                }
            }
            name(&s[1..])?;
        } else if c.is_ascii_alphanumeric()
            || "_@".contains(c)
            || c == '-' && it.peek().is_some_and(char::is_ascii_digit)
        {
            while it
                .peek()
                .is_some_and(|x| x.is_ascii_alphanumeric() || "_.".contains(*x))
            {
                s.push(it.next().unwrap_or_default());
            }
            if !s.starts_with('@') {
                s = s.to_ascii_lowercase()
            }
        } else if "<>!".contains(c) && it.peek().is_some_and(|x| "=>".contains(*x)) {
            s.push(it.next().unwrap_or_default());
        }
        words.push(s);
        if words.len() > 32000 {
            fail!("too many tokens")
        }
    }
    let mut p = Parser {
        words,
        pos: 0,
        args,
    };
    let q = p
        .statement()
        .map_err(|e| invalid(&format!("{e} at token {}", p.pos + 1)))?;
    p.eat(";");
    if p.pos != p.words.len() {
        fail!("trailing SQL at token {}", p.pos + 1)
    }
    // Use validated lexer tokens, never the input buffer or bound values.
    // Exclude security commands, procedure definitions and rejected input.
    if let Some((out, limit)) = preview
        && matches!(
            q["op"].as_str(),
            Some(
                "select"
                    | "explain"
                    | "insert"
                    | "insert_many"
                    | "upsert"
                    | "bulk_insert"
                    | "update"
                    | "delete"
                    | "update_set"
                    | "delete_set"
                    | "increment"
                    | "decrement"
                    | "call"
            )
        )
    {
        let mut shape = String::new();
        for token in &p.words {
            let word = match token.as_bytes().first() {
                Some(b'\'' | b'@' | b'-' | b'0'..=b'9') => "?",
                Some(b'"') => &token[1..],
                _ if token == "null" && (shape.ends_with(" is") || shape.ends_with(" is not")) => {
                    "null"
                }
                _ if matches!(token.as_str(), "true" | "false" | "null") => "?",
                _ => token.as_str(),
            };
            // Reserve a separator and the three UTF-8 bytes of the ellipsis.
            if shape.len() + word.len() > limit {
                shape.push('…');
                break;
            }
            if !shape.is_empty()
                && !shape.ends_with(['(', '.'])
                && !matches!(word, ")" | "." | "," | ";")
            {
                shape.push(' ');
            }
            shape.push_str(word);
        }
        *out = Some(shape.into());
    }
    Ok(q)
}
impl Parser<'_> {
    fn peek(&self) -> &str {
        self.words.get(self.pos).map(String::as_str).unwrap_or("")
    }
    fn eat(&mut self, k: &str) -> bool {
        if self.peek() == k {
            self.pos += 1;
            true
        } else {
            false
        }
    }
    fn need(&mut self, k: &str) -> Result<()> {
        if !self.eat(k) {
            fail!("expected {k}")
        }
        Ok(())
    }
    fn next(&mut self) -> Result<String> {
        let s = self.peek().to_string();
        if s.is_empty() {
            fail!("unexpected end")
        }
        self.pos += 1;
        Ok(s)
    }
    fn identifier(&mut self) -> Result<String> {
        let word = self.next()?;
        let mut id = word.strip_prefix('"').unwrap_or(&word).to_string();
        if id.ends_with('.') || self.eat(".") {
            if !id.ends_with('.') {
                id.push('.');
            }
            let part = self.next()?;
            id.push_str(&name(part.strip_prefix('"').unwrap_or(&part))?);
        }
        Ok(id)
    }
    fn val(&mut self) -> Result<V> {
        let s = self.next()?;
        if let Some(p) = s.strip_prefix('@') {
            let Some(args) = self.args else {
                name(p)?;
                return Ok(json!({"$bind":p}));
            };
            return args
                .get(p)
                .cloned()
                .ok_or_else(|| invalid("missing parameter"));
        }
        if let Some(v) = s.strip_prefix('\'') {
            return Ok(json!(v));
        }
        let v: V =
            serde_json::from_str(&s).map_err(|_| invalid("expected literal or parameter"))?;
        if !(v.is_boolean() || v.is_null() || v.is_number()) {
            fail!("bad literal")
        }
        Ok(v)
    }
    fn list(&mut self) -> Result<Vec<String>> {
        let mut v = vec![self.next()?];
        while self.eat(",") {
            v.push(self.next()?)
        }
        Ok(v)
    }
    fn identifiers(&mut self) -> Result<Vec<String>> {
        let mut cols = vec![self.identifier()?];
        while self.eat(",") {
            cols.push(self.identifier()?);
        }
        Ok(cols)
    }
    fn primary(&mut self) -> Result<(String, V)> {
        self.need("where")?;
        let k = self.identifier()?;
        self.need("=")?;
        Ok((k, self.val()?))
    }
    fn mutation_target(&mut self, mut q: V) -> Result<V> {
        // Keep the existing single-key and compound-index command shapes for
        // equality lookups. Other predicates use the bounded set executor.
        if matches!(q["op"].as_str(), Some("update" | "delete" | "increment"))
            && !(self.words.get(self.pos + 2).is_some_and(|s| s == "=")
                && self.words.get(self.pos + 4).is_none_or(|s| s == ";"))
        {
            let start = self.pos;
            let mut filter = json!({});
            self.filter(&mut filter, 3)?;
            let terms = filter["where"]
                .as_array()
                .ok_or_else(|| invalid("mutation requires WHERE"))?;
            if filter.get("logic").is_some()
                || self.peek() == "limit"
                || self.words.get(start + 1).is_some_and(|s| s == "(")
                || terms.iter().any(|p| p[1] != "=" || !p[0].is_string())
            {
                q["where"] = filter["where"].take();
                if filter.get("logic").is_some() {
                    q["logic"] = filter["logic"].take();
                }
                as_set(&mut q);
                if self.eat("limit") {
                    q["batch_limit"] = self.val()?;
                }
                return Ok(q);
            }
            self.pos = start;
        }
        let (first, value) = self.primary()?;
        let mut by = Row::new();
        while self.peek() == "and" && self.words.get(self.pos + 2).is_some_and(|s| s == "=") {
            self.need("and")?;
            let col = self.identifier()?;
            self.need("=")?;
            if col == first || by.insert(col, self.val()?).is_some() {
                fail!("duplicate index field")
            }
        }
        if by.is_empty() {
            q["pk"] = json!(first);
            q["id"] = value;
        } else {
            by.insert(first, value);
            q["by"] = json!(by);
        }
        Ok(q)
    }
    fn statement(&mut self) -> Result<V> {
        let op = self.next()?;
        Ok(match op.as_str() {
            "savepoint" => json!({"op":"savepoint","name":self.next()?}),
            "rollback" if self.eat("to") => {
                self.eat("savepoint");
                json!({"op":"rollback_to","name":self.next()?})
            }
            "release" => {
                self.eat("savepoint");
                json!({"op":"release_savepoint","name":self.next()?})
            }
            "begin" | "rollback" | "commit" => json!({"op":op}),
            "use" => json!({"op":"use","database":self.next()?}),
            "create" => return self.create(),
            "truncate" => {
                self.need("table")?;
                json!({"op":"truncate","table":self.next()?})
            }
            "drop" if self.eat("table") => {
                json!({"op":"drop_table","if_exists":self.guard(false)?,"table":self.next()?})
            }
            "drop" if self.eat("view") => {
                json!({"op":"drop_view","if_exists":self.guard(false)?,"name":self.identifier()?})
            }
            "drop" if self.eat("index") => {
                let guard = self.guard(false)?;
                let index = self.next()?;
                self.need("on")?;
                json!({"op":"drop_index","index":index,"table":self.next()?,"if_exists":guard})
            }
            "alter" if self.eat("table") => {
                let table = self.next()?;
                if self.eat("alter") {
                    self.need("column")?;
                    let c = name(&self.next()?)?;
                    let mut q = json!({"op":"alter_column","table":table,"column":c});
                    if self.eat("type") {
                        q["action"] = json!("type");
                        q["type"] = json!(self.next()?);
                        if self.eat("(") {
                            let width =
                                self.next()?.parse::<u32>().map_err(|_| invalid("width"))?;
                            let scale = if self.eat(",") {
                                self.next()?.parse::<u32>().map_err(|_| invalid("scale"))?
                            } else {
                                0
                            };
                            self.need(")")?;
                            q["size"] = json!([width, scale]);
                        }
                    } else {
                        let set = self.eat("set");
                        if !set {
                            self.need("drop")?;
                        }
                        if self.eat("default") {
                            q["action"] = json!(if set { "set_default" } else { "drop_default" });
                            if set {
                                q["value"] = self.val()?;
                            }
                        } else {
                            self.need("not")?;
                            self.need("null")?;
                            q["action"] = json!(if set { "set_not_null" } else { "drop_not_null" });
                        }
                    }
                    q
                } else if self.eat("rename") {
                    if self.eat("column") {
                        let column = self.next()?;
                        self.need("to")?;
                        json!({"op":"rename_column","table":table,"column":column,"to":self.next()?})
                    } else {
                        self.need("to")?;
                        json!({"op":"rename_table","table":table,"to":self.next()?})
                    }
                } else if self.eat("drop") {
                    if self.eat("constraint") {
                        return Ok(
                            json!({"op":"drop_constraint","table":table,"if_exists":self.guard(false)?,"index":self.next()?}),
                        );
                    }
                    if self.eat("foreign") {
                        self.need("key")?;
                        if !self.eat("(") {
                            return Ok(
                                json!({"op":"drop_foreign","table":table,"index":self.next()?}),
                            );
                        }
                        let col = self.list()?.join(",");
                        self.need(")")?;
                        let mut q = json!({"op":"drop_foreign","table":table,"column":col});
                        if self.eat("references") {
                            q["parent"] = json!(self.next()?);
                            self.need("(")?;
                            q["target"] = json!(self.list()?.join(","));
                            self.need(")")?;
                        }
                        return Ok(q);
                    }
                    if self.eat("check") {
                        if !self.eat("(") {
                            return Ok(
                                json!({"op":"drop_check","table":table,"index":self.next()?}),
                            );
                        }
                        let expr = self.check_expr(0, 0)?;
                        self.need(")")?;
                        return Ok(json!({"op":"drop_check","table":table,"check":expr}));
                    }
                    if self.eat("unique") {
                        self.need("(")?;
                        let cols = self.list()?.join(",");
                        self.need(")")?;
                        return Ok(json!({"op":"drop_unique","table":table,"column":cols}));
                    }
                    self.need("column")?;
                    json!({"op":"drop_column","table":table,"if_exists":self.guard(false)?,"column":self.next()?})
                } else {
                    self.need("add")?;
                    if self.eat("constraint") {
                        let label = name(&self.next()?)?;
                        if self.eat("check") {
                            self.need("(")?;
                            let expr = self.check_expr(0, 0)?;
                            self.need(")")?;
                            return Ok(
                                json!({"op":"add_check","table":table,"check":expr,"index":label}),
                            );
                        }
                        if self.eat("foreign") {
                            return Ok(
                                json!({"op":"add_foreign","table":table,"foreign":self.foreign_clause(Some(label))?}),
                            );
                        }
                        self.need("unique")?;
                        self.need("(")?;
                        let cols = self.list()?.join(",");
                        self.need(")")?;
                        return Ok(
                            json!({"op":"add_unique","table":table,"column":cols,"index":label}),
                        );
                    }
                    if self.eat("unique") {
                        self.need("(")?;
                        let cols = self.list()?.join(",");
                        self.need(")")?;
                        return Ok(json!({"op":"add_unique","table":table,"column":cols}));
                    }
                    if self.eat("check") {
                        self.need("(")?;
                        let expr = self.check_expr(0, 0)?;
                        self.need(")")?;
                        return Ok(json!({"op":"add_check","table":table,"check":expr}));
                    }
                    self.need("column")?;
                    let guard = self.guard(true)?;
                    let mut schema = Schema::default();
                    self.column(&mut schema)?;
                    json!({"op":"add_column","table":table,"if_not_exists":guard,"schema":schema})
                }
            }
            "show" if self.eat("databases") => json!({"op":"databases"}),
            "show" if self.eat("views") => json!({"op":"views"}),
            "describe" if self.eat("view") => {
                json!({"op":"describe_view","name":self.identifier()?})
            }
            "analyze" => json!({"op":"analyze","table":self.next()?}),
            "show" if self.eat("statistics") => json!({"op":"statistics","table":self.next()?}),
            "show" if self.eat("migrations") => json!({"op":"migrations"}),
            "describe" if self.eat("table") => json!({"op":"describe","table":self.next()?}),
            "drop" => {
                self.need("procedure")?;
                json!({"op":"drop_procedure","name":self.next()?})
            }
            "call" => {
                let id = self.next()?;
                self.need("(")?;
                let mut args = vec![];
                let mut budget = crate::commit::JsonBudget(65536);
                loop {
                    if args.len() >= 16 {
                        fail!("too many arguments")
                    }
                    let v = self.val()?;
                    serde_json::to_writer(&mut budget, &v)
                        .map_err(|_| invalid("procedure size limit"))?;
                    args.push(v);
                    if !self.eat(",") {
                        break;
                    }
                }
                self.need(")")?;
                json!({"op":"call","name":id,"args":args})
            }
            "grant" | "revoke"
                if self.peek() == "execute"
                    && self.words.get(self.pos + 1).is_some_and(|s| s == "on") =>
            {
                self.need("execute")?;
                self.need("on")?;
                self.need("procedure")?;
                let id = self.next()?;
                self.need(if op == "grant" { "to" } else { "from" })?;
                json!({"op":format!("{op}_execute"),"name":id,"user":self.next()?.trim_start_matches('\'')})
            }
            "grant" | "deny" | "revoke" => {
                let denial = op == "revoke" && self.eat("deny");
                let level = self.list()?.join(",");
                if matches!(self.peek(), "to" | "from") && op != "deny" {
                    self.need(if op == "grant" { "to" } else { "from" })?;
                    return Ok(
                        json!({"op":if op=="grant"{"member"}else{"unmember"},"user":self.next()?.trim_start_matches('\''),"role":level}),
                    );
                }
                self.need("on")?;
                let mut scope = self.next()?;
                if scope.ends_with('.') {
                    self.need("*")?;
                    scope.push('*')
                }
                self.need(if op == "revoke" { "from" } else { "to" })?;
                json!({"op":op,"denial":denial,"scope":scope,"level":level,"user":self.next()?.trim_start_matches('\'')})
            }
            "insert" | "upsert" | "bulk" => {
                if op == "bulk" {
                    self.need("insert")?;
                }
                self.need("into")?;
                let t = self.identifier()?;
                if op == "insert" && self.eat("default") {
                    self.need("values")?;
                    return self.returning(json!({"op":"insert","table":t,"row":{}}));
                }
                self.need("(")?;
                let cols = self.identifiers()?;
                self.need(")")?;
                self.need("values")?;
                if op == "bulk" {
                    if !self.peek().starts_with('@') {
                        fail!("bulk insert requires a rows parameter")
                    }
                    return Ok(
                        json!({"op":"bulk_insert","table":t,"columns":cols,"rows":self.val()?}),
                    );
                }
                let mut rows = Vec::new();
                let mut remaining = crate::commit::JsonBudget(crate::storage::MAX);
                loop {
                    if rows.len() == 1024 {
                        fail!("at most 1024 rows per insert")
                    }
                    self.need("(")?;
                    let mut row = serde_json::Map::new();
                    for (i, c) in cols.iter().enumerate() {
                        if i > 0 {
                            self.need(",")?;
                        }
                        let value = self.val()?;
                        // A single large bound value can occur many times
                        // even when the SQL text itself is tiny.
                        serde_json::to_writer(&mut remaining, &(c, &value))
                            .map_err(|_| invalid("insert values too large"))?;
                        if row.insert(c.clone(), value).is_some() {
                            fail!("duplicate column")
                        }
                    }
                    self.need(")")?;
                    rows.push(V::Object(row));
                    if !self.eat(",") {
                        break;
                    }
                }
                if op == "upsert" || self.eat("on") {
                    let mut q = json!({"op":"upsert","table":t});
                    if op == "insert" {
                        self.need("conflict")?;
                        if self.eat("(") {
                            q["target"] = json!(self.list()?);
                            self.need(")")?;
                        }
                        self.need("do")?;
                        if self.eat("nothing") {
                            q["nothing"] = json!(true);
                            if q.get("target").is_none() {
                                q["any"] = json!(true);
                            }
                        } else {
                            if q.get("target").is_none() {
                                fail!("update requires conflict columns")
                            }
                            self.need("update")?;
                            self.need("set")?;
                            let mut set = Vec::new();
                            loop {
                                let c = name(&self.next()?)?;
                                self.need("=")?;
                                self.need(&format!("excluded.{c}"))?;
                                set.push(c);
                                if !self.eat(",") {
                                    break;
                                }
                            }
                            q["set"] = json!(set);
                        }
                    }
                    if rows.len() == 1 {
                        q["row"] = rows.remove(0)
                    } else {
                        q["rows"] = V::Array(rows)
                    }
                    return Ok(q);
                }
                let mut q = json!({"op":"insert","table":t});
                if rows.len() == 1 {
                    q["row"] = rows.pop().unwrap();
                    return self.returning(q);
                } else {
                    q["op"] = json!("insert_many");
                    q["rows"] = V::Array(rows);
                }
                q
            }
            "update" => {
                let t = self.identifier()?;
                if self.eat("as") {
                    return self.set_mutation(t, false);
                }
                self.need("set")?;
                let assignments = self.pos;
                // Keep the optimized integer increment and guarded decrement commands.
                if self.words.get(self.pos + 1).is_some_and(|s| s == "=")
                    && self
                        .words
                        .get(self.pos + 2)
                        .is_some_and(|s| s == self.peek())
                    && self.words.get(self.pos + 3).is_some_and(|s| {
                        (s == "+"
                            && self
                                .words
                                .get(self.pos + 4)
                                .is_some_and(|v| scalar::literal(v))
                            && self.words.get(self.pos + 5).is_some_and(|v| v == "where"))
                            || (s.starts_with('-')
                                && self.words[self.pos..]
                                    .windows(3)
                                    .any(|w| w[0] == "and" && w[1] == self.peek() && w[2] == ">="))
                    })
                {
                    let column = self.next()?;
                    self.need("=")?;
                    self.need(&column)?;
                    if self.eat("+") {
                        let amount = self.val()?;
                        return self.mutation_target(
                            json!({"op":"increment","table":t,"column":column,"amount":amount}),
                        );
                    }
                    // The lexer keeps a leading minus with a numeric literal.
                    let amount = if self.eat("-") {
                        self.val()?
                    } else {
                        let token = self.next()?;
                        let n = token[1..]
                            .parse::<i64>()
                            .map_err(|_| invalid("expected decrement quantity"))?;
                        json!(n)
                    };
                    let q = self.mutation_target(
                        json!({"op":"decrement","table":t,"column":column,"amount":amount}),
                    )?;
                    self.need("and")?;
                    self.need(&column)?;
                    self.need(">=")?;
                    if self.val()? != amount {
                        fail!("decrement and guard must match")
                    }
                    return Ok(q);
                }
                let mut row = Row::new();
                loop {
                    let k = self.identifier()?;
                    self.need("=")?;
                    if !scalar::literal(self.peek())
                        || !self
                            .words
                            .get(self.pos + 1)
                            .is_some_and(|s| matches!(s.as_str(), "," | "where"))
                    {
                        self.pos = assignments;
                        return self.set_assignments(json!({"op":"update_set","table":t}), false);
                    }
                    if row.insert(k, self.val()?).is_some() {
                        fail!("duplicate column")
                    }
                    if !self.eat(",") {
                        break;
                    }
                }
                self.mutation_target(json!({"op":"update","table":t,"row":row}))?
            }
            "delete" => return self.delete(false),
            "select" => return self.set_select(0),
            "with" => return self.cte(),
            "explain" => {
                if self.eat("analyze") {
                    self.need("select")?;
                    let mut q = self.select(true, 0)?;
                    q["analyze"] = json!(true);
                    return Ok(q);
                }
                if self.eat("delete") {
                    return self.delete(true);
                } else {
                    self.need("select")?;
                    return self.select(true, 0);
                }
            }
            "alter" => {
                self.need("user")?;
                let user = self.next()?.trim_start_matches('\'').to_string();
                if self.eat("revoke") {
                    self.need("sessions")?;
                    json!({"op":"revoke_sessions","user":user})
                } else if self.eat("identified") {
                    self.need("by")?;
                    if !self.peek().starts_with('@') {
                        fail!("bind password")
                    }
                    json!({"op":"password","user":user,"password":self.val()?})
                } else {
                    let action = self.next()?;
                    if !matches!(action.as_str(), "disable" | "enable") {
                        fail!("unsupported ALTER")
                    }
                    json!({"op":action,"user":user})
                }
            }
            "show" if self.peek() == "grants" || self.peek() == "effective" => {
                self.eat("effective");
                if !self.eat("permissions") {
                    self.need("grants")?;
                }
                self.need("for")?;
                json!({"op":"grants","user":self.next()?.trim_start_matches('\'')})
            }
            "show" if self.eat("procedures") => json!({"op":"procedures"}),
            "describe" => {
                self.need("procedure")?;
                json!({"op":"describe_procedure","name":self.next()?})
            }
            "show" => {
                json!({"op":match self.next()?.as_str(){"users"=>"users","webhooks"=>"hooks","tables"=>"list",_=>fail!("unsupported SHOW")}})
            }
            _ => fail!("unsupported SQL"),
        })
    }
    fn delete(&mut self, preview: bool) -> Result<V> {
        self.need("from")?;
        let t = self.identifier()?;
        if !preview && self.eat("as") {
            return self.set_mutation(t, true);
        }
        if !preview {
            return self.mutation_target(json!({"op":"delete","table":t}));
        }
        let (pk, id) = self.primary()?;
        Ok(json!({"op":"preview","table":t,"pk":pk,"id":id}))
    }
    fn guard(&mut self, create: bool) -> Result<bool> {
        if !self.eat("if") {
            return Ok(false);
        }
        if create {
            self.need("not")?;
        }
        self.need("exists")?;
        Ok(true)
    }
    fn check_expr(&mut self, min: u8, depth: usize) -> Result<Expr> {
        if depth > 32 {
            fail!("check depth")
        }
        let mut left = if self.eat("(") {
            let v = self.check_expr(0, depth + 1)?;
            self.need(")")?;
            v
        } else if self.eat("not") {
            Expr::Op("not".into(), vec![self.check_expr(3, depth + 1)?])
        } else if matches!(
            self.peek(),
            "length" | "char_length" | "jsonb_typeof" | "jsonb_array_length"
        ) {
            let f = self.next()?;
            self.need("(")?;
            let arg = self.check_expr(0, depth + 1)?;
            self.need(")")?;
            Expr::Op(f, vec![arg])
        } else if !matches!(self.peek(), "true" | "false" | "null")
            && self
                .peek()
                .starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        {
            Expr::Col(name(&self.next()?)?)
        } else {
            Expr::Val(self.val()?)
        };
        let mut steps = 0;
        loop {
            let rank = match self.peek() {
                "or" => 1,
                "and" => 2,
                "is" | "in" | "=" | "!=" | "<>" | "<" | ">" | "<=" | ">=" => 3,
                _ => break,
            };
            if rank < min {
                break;
            }
            steps += 1;
            if steps > 32 {
                fail!("check expression too long")
            }
            let op = self.next()?;
            left = match op.as_str() {
                "is" => {
                    let neg = self.eat("not");
                    self.need("null")?;
                    Expr::Op(
                        if neg { "is_not_null" } else { "is_null" }.into(),
                        vec![left],
                    )
                }
                "in" => {
                    self.need("(")?;
                    let mut values = vec![left];
                    loop {
                        values.push(Expr::Val(self.val()?));
                        if !self.eat(",") {
                            break;
                        }
                    }
                    self.need(")")?;
                    Expr::Op(op, values)
                }
                _ => Expr::Op(op, vec![left, self.check_expr(rank + 1, depth + 1)?]),
            }
        }
        Ok(left)
    }
    fn foreign_clause(&mut self, label: Option<String>) -> Result<Foreign> {
        self.need("key")?;
        self.need("(")?;
        let col = self.list()?.join(",");
        self.need(")")?;
        self.references(col, label)
    }
    fn references(&mut self, col: String, label: Option<String>) -> Result<Foreign> {
        self.need("references")?;
        let parent = self.identifier()?;
        self.need("(")?;
        let target = self.identifiers()?.join(",");
        self.need(")")?;
        let mut action = "restrict".to_string();
        let (mut update, mut delete) = (None, None);
        while self.eat("on") {
            if self.eat("update") {
                if update.is_some() {
                    fail!("duplicate on update")
                }
                update = Some(if self.eat("cascade") {
                    true
                } else {
                    self.need("restrict")?;
                    false
                });
            } else {
                self.need("delete")?;
                if delete.replace(true).is_some() {
                    fail!("duplicate on delete")
                }
                action = self.next()?;
                if action == "set" {
                    self.need("null")?;
                    action = "set null".into()
                }
            }
        }
        Ok(Foreign {
            name: label,
            update_cascade: update.unwrap_or(false),
            col,
            parent,
            target,
            action,
        })
    }
    fn check_clause(&mut self, s: &mut Schema) -> Result<()> {
        self.need("(")?;
        s.rules.checks.push(self.check_expr(0, 0)?);
        self.need(")")
    }
    fn column(&mut self, s: &mut Schema) -> Result<()> {
        let c = name(&self.next()?)?;
        let mut ty = self.next()?;
        if ty == "enum" {
            self.need("(")?;
            let labels = s.rules.enums.entry(c.clone()).or_default();
            loop {
                let value = self.val()?;
                if !labels.insert(
                    value
                        .as_str()
                        .ok_or_else(|| invalid("enum label"))?
                        .to_owned(),
                ) {
                    fail!("duplicate enum label")
                }
                if !self.eat(",") {
                    break;
                }
            }
            self.need(")")?;
            ty = "text".into()
        } else if matches!(ty.as_str(), "serial" | "bigserial") {
            s.rules.generate.insert(c.clone(), "identity".into());
            s.required.insert(c.clone());
            ty = if ty == "serial" { "int" } else { "bigint" }.into()
        }
        if !matches!(
            ty.as_str(),
            "int"
                | "bigint"
                | "boolean"
                | "bool"
                | "decimal"
                | "double"
                | "uuid"
                | "varchar"
                | "text"
                | "date"
                | "datetime"
                | "timestamp"
                | "json"
                | "binary"
                | "blob"
        ) {
            fail!("unsupported type")
        }
        if self.eat("(") {
            let n = self.next()?.parse::<u32>().map_err(|_| invalid("size"))?;
            let scale = if self.eat(",") {
                self.next()?.parse::<u32>().map_err(|_| invalid("scale"))?
            } else {
                0
            };
            if n == 0 || scale > n || ty == "decimal" && n > 1000 {
                fail!("invalid precision")
            }
            self.need(")")?;
            s.sizes.insert(c.clone(), (n, scale));
        }
        if s.fields.insert(c.clone(), ty).is_some() {
            fail!("duplicate column")
        }
        loop {
            if self.eat("primary") {
                self.need("key")?;
                if !s.pk.is_empty() {
                    fail!("duplicate primary key")
                }
                s.pk = c.clone()
            } else if self.eat("not") {
                self.need("null")?;
                s.required.insert(c.clone());
            } else if self.eat("check") {
                self.check_clause(s)?;
            } else if matches!(self.peek(), "references" | "constraint") {
                let label = if self.eat("constraint") {
                    Some(name(&self.next()?)?)
                } else {
                    None
                };
                s.foreign.push(self.references(c.clone(), label)?);
            } else if self.eat("generated") {
                if self.eat("always") {
                    self.need("as")?;
                    self.need("rowversion")?;
                    if s.rules.row_version.replace(c.clone()).is_some() {
                        fail!("duplicate rowversion")
                    }
                    s.required.insert(c.clone());
                    continue;
                }
                self.need("by")?;
                self.need("default")?;
                self.need("as")?;
                self.need("identity")?;
                if s.rules
                    .generate
                    .insert(c.clone(), "identity".into())
                    .is_some()
                {
                    fail!("duplicate generator")
                }
                s.required.insert(c.clone());
            } else if self.eat("default") {
                if s.rules.generate.contains_key(&c) || s.defaults.contains_key(&c) {
                    fail!("duplicate default")
                }
                if matches!(
                    self.peek(),
                    "now"
                        | "current_timestamp"
                        | "current_date"
                        | "gen_random_uuid"
                        | "uuid"
                        | "nextval"
                ) {
                    let kind = self.next()?;
                    let generator = match kind.as_str() {
                        "current_timestamp" => "now".into(),
                        "current_date" => "date".into(),
                        "nextval" => {
                            self.need("(")?;
                            let id = self.val()?;
                            self.need(")")?;
                            format!(
                                "sequence:{}",
                                id.as_str().ok_or_else(|| invalid("sequence name"))?
                            )
                        }
                        _ => {
                            self.need("(")?;
                            self.need(")")?;
                            if kind == "now" { "now" } else { "uuid" }.into()
                        }
                    };
                    s.rules.generate.insert(c.clone(), generator);
                } else if s.defaults.insert(c.clone(), self.val()?).is_some() {
                    fail!("duplicate default")
                }
            } else if self.eat("unique") {
                s.unique.insert(c.clone());
            } else {
                break;
            }
        }

        Ok(())
    }
    fn create(&mut self) -> Result<V> {
        let kind = self.next()?;
        if kind == "view" {
            let guard = self.guard(true)?;
            let id = self.identifier()?;
            self.need("as")?;
            let start = self.pos;
            self.need("select")?;
            let query = self.set_select(0)?;
            // Freeze only referenced scalar parameters. Render from lexer tokens
            // and require an identical parse, including strings and quoted names.
            let mut sql = String::new();
            for word in &self.words[start..self.pos] {
                if !sql.is_empty() {
                    sql.push(' ');
                }
                if let Some(p) = word.strip_prefix('@') {
                    match self.args.and_then(|a| a.get(p)) {
                        Some(V::String(s)) => sql.push_str(&format!("'{}'", s.replace('\'', "''"))),
                        Some(v) if !v.is_object() && !v.is_array() => sql.push_str(&v.to_string()),
                        _ => fail!("views require scalar parameter values"),
                    }
                } else if let Some(s) = word.strip_prefix('\'') {
                    sql.push_str(&format!("'{}'", s.replace('\'', "''")));
                } else {
                    sql.push_str(word);
                    if word.starts_with('"') {
                        sql.push('"');
                    }
                }
                if sql.len() > 65536 {
                    fail!("view definition exceeds 64 KiB")
                }
            }
            if parse(&sql, &V::Null)? != query {
                fail!("view parameters must be scalar literals")
            }
            return Ok(json!({"op":"create_view","name":id,"sql":sql,"if_not_exists":guard}));
        }
        let guard = matches!(kind.as_str(), "database" | "table" | "collection" | "index")
            && self.guard(true)?;
        let t = self.next()?;
        let mut result = match kind.as_str() {
            "sequence" => {
                let start = if self.eat("start") {
                    self.eat("with");
                    self.val()?
                } else {
                    json!(1)
                };
                json!({"op":"create_sequence","table":t,"start":start})
            }
            "procedure" => return self.procedure(t),
            "role" => json!({"op":"role","user":t}),
            "database" => json!({"op":"database","name":t}),
            "collection" => json!({"op":"collection","table":t}),
            "user" => {
                self.need("identified")?;
                self.need("by")?;
                if !self.peek().starts_with('@') {
                    fail!("bind password")
                }
                json!({"op":"user","user":t.trim_start_matches('\''),"password":self.val()?})
            }
            "index" => {
                self.need("on")?;
                let tab = self.next()?;
                self.need("(")?;
                let cols = self.list()?;
                self.need(")")?;
                json!({"op":"index","index":t,"table":tab,"column":cols.join(",")})
            }
            "table" => {
                let mut s = Schema::default();
                self.need("(")?;
                loop {
                    let label = if self.eat("constraint") {
                        Some(name(&self.next()?)?)
                    } else {
                        None
                    };
                    if label.is_some() && !matches!(self.peek(), "foreign" | "check") {
                        fail!("expected FOREIGN KEY or CHECK")
                    }
                    if self.eat("check") {
                        if let Some(label) = label
                            && s.rules
                                .check_names
                                .insert(label, s.rules.checks.len())
                                .is_some()
                        {
                            fail!("duplicate check name")
                        }
                        self.check_clause(&mut s)?;
                    } else if self.eat("foreign") {
                        s.foreign.push(self.foreign_clause(label)?);
                    } else if self.eat("primary") {
                        self.need("key")?;
                        self.need("(")?;
                        if !s.pk.is_empty() {
                            fail!("duplicate primary key")
                        }
                        s.pk = self.list()?.join(",");
                        self.need(")")?;
                    } else if self.eat("unique") {
                        self.need("(")?;
                        s.unique.insert(self.list()?.join(","));
                        self.need(")")?;
                    } else {
                        self.column(&mut s)?;
                    }
                    if !self.eat(",") {
                        break;
                    }
                }
                self.need(")")?;
                s.required.extend(s.pk.split(',').map(String::from));
                json!({"op":"create","table":t,"schema":s})
            }
            "webhook" => {
                self.need("on")?;
                let tab = self.next()?;
                self.need("after")?;
                self.need("insert")?;
                let mut h = json!({"op":"hook","name":t,"table":tab});
                if self.eat("when") {
                    self.need("contains")?;
                    self.need("(")?;
                    self.need("new.name")?;
                    self.need(",")?;
                    h["contains"] = self.val()?;
                    self.need(",")?;
                    self.need("'ignore_case")?;
                    self.need(")")?;
                    if self.eat("and") {
                        self.need("new.purchaseprice")?;
                        self.need("<")?;
                        h["below"] = self.val()?;
                    }
                }
                self.need("destination")?;
                h["destination"] = json!(self.next()?);
                h
            }
            _ => fail!("unsupported CREATE"),
        };
        if guard {
            result["if_not_exists"] = json!(true);
        }
        Ok(result)
    }
    fn alias(&mut self) -> Result<Option<String>> {
        if self.eat("as") {
            return Ok(Some(self.identifier()?));
        }
        if matches!(
            self.peek(),
            "" | ";"
                | ")"
                | "where"
                | "group"
                | "union"
                | "intersect"
                | "except"
                | "having"
                | "order"
                | "limit"
                | "offset"
                | "inner"
                | "left"
                | "on"
                | "join"
        ) {
            Ok(None)
        } else {
            Ok(Some(name(&self.identifier()?)?))
        }
    }
    // Parse a deliberately closed grammar. The catalog checks names, binding,
    // schema and limits also for direct structured definitions.
    fn procedure(&mut self, id: String) -> Result<V> {
        self.need("(")?;
        let params = self.list()?;
        self.need(")")?;
        self.need("as")?;
        self.need("begin")?;
        let mut steps = vec![];
        while !self.eat("end") {
            if steps.len() >= 8 {
                fail!("too many procedure steps")
            }
            let kind = self.next()?;
            let (table, columns, values) = match kind.as_str() {
                "select" => {
                    let cols = self.list()?;
                    self.need("from")?;
                    (self.next()?, cols, vec![])
                }
                "insert" => {
                    self.need("into")?;
                    let t = self.next()?;
                    self.need("(")?;
                    let cols = self.list()?;
                    self.need(")")?;
                    self.need("values")?;
                    self.need("(")?;
                    let vals = self.list()?;
                    self.need(")")?;
                    (t, cols, vals)
                }
                "update" => {
                    let t = self.next()?;
                    self.need("set")?;
                    let (mut cols, mut vals) = (vec![], vec![]);
                    loop {
                        cols.push(self.next()?);
                        self.need("=")?;
                        vals.push(self.next()?);
                        if !self.eat(",") {
                            break;
                        }
                    }
                    (t, cols, vals)
                }
                _ => fail!("unsupported procedure step"),
            };
            let key = if kind == "insert" {
                None
            } else {
                self.need("where")?;
                let col = self.next()?;
                self.need("=")?;
                Some([col, self.next()?])
            };
            self.need(";")?;
            steps.push(
                json!({"kind":kind,"table":table,"columns":columns,"values":values,"key":key}),
            );
        }
        Ok(json!({"op":"create_procedure","name":id,"definition":{"params":params,"steps":steps}}))
    }
    fn set_select(&mut self, depth: u8) -> Result<V> {
        let mut left = self.select(false, depth)?;
        if matches!(self.peek(), "union" | "intersect" | "except") {
            let kind = self.next()?;
            left["set_op"] = json!(kind);
            if kind != "union" && self.peek() == "all" {
                fail!("ALL requires UNION")
            }
            let all = self.eat("all");
            self.need("select")?;
            let mut right = self.select(false, depth)?;
            if left.get("row_number").is_some() || right.get("row_number").is_some() {
                fail!("window over set operation")
            }
            for field in ["order", "limit", "offset", "set_count"] {
                if left.get(field).is_some() || (field == "set_count" && right.get(field).is_some())
                {
                    fail!("order or paginate the complete union")
                }
                if let Some(value) = right.as_object_mut().and_then(|o| o.remove(field)) {
                    left[field] = value;
                }
            }
            left["union"] = right;
            left["union_all"] = json!(all);
        }
        Ok(left)
    }
    // Inline one projection/filter CTE. Keep the source column check even
    // when the consumer only counts rows, and never leak omitted columns.
    fn cte(&mut self) -> Result<V> {
        let label = name(&self.identifier()?)?;
        self.need("as")?;
        self.need("(")?;
        self.need("select")?;
        let mut source = self.select(false, 1)?;
        self.need(")")?;
        self.need("select")?;
        let mut outer = self.select(false, 0)?;
        if source["alias"].is_string()
            || outer["alias"].is_string()
            || outer["table"] != label
            || source["table"] == label
            || [
                "join",
                "group",
                "distinct",
                "order",
                "offset",
                "limit",
                "set_count",
                "row_number",
            ]
            .iter()
            .any(|k| source.get(k).is_some())
            || ["join", "set_count"].iter().any(|k| outer.get(k).is_some())
        {
            fail!("expected a single nonrecursive projection CTE")
        }
        let mut fields = std::collections::BTreeSet::new();
        for col in source["cols"]
            .as_array()
            .ok_or_else(|| invalid("CTE projection"))?
        {
            let field = name(text(col, "col")?)?;
            if col["fn"] != "" || col["as"] != field || !fields.insert(field) {
                fail!("expected unique CTE columns")
            }
        }
        for col in outer["cols"]
            .as_array()
            .ok_or_else(|| invalid("CTE columns"))?
        {
            if !(fields.contains(text(col, "col")?) || col["col"] == "*" && col["fn"] == "count") {
                fail!("unknown CTE column")
            }
        }
        for pred in outer["where"].as_array().into_iter().flatten() {
            if !fields.contains(pred[0].as_str().unwrap_or_default()) {
                fail!("unknown CTE predicate")
            }
        }
        for col in outer["group"].as_array().into_iter().flatten() {
            if !fields.contains(col.as_str().unwrap_or_default()) {
                fail!("unknown CTE grouping")
            }
        }
        outer["table"] = source["table"].take();
        outer["cte_columns"] = json!(fields);
        Self::conjoin(&mut outer, source)?;
        Ok(outer)
    }
    fn conjoin(q: &mut V, mut extra: V) -> Result<()> {
        if extra.get("where").is_none() {
            return Ok(());
        }
        if q.get("where").is_none() {
            q["where"] = extra["where"].take();
            if extra.get("logic").is_some() {
                q["logic"] = extra["logic"].take();
            }
            return Ok(());
        }
        if q.get("logic").is_some() || extra.get("logic").is_some() {
            let mut program = Vec::new();
            for part in [&*q, &extra] {
                if let Some(logic) = part["logic"].as_array() {
                    program.extend_from_slice(logic);
                } else {
                    for (n, _) in part["where"]
                        .as_array()
                        .ok_or_else(|| invalid("predicate"))?
                        .iter()
                        .enumerate()
                    {
                        program.push(json!(0));
                        if n > 0 {
                            program.push(json!(2));
                        }
                    }
                }
            }
            program.push(json!(2));
            q["logic"] = V::Array(program);
        }
        q["where"]
            .as_array_mut()
            .ok_or_else(|| invalid("predicate"))?
            .append(
                extra["where"]
                    .as_array_mut()
                    .ok_or_else(|| invalid("predicate"))?,
            );
        Ok(())
    }
    fn select(&mut self, explain: bool, depth: u8) -> Result<V> {
        let distinct = self.eat("distinct");
        let mut cols = vec![];
        let mut filtered = json!({});
        let mut numbering = None;
        loop {
            if self.scalar_start() {
                let expr = self.scalar_expr(0, 0)?;
                let alias = if self.eat("as") {
                    self.identifier()?
                } else {
                    format!("expr{}", cols.len() + 1)
                };
                cols.push(json!({"col":"$expr","fn":"expr","as":alias,"expr":expr}));
                if self.eat(",") {
                    continue;
                }
                break;
            }
            let mut col = self.identifier()?;
            let mut fun = String::new();
            let window = col == "row_number" && self.peek() == "(";
            if window {
                if depth != 0 || numbering.is_some() || distinct {
                    fail!("unsupported window")
                }
                self.need("(")?;
                self.need(")")?;
                self.need("over")?;
                self.need("(")?;
                self.need("order")?;
                self.need("by")?;
                col = self.identifier()?;
                let desc = self.eat("desc");
                if !desc {
                    self.eat("asc");
                }
                self.need(")")?;
                numbering = Some((cols.len(), desc));
            } else if self.eat("(") {
                fun = col;
                if fun == "count" && self.eat("distinct") {
                    fun = "count_distinct".into();
                }
                if matches!(fun.as_str(), "sum" | "avg" | "min" | "max" | "sum_zero")
                    && self.scalar_start()
                {
                    let expr = self.scalar_expr(0, 0)?;
                    self.need(")")?;
                    let alias = if self.eat("as") {
                        self.identifier()?
                    } else {
                        format!("{fun}_expr{}", cols.len() + 1)
                    };
                    cols.push(json!({"col":"$expr","fn":fun,"as":alias,"expr":expr}));
                    if self.eat(",") {
                        continue;
                    }
                    break;
                }
                col = self.identifier()?;
                self.need(")")?;
                if self.eat("filter") {
                    if fun != "count" || !cols.is_empty() || filtered.get("where").is_some() {
                        fail!("FILTER requires a single COUNT")
                    }
                    self.need("(")?;
                    if self.peek() != "where" {
                        fail!("expected WHERE in FILTER")
                    }
                    self.filter(&mut filtered, depth)?;
                    self.need(")")?;
                }
            }
            let alias = if self.eat("as") {
                self.identifier()?
            } else if window {
                "row_number".into()
            } else if fun.is_empty() {
                col.clone()
            } else {
                format!("{fun}({col})")
            };
            cols.push(json!({"col":col,"fn":fun,"as":alias}));
            if !self.eat(",") {
                break;
            }
        }
        self.need("from")?;
        if self.eat("(") {
            if filtered.get("where").is_some()
                || depth != 0
                || explain
                || distinct
                || cols.len() != 1
                || cols[0]["fn"] != "count"
                || cols[0]["col"] != "*"
            {
                fail!("only COUNT(*) over a set is supported")
            }
            self.need("select")?;
            let mut inner = self.set_select(1)?;
            self.need(")")?;
            self.alias()?;
            inner["set_count"] = cols[0]["as"].clone();
            return Ok(inner);
        }
        let t = self.identifier()?;
        let alias = self.alias()?;
        let mut q =
            json!({"op":if explain{"explain"}else{"select"},"table":t,"cols":cols,"alias":alias});
        let mut joins = Vec::new();
        while matches!(self.peek(), "inner" | "left" | "join") {
            if joins.len() >= 7 {
                fail!("at most eight joined tables")
            }
            let left = self.eat("left");
            if !left {
                self.eat("inner");
            }
            self.need("join")?;
            let join = self.identifier()?;
            let alias = self.alias()?;
            self.need("on")?;
            let a = self.identifier()?;
            self.need("=")?;
            let b = self.identifier()?;
            let mut link = json!({"table":join,"alias":alias,"a":a,"b":b,"left":left});
            let mut terms = Vec::new();
            while self.eat("and") {
                if terms.len() >= 31 {
                    fail!("too many join conditions")
                }
                terms.push(json!([self.next()?, self.next()?, self.next()?]));
            }
            if !terms.is_empty() {
                link["terms"] = V::Array(terms);
            }
            joins.push(link);
        }
        if joins.len() == 1 {
            q["join"] = joins.remove(0);
        } else if !joins.is_empty() {
            q["join"] = V::Array(joins);
        }
        if distinct {
            q["distinct"] = json!(true);
        }
        self.filter(&mut q, depth)?;
        let mut q = self.select_tail(q)?;
        if filtered.get("where").is_some() {
            if cols.len() != 1 || q.get("group").is_some() {
                fail!("FILTER requires one ungrouped COUNT")
            }
            Self::conjoin(&mut q, filtered)?;
        }
        if let Some((index, desc)) = numbering {
            let alias = text(&cols[index], "as")?;
            let expected = json!([[alias, false]]);
            if q.get("group").is_some()
                || q.get("order").is_some_and(|o| o != &expected)
                || cols.iter().any(|c| c["fn"] != "" || c["col"] == "*")
                || cols.iter().filter(|c| c["as"] == alias).count() != 1
            {
                fail!("order by the row number ascending")
            }
            q["order"] = json!([[alias, desc]]);
            q["row_number"] = json!(alias);
        }
        Ok(q)
    }
    fn returning(&mut self, mut q: V) -> Result<V> {
        if self.eat("returning") {
            q["returning"] = json!(name(&self.next()?)?);
        }
        Ok(q)
    }
    fn set_mutation(&mut self, table: String, delete: bool) -> Result<V> {
        let alias = name(&self.next()?)?;
        let q =
            json!({"op":if delete {"delete_set"} else {"update_set"}, "table":table,"alias":alias});
        if !delete {
            self.need("set")?;
        }
        self.set_assignments(q, delete)
    }
    fn set_assignments(&mut self, mut q: V, delete: bool) -> Result<V> {
        if !delete {
            let mut computed = serde_json::Map::new();
            let mut row = serde_json::Map::new();
            let mut add = serde_json::Map::new();
            let mut budget = crate::commit::JsonBudget(crate::storage::MAX);
            loop {
                let col = name(&self.next()?)?;
                self.need("=")?;
                if row.contains_key(&col) || add.contains_key(&col) || computed.contains_key(&col) {
                    fail!("duplicate assignment")
                }
                let mut expr = self.scalar_expr(0, 0)?;
                let (target, value) = if expr[0] == "val" {
                    (&mut row, expr[1].take())
                } else if expr[0] == "+"
                    && expr[1][0] == "field"
                    && expr[2][0] == "val"
                    && q["alias"]
                        .as_str()
                        .is_some_and(|alias| expr[1][1] == format!("{alias}.{col}"))
                {
                    (&mut add, expr[2][1].take())
                } else {
                    (&mut computed, expr)
                };
                serde_json::to_writer(&mut budget, &(&col, &value))
                    .map_err(|_| invalid("set assignments too large"))?;
                target.insert(col, value);
                if !self.eat(",") {
                    break;
                }
            }
            q["row"] = V::Object(row);
            q["add"] = V::Object(add);
            if !computed.is_empty() {
                q["computed"] = V::Object(computed);
            }
        }
        if q.get("alias").is_some() && self.eat("all") {
            q["all"] = json!(true);
        } else {
            self.filter(&mut q, 3)?;
            if q.get("where").is_none() {
                fail!("set mutation requires WHERE or ALL")
            }
        }
        if self.eat("limit") {
            q["batch_limit"] = self.val()?;
        }
        if delete { Ok(q) } else { self.returning(q) }
    }
    fn parenthesized_operand(&self) -> bool {
        let mut depth = 0;
        for (i, s) in self.words.iter().enumerate().skip(self.pos) {
            match s.as_str() {
                "(" => depth += 1,
                ")" => {
                    depth -= 1;
                    if depth == 0 {
                        return self.words.get(i + 1).is_some_and(|s| {
                            matches!(
                                s.as_str(),
                                "+" | "-"
                                    | "*"
                                    | "/"
                                    | "%"
                                    | "="
                                    | "!="
                                    | "<>"
                                    | "<"
                                    | ">"
                                    | "<="
                                    | ">="
                                    | "is"
                                    | "between"
                            ) || s.starts_with('-')
                        });
                    }
                }
                _ => {}
            }
        }
        false
    }
    fn filter(&mut self, q: &mut V, depth: u8) -> Result<()> {
        if self.eat("where") {
            let mut predicates = vec![];
            // Postfix bytecode. Zero consumes a predicate, 1 means OR, 2 means AND.
            let mut logic = Vec::<u8>::new();
            let mut operators = Vec::<u8>::new();
            loop {
                while self.peek() == "(" && !self.parenthesized_operand() {
                    self.need("(")?;
                    if operators.len() >= 32 {
                        fail!("predicate depth")
                    }
                    operators.push(0);
                }
                let before = predicates.len();
                if matches!(self.peek(), "exists" | "not") {
                    let invert = self.eat("not");
                    self.need("exists")?;
                    self.need("(")?;
                    self.need("select")?;
                    self.need("1")?;
                    self.need("from")?;
                    let table = self.next()?;
                    let alias = self
                        .alias()?
                        .unwrap_or_else(|| table.rsplit('.').next().unwrap_or("").into());
                    self.need("where")?;
                    let inner = self.next()?;
                    self.need("=")?;
                    let outer = self.next()?;
                    self.need(")")?;
                    let col = name(
                        inner
                            .strip_prefix(&format!("{alias}."))
                            .ok_or_else(|| invalid("qualify the inner key"))?,
                    )?;
                    if !outer.contains('.') || outer.starts_with(&format!("{alias}.")) {
                        fail!("qualify the outer key")
                    }
                    predicates
                        .push(json!([outer,"exists",{"table":table,"column":col,"not":invert}]));
                } else {
                    let c = if self.words.get(self.pos + 1).is_some_and(|s| {
                        matches!(
                            s.as_str(),
                            "=" | "<>"
                                | "!="
                                | "<"
                                | ">"
                                | "<="
                                | ">="
                                | "is"
                                | "like"
                                | "ilike"
                                | "in"
                                | "between"
                                | ":"
                        )
                    }) {
                        V::String(self.identifier()?)
                    } else {
                        let c = self.scalar_expr(4, 0)?;
                        if c[0] == "field" { c[1].clone() } else { c }
                    };
                    let mut op = self.next()?;
                    if matches!(op.as_str(), "in_select" | "exists") {
                        fail!("expected operator")
                    }
                    let v = if op == ":" {
                        self.need(":")?;
                        self.need("jsonb")?;
                        self.need("?")?;
                        op = "jsonb_has".into();
                        self.val()?
                    } else if op == "between" {
                        predicates.push(json!([c, ">=", self.val()?]));
                        self.need("and")?;
                        op = "<=".into();
                        self.val()?
                    } else if op == "not" {
                        op = if self.eat("ilike") {
                            "not ilike".into()
                        } else {
                            self.need("like")?;
                            "not like".into()
                        };
                        self.val()?
                    } else if op == "in" {
                        self.need("(")?;
                        if self.eat("select") {
                            if depth >= 3 {
                                fail!("nested subquery")
                            }
                            let inner = self.select(false, depth + 1)?;
                            self.need(")")?;
                            op = "in_select".into();
                            inner
                        } else {
                            let mut values = Vec::new();
                            loop {
                                if values.len() == 128 {
                                    fail!("IN accepts up to 128 values")
                                }
                                values.push(self.val()?);
                                if !self.eat(",") {
                                    break;
                                }
                            }
                            self.need(")")?;
                            V::Array(values)
                        }
                    } else if op == "is" {
                        let n = self.eat("not");
                        self.need("null")?;
                        json!(n)
                    } else {
                        self.val()?
                    };
                    if matches!(op.as_str(), "like" | "ilike" | "not like" | "not ilike")
                        && self.eat("escape")
                    {
                        self.need("'\\")?;
                    }
                    predicates.push(json!([c, op, v]));
                }
                logic.push(0);
                if predicates.len() - before == 2 {
                    logic.extend([0, 2]);
                }
                while self.peek() == ")" && operators.contains(&0) {
                    self.need(")")?;
                    while let Some(op) = operators.pop() {
                        if op == 0 {
                            break;
                        }
                        logic.push(op);
                    }
                }
                let op = if self.eat("and") {
                    2
                } else if self.eat("or") {
                    1
                } else {
                    break;
                };
                while operators.last().is_some_and(|p| *p >= op) {
                    logic.push(operators.pop().ok_or_else(|| invalid("predicate"))?)
                }
                operators.push(op);
            }
            if operators.contains(&0) {
                fail!("unclosed predicate")
            }
            logic.extend(operators.into_iter().rev());
            if logic.contains(&1) {
                q["logic"] = json!(logic);
            }
            q["where"] = json!(predicates);
        }
        Ok(())
    }
    fn select_tail(&mut self, mut q: V) -> Result<V> {
        if self.eat("group") {
            self.need("by")?;
            q["group"] = json!(self.identifiers()?);
        }
        if self.eat("having") {
            let mut terms = Vec::new();
            loop {
                let mut alias = name(&self.next()?)?;
                if alias == "count" && self.eat("(") {
                    self.need("*")?;
                    self.need(")")?;
                    let columns = q["cols"]
                        .as_array_mut()
                        .ok_or_else(|| invalid("missing projection"))?;
                    if let Some(count) = columns
                        .iter()
                        .find(|c| c["fn"] == "count" && c["col"] == "*")
                    {
                        alias = text(count, "as")?.to_owned();
                    } else {
                        alias = "$count".into();
                        columns.push(json!({"col":"*","fn":"count","as":alias}));
                    }
                }
                let op = self.next()?;
                terms.push(json!([alias, op, self.val()?]));
                if !self.eat("and") {
                    break;
                }
            }
            q["having"] = V::Array(terms);
        }
        if self.eat("order") {
            self.need("by")?;
            let mut order = vec![];
            loop {
                let c = self.identifier()?;
                let desc = self.eat("desc");
                if !desc {
                    self.eat("asc");
                }
                order.push(json!([c, desc]));
                if !self.eat(",") {
                    break;
                }
            }
            q["order"] = json!(order)
        }
        if self.eat("limit") {
            q["limit"] = self.val()?;
        }
        if self.eat("offset") {
            q["offset"] = self.val()?;
        }
        Ok(q)
    }
}
