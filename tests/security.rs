use pulsedb::{Database, Error, Result, Session};
use serde_json::{Value as V, json};

const PW: &str = "temporary tenant test only";
fn fixture() -> Result<(tempfile::TempDir, Database, Session, Session)> {
    let dir = tempfile::tempdir()?;
    let db = Database::create(dir.path().join("store"), PW)?;
    let mut a = db.login("admin", PW)?;
    for sql in [
        "create database d",
        "create table d.people (id int primary key, org text not null, name text, private json)",
        "create table d.orders (id int primary key, org text not null, person int, tag text, foreign key(person) references d.people(id) on delete cascade)",
        "create index by_name on d.people(name)",
        "create collection d.files",
        "create role staff",
        "grant rw on d.* to staff",
    ] {
        a.sql(sql, V::Null)?;
    }
    for who in ["alice", "ben", "inspector"] {
        a.run(json!({"op":"user","user":who,"password":PW}))?;
    }
    for t in ["d.people", "d.orders", "d.files"] {
        a.run(json!({"op":"protect_table","table":t,"column":"org"}))?;
    }
    for (who, org) in [("alice", "east"), ("ben", "west")] {
        a.run(json!({"op":"set_tenant","user":who,"tenant":org}))?;
        a.run(json!({"op":"member","user":who,"role":"staff"}))?;
    }
    a.run(json!({"op":"set_auditor","user":"inspector","enabled":true}))?;
    for (id, org) in [(1, "east"), (2, "west")] {
        a.run(json!({"op":"insert","table":"d.people","row":{"id":id,"org":org,"name":"same","private":{"secret":"never-in-audit"}}}))?;
        a.run(json!({"op":"insert","table":"d.orders","row":{"id":id,"org":org,"person":id,"tag":"same"}}))?;
    }
    let alice = db.login("alice", PW)?;
    Ok((dir, db, a, alice))
}

fn restrict(a: &mut Session) -> Result<()> {
    a.run(json!({"op":"set_columns","table":"d.people","user":"alice","read":["id","name"],"write":["id","name"]}))?;
    Ok(())
}
fn denied(r: Result<V>) {
    assert!(matches!(r, Err(Error::Denied)), "{r:?}");
}

#[test]
fn read_batch_is_one_scoped_decision_and_cannot_embed_writes() -> Result<()> {
    let (_dir, db, mut a, mut u) = fixture()?;
    restrict(&mut a)?;
    let first = json!({"op":"get","id":1,"select":["name"]});
    let batch = |step: V| json!({"op":"read_batch","table":"d.people","commands":[first,step]});
    let before = db.write_stats()?["writes"]["audit_frames"]
        .as_u64()
        .unwrap();
    assert_eq!(
        u.run(batch(json!({"op":"get_many","ids":[2,1],"select":["id"]})))?,
        json!([{"name":"same"},[null,{"id":1}]])
    );
    assert_eq!(db.write_stats()?["writes"]["audit_frames"], before + 1);
    denied(u.run(batch(json!({"op":"get","id":1,"select":["private"]}))));
    for cmd in [
        json!({"op":"select","join":{}}),
        json!({"op":"get","table":"d.orders","id":1}),
        json!({"op":"delete","id":1}),
        json!({"op":"read_batch"}),
    ] {
        assert!(u.run(batch(cmd)).is_err());
    }
    assert!(
        u.run(json!({"op":"read_batch","table":"d.people","commands":vec![first;17]}))
            .is_err()
    );
    let audit =
        a.run(json!({"op":"audit","user":"alice","action":"read_batch","outcome":"read"}))?;
    assert_eq!(audit.as_array().unwrap().len(), 1);
    assert_eq!(audit[0]["table"], "d.people");
    assert_eq!(
        u.sql("select id from d.people where id>=1 and id<3", V::Null)?,
        json!([{"id":1}])
    );
    Ok(())
}

