use pulsedb::{Database, demo, http, net};
use serde_json::json;
use std::{env, path::PathBuf, time::Duration};
use tokio::{net::TcpListener, task::JoinSet};

async fn stop_signal() -> std::io::Result<()> {
    // Optional private control pipe for a parent process without a console.
    // Never block a Tokio worker on stdin or expose a shutdown HTTP route.
    let pipe = async {
        let mode = env::var("PULSE_SHUTDOWN_STDIN").unwrap_or_default();
        if mode == "1" || mode == "parent" {
            let (send, receive) = tokio::sync::oneshot::channel();
            std::thread::spawn(move || {
                use std::io::Read;
                let mut line = [0; 9];
                let stop = match std::io::stdin().read_exact(&mut line) {
                    Ok(()) => &line == b"shutdown\n",
                    // A desktop-owned server must also drain if its parent exits.
                    Err(_) => mode == "parent",
                };
                if stop {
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

async fn background(db: Database, exporting: bool) -> pulsedb::Result<()> {
    let interval = Duration::from_millis(250);
    let mut delay = interval;
    let mut failures = 0u32;
    loop {
        tokio::select! {
            _=db.stopping()=>return Ok(()),
            _=tokio::time::sleep(delay)=>{}
        }
        let worker = db.clone();
        let step = tokio::task::spawn_blocking(move || {
            if exporting {
                worker.export_step()
            } else {
                worker.maintenance_step().map(|_| 0)
            }
        })
        .await
        .map_err(|_| pulsedb::Error::Unknown)?;
        match step {
            Ok(count) => {
                failures = 0;
                delay = if count == 256 {
                    Duration::from_millis(1)
                } else {
                    interval
                };
            }
            Err(pulsedb::Error::ShuttingDown) => return Ok(()),
            Err(error) => {
                let job = if exporting {
                    "Audit export"
                } else {
                    "Automatic maintenance"
                };
                if failures == 0 || failures.is_power_of_two() {
                    eprintln!("{job} failed ({})", error.code());
                }
                failures = failures.saturating_add(1);
                // Rotation and reclamation have independent scheduler backoffs.
                if exporting {
                    delay = Duration::from_secs((1u64 << (failures - 1).min(6)).min(60));
                }
            }
        }
    }
}

async fn supervise(
    db: Database,
    mut services: JoinSet<pulsedb::Result<()>>,
    stop: tokio::task::JoinHandle<std::io::Result<()>>,
) -> pulsedb::Result<()> {
    let mut result = tokio::select! {
        signal = stop => signal.unwrap_or_else(|_| Err(std::io::Error::other("shutdown signal unavailable"))).map_err(pulsedb::Error::from),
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
        "Usage: pulsedb init PATH [--database NAME], pulsedb seed|serve|stdio|check|checkpoint|backup|restore|compact|export-audit PATH or pulsedb recover SOURCE [NEW_DIRECTORY]",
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
    let layout = match env::var("PULSE_ROW_LAYOUT").as_deref() {
        Ok("standard") | Err(env::VarError::NotPresent) => pulsedb::RowLayout::Standard,
        Ok("small") => pulsedb::RowLayout::Small,
        Ok("adaptive") => pulsedb::RowLayout::Adaptive,
        _ => return Err("PULSE_ROW_LAYOUT must be standard, small or adaptive".into()),
    };
    let query = quota("PULSE_QUERY_BYTES")?;
    let transient = quota("PULSE_TRANSIENT_BYTES")?;
    let shared_temp = quota("PULSE_SHARED_TEMP_BYTES")?;
    let decoded = quota("PULSE_DECODED_BYTES")?;
    let profile = pulsedb::StorageProfile {
        pages,
        limits,
        layout,
        memory: query.or(transient).or(shared_temp).or(decoded).map(|_| {
            let mut group = pulsedb::MemoryGroup::new(
                pages.cache_bytes as u64,
                pages.dirty_bytes as u64,
                limits.metadata_bytes.unwrap_or(u64::MAX),
            );
            if let Some(n) = query {
                group = group.with_query_bytes(n)
            }
            if let Some(n) = transient {
                group = group.with_transient_bytes(n)
            }
            if let Some(n) = shared_temp {
                group = group.with_temp_bytes(n)
            }
            if let Some(n) = decoded {
                group = group.with_decoded_bytes(n)
            }
            group
        }),
    };
    if command == "init" {
        let name = match args.next().as_deref() {
            None => None,
            Some("--database") => {
                let name = args.next().ok_or("missing database name")?;
                if args.next().is_some()
                    || name.len() > 100
                    || !name.starts_with(|c: char| c.is_ascii_lowercase())
                    || !name
                        .bytes()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
                {
                    return Err("invalid database name or extra arguments".into());
                }
                Some(name)
            }
            _ => return Err("Usage: pulsedb init PATH [--database NAME]".into()),
        };
        let secret = password()?;
        let db = Database::create_with_profile(&dir, &secret, profile)?;
        if let Some(name) = name {
            let mut session = db.login("admin", &secret)?;
            session.run(json!({"op":"database","name":name}))?;
            session.integrity()?;
            println!("Initialized database {name}");
        } else {
            println!("Initialized");
        }
        return Ok(());
    }
    if command == "recover" {
        let destination = args.next().map(PathBuf::from);
        if args.next().is_some() {
            return Err("Usage: pulsedb recover SOURCE [NEW_DIRECTORY]".into());
        }
        let report = Database::recover(&dir, destination.as_deref(), &password()?, profile)?;
        println!("{report}");
        return Ok(());
    }
    // Managed Studio can render its embedded sign-in page at the final origin
    // while the engine opens. Keep the listener bound, but do not serve any
    // requests until recovery, configuration and schema jobs have completed.
    // Other launchers still receive exactly one readiness line.
    let managed = command == "serve"
        && args.len() == 0
        && env::var("PULSE_STUDIO_STARTUP").as_deref() == Ok("1")
        && env::var("PULSE_SHUTDOWN_STDIN").as_deref() == Ok("parent");
    let mut reserved = None;
    let mut early_stop = None;
    let db = if managed {
        let http = TcpListener::bind(("127.0.0.1", 0)).await?;
        let stop = tokio::spawn(stop_signal());
        println!(
            "{}",
            json!({"stage":"opening","http":http.local_addr()?.to_string()})
        );
        reserved = Some(http);
        let opened = Database::open_with_progress(&dir, profile, |progress| {
            if stop.is_finished() {
                return Err(pulsedb::Error::Cancelled);
            }
            println!("{}", json!(progress));
            Ok(())
        });
        if stop.is_finished() {
            return Ok(());
        }
        early_stop = Some(stop);
        match opened {
            Ok(db) => {
                println!("{}", json!({"stage":"services"}));
                db
            }
            Err(error) => {
                let locked =
                    matches!(&error, pulsedb::Error::Invalid(s) if s == "directory locked");
                println!(
                    "{}",
                    json!({"stage":"failed","locked":locked,"code":error.code()})
                );
                return Err(error.into());
            }
        }
    } else if matches!(
        command.as_str(),
        "check" | "backup" | "restore" | "compact" | "export-audit"
    ) {
        Database::inspect_with_profile(&dir, profile)?
    } else {
        Database::open_with_profile(&dir, profile)?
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
        "export-audit" => {
            let dest = args
                .next()
                .ok_or("supply an existing private archive directory")?;
            println!(
                "{}",
                db.login("admin", &password()?)?
                    .export_audit_snapshot(dest)?
            );
        }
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
            let group_limit = env::var_os("PULSE_GROUP_MAX");
            if let Some(v) = env::var_os("PULSE_GROUP_BYTES") {
                cfg.max_bytes = v.to_string_lossy().parse()?;
            }
            if let Some(v) = env::var_os("PULSE_GROUP_WAIT_US") {
                cfg.wait_us = v.to_string_lossy().parse()?;
            }
            let adaptive = matches!(env::var("PULSE_GROUP_ADAPTIVE").as_deref(), Ok("1"));
            if let Some(v) = group_limit {
                cfg.max_group = v.to_string_lossy().parse()?;
            } else if cfg!(windows) && adaptive && cfg.wait_us == 0 {
                // A saturated 64-writer cohort otherwise pays two device
                // barriers. Keep fixed waits and explicit limits unchanged.
                cfg.max_group = 64;
            }
            let db = db
                .with_commit_options(cfg)?
                .with_adaptive_groups(adaptive)?;
            let db = match quota("PULSE_SCAN_CACHE_BYTES")? {
                Some(bytes) => db.with_scan_cache_bytes(bytes.try_into()?)?,
                None => db,
            };
            let tls = net::tls(&dir)?;
            let native = TcpListener::bind((
                "127.0.0.1",
                args.next().unwrap_or_else(|| "0".into()).parse::<u16>()?,
            ))
            .await?;
            let http = match reserved {
                Some(listener) => listener,
                None => {
                    TcpListener::bind((
                        "127.0.0.1",
                        args.next().unwrap_or_else(|| "0".into()).parse::<u16>()?,
                    ))
                    .await?
                }
            };
            let policy = pulsedb::WebhookRegistry::from_env()?;
            let fixture = policy.has_fixture();
            let endpoints = policy.endpoint_count();
            let (reclaim, blobs) = match env::var_os("PULSE_AUTO_RECLAIM")
                .as_deref()
                .map(|s| s.to_str())
            {
                None => (false, false),
                Some(Some("generations")) => (true, false),
                Some(Some("blobs")) => (true, true),
                _ => return Err("PULSE_AUTO_RECLAIM expects generations or blobs".into()),
            };
            let automatic = pulsedb::AutomaticMaintenance {
                wal_bytes: quota("PULSE_AUTO_CHECKPOINT_BYTES")?,
                dirty_seconds: quota("PULSE_AUTO_CHECKPOINT_SECS")?,
                reclaim,
                blobs,
                io_mib_per_sec: quota("PULSE_AUTO_RECLAIM_MIB_PER_SEC")?
                    .map(u32::try_from)
                    .transpose()?,
            };
            let db = db
                .with_webhooks(policy)?
                .with_automatic_maintenance(automatic)?;
            let budget = quota("PULSE_AUDIT_EXPORT_BYTES")?;
            let db = if let Some(path) = env::var_os("PULSE_AUDIT_EXPORT_DIR") {
                db.with_audit_export(path, budget)?
            } else if budget.is_some() || db.audit_export_enabled() {
                return Err("PULSE_AUDIT_EXPORT_DIR required for audit export".into());
            } else {
                db
            };
            db.recover_schema_jobs()?;
            let app = http::router(db.clone());
            let mut services = JoinSet::new();
            let http_db = db.clone();
            let http_stop = db.clone();
            let addresses = json!({"native":native.local_addr()?.to_string(),"http":http.local_addr()?.to_string(),"fixture":fixture,"endpoints":endpoints});
            if automatic.enabled() {
                services.spawn(background(db.clone(), false));
            }
            if db.audit_export_enabled() {
                services.spawn(background(db.clone(), true));
            }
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
            supervise(
                db,
                services,
                early_stop.unwrap_or_else(|| tokio::spawn(stop_signal())),
            )
            .await?;
        }
        _ => return Err("unknown command".into()),
    }
    Ok(())
}
