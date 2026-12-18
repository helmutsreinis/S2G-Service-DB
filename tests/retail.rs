use pulsedb::{Database, Result, Session, demo::*};
use serde_json::{Value as V, json};
const PASS: &str = "temporary-test-only";
fn fixture() -> Result<(tempfile::TempDir, Database, Session)> {
    let t = tempfile::tempdir()?;
    let db = Database::create(t.path().join("fresh"), PASS)?;
    let mut s = db.login("admin", PASS)?;
    seed(&mut s)?;
    Ok((t, db, s))
}
#[test]
fn retail() -> Result<()> {
    let (t, db, mut s) = fixture()?;
    let result=s.sql("SELECT c.Id, c.Name, SUM(o.Total) AS Revenue FROM Customers c JOIN Orders o ON c.Id = o.CustomerId WHERE c.Metadata.address.country = @country AND o.Status = @status GROUP BY c.Id, c.Name ORDER BY Revenue DESC LIMIT 20",json!({"country":"LV","status":"Completed"}))?;
    assert_eq!(result[0]["revenue"], json!(39.99));
    assert!(
        s.sql(
            "select * from Customers; delete from Customers where Id=1",
            V::Null
        )
        .is_err()
    );
    s.sql(
        "CREATE USER 'reader' IDENTIFIED BY @password",
        json!({"password":PASS}),
    )?;
    s.sql("GRANT R ON Retail.* TO 'reader'", V::Null)?;
    s.sql("GRANT RW ON Retail.Products TO 'reader'", V::Null)?;
    let mut r = db.login("reader", PASS)?;
    r.sql(
        "UPDATE retail.Products SET sellprice=19.99 WHERE id=42",
        V::Null,
    )?;
    assert!(
        r.sql("UPDATE retail.Customers SET name='x' WHERE id=1", V::Null)
            .is_err()
    );
    assert!(
        r.sql("DELETE FROM retail.Customers WHERE id=1", V::Null)
            .is_err()
    );
    let p = s.sql("EXPLAIN DELETE FROM customers WHERE id=1", V::Null)?;
    assert_eq!(p["deleted"], 9);
    assert_eq!(
        s.sql("DELETE FROM customers WHERE id=1", V::Null)?["deleted"],
        9
    );
    drop(r);
    drop(s);
    drop(db);
    let reopened = Database::open(t.path().join("fresh"))?;
    let mut s = reopened.login("reader", PASS)?;
    for tab in ["customers", "orders", "orderitems", "products"] {
        assert_eq!(
            s.sql(&format!("select * from retail.{tab}"), V::Null)?
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }
    Ok(())
}
#[test]
fn hooks_and_rollback() -> Result<()> {
    let (_t, db, mut s) = fixture()?;
    s.sql(HOOK, V::Null)?;
    for (i, (name, price)) in [
        ("Samsung Monitor", 149.99),
        ("SAMSUNG cable", 9.99),
        ("Case for Samsung A55", 12.),
        ("Samsung Premium", 200.),
        ("Other", 99.),
        ("Samsung Adapter", 10.),
    ]
    .into_iter()
    .enumerate()
    {
        if i == 5 {
            s.sql("begin", V::Null)?;
        }
        s.sql(
            "INSERT INTO Products (Id,Name,PurchasePrice) VALUES (@id,@name,@price)",
            json!({"id":i+1,"name":name,"price":price}),
        )?;
        if i == 5 {
            s.sql("rollback", V::Null)?;
        }
        assert_eq!(db.stats()?["pending"], (i + 1).min(3));
    }
    s.sql(
        "UPDATE Products SET Name='Samsung Dock' WHERE Id=1",
        V::Null,
    )?;
    assert_eq!(db.stats()?["pending"], 3);
    Ok(())
}
#[test]
fn approval() -> Result<()> {
    let (_t, db, mut s) = fixture()?;
    s.run(json!({"op":"user","user":"agent","ai":true,"password":PASS}))?;
    s.sql("grant rw on retail.* to 'agent'", V::Null)?;
    let mut ai = db.login("agent", PASS)?;
    let req = json!({"op":"submit","table":"retail.customers","id":1});
    assert!(
        ai.sql("delete from retail.customers where id=1", V::Null)
            .is_err()
    );
    for stale in [true, false] {
        let p = ai.run(req.clone())?;
        let approve = json!({"op":"approve","plan":p["plan"]});
        assert!(ai.run(approve.clone()).is_err());
        s.run(approve)?;
        if stale {
            s.sql(
                "insert into orderitems (id,orderid,productid) values (105,11,42)",
                V::Null,
            )?;
        }
        let exec = json!({"op":"execute","plan":p["plan"]});
        let r = ai.run(exec.clone());
        if stale {
            assert!(r.is_err())
        } else {
            assert_eq!(r?["deleted"], 10);
            assert!(ai.run(exec).is_err())
        }
    }
    Ok(())
}