#[test]
fn ordered_bulk_reads_follow_tenant_projection_and_auditing() -> Result<()> {
    let (_dir, _db, mut a, mut u) = fixture()?;
    restrict(&mut a)?;
    let get = |ids: V| json!({"op":"get_many","table":"d.people","ids":ids,"select":["name"]});
    u.sql("begin", V::Null)?;
    u.sql("update d.people set name='mine' where id=1", V::Null)?;
    assert_eq!(
        u.run(get(json!([2, 1, 77, 1])))?,
        json!([null,{"name":"mine"},null,{"name":"mine"}])
    );
    u.sql("rollback", V::Null)?;
    assert_eq!(u.run(get(json!([1])))?, json!([{"name":"same"}]));
    let mut secret = get(json!([2]));
    secret["select"] = json!(["private"]);
    denied(u.run(secret));
    for ids in [json!([]), json!(vec![1; 129]), json!([1, null])] {
        assert!(u.run(get(ids)).is_err());
    }
    let audit = a.run(json!({"op":"audit","user":"alice","action":"get_many","outcome":"read"}))?;
    assert_eq!(audit.as_array().unwrap().len(), 2);
    Ok(())
}

#[test]
fn bound_filters_projections_and_both_join_inputs() -> Result<()> {
    let (_dir, db, mut a, mut u) = fixture()?;
    restrict(&mut a)?;
    a.sql("create table d.future(id int primary key)", V::Null)?;
    denied(u.sql("select * from d.future", V::Null));
    assert_eq!(
        u.run(json!({"op":"list"}))?,
        json!(["d.files", "d.orders", "d.people"])
    );
    let desc = u.run(json!({"op":"describe","table":"d.people"}))?;
    assert_eq!(desc["fields"], json!({"id":"int","name":"text"}));
    assert!(!desc.to_string().contains("org"));
    let visible = json!([{"id":1,"name":"same"}]);
    assert_eq!(u.sql("select * from d.people", V::Null)?, visible);
    assert_eq!(
        u.sql("select id from d.people where name='same'", V::Null)?,
        json!([{"id":1}])
    );
    assert_eq!(
        u.sql(
            "select count(*) as n from d.people where name='same'",
            V::Null
        )?,
        json!([{"n":1}])
    );
    assert_eq!(
        u.sql(
            "select count(*) as n from d.orders o join d.people p on p.name=o.tag",
            V::Null
        )?,
        json!([{"n":1}])
    );
    assert_eq!(
        u.sql(
            "select count(*) as n from d.people p left join d.orders o on o.tag=p.name",
            V::Null
        )?,
        json!([{"n":1}])
    );
    assert_eq!(
        u.run(json!({"op":"get","table":"d.people","id":2}))?,
        V::Null
    );
    assert_eq!(
        u.run(json!({"op":"get","table":"d.people","id":1}))?,
        visible[0]
    );
    for sql in [
        "select private from d.people",
        "select private.secret from d.people where id=2",
        "select count(private) as n from d.people",
        "select name from d.people where private.secret='x'",
        "select count(*) as n from d.people group by org",
        "select id from d.people order by org",
        "explain select private from d.people",
        "select p.id from d.people p join d.orders o on p.org=o.org",
        "select p.private from d.orders o join d.people p on p.name=o.tag",
    ] {
        denied(u.sql(sql, V::Null));
    }
    denied(u.run(json!({"op":"get","table":"d.people","id":2,"select":["PrIvAtE.secret"]})));
    denied(u.run(json!({"op":"select","table":"d.people","select":["private"]})));
    denied(
        u.run(json!({"op":"patch","table":"d.people","id":1,"path":"private/secret","value":"no"})),
    );
    denied(u.run(json!({"op":"update","table":"d.people","id":1,"row":{"private":null}})));
    denied(u.run(json!({"op":"preview","table":"d.people","id":1})));
    a.sql("grant rw on d.* to inspector", V::Null)?;
    denied(
        db.login("inspector", PW)?
            .sql("select * from d.people", V::Null),
    );
    Ok(())
}

