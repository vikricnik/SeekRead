# E2E messenger: design

Phones pair in person by QR code, and messages travel end-to-end encrypted through a relay that stores nothing. Pushes only wake phones up, and messages are deleted once read.

## Decisions

| Topic | Decision |
|---|---|
| Key exchange | In person only: both phones scan each other's QR code |
| Server | Stores nothing (no messages, no push tokens, no database); forwards only between live connections |
| Push | Wake-up only: fixed "New message" text, no data |
| Messages | Deleted from every device once read |
| Quantum computers | A random secret in each QR code seals every message, so recorded traffic stays closed even to a future quantum computer |

## Architecture

```
 ┌─────────┐  WebSocket  ┌─────────────────────────┐  WebSocket  ┌─────────┐
 │ Phone A │<───────────>│      Relay server       │<───────────>│ Phone B │
 └─────────┘             │ memory: inbox → socket  │             └─────────┘
                         │         waiting senders │                  ^
                         │ saved:  nothing         │                  │ wakes B
                         └────────────┬────────────┘                  │
                                      └── empty push ──> APNs/FCM ────┘
```

Phone A is woken the same way when B writes. The push token comes from the wake ticket A attached.

## 1. Keys and pairing (in person)

Each install creates an identity key pair. Each new chat creates a one-time key and an inbox key pair, and `inbox_id = hash(inbox_pub)`.

```
A shows QR       { A.identity, A.one_time_key, A.inbox_pub, secret_A }
B scans, shows   { B.identity, B.inbox_pub, A's inbox id, secret_B }
A scans
B → relay → A's inbox: "hello" with B's wake ticket (starts the Double Ratchet)
A checks: sender key == the B.identity it scanned, ACKs with A's wake ticket
Both screens show the same 4 emoji → paired
```

- The camera does the key check: no key server, no safety numbers.
- Wake tickets are swapped in the hello and its ACK (section 3).
- Lost or new phone: pair again with everyone, in person.
- Post-quantum layer: both phones derive a key from secret_A and secret_B (32 random bytes each, new for every chat). Those secrets only ever appear on the two screens, so they never cross the network. Every Olm message is sealed again with ChaCha20-Poly1305 under a per-message key from a one-way hash chain (one per direction, HKDF-SHA256), and each step is deleted once used. Breaking X25519 later doesn't open recorded traffic.
- The QR codes are therefore private: a photo of both codes plus a recording of the relay could open that chat.

## 2. Sending and delivery

```
A: encrypt once, save the ciphertext in the outbox,
   send it to B's inbox with B's latest wake ticket
   ├─ B connected   → relay forwards it → B ACKs → A removes it from the outbox
   └─ not connected → relay drops it, opens the ticket, sends B an empty wake push,
                      and notes in memory that A is waiting for B
        B's phone wakes, connects, subscribes its inboxes          (~2–3 s)
        relay tells A "B is online" → A sends everything pending for B
        B decrypts, saves it as unread, ACKs with a fresh ticket → A removes it from the outbox
```

- After sending, A's app asks the OS for about 30 s of background time.
- Duplicates are dropped by hashing the ciphertext; the outbox keeps the encrypted bytes, so a re-send is byte-for-byte the same.
- Catch-up when B's phone was off: the message waits in A's outbox and goes the next time A's app runs while B's phone is on.
- If A loses or wipes the phone before delivery, the message is gone.

## 3. Wake tickets and wake pushes

```
wake ticket = sealed with the relay's public key:
              { push token, "apns" or "fcm", expires in 30 days }
```

- Each phone gives every contact a fresh ticket inside the encrypted chat: in the pairing hello or ACK, then with every message, ACK and read receipt.
- Only the relay can open a ticket. It opens one only to send a wake, then forgets the token.
- New push token from the OS: the next messages carry tickets with the new token.
- Rotating the relay's key: keep the old private key until its tickets have expired.

```
iOS      {"aps": {"alert": {"body": "New message"}, "mutable-content": 1}}
         push type alert, priority 10, expiry 0, same apns-collapse-id every time
Android  FCM data-only, high priority, ttl 0: {"w": "1"}
```

- The push carries no message, sender or chat id. Expiry 0: Apple and Google try once and keep nothing.
- iOS: the Notification Service Extension (about 30 s) does the connect-and-receive from section 2 and leaves the text as "New message".
- Android: the app posts its own "New message", and can skip it when nothing arrived.

## 4. Read-once messages

- A message is marked seen when it appears on screen.
- Seen messages are deleted when you leave the chat, when the app goes to the background, and when the app starts.
- Sent messages are deleted the same way once the other person has read them (encrypted read receipt, sent like an ACK).
- SQLite `secure_delete` on; WAL truncated after deleting.
- The chat is hidden when the app goes to the background; `FLAG_SECURE` on Android chat screens.
- OS backups off for the database (`isExcludedFromBackup`, `allowBackup="false"`).

## 5. Relay server

```
subscribe(inbox_ids, signatures)   memory: inbox → socket
send(inbox, blob, wake_ticket)     connected? forward : drop + open ticket → wake push + note waiting sender
on subscribe(inbox)                tell waiting senders "online"
saved:                             nothing
```

- No queue, no message table, no retries, no database. A "waiting" note is dropped when the sender disconnects.
- No payload logging anywhere.
- Rate-limit wake pushes per push token, in memory.
- Blocking a contact: delete that chat's inbox and stop sending them tickets.
- What it can see: IP addresses, when each inbox is online, message sizes and timing, and a push token at the moment it sends a wake. Never content.

## 6. Stack

- Crypto core (Rust): vodozemac (Double Ratchet) inside a post-quantum layer (HKDF-SHA256 hash chains, ChaCha20-Poly1305), plus the protocol and storage code; UniFFI for Swift and Kotlin.
- iOS: Swift; Notification Service Extension and app share one SQLCipher database through an App Group, with a file lock around the ratchet state; keys in the Keychain as `AfterFirstUnlockThisDeviceOnly`.
- Android: Kotlin, FCM data messages, SQLCipher, Keystore.
- Server: a WebSocket relay with no database; tickets are sealed boxes; pushes through APNs and FCM.

## 7. Not designed yet

Groups; photos and files; sender name in notifications; waking contacts when your phone comes back online; an expiry for messages nobody reads. Post-quantum, still open: recovery after a phone is compromised (needs a post-quantum ratchet), ML-KEM wake tickets, ML-DSA inbox signatures, and hybrid ML-KEM TLS on the relay's proxy.
