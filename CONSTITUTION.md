# Constitution

The rules this project does not bend. If a change breaks one of them, the change is wrong, not the rule. To change a rule, change this file first, on purpose, in its own commit.

How the rules are carried out: [docs/design.md](docs/design.md).

## 1. Privacy

1. **Only the two phones read a message.** Everything leaves a phone end-to-end encrypted. No feature, debug mode or log may weaken that.
2. **The relay stores nothing.** No messages, no push tokens, no database, no queue, no access logs. Its state lives in memory and is lost on restart.
3. **Pushes carry no data.** A wake says "New message" and nothing else: no sender, no chat, no content.
4. **Read means gone.** A message is deleted from every device once it is read. Nothing is backed up by the OS.
5. **Keys are swapped in person.** Pairing happens by scanning QR codes face to face. No key server, no contact discovery, no account.
6. **Recorded traffic stays closed.** Every chat holds a secret that never crosses the network, so breaking today's public-key crypto later does not open old messages.

## 2. Security

1. Treat every client and every network byte as hostile. Validate sizes, formats and rates at the relay and in the core.
2. Use vetted crypto libraries. Never write our own primitives.
3. Secrets stay out of the repository: relay keys, APNs keys, service account files.
4. One failing client must not take the relay down, and one hostile contact must not lock a phone out.

## 3. Code

1. **One core.** Protocol, crypto and storage live once, in Rust (`shared/proto/`, `shared/core/`). The apps are thin shells over it through `shared/ffi/`.
2. **Boring and small.** Prefer the standard library and existing dependencies. Add a dependency only when it saves real work, and never in the crypto path without review.
3. **Tests come with behaviour.** Changes to the core, the relay or the read-once rules ship with a test. `cargo test --workspace` stays green.
4. **No silent data loss.** A message is never dropped without the sender still holding it to re-send.

## 4. Process

1. Design decisions go in [docs/design.md](docs/design.md) before or with the code.
2. Before a deploy, review against real load and hostile clients, as in [docs/review-before-deploy.md](docs/review-before-deploy.md).
3. What is not built yet is written down as not built, never faked.
