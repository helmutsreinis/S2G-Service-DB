#![no_main]
use arbitrary::Unstructured;
use libfuzzer_sys::fuzz_target;
use pulsedb::verification::check_sql;

fuzz_target!(|input: &[u8]| {
    if input.len() > 4096 {
        return;
    }
    if let Ok(sql) = std::str::from_utf8(input) {
        check_sql(sql);
    }
    // Generate valid statements as well as exercising token and syntax errors.
    let mut data = Unstructured::new(input);
    let Ok((kind, id, n, limit)) = data.arbitrary::<(u8, u16, i16, u8)>() else {
        return;
    };
    let op = ["=", "<>", "<", ">", "<=", ">="][(kind >> 4) as usize % 6];
    let sql = match kind % 6 {
        0 => format!(
            "select id,n from d.t where n {op} {n} order by id limit {}",
            u16::from(limit) + 1
        ),
        1 => format!("insert into d.t(id,n) values({id},@n),(@id,{n})"),
        2 => format!("update d.t set n={n} where id={id}"),
        3 => format!("select count(*) from d.t where id in ({id},@id)"),
        4 => format!("create table d.t{id}(id int primary key,n int check(n>={id}))"),
        _ => format!("explain select a.id from d.t a left join d.u b on a.id=b.id where a.id={id}"),
    };
    assert!(check_sql(&sql), "{sql}");
});
