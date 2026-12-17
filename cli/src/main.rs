//! A small terminal client for trying the relay: `messenger --name alice --relay-key <key>`.
//! "Showing" and "scanning" a QR code is copy and paste here.

use std::{fs, io::Write, os::unix::fs::OpenOptionsExt, time::Duration};

use messenger_cli::{Error, Node, now};
use messenger_core::{ChatId, Client, Event, Platform, WakeTarget};
use messenger_proto::{random_bytes, unb64};
use tokio::io::{AsyncBufReadExt, BufReader};

const USAGE: &str =
    "usage: messenger --name NAME --relay-key BASE64 [--relay ws://127.0.0.1:8080] [--db NAME.db]";
const HELP: &str = "commands: pair | scan <code> | chats | send <chat> <text> | open <chat> | quit";

struct Args {
    name: String,
    relay: String,
    relay_key: [u8; 32],
    db: String,
}

fn parse_args() -> Result<Args, Error> {
    let (mut name, mut relay, mut relay_key, mut db) = (None, "ws://127.0.0.1:8080".to_string(), None, None);
    let mut args = std::env::args().skip(1);
    while let Some(flag) = args.next() {
        let value = args.next().ok_or(USAGE)?;
        match flag.as_str() {
            "--name" => name = Some(value),
            "--relay" => relay = value,
            "--relay-key" => {
                let key = unb64(&value).and_then(|k| k.try_into().ok());
                relay_key = Some(key.ok_or("--relay-key: expected the relay's base64 public key")?);
            }
            "--db" => db = Some(value),
            _ => return Err(USAGE.into()),
        }
    }
    let name: String = name.ok_or(USAGE)?;
    let db = db.unwrap_or_else(|| format!("{name}.db"));
    Ok(Args { name, relay, relay_key: relay_key.ok_or(USAGE)?, db })
}

#[tokio::main]
async fn main() -> Result<(), Error> {
    let args = parse_args()?;
    let db_key = load_or_create_key(&format!("{}.key", args.db))?;
    let mut client = Client::open(&args.db, &db_key, args.relay_key)?;
    client.set_wake_target(WakeTarget { platform: Platform::Dev, token: args.name.clone() })?;
    client.purge(now())?;
    let mut node = Node::connect(client, &args.relay).await?;
    println!("connected as {}\n{HELP}", args.name);

    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    loop {
        tokio::select! {
            line = lines.next_line() => {
                let Some(line) = line? else { break };
                let line = line.trim();
                if line == "quit" {
                    break;
                }
                if let Err(e) = run(&mut node, line).await {
                    println!("error: {e}");
                }
            }
            frame = node.next_frame(Duration::from_secs(3600)) => {
                if let Some(frame) = frame? {
                    node.feed(frame).await?.iter().for_each(print_event);
                }
            }
        }
    }
    node.close().await.purge(now())?;
    Ok(())
}

async fn run(node: &mut Node, line: &str) -> Result<(), Error> {
    let (command, rest) = line.split_once(' ').unwrap_or((line, ""));
    match command {
        "" => {}
        "pair" => {
            let (_, code, out) = node.client.start_pairing()?;
            node.apply(out).await?;
            println!("show this code to the other person, then scan theirs:\n{code}");
        }
        "scan" => {
            let (chat, reply, out) = node.client.scan(rest, now())?;
            node.apply(out).await?.iter().for_each(print_event);
            if let Some(reply) = reply {
                println!("show this code back:\n{reply}");
            }
            println!("chat {chat}: check that both screens show {}", node.client.safety_emoji(chat)?.join(" "));
        }
        "chats" => {
            for chat in node.client.chats()? {
                let pairing = if chat.paired { "" } else { " (pairing)" };
                println!("chat {}: {} unread{pairing}", chat.id, chat.unread);
            }
        }
        "send" => {
            let (chat, text) = rest.split_once(' ').ok_or("usage: send <chat> <text>")?;
            let out = node.client.send_text(chat.parse()?, text, now())?;
            node.apply(out).await?;
        }
        "open" => {
            let chat: ChatId = rest.parse()?;
            let (messages, out) = node.client.open_chat(chat, now())?;
            // Show first: they are marked read already, and a failed send must not hide them.
            for m in &messages {
                let (who, state) = match (m.outgoing, m.read_by_peer) {
                    (false, _) => ("them:", ""),
                    (true, false) => ("me:  ", "  ✓ sent"),
                    (true, true) => ("me:  ", "  ✓✓ read"),
                };
                println!("{who} {}{state}", m.text);
            }
            node.apply(out).await?;
            node.client.leave_chat(chat)?; // what was read is deleted now
        }
        _ => println!("{HELP}"),
    }
    Ok(())
}

fn print_event(event: &Event) {
    match event {
        Event::Paired { chat } => println!("chat {chat}: paired"),
        Event::Message { chat } => println!("chat {chat}: new message (open {chat})"),
        Event::Read { chat } => println!("chat {chat}: your message was read"),
    }
}

/// The database key, readable by this user only. On phones it lives in the Keychain / Keystore.
fn load_or_create_key(path: &str) -> std::io::Result<[u8; 32]> {
    match fs::read(path) {
        Ok(bytes) => bytes.try_into().map_err(|_| std::io::Error::other(format!("{path}: expected 32 bytes"))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let key = random_bytes::<32>();
            let mut file = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?;
            file.write_all(&key)?;
            file.sync_all()?; // the database syncs every commit; without its key on disk it is lost
            Ok(key)
        }
        Err(e) => Err(e),
    }
}