#[test]
fn writes_references_approvals_and_bulk_are_scoped() -> Result<()> {
    let (_dir, db, mut a, mut u) = fixture()?;
    for sql in [
        "insert into d.people(id,org) values (3,'west')",
        "update d.people set name='forbidden' where id=2",
        "update d.people set org='west' where id=1",
        "delete from d.people where id=2",
        "insert into d.orders(id,person) values (3,2)",
        "update d.orders set person=2 where id=1",
        "insert into d.people(id,org) values (3,'east'),(4,'west')",
    ] {
        denied(u.sql(sql, V::Null));
    }
    denied(a.sql(
        "insert into d.orders(id,org,person) values(3,'east',2)",
        V::Null,
    ));
    denied(a.sql("update d.people set org='west' where id=1", V::Null));
    for op in ["tree", "preview", "submit"] {
        denied(u.run(json!({"op":op,"table":"d.people","id":2})));
    }
    assert_eq!(
        u.sql("select count(*) as n from d.people", V::Null)?,
        json!([{"n":1}])
    );
    let r = u.run(json!({"op":"write_pipeline","commands":[
        {"op":"insert","table":"d.people","row":{"id":3,"name":"new"}},
        {"op":"update","table":"d.people","id":2,"row":{"name":"forbidden"}}]}))?;
    assert_eq!(r[0]["ok"]["id"], 3);
    assert_eq!(r[1]["error"], "DENIED");
    assert_eq!(
        a.run(json!({"op":"get","table":"d.people","id":3}))?["org"],
        "east"
    );
    u.run(json!({"op":"insert","table":"d.files","row":{"id":1,"meta":{"a":"x"}}}))?;
    let mut west = db.login("ben", PW)?;
    denied(west.run(json!({"op":"patch","table":"d.files","id":1,"path":"meta/a","value":"bad"})));
    assert_eq!(west.sql("select * from d.files", V::Null)?, json!([]));
    a.sql("deny delete on d.orders to alice", V::Null)?;
    denied(u.sql("delete from d.people where id=1", V::Null));
    a.sql("revoke deny delete on d.orders from alice", V::Null)?;
    let r = u.sql("delete from d.people where id=1", V::Null)?;
    assert_eq!(r["deleted"], 2);
    assert_eq!(
        west.sql("select name from d.people", V::Null)?,
        json!([{"name":"same"}])
    );
    assert_eq!(
        west.sql("select person from d.orders", V::Null)?,
        json!([{"person":2}])
    );
    a.integrity()?;
    Ok(())
}

#[test]
fn old_logins_transactions_receipts_and_streams_cannot_cross_tenants() -> Result<()> {
    let (dir, db, mut a, mut u) = fixture()?;
    let read = json!({"op":"changes","table":"d.people","consumer":"worker"});
    let status = json!({"op":"consumer_status","table":"d.people","consumer":"worker"});
    let first = u.run(read.clone())?;
    assert_eq!(first.as_array().unwrap().len(), 1);
    assert_eq!(first[0]["key"], 1);
    assert!(first[0].get("tenant").is_none());
    let ack = json!({"op":"ack_changes","table":"d.people","consumer":"worker","cursor":first[0]["eventId"]});
    u.run(ack.clone())?;
    let mut west = db.login("ben", PW)?;
    assert!(west.run(ack.clone()).is_err());
    assert_eq!(west.run(status.clone())?["lag"], 1);
    assert_eq!(u.run(status.clone())?["lag"], 0);
    let insert = json!({"op":"insert","table":"d.people","row":{"id":3,"name":"east"},"operation_id":"idempotent"});
    u.run(insert.clone())?;
    assert_eq!(u.run(insert.clone())?["id"], 3);
    u.sql("begin", V::Null)?;
    u.sql("insert into d.people(id) values(4)", V::Null)?;
    restrict(&mut a)?;
    denied(u.sql("commit", V::Null));
    assert_eq!(
        a.run(json!({"op":"get","table":"d.people","id":4}))?,
        V::Null
    );
    a.run(json!({"op":"set_tenant","user":"alice","tenant":"west"}))?;
    denied(u.run(read.clone()));
    let mut rebound = db.login("alice", PW)?;
    assert!(rebound.run(insert.clone()).is_err());
    assert_eq!(rebound.run(status.clone())?["cursor"], V::Null);
    assert_eq!(rebound.run(read.clone())?[0]["key"], 2);
    a.checkpoint()?;
    west.sql("delete from d.people where id=2", V::Null)?;
    drop((db, a, u, west, rebound));
    let db = Database::open(dir.path().join("store"))?;
    let mut rebound = db.login("alice", PW)?;
    let events = rebound.run(read.clone())?;
    assert_eq!(events.as_array().unwrap().len(), 2);
    assert_eq!(events[1]["operation"], "DELETE");
    assert_eq!(events[1]["key"], 2);
    assert_eq!(rebound.sql("select * from d.people", V::Null)?, json!([]));
    let a = db.login("admin", PW)?;
    a.checkpoint()?;
    a.backup(&dir.path().join("copy"))?;
    let restored = Database::open(dir.path().join("copy"))?;
    assert_eq!(restored.login("alice", PW)?.run(read)?, events);
    Ok(())
}

