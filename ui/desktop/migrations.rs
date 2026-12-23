//! Offline Studio worker. One JSON request on stdin, no server, dispatchers or job recovery.
use pulsedb::{Database, Session};
use serde::Deserialize;
use serde_json::{Value as V, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, io, path::PathBuf};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    action: String,
    folder: PathBuf,
    password: String,
    plan: String,
    approval: String,
    backup: Option<PathBuf>,
}

fn digest(v: &V) -> String {
    hex::encode(Sha256::digest(v.to_string().as_bytes()))
}

fn plan(text: &str, history: &V) -> Result<Vec<V>> {
    let v: V = serde_json::from_str(text)?;
    let steps = match v {
        V::Array(a) => a,
        other => vec![other],
    };
    let applied = history.as_array().ok_or("Missing ledger")?;
    let mut pending = vec![];
    let mut previous = 0;
    for step in steps {
        let version = step["version"]
            .as_u64()
            .ok_or("Supply an integer version")?;
        let name = step["name"].as_str().ok_or("Supply a migration name")?;
        let statements = step["statements"]
            .as_array()
            .ok_or("Expected a statements array")?;
        if !(1..=4096).contains(&version)
            || version <= previous
            || step
                .as_object()
                .unwrap()
                .keys()
                .any(|k| !matches!(k.as_str(), "op" | "version" | "name" | "statements"))
            || (step.get("op").is_some() && step["op"] != "migrate")
            || !(1..=128).contains(&statements.len())
            || statements.iter().any(|s| !s.is_string())
            || step["statements"].to_string().len() > 1 << 20
        {
            return Err(
                "Use ordered migrate commands with 1–128 SQL strings per version (1 MiB maximum)"
                    .into(),
            );
        }
        previous = version;
        if let Some(record) = applied.get(version as usize - 1) {
            if record["name"] != name.to_ascii_lowercase()
                || record["checksum"] != digest(&step["statements"])
            {
                return Err(format!(
                    "Version {version} differs from applied history. Restore the original plan."
                )
                .into());
            }
        } else {
            let next = applied.len() + pending.len() + 1;
            if version as usize != next {
                return Err(format!("Expected version {next}, found {version}").into());
            }
            pending.push(
                json!({"op":"migrate","version":version,"name":name,"statements":statements}),
            );
        }
    }
    Ok(pending)
}

fn catalog(s: &mut Session) -> Result<V> {
    let mut out = json!({"databases":s.run(json!({"op":"databases"}))?});
    for t in s
        .run(json!({"op":"list"}))?
        .as_array()
        .ok_or("Missing table list")?
    {
        let name = t.as_str().ok_or("Missing table name")?;
        out[name] = json!({"schema": s.run(json!({"op":"describe","table":t}))?,
                           "indexes":s.run(json!({"op":"indexes","table":t}))?});
    }
    Ok(out)
}

fn diff(a: &V, b: &V, path: &str, lines: &mut Vec<String>) {
    if a == b {
        return;
    }
    if let (Some(left), Some(right)) = (a.as_object(), b.as_object()) {
        for k in left.keys().chain(right.keys()).collect::<BTreeSet<_>>() {
            let field = if path.is_empty() {
                k.clone()
            } else {
                format!("{path} / {k}")
            };
            match (left.get(k), right.get(k)) {
                (Some(x), Some(y)) => diff(x, y, &field, lines),
                (Some(x), None) => lines.push(format!("− {field}   {x}")),
                (None, Some(y)) => lines.push(format!("+ {field}   {y}")),
                _ => unreachable!(),
            }
        }
    } else {
        lines.push(format!("~ {path}   {a} → {b}"));
    }
}

