use crate::rules::Expr;
use crate::{Result, fail, model::*};
use serde_json::{Value as V, json};

struct Parser<'a> {
    words: Vec<String>,
    pos: usize,
    args: Option<&'a V>,
}
pub fn parse(sql: &str, args: &V) -> Result<V> {
    compile(sql, Some(args))
}
pub(crate) fn compile(sql: &str, args: Option<&V>) -> Result<V> {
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
        } else if c.is_ascii_alphanumeric() || "_@-".contains(c) {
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
    fn primary(&mut self) -> Result<(String, V)> {
        self.need("where")?;
        let k = self.next()?;
        self.need("=")?;
        Ok((k, self.val()?))
    }
    fn mutation_target(&mut self, mut q: V) -> Result<V> {
        let (first, value) = self.primary()?;
        let mut by = Row::new();
        while self.peek() == "and" && self.words.get(self.pos + 2).is_some_and(|s| s == "=") {
            self.need("and")?;
            let col = self.next()?;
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
                let t = self.next()?;
                if op == "insert" && self.eat("default") {
                    self.need("values")?;
                    return self.returning(json!({"op":"insert","table":t,"row":{}}));
                }
                self.need("(")?;
                let cols = self.list()?;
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
                let t = self.next()?;
                if self.eat("as") {
                    return self.set_mutation(t, false);
                }
                self.need("set")?;
                // Narrow arithmetic form. The guard must cover exactly the decrement.
                if self.words.get(self.pos + 1).is_some_and(|s| s == "=")
                    && self
                        .words
                        .get(self.pos + 2)
                        .is_some_and(|s| s == self.peek())
                    && self
                        .words
                        .get(self.pos + 3)
                        .is_some_and(|s| s == "+" || s.starts_with('-'))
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
                    let k = self.next()?;
                    self.need("=")?;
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
        let t = self.next()?;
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
        self.need("references")?;
        let parent = self.next()?;
        self.need("(")?;
        let target = self.list()?.join(",");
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
            return Ok(Some(self.next()?));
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
            Ok(Some(name(&self.next()?)?))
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
    fn select(&mut self, explain: bool, depth: u8) -> Result<V> {
        let distinct = self.eat("distinct");
        let mut cols = vec![];
        loop {
            let mut col = self.next()?;
            let mut fun = String::new();
            if self.eat("(") {
                fun = col;
                if fun == "count" && self.eat("distinct") {
                    fun = "count_distinct".into();
                }
                col = self.next()?;
                self.need(")")?;
            }
            let alias = if self.eat("as") {
                self.next()?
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
            if depth != 0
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
        let t = self.next()?;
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
            let join = self.next()?;
            let alias = self.alias()?;
            self.need("on")?;
            let a = self.next()?;
            self.need("=")?;
            let b = self.next()?;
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
        self.select_tail(q)
    }
    fn returning(&mut self, mut q: V) -> Result<V> {
        if self.eat("returning") {
            q["returning"] = json!(name(&self.next()?)?);
        }
        Ok(q)
    }
    fn set_mutation(&mut self, table: String, delete: bool) -> Result<V> {
        let alias = name(&self.next()?)?;
        let mut q =
            json!({"op":if delete {"delete_set"} else {"update_set"}, "table":table,"alias":alias});
        if !delete {
            self.need("set")?;
            let mut row = Row::new();
            let mut add = Row::new();
            let mut budget = crate::commit::JsonBudget(crate::storage::MAX);
            loop {
                let col = name(&self.next()?)?;
                self.need("=")?;
                if row.contains_key(&col) || add.contains_key(&col) {
                    fail!("duplicate assignment")
                }
                let target = if self.peek() == format!("{alias}.{col}") {
                    self.next()?;
                    self.need("+")?;
                    &mut add
                } else {
                    &mut row
                };
                let value = self.val()?;
                serde_json::to_writer(&mut budget, &(&col, &value))
                    .map_err(|_| invalid("set assignments too large"))?;
                target.insert(col, value);
                if !self.eat(",") {
                    break;
                }
            }
            q["row"] = json!(row);
            q["add"] = json!(add);
        }
        if self.eat("all") {
            q["all"] = json!(true);
        } else {
            self.filter(&mut q, 3)?;
            if q.get("where").is_none() {
                fail!("set mutation requires WHERE or ALL")
            }
        }
        if delete { Ok(q) } else { self.returning(q) }
    }
    fn filter(&mut self, q: &mut V, depth: u8) -> Result<()> {
        if self.eat("where") {
            let mut predicates = vec![];
            // Postfix bytecode. Zero consumes a predicate, 1 means OR, 2 means AND.
            let mut logic = Vec::<u8>::new();
            let mut operators = Vec::<u8>::new();
            loop {
                while self.eat("(") {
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
                    let c = self.next()?;
                    let mut op = self.next()?;
                    if matches!(op.as_str(), "in_select" | "exists") {
                        fail!("expected operator")
                    }
                    let v = if op == "between" {
                        predicates.push(json!([c, ">=", self.val()?]));
                        self.need("and")?;
                        op = "<=".into();
                        self.val()?
                    } else if op == "not" {
                        self.need("like")?;
                        op = "not like".into();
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
            q["group"] = json!(self.list()?);
            if self.eat("having") {
                let mut terms = Vec::new();
                loop {
                    let alias = name(&self.next()?)?;
                    let op = self.next()?;
                    terms.push(json!([alias, op, self.val()?]));
                    if !self.eat("and") {
                        break;
                    }
                }
                q["having"] = V::Array(terms);
            }
        }
        if self.eat("order") {
            self.need("by")?;
            let mut order = vec![];
            loop {
                let c = self.next()?;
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
