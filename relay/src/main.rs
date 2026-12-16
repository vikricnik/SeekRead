use std::{fs, io::ErrorKind, io::Write, os::unix::fs::OpenOptionsExt, sync::Arc, time::Duration};

use messenger_proto::{WakeTarget, b64, random_bytes, relay_public_key};
use messenger_relay::{
    Config, WakeFn,
    push::{Apns, Error, Fcm, Pushers},
    serve,
};

const USAGE: &str = "usage: messenger-relay [--listen 127.0.0.1:8080] [--key-file relay.key] [--new-key]
       [--apns-key AuthKey.p8 --apns-key-id KEY_ID --apns-team TEAM_ID --apns-topic BUNDLE_ID [--apns-sandbox]]
       [--fcm-service-account service-account.json]";

struct Args {
    listen: String,
    key_file: String,
    apns_key: Option<String>,
    apns_key_id: Option<String>,
    apns_team: Option<String>,
    apns_topic: Option<String>,
    apns_sandbox: bool,
    fcm_service_account: Option<String>,
    new_key: bool,
}

fn parse_args() -> Args {
    let mut a = Args {
        listen: "127.0.0.1:8080".into(),
        key_file: "relay.key".into(),
        apns_key: None,
        apns_key_id: None,
        apns_team: None,
        apns_topic: None,
        apns_sandbox: false,
        fcm_service_account: None,
        new_key: false,
    };
    let mut args = std::env::args().skip(1);
    while let Some(flag) = args.next() {
        if flag == "--apns-sandbox" || flag == "--new-key" {
            a.apns_sandbox |= flag == "--apns-sandbox";
            a.new_key |= flag == "--new-key";
            continue;
        }
        let Some(value) = args.next() else { usage() };
        match flag.as_str() {
            "--listen" => a.listen = value,
            "--key-file" => a.key_file = value,
            "--apns-key" => a.apns_key = Some(value),
            "--apns-key-id" => a.apns_key_id = Some(value),
            "--apns-team" => a.apns_team = Some(value),
            "--apns-topic" => a.apns_topic = Some(value),
            "--fcm-service-account" => a.fcm_service_account = Some(value),
            _ => usage(),
        }
    }
    a
}

fn usage() -> ! {
    eprintln!("{USAGE}");
    std::process::exit(2);
}

/// The push services this relay can wake phones through. Without any, it only prints dev wakes.
fn pushers(args: &Args) -> Result<Pushers, Error> {
    let mut pushers = Pushers::default();
    match (&args.apns_key, &args.apns_key_id, &args.apns_team, &args.apns_topic) {
        (Some(key), Some(key_id), Some(team), Some(topic)) => {
            let (server, kind) =
                if args.apns_sandbox { (Apns::SANDBOX, "sandbox") } else { (Apns::PRODUCTION, "production") };
            pushers.apns = Some(Apns::new(server, &fs::read(key)?, key_id, team, topic)?);
            println!("APNs wakes for {topic} ({kind})");
        }
        (None, None, None, None) => {}
        _ => return Err("APNs needs --apns-key, --apns-key-id, --apns-team and --apns-topic together".into()),
    }
    if let Some(path) = &args.fcm_service_account {
        pushers.fcm = Some(Fcm::new(&fs::read_to_string(path)?)?);
        println!("FCM wakes on");
    }
    Ok(pushers)
}

#[tokio::main]
async fn main() -> Result<(), Error> {
    let args = parse_args();
    let pushers = Arc::new(pushers(&args)?);
    let secret_key = load_key(&args.key_file, args.new_key)?;
    let listener = tokio::net::TcpListener::bind(&args.listen).await?;
    println!("relay listening on ws://{}", listener.local_addr()?);
    println!("relay public key: {}", b64(relay_public_key(&secret_key)));
    let wake: WakeFn = Arc::new(move |target: WakeTarget| {
        let pushers = pushers.clone();
        tokio::spawn(async move {
            if let Err(e) = pushers.wake(target).await {
                eprintln!("wake failed: {e}");
            }
        });
    });
    let config = Config {
        secret_key,
        wake,
        min_wake_interval: Duration::from_secs(10),
        idle_timeout: Duration::from_secs(60),
    };
    serve(listener, config).await;
    Ok(())
}

/// The relay's only file: its ticket key, readable by this user only. The apps seal tickets to its
/// public key, so a new key silently stops every wake: one is made only on request, never replaced.
fn load_key(path: &str, new: bool) -> Result<[u8; 32], Error> {
    if new {
        let key = random_bytes::<32>();
        let mut file = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path).map_err(|e| {
            format!("{path}: {e}; --new-key never replaces a key")
        })?;
        file.write_all(&key)?;
        return Ok(key);
    }
    match fs::read(path) {
        Ok(bytes) => bytes.try_into().map_err(|_| format!("{path}: expected 32 bytes").into()),
        Err(e) if e.kind() == ErrorKind::NotFound => Err(format!(
            "no relay key at {path}. Start once with --new-key, and build the apps with the public key it prints."
        )
        .into()),
        Err(e) => Err(e.into()),
    }
}
