use pulsedb::Database;
use serde_json::json;
fn main() -> pulsedb::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("store");
    let password = hex::encode(rand::random::<[u8; 32]>());
    {
        let db = Database::create(&path, &password)?;
        let mut s = db.login("admin", &password)?;
        s.sql("create database notes", json!({}))?;
        s.sql("create collection notes.docs", json!({}))?;
        s.run(
            json!({"op":"insert","table":"notes.docs","row":{"id":1,"words":["hello","world"]}}),
        )?;
    }
    let db = Database::open(path)?;
    let mut s = db.login("admin", &password)?;
    let row = s.run(json!({"op":"get","table":"notes.docs","id":1}))?;
    assert_eq!(row["words"][1], "world");
    println!("{row}");
    Ok(())
}