#[test]
fn audit_has_a_separate_scope_and_survives_rollback_and_restart() -> Result<()> {
    let (dir, db, mut a, mut u) = fixture()?;
    let mut reviewer = db.login("inspector", PW)?;
    denied(reviewer.run(json!({"op":"users"})));
    denied(reviewer.run(json!({"op":"security_policy"})));
    denied(u.run(json!({"op":"audit"})));
    denied(u.run(json!({"op":"set_auditor","user":"alice","enabled":true})));
    denied(a.run(json!({"op":"set_auditor","user":"alice","enabled":true})));
    denied(u.run(json!({"op":"grant","user":"alice","scope":"d.*","level":"all","password":"attempted-password-marker"})));
    denied(u.run(json!({"op":"never-in-audit"})));
    u.sql("begin", V::Null)?;
    u.sql("select private from d.people", V::Null)?;
    u.sql(
        "update d.people set name='never-in-audit' where id=1",
        V::Null,
    )?;
    u.sql("rollback", V::Null)?;
    assert_eq!(
        reviewer
            .run(json!({"op":"audit","user":"alice","action":"update","outcome":"committed"}))?,
        json!([])
    );
    u.sql("delete from d.people where id=1", V::Null)?;
    assert!(db.login("alice", "bad-password-marker").is_err());
    a.sql("deny write on d.people to alice", V::Null)?;
    a.checkpoint()?;
    drop((db, a, u, reviewer));
    let db = Database::open(dir.path().join("store"))?;
    let mut reviewer = db.login("inspector", PW)?;
    let records = reviewer.run(json!({"op":"audit"}))?;
    let raw = records.to_string();
    for marker in [
        PW,
        "bad-password-marker",
        "attempted-password-marker",
        "never-in-audit",
        "$argon2",
        "select private",
        "\"hash\"",
    ] {
        assert!(!raw.contains(marker), "{marker}");
    }
    let entries = records.as_array().unwrap();
    assert!(entries.iter().all(
        |v| v["correlation_id"].as_str().is_some_and(|s| s.len() == 64)
            && v["time"].is_u64()
            && v["seq"].is_u64()
    ));
    for (action, outcome) in [
        ("login", "denied"),
        ("grant", "denied"),
        ("select", "read"),
        ("delete", "committed"),
    ] {
        assert!(
            entries.iter().any(|e| e["user"] == "alice"
                && e["action"] == action
                && e["tenant"] == "east"
                && e["outcome"] == outcome),
            "{action}"
        );
    }
    assert!(entries.iter().any(|e| e["action"] == "deny"
        && e["account"] == "alice"
        && e["mask"] == 14
        && e["scope"] == "d.people"));
    let deletes = reviewer
        .run(json!({"op":"audit","tenant":"east","action":"delete","outcome":"committed"}))?;
    assert!(deletes.as_array().unwrap().len() >= 2);
    assert_eq!(deletes[0]["correlation_id"], deletes[1]["correlation_id"]);
    let mut a = db.login("admin", PW)?;
    a.run(json!({"op":"set_auditor","user":"inspector","enabled":false}))?;
    denied(reviewer.run(json!({"op":"audit"})));
    Ok(())
}

