use pulsedb::{Database, demo, http, net};
use serde_json::json;
use std::{env, path::PathBuf, time::Duration};
use tokio::{net::TcpListener, task::JoinSet};

async fn stop_signal() -> std::io::Result<()> {
    // Optional private control pipe for a parent process without a console.
    // Never block a Tokio worker on stdin or expose a shutdown HTTP route.
    let pipe = async {
        if env::var("PULSE_SHUTDOWN_STDIN").as_deref() == Ok("1") {
            let (send, receive) = tokio::sync::oneshot::channel();
            std::thread::spawn(move || {
                use std::io::Read;
                let mut line = [0; 9];
                if std::io::stdin().read_exact(&mut line).is_ok() && &line == b"shutdown\n" {
                    let _ = send.send(());
                }
            });
            if receive.await.is_ok() {
                return;
            }
        }
        std::future::pending::<()>().await
    };
    #[cfg(unix)]
    let term = async {
        use tokio::signal::unix::{SignalKind, signal};
        signal(SignalKind::terminate())?.recv().await;
        Ok(())
    };
    #[cfg(not(unix))]
    let term = std::future::pending();
    tokio::select! {
        result = tokio::signal::ctrl_c() => result,
        result = term => result,
        _ = pipe => Ok(()),
    }
}

async fn supervise(
    db: Database,
    mut services: JoinSet<pulsedb::Result<()>>,
) -> pulsedb::Result<()> {
    let mut result = tokio::select! {
        signal = stop_signal() => signal.map_err(pulsedb::Error::from),
        first = services.join_next() => first.and_then(Result::ok).unwrap_or(Err(pulsedb::Error::Unknown)),
    };
    db.stop_admission();
    eprintln!("Draining accepted commands and webhook attempts");
    while let Some(task) = services.join_next().await {
        let next = task.unwrap_or(Err(pulsedb::Error::Unknown));
        if result.is_ok() {
            result = next;
        }
    }
    // The blocking task owns admission even if its HTTP client disconnected.
    tokio::task::spawn_blocking(move || db.shutdown())
        .await
        .map_err(|_| pulsedb::Error::Unknown)??;
    result
}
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
            let policy = pulsedb::WebhookRegistry::from_env()?;
            let fixture = policy.has_fixture();
            let endpoints = policy.endpoint_count();
            let db = db.with_webhooks(policy)?;
            let app = http::router(db.clone());
            let mut services = JoinSet::new();
            let http_db = db.clone();
            let http_stop = db.clone();
            let addresses = json!({"native":native.local_addr()?.to_string(),"http":http.local_addr()?.to_string(),"fixture":fixture,"endpoints":endpoints});
            services.spawn(net::accept(db.clone(), native, tls));
            if fixture || endpoints > 0 {
                services.spawn(pulsedb::dispatch_webhooks(db.clone()));
            }
            services.spawn(async move {
                let server = std::future::IntoFuture::into_future(
                    axum::serve(http, app)
                        .with_graceful_shutdown(async move { http_stop.stopping().await }),
                );
                tokio::pin!(server);
                tokio::select! {
                    r = &mut server => r?,
                    _ = http_db.stopping() => {
                        // Bound incomplete request bodies. The engine independently
                        // waits for admitted storage work even after HTTP closes.
                        match tokio::time::timeout(Duration::from_secs(30), server).await {
                            Ok(r) => r?,
                            Err(_) => eprintln!("HTTP drain timed out"),
                        }
                    }
                }
                Ok(())
            });
            println!("{addresses}");
            supervise(db, services).await?;
        }
        _ => return Err("unknown command".into()),
    }
    Ok(())
}
