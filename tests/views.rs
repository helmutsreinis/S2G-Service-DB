use pulsedb::{Database, Error, Result, Session};
use serde_json::{Value as V, json};

const PW: &str = "view-integration-test";
const JOIN: &str = "CREATE VIEW d.purchases AS SELECT o.id, c.name AS customer, o.amount
    FROM orders o JOIN customers c ON o.customer_id = c.id WHERE o.amount > @min";
fn seed(dir: &std::path::Path) -> Result<(Database, Session)> {
    let db = Database::create(dir, PW)?;
    let mut s = db.login("admin", PW)?;
    for sql in [
        "CREATE DATABASE d",
        "CREATE TABLE d.customers (id INT PRIMARY KEY, name TEXT, org TEXT NOT NULL)",
        "CREATE TABLE d.orders (id INT PRIMARY KEY, customer_id INT, amount INT)",
        "INSERT INTO d.customers (id,name,org) VALUES (1,'Ada','east'),(2,'Lin','west')",
        "INSERT INTO d.orders (id,customer_id,amount) VALUES (10,1,7),(11,2,12),(12,1,15)",
    ] {
        s.sql(sql, V::Null)?;
    }
    Ok((db, s))
}
#[test]
fn live_join_survives_wal_checkpoint_backup_and_drop() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().join("store");
    let copy = tmp.path().join("backup");
    {
        let (_, mut s) = seed(&dir)?;
        s.checkpoint()?;
        s.sql(JOIN, json!({"min":9}))?;
        assert_eq!(s.sql("SHOW VIEWS", V::Null)?, json!(["d.purchases"]));
        assert_eq!(
            s.run(json!({"op":"list"}))?,
            json!(["d.customers", "d.orders"])
        );
        assert_eq!(
            s.run(json!({"op":"list","include_views":true}))?["views"],
            json!(["d.purchases"])
        );
        assert_eq!(
            s.sql("SELECT * FROM d.purchases ORDER BY id", V::Null)
                .expect("sorted view"),
            json!([{"id":11,"customer":"Lin","amount":12},{"id":12,"customer":"Ada","amount":15}])
        );
    }
    {
        let mut s = Database::open(&dir)
            .expect("WAL replay")
            .login("admin", PW)?;
        s.sql("UPDATE d.customers SET name='Grace' WHERE id=1", V::Null)?;
        s.sql("UPDATE d.orders SET amount=25 WHERE id=10", V::Null)?;
        s.sql("USE d", V::Null)?;
        assert_eq!(
            s.sql(
                "SELECT customer, COUNT(*) AS n FROM purchases WHERE amount > 12 GROUP BY customer",
                V::Null
            )
            .expect("grouped view"),
            json!([{"customer":"Grace","n":2}])
        );
        assert_eq!(s.sql("SELECT p.customer AS who FROM orders o JOIN purchases p ON o.id=p.id WHERE o.id=10",V::Null).expect("join view"), json!([{"who":"Grace"}]));
        let plan = s.sql("EXPLAIN SELECT id FROM purchases", V::Null)?;
        assert_eq!(plan["views"], json!(["d.purchases"]));
        s.checkpoint()?;
        s.backup(&copy)?;
    }
    for path in [&dir, &copy] {
        let mut s = Database::inspect(path)?.login("admin", PW)?;
        assert_eq!(
            s.sql(
                "SELECT id FROM d.purchases WHERE customer='Grace' ORDER BY id",
                V::Null
            )?,
            json!([{"id":10},{"id":12}])
        );
        assert!(s.sql("DROP VIEW d.purchases", V::Null).is_err());
    }
    {
        let mut s = Database::open(&dir)?.login("admin", PW)?;
        s.sql("DROP VIEW d.purchases", V::Null)?;
        s.sql("DROP VIEW IF EXISTS d.purchases", V::Null)?;
        s.sql("DROP TABLE d.orders", V::Null)?;
        s.checkpoint()?;
    }
    let mut s = Database::open(&dir)?.login("admin", PW)?;
    assert_eq!(s.sql("SHOW VIEWS", V::Null)?, json!([]));
    Ok(())
}