#[test]
fn policy_revision_migration_and_account_expiry() -> Result<()> {
    let (_dir, db, mut a, mut u) = fixture()?;
    let rev = a.run(json!({"op":"security_policy"}))?["revision"].clone();
    a.sql(
        "create table d.legacy(id int primary key, org text not null)",
        V::Null,
    )?;
    a.sql(
        "insert into d.legacy(id,org) values(1,'has spaces')",
        V::Null,
    )?;
    let protect = json!({"op":"protect_table","table":"d.legacy","column":"org","revision":rev});
    assert!(a.run(protect.clone()).is_err());
    a.sql("update d.legacy set org='east' where id=1", V::Null)?;
    a.run(protect)?;
    assert!(matches!(
        a.run(json!({"op":"set_tenant","user":"alice","tenant":"west","revision":rev})),
        Err(Error::Conflict)
    ));
    assert_eq!(
        u.sql("select id from d.legacy", V::Null)?,
        json!([{"id":1}])
    );
    assert_eq!(
        u.run(json!({"op":"changes","table":"d.legacy"}))?,
        json!([])
    );
    for q in [
        json!({"op":"set_tenant","user":"admin","tenant":"east"}),
        json!({"op":"set_tenant","user":"staff","tenant":"east"}),
        json!({"op":"set_tenant","user":"alice","tenant":null}),
        json!({"op":"set_columns","table":"d.people","user":"alice","read":["id"],"write":["private"]}),
        json!({"op":"set_columns","table":"d.people","user":"alice","read":["id","oops"],"write":[]}),
    ] {
        assert!(a.run(q).is_err());
    }
    a.run(json!({"op":"set_expiry","user":"alice","expires":1}))?;
    denied(u.sql("select * from d.people", V::Null));
    assert!(db.login("alice", PW).is_err());
    a.run(json!({"op":"set_expiry","user":"alice","expires":null}))?;
    denied(u.run(json!({"op":"list"})));
    assert!(db.login("alice", PW).is_ok());
    Ok(())
}

fn future() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 3600
}
#[test]
fn service_keys_are_single_scope_revocable_and_never_stored_in_plaintext() -> Result<()> {
    let (dir, db, mut a, mut u) = fixture()?;
    let issue = json!({"op":"issue_service_key","user":"exporter","table":"d.people","level":"r","tenant":"east","expires":future()});
    denied(u.run(issue.clone()));
    a.sql("begin", V::Null)?;
    assert!(a.run(issue.clone()).is_err());
    a.sql("rollback", V::Null)?;
    let issued = a.run(issue.clone())?;
    let first = issued["api_key"].as_str().unwrap();
    assert!(first.starts_with("psk_") && first.len() == 68);
    assert!(a.run(issue).is_err());
    let mut reader = db.login("exporter", first)?;
    a.sql("grant rw on d.* to exporter", V::Null)?;
    assert_eq!(
        reader.sql("select id from d.people", V::Null)?,
        json!([{"id":1}])
    );
    denied(reader.sql("select * from d.orders", V::Null));
    denied(reader.sql("update d.people set name='x' where id=1", V::Null));
    denied(a.run(json!({"op":"set_expiry","user":"exporter","expires":null})));
    denied(a.run(json!({"op":"password","user":"exporter","password":PW})));
    let rotated = a.run(json!({"op":"rotate_service_key","user":"exporter","expires":future()}))?;
    let second = rotated["api_key"].as_str().unwrap();
    assert_ne!(first, second);
    denied(reader.run(json!({"op":"list"})));
    assert!(db.login("exporter", first).is_err());
    for op in ["audit", "security_policy", "users", "grants"] {
        let v = a.run(json!({"op":op,"user":"exporter"}))?.to_string();
        assert!(!v.contains(first) && !v.contains(second) && !v.contains("$argon2"));
    }
    a.checkpoint()?;
    drop((a, u, db, reader));
    for f in std::fs::read_dir(dir.path().join("store"))? {
        let path = f?.path();
        if path.is_file() {
            let bytes = std::fs::read(path)?;
            for k in [first, second] {
                assert!(!bytes.windows(k.len()).any(|w| w == k.as_bytes()));
            }
        }
    }
    let db = Database::open(dir.path().join("store"))?;
    let mut a = db.login("admin", PW)?;
    let mut r = db.login("exporter", second)?;
    a.run(json!({"op":"revoke_service_key","user":"exporter"}))?;
    denied(r.run(json!({"op":"list"})));
    assert!(db.login("exporter", second).is_err());
    denied(a.run(json!({"op":"enable","user":"exporter"})));
    Ok(())
}

