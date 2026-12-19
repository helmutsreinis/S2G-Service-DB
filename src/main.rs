use pulsedb::{Database, demo, http, net};
use serde_json::json;
use std::{env, path::PathBuf};
use tokio::net::TcpListener;
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let command = args.next().ok_or(
        "Usage: pulsedb init|seed|serve|stdio|check|checkpoint|backup|restore|compact PATH",
    )?;
    let dir = PathBuf::from(args.next().ok_or("database directory required")?);
    let password = || env::var("PULSE_PASSWORD").map_err(|_| "PULSE_PASSWORD is required");
    let mut pages = pulsedb::PageOptions::default();
    if let Some(v) = env::var_os("PULSE_CACHE_BYTES") {
        pages.cache_bytes = v.to_string_lossy().parse()?;
    }
    if let Some(v) = env::var_os("PULSE_DIRTY_BYTES") {
        pages.dirty_bytes = v.to_string_lossy().parse()?;
    }
    let quota = |name: &str| {
        env::var_os(name)
            .map(|s| s.to_string_lossy().parse::<u64>())
            .transpose()
    };
    let limits = pulsedb::StorageLimits {
        temp_bytes: quota("PULSE_TEMP_BYTES")?,
        metadata_bytes: quota("PULSE_METADATA_BYTES")?,
    };
    if command == "init" {
        Database::create_with_limits(&dir, &password()?, pages, limits)?;
        println!("Initialized");
        return Ok(());
    }
    let db = if matches!(command.as_str(), "check" | "backup" | "restore" | "compact") {
        Database::inspect_with_limits(&dir, pages, limits)?
    } else {
        Database::open_with_limits(&dir, pages, limits)?
    };
    let db = if !matches!(command.as_str(), "serve" | "checkpoint" | "stdio") {
        db
    } else if let Some(path) = env::var_os("PULSE_MAINTENANCE_DIR") {
        db.with_maintenance_dir(path, quota("PULSE_MAINTENANCE_WAIT_MS")?.unwrap_or(5000))?
    } else if env::var_os("PULSE_MAINTENANCE_WAIT_MS").is_some() {
        return Err("PULSE_MAINTENANCE_WAIT_MS requires PULSE_MAINTENANCE_DIR".into());
    } else {
        db
    };
    let db = if matches!(command.as_str(), "serve" | "checkpoint" | "stdio")
        && let Some(target) = quota("PULSE_MAINTENANCE_TARGET_MS")?
    {
        db.with_adaptive_maintenance(target)?
    } else {
        db
    };
    match command.as_str() {
        "seed" => {
            let mut session = db.login("admin", &password()?)?;
            demo::seed(&mut session)?;
            println!("{}", db.stats()?);
        }
        "check" => println!("{}", db.login("admin", &password()?)?.integrity()?),
        "checkpoint" => println!(
            "checkpoint seq {}",
            db.login("admin", &password()?)?.checkpoint()?
        ),
        "compact" => {
            let dest = PathBuf::from(args.next().ok_or("supply a fresh destination")?);
            println!("{}", db.login("admin", &password()?)?.compact(&dest)?);
        }
        "backup" | "restore" => {
            let dest = PathBuf::from(args.next().ok_or("supply a fresh destination")?);
            let s = db.login("admin", &password()?)?;
            s.integrity()?;
            println!("copied seq {}", s.backup(&dest)?);
        }
        "stdio" => http::stdio(db, &env::var("PULSE_USER")?, &password()?).await?,
        "serve" => {
            let mut cfg = pulsedb::CommitOptions::default();
            if let Some(v) = env::var_os("PULSE_GROUP_MAX") {
                cfg.max_group = v.to_string_lossy().parse()?;
            }
            if let Some(v) = env::var_os("PULSE_GROUP_BYTES") {
                cfg.max_bytes = v.to_string_lossy().parse()?;
            }
            if let Some(v) = env::var_os("PULSE_GROUP_WAIT_US") {
                cfg.wait_us = v.to_string_lossy().parse()?;
            }
            let db = db.with_commit_options(cfg)?;
            let tls = net::tls(&dir)?;
            let native = TcpListener::bind((
                "127.0.0.1",
                args.next().unwrap_or_else(|| "0".into()).parse::<u16>()?,
            ))
            .await?;
            let http = TcpListener::bind((
                "127.0.0.1",
                args.next().unwrap_or_else(|| "0".into()).parse::<u16>()?,
            ))
            .await?;
            let app = http::router(db.clone());
            let dispatcher = if let Ok(address) = env::var("PULSE_FIXTURE_ADDR") {
                let addr: std::net::SocketAddr = address.parse()?;
                let key = env::var("PULSE_HOOK_KEY")?;
                if !addr.ip().is_loopback() || key.len() < 32 {
                    return Err("invalid fixture configuration".into());
                }
                Some(tokio::spawn(pulsedb::dispatch_fixture(
                    db.clone(),
                    addr,
                    key,
                )))
            } else {
                None
            };
            println!(
                "{}",
                json!({"native":native.local_addr()?.to_string(),"http":http.local_addr()?.to_string(),"fixture":dispatcher.is_some()})
            );
            tokio::select! {
            result=net::accept(db,native,tls)=>result?,
            result=axum::serve(http,app)=>result?,
            _=tokio::signal::ctrl_c()=>{},
            }
        }
        _ => return Err("unknown command".into()),
    }
    Ok(())
}
