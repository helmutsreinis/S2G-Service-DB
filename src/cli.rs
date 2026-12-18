use pulsedb::net::Client;
use serde_json::{Value, json};
use std::{
    env,
    io::{self, BufRead},
};
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let addr = args
        .next()
        .ok_or("pulsedb-cli ADDRESS SERVER.DER [SQL]")?
        .parse()?;
    let cert = std::fs::read(args.next().ok_or("supply server.der")?)?;
    let mut client = Client::connect(
        addr,
        cert,
        &env::var("PULSE_USER")?,
        &env::var("PULSE_PASSWORD")?,
    )
    .await?;
    let sql = args.collect::<Vec<_>>().join(" ");
    if !sql.is_empty() {
        println!("{}", client.sql(&sql, Value::Null).await?);
        return Ok(());
    }
    for line in io::stdin().lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        if line.trim() == ".quit" {
            break;
        }
        let command = if line.trim().starts_with('{') {
            serde_json::from_str(&line)?
        } else {
            json!({"op":"sql","sql":line})
        };
        match client.run(command).await {
            Ok(v) => println!("{v}"),
            Err(e) => {
                eprintln!("{e}");
                if !std::io::IsTerminal::is_terminal(&io::stdin()) {
                    return Err(e.into());
                }
            }
        }
    }
    Ok(())
}