#[test]
fn procedures_and_webhooks_cannot_expand_a_policy() -> Result<()> {
    let (_dir, _db, mut a, mut u) = fixture()?;
    for (proc, col) in [("restricted", "private"), ("visible", "name")] {
        a.sql(
            &format!(
                "create procedure d.{proc}(@i) as begin select {col} from d.people where id=@i; end"
            ),
            V::Null,
        )?;
        a.sql(
            &format!("grant execute on procedure d.{proc} to alice"),
            V::Null,
        )?;
    }
    restrict(&mut a)?;
    denied(u.sql("call d.restricted(1)", V::Null));
    assert_eq!(u.sql("call d.visible(2)", V::Null)?, json!([null]));
    assert_eq!(u.sql("call d.visible(1)", V::Null)?[0]["name"], "same");
    denied(u.run(json!({"op":"webhook_workspace"})));
    denied(a.run(json!({"op":"hook","table":"d.people","name":"unsafe","destination":"fixture"})));
    a.sql(
        "create table d.routes(id int primary key, org text not null)",
        V::Null,
    )?;
    a.run(json!({"op":"hook","table":"d.routes","name":"existing","destination":"fixture"}))?;
    assert!(
        a.run(json!({"op":"protect_table","table":"d.routes","column":"org"}))
            .is_err()
    );
    a.sql("begin", V::Null)?;
    a.sql("delete from d.people where id=1", V::Null)?;
    a.sql("insert into d.people(id,org) values(1,'west')", V::Null)?;
    denied(a.sql("commit", V::Null));
    assert_eq!(
        u.sql("select id from d.people", V::Null)?,
        json!([{"id":1}])
    );
    Ok(())
}

#[test]
fn exact_access_accounts_for_inheritance_and_rejects_stale_previews() -> Result<()> {
    let (_dir, _db, mut a, mut u) = fixture()?;
    let preview = json!({"op":"preview_access","table":"d.people","user":"alice","level":"R"});
    denied(u.run(preview.clone()));
    let proposed = a.run(preview.clone())?;
    assert_eq!(proposed["before"], 15);
    assert_eq!(proposed["after"], 1);
    assert_eq!(proposed["inherited"], json!([15, 0]));
    assert_eq!(proposed["deny"], 14);
    let mut apply = preview.clone();
    apply["op"] = json!("apply_access");
    apply["fingerprint"] = proposed["fingerprint"].clone();
    a.sql("grant update on d.people to alice", V::Null)?;
    assert!(matches!(a.run(apply.clone()), Err(Error::Conflict)));
    apply["fingerprint"] = a.run(preview.clone())?["fingerprint"].clone();
    a.run(apply)?;
    denied(u.sql("update d.people set name='x' where id=1", V::Null));
    assert_eq!(
        u.sql("select id from d.people", V::Null)?,
        json!([{"id":1}])
    );
    a.sql("deny write on d.* to staff", V::Null)?;
    let mut rw = preview;
    rw["level"] = json!("RW");
    let blocked = a.run(rw.clone())?;
    assert_eq!(blocked["applicable"], false);
    rw["op"] = json!("apply_access");
    rw["fingerprint"] = blocked["fingerprint"].clone();
    denied(a.run(rw));
    Ok(())
}

#[test]
fn expiring_direct_grant_does_not_override_denies_or_survive_commit() -> Result<()> {
    let (_dir, _db, mut a, mut u) = fixture()?;
    a.run(json!({"op":"unmember","user":"alice","role":"staff"}))?;
    let read = "select id from d.people";
    denied(u.sql(read, V::Null));
    let grant = |expires| json!({"op":"grant","user":"alice","scope":"d.people","level":"rw","expires":expires});
    assert!(a.run(grant(1)).is_err());
    a.run(grant(future()))?;
    a.sql("deny update on d.people to alice", V::Null)?;
    denied(u.sql("update d.people set name='x' where id=1", V::Null));
    a.sql("revoke rw on d.people from alice", V::Null)?;
    denied(u.sql(read, V::Null));
    let at = || {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
    };
    let end = at() + 3;
    a.run(grant(end))?;
    u.sql("begin", V::Null)?;
    assert_eq!(u.sql(read, V::Null)?, json!([{"id":1}]));
    u.sql(
        "insert into d.people (id,name) values (4,'expires')",
        V::Null,
    )?;
    while at() < end {
        std::thread::sleep(std::time::Duration::from_millis(25))
    }
    denied(u.sql("commit", V::Null));
    denied(u.sql(read, V::Null));
    assert_eq!(
        a.run(json!({"op":"get","table":"d.people","id":4}))?,
        V::Null
    );
    Ok(())
}