#[test]
fn invoker_grants_columns_and_tenant_apply_on_every_read() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (db, mut s) = seed(&tmp.path().join("db"))?;
    s.sql(JOIN, json!({"min":1}))?;
    s.sql("CREATE USER reader IDENTIFIED BY @pw", json!({"pw":PW}))?;
    s.sql("GRANT SELECT ON d.customers TO reader", V::Null)?;
    let mut reader = db.login("reader", PW)?;
    assert_eq!(reader.sql("SHOW VIEWS", V::Null)?, json!([]));
    assert!(reader.sql("SELECT * FROM d.purchases", V::Null).is_err());
    s.sql("GRANT SELECT ON d.orders TO reader", V::Null)?;
    let mut reader = db.login("reader", PW)?;
    assert_eq!(reader.sql("SHOW VIEWS", V::Null)?, json!(["d.purchases"]));
    assert!(
        reader
            .sql("DESCRIBE VIEW d.purchases", V::Null)?
            .get("sql")
            .is_none()
    );
    assert!(reader.sql("DROP VIEW d.purchases", V::Null).is_err());
    assert!(
        reader
            .sql("CREATE VIEW d.other AS SELECT id FROM d.orders", V::Null)
            .is_err()
    );
    s.sql(
        "CREATE VIEW d.names AS SELECT id, name FROM d.customers",
        V::Null,
    )?;
    s.sql(
        "CREATE VIEW d.everything AS SELECT * FROM d.customers",
        V::Null,
    )?;
    s.run(json!({"op":"protect_table","table":"d.customers","column":"org"}))?;
    s.run(json!({"op":"set_tenant","user":"reader","tenant":"east"}))?;
    s.run(json!({"op":"set_columns","table":"d.customers","user":"reader","read":["id","name"],"write":[]}))?;
    let mut reader = db.login("reader", PW)?;
    assert_eq!(
        reader.sql("SELECT * FROM d.names", V::Null)?,
        json!([{"id":1,"name":"Ada"}])
    );
    assert_eq!(reader.sql("SHOW VIEWS", V::Null)?, json!(["d.names"]));
    assert!(reader.sql("SELECT id FROM d.everything", V::Null).is_err());
    assert!(reader.sql("SELECT * FROM d.purchases", V::Null).is_err());
    Ok(())
}

#[test]
fn rejects_mutations_bad_definitions_and_broken_dependencies() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (_, mut s) = seed(&tmp.path().join("db"))?;
    s.sql(JOIN, json!({"min":1}))?;
    for sql in [
        "CREATE VIEW d.purchases AS SELECT * FROM d.orders",
        "CREATE VIEW d.orders AS SELECT id FROM d.customers",
        "CREATE TABLE d.purchases (id INT PRIMARY KEY)",
        "CREATE VIEW d.v AS DELETE FROM d.orders",
        "CREATE VIEW d.v AS SELECT * FROM d.orders; DROP TABLE d.orders",
        "CREATE VIEW d.v AS SELECT missing FROM d.orders",
        "CREATE VIEW d.v AS SELECT id FROM d.orders WHERE amount > @missing",
        "CREATE VIEW d.v AS SELECT id FROM d.v",
        "CREATE VIEW d.v AS SELECT o.id,c.id FROM d.orders o JOIN d.customers c ON o.customer_id=c.id",
        "INSERT INTO d.purchases(id) VALUES(3)",
        "UPDATE d.purchases SET amount=0 WHERE id=10",
        "DELETE FROM d.purchases WHERE id=11",
        "TRUNCATE TABLE d.purchases",
    ] {
        assert!(s.sql(sql, V::Null).is_err(), "{sql}");
    }
    assert!(
        s.run(json!({"op":"create_view","name":"d.v","sql":"DROP TABLE d.orders"}))
            .is_err()
    );
    for sql in [
        "DROP TABLE d.orders",
        "ALTER TABLE d.customers DROP COLUMN name",
        "ALTER TABLE d.orders RENAME TO new_orders",
    ] {
        assert!(
            matches!(s.sql(sql, V::Null), Err(Error::DependencyExists)),
            "{sql}"
        );
    }
    s.sql("BEGIN", V::Null)?;
    s.sql("DROP VIEW d.purchases", V::Null)?;
    s.sql("ROLLBACK", V::Null)?;
    assert_eq!(s.sql("SHOW VIEWS", V::Null)?, json!(["d.purchases"]));
    let name = "O'Brien; DROP TABLE d.customers; --";
    s.sql(
        "UPDATE d.customers SET name=@n WHERE id=1",
        json!({"n":name}),
    )?;
    s.sql(
        "CREATE VIEW d.exact AS SELECT * FROM d.customers WHERE name=@name",
        json!({"name":name,"unused":"private"}),
    )?;
    s.sql("ALTER TABLE d.customers ADD COLUMN extra TEXT", V::Null)?;
    assert_eq!(
        s.sql("SELECT * FROM d.exact", V::Null)?,
        json!([{"id":1,"name":name,"org":"east"}])
    );
    assert!(
        !s.sql("DESCRIBE VIEW d.exact", V::Null)?
            .to_string()
            .contains("private")
    );
    assert!(!s.run(json!({"op":"audit"}))?.to_string().contains("Brien"));
    Ok(())
}

