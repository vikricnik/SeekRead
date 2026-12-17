use rusqlite::Connection;

use crate::Result;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS account (id INTEGER PRIMARY KEY CHECK (id = 1), pickle TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS chats (
    id INTEGER PRIMARY KEY,
    my_inbox_key BLOB NOT NULL,
    my_inbox TEXT NOT NULL UNIQUE,
    my_inbox_pub TEXT NOT NULL,
    peer_identity TEXT,
    peer_inbox TEXT,
    peer_inbox_pub TEXT,
    peer_ticket TEXT,
    session TEXT,
    paired INTEGER NOT NULL DEFAULT 0,
    -- The post-quantum layer: A's own QR secret until B's code is scanned, then both chains.
    pq_secret BLOB,
    pq_send BLOB,
    pq_recv BLOB,
    -- A nickname set on this phone; never sent anywhere.
    name TEXT
);
CREATE TABLE IF NOT EXISTS messages (
    chat_id INTEGER NOT NULL REFERENCES chats (id) ON DELETE CASCADE,
    id TEXT NOT NULL,
    outgoing INTEGER NOT NULL,
    text TEXT NOT NULL,
    sent_at INTEGER NOT NULL,
    seen INTEGER NOT NULL DEFAULT 0,
    read_by_peer INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (chat_id, id)
);
CREATE TABLE IF NOT EXISTS outbox (
    hash TEXT PRIMARY KEY,
    chat_id INTEGER NOT NULL REFERENCES chats (id) ON DELETE CASCADE,
    blob BLOB NOT NULL,
    wake INTEGER NOT NULL,
    at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS received (
    hash TEXT PRIMARY KEY,
    chat_id INTEGER NOT NULL REFERENCES chats (id) ON DELETE CASCADE,
    at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS pq_skipped (
    chat_id INTEGER NOT NULL REFERENCES chats (id) ON DELETE CASCADE,
    counter INTEGER NOT NULL,
    key BLOB NOT NULL,
    PRIMARY KEY (chat_id, counter)
);
CREATE TABLE IF NOT EXISTS held (
    chat_id INTEGER NOT NULL REFERENCES chats (id) ON DELETE CASCADE,
    blob BLOB NOT NULL
);
";

/// Opens the SQLCipher database with a raw 32-byte key.
pub fn open(path: &str, key: &[u8; 32]) -> Result<Connection> {
    let db = Connection::open(path)?;
    let hex: String = key.iter().map(|b| format!("{b:02x}")).collect();
    // The key must be the first statement on the connection.
    db.execute_batch(&format!("PRAGMA key = \"x'{hex}'\";"))?;
    db.execute_batch("PRAGMA secure_delete = ON; PRAGMA foreign_keys = ON;")?;
    db.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(()))?;
    db.execute_batch(SCHEMA)?;
    // Databases from before nicknames lack the column.
    let has_name: bool =
        db.query_row("SELECT COUNT(*) FROM pragma_table_info('chats') WHERE name = 'name'", [], |r| r.get(0))?;
    if !has_name {
        db.execute_batch("ALTER TABLE chats ADD COLUMN name TEXT")?;
    }
    Ok(db)
}

/// Deleted rows are already zeroed (`secure_delete`); this also empties the WAL file.
pub fn truncate_wal(db: &Connection) -> Result<()> {
    db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
    Ok(())
}