fn rehearse(source: &Session, password: &str, pending: &[V]) -> Result<(V, String)> {
    let temp = tempfile::Builder::new()
        .prefix("pulse-rehearsal-")
        .tempdir()?;
    let copy = temp.path().join("store");
    source.backup(&copy)?;
    let db = Database::open(&copy)?;
    let mut s = db.login("admin", password)?;
    if s.run(json!({"op":"list_jobs"}))?
        .as_array()
        .ok_or("Missing job list")?
        .iter()
        .any(|j| matches!(j["state"].as_str(), Some("running" | "interrupted")))
    {
        return Err("Resolve unfinished schema jobs before migrating.".into());
    }
    let mut before = catalog(&mut s)?;
    let baseline = digest(&before);
    let mut report = vec![];
    for step in pending {
        let v = step["version"].as_u64().unwrap();
        let reply = s
            .run(step.clone())
            .map_err(|e| format!("Simulation failed at v{v} · {} · {e}", e.code()))?;
        if reply["applied"] != true {
            return Err("Unexpected replay on simulation copy".into());
        }
        let mut lines = vec![];
        let after = catalog(&mut s)?;
        diff(&before, &after, "", &mut lines);
        let counts = db.stats()?;
        report.push(
            json!({"version":v,"changes":lines,"tables":counts["tables"],"rows":counts["rows"]}),
        );
        before = after;
    }
    s.integrity()?;
    let history = s.run(json!({"op":"migrations"}))?;
    drop(s);
    drop(db);
    let reopened = Database::inspect(&copy)?;
    let mut reader = reopened.login("admin", password)?;
    reader.integrity()?;
    if catalog(&mut reader)? != before || reader.run(json!({"op":"migrations"}))? != history {
        return Err("Schema or history mismatch after reopening simulation".into());
    }
    drop(reader);
    drop(reopened);
    temp.close()?;
    Ok((V::Array(report), digest(&json!([baseline, before]))))
}

fn run(r: Request) -> Result<V> {
    let folder = r.folder.canonicalize()?;
    let apply = r.action == "apply";
    if apply && (r.approval.is_empty() || r.backup.is_none()) {
        return Err("Missing approval or backup".into());
    }
    let db = if apply {
        Database::open(&folder)
    } else {
        Database::inspect(&folder)
    }?;
    let stats = db.stats()?;
    let mut s = db.login("admin", &r.password)?;
    let history = s.run(json!({"op":"migrations"}))?;
    let mut result = json!({"history":history,"stats":stats});
    if r.action == "history" {
        return Ok(result);
    }
    let steps = plan(&r.plan, &history)?;
    result["pending"] = json!(steps);
    if r.action == "preview" || steps.is_empty() && !apply {
        return Ok(result);
    }
    if steps.is_empty() || !matches!(r.action.as_str(), "simulate" | "apply") {
        return Err("No pending plan".into());
    }
    let (report, baseline) = rehearse(&s, &r.password, &steps)?;
    let token = digest(&json!([
        folder,
        stats["seq"],
        history,
        baseline,
        steps,
        report
    ]));
    result["report"] = report;
    if !apply {
        result["approval"] = json!(token);
        return Ok(result);
    }
    if token != r.approval {
        return Err("Store or plan changed. Simulate again before approval.".into());
    }
    let path = r.backup.unwrap();
    let parent = path
        .parent()
        .ok_or("Missing backup parent")?
        .canonicalize()?;
    if !path.is_absolute() || parent.starts_with(&folder) || path.try_exists()? {
        return Err("Choose an unused backup destination outside the store".into());
    }
    s.backup(&path)?;
    Database::inspect(&path)?
        .login("admin", &r.password)?
        .integrity()?;
    let original = digest(&catalog(&mut s)?);
    for step in steps {
        let version = step["version"].as_u64().unwrap();
        let reply = s
            .run(step)
            .map_err(|e| format!("Stopped at v{version} · {} · {e}", e.code()))?;
        if reply["applied"] != true {
            return Err("Unexpected replay. Check history.".into());
        }
    }
    s.integrity()?;
    if digest(&json!([original, catalog(&mut s)?])) != baseline {
        return Err("Applied schema differs from simulation. Review history and backup.".into());
    }
    result["history"] = s.run(json!({"op":"migrations"}))?;
    result["stats"] = db.stats()?;
    result["pending"] = json!([]);
    Ok(result)
}

fn main() {
    let result = serde_json::from_reader(io::stdin().lock())
        .map_err(Into::into)
        .and_then(run);
    match result {
        Ok(v) => println!("{v}"),
        Err(e) => {
            println!("{}", json!({"error":e.to_string()}));
            std::process::exit(1)
        }
    }
}