#[test]
fn view_limits_paging_and_aggregates_do_not_truncate_at_display_limit() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (_, mut s) = seed(&tmp.path().join("db"))?;
    for block in 1..=11 {
        let values = (0..100)
            .map(|i| format!("({block}{i:02},1,1)"))
            .collect::<Vec<_>>()
            .join(",");
        s.sql(
            &format!("INSERT INTO d.orders (id,customer_id,amount) VALUES {values}"),
            V::Null,
        )?;
    }
    s.sql(
        "CREATE VIEW d.all_orders AS SELECT id,amount FROM d.orders",
        V::Null,
    )?;
    assert_eq!(
        s.sql("SELECT COUNT(*) AS n FROM d.all_orders", V::Null)?,
        json!([{"n":1103}])
    );
    s.sql(
        "CREATE VIEW d.top AS SELECT id FROM d.orders ORDER BY id DESC LIMIT 3 OFFSET 1",
        V::Null,
    )?;
    assert_eq!(
        s.sql("SELECT * FROM d.top", V::Null)?,
        json!([{"id":1198},{"id":1197},{"id":1196}])
    );
    s.sql(
        "CREATE VIEW d.some AS SELECT amount FROM d.orders WHERE amount=1 LIMIT 8",
        V::Null,
    )?;
    assert_eq!(
        s.sql("SELECT COUNT(*) AS n FROM d.some", V::Null)?,
        json!([{"n":8}])
    );
    s.sql("CREATE VIEW d.totals AS SELECT customer_id, COUNT(*) AS n FROM d.orders GROUP BY customer_id",V::Null)?;
    assert_eq!(
        s.sql("SELECT n FROM d.totals WHERE customer_id=1", V::Null)?,
        json!([{"n":1102}])
    );
    let page = s.run(json!({"op":"sql","sql":"SELECT * FROM d.top","page":{"size":2}}))?;
    assert_eq!(page["rows"], json!([{"id":1198},{"id":1197}]));
    let page = s.run(
        json!({"op":"sql","sql":"SELECT * FROM d.top","page":{"size":2,"cursor":page["next"]}}),
    )?;
    assert_eq!(page["rows"], json!([{"id":1196}]));
    Ok(())
}

#[test]
fn prepared_reads_rebind_and_view_migrations_are_atomic() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (db, mut s) = seed(&tmp.path().join("store"))?;
    let migration = json!({"op":"migrate","version":1,"name":"reports",
        "statements":["CREATE VIEW d.sales AS SELECT id, amount FROM d.orders"]});
    assert_eq!(s.run(migration.clone())?["applied"], true);
    assert_eq!(s.run(migration)?["applied"], false);
    assert!(
        s.run(json!({"op":"migrate","version":2,"name":"replace",
        "statements":["DROP VIEW d.sales", "CREATE VIEW d.sales AS SELECT missing FROM d.orders"]}))
            .is_err()
    );
    s.prepare("lookup", "SELECT amount FROM d.sales WHERE id=@order")?;
    assert_eq!(
        s.execute_prepared("lookup", json!({"order":11}))?,
        json!([{"amount":12}])
    );
    assert_eq!(
        s.sql(
            "SELECT id FROM d.sales UNION SELECT id FROM d.orders ORDER BY id",
            V::Null
        )?,
        json!([{"id":10},{"id":11},{"id":12}])
    );
    s.sql("BEGIN", V::Null)?;
    s.sql("UPDATE d.orders SET amount=30 WHERE id=11", V::Null)?;
    assert_eq!(
        s.execute_prepared("lookup", json!({"order":11}))?,
        json!([{"amount":30}])
    );
    s.sql("ROLLBACK", V::Null)?;
    let mut other = db.login("admin", PW)?;
    other.sql("DROP VIEW d.sales", V::Null)?;
    assert!(s.execute_prepared("lookup", json!({"order":11})).is_err());
    other.sql(
        "CREATE VIEW d.sales AS SELECT id, customer_id AS amount FROM d.orders",
        V::Null,
    )?;
    assert_eq!(
        s.execute_prepared("lookup", json!({"order":11}))?,
        json!([{"amount":2}])
    );
    Ok(())
}

#[test]
fn checkpoint_format_is_gated_and_legacy_reader_fails_closed() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().join("store");
    let check_old = |readable: bool| -> Result<()> {
        if let Some(binary) = std::env::var_os("PULSE_PC17_SERVER") {
            let result = std::process::Command::new(binary)
                .env_remove("DATABASE_URL")
                .env("PULSE_PASSWORD", PW)
                .arg("check")
                .arg(&dir)
                .output()?;
            assert_eq!(result.status.success(), readable);
        }
        Ok(())
    };
    let marker = |seq| std::fs::read_to_string(dir.join(format!("gen-{seq:020}.active")));
    {
        let (_, s) = seed(&dir)?;
        assert!(!marker(s.checkpoint()?)?.starts_with("PC18 "));
    }
    check_old(true)?;
    {
        let mut s = Database::open(&dir)?.login("admin", PW)?;
        s.sql(JOIN, json!({"min":0}))?;
    }
    check_old(false)?;
    {
        let s = Database::open(&dir)?.login("admin", PW)?;
        assert!(marker(s.checkpoint()?)?.starts_with("PC18 "));
    }
    check_old(false)?;
    let mut s = Database::open(&dir)?.login("admin", PW)?;
    assert_eq!(
        s.sql("SELECT COUNT(*) AS n FROM d.purchases", V::Null)?,
        json!([{"n":3}])
    );
    Ok(())
}
