# Review before deploy (2026-12-16)

What this repo does: an end-to-end encrypted messenger with three parts:
- **Phone apps** (iOS and Android) that pair in person by QR code.
- **A shared Rust core** that encrypts messages and keeps them in an encrypted database on each phone.
- **A relay server** that passes messages between phones that are online, stores nothing, and wakes offline phones with an empty push.

Assumed load: a first launch on the internet: hundreds to a few thousand phones connected at once, most on mobile networks, and some clients hostile.

All 12 were fixed on 2026-12-16. File and line references point at the code as it was before the fixes.

## Must fix

1. **Messages that arrive while the app is in the background get deleted unseen** (`ios/Messenger/AppModel.swift:91-96`, `android/app/src/main/java/com/example/messenger/AppModel.kt:38-55`)
   - **What this is:** Whenever something arrives, the app reloads the chat that is open on screen. Loading a chat marks its messages as read.
   - **Problem:** It also does this in the background. On Android, a user opens a chat and presses Home. Later a wake push fetches a reply, the app marks it read, sends a read receipt and shows "New message". The user taps the notification, the app deletes read messages on start (`MessengerApp.kt:64`), and the reply is gone. The iPhone has the same problem during the 25 s it stays connected after you leave the app.
   - **Fix:** Only open the chat while the app is in front:
     - iOS: `if let shown, wantsActive` on line 95.
     - Android: skip `openChat` unless `ProcessLifecycleOwner.get().lifecycle.currentState.isAtLeast(STARTED)`. `onResume` already reloads the chat when the user comes back.
   - **If we skip it:** People lose messages they never saw, while the sender sees "Read".

2. **Too many connections shut down the whole relay** (`relay/src/lib.rs:67-69`, `relay/src/main.rs:98`)
   - **What this is:** The relay's main loop accepts new connections. Each connection uses one file handle, and the system caps how many a process may have.
   - **Problem:** When the cap is reached, accepting fails, the `?` ends the loop, and the relay exits. Tested: with the cap set to 64, the relay quit with "Too many open files" after 55 idle connections. A common default cap is 1,024, so about 1,000 phones would bring it down. So would one attacker holding 1,000 idle sockets, because a socket that never finishes the WebSocket handshake (`lib.rs:77`) is never closed.
   - **Fix:**
     - When accepting fails, wait 100 ms and continue instead of exiting.
     - Put a 10 s timeout on the handshake.
     - Raise the file-handle cap in the deployment.
   - **If we skip it:** The relay dies on the first busy evening or the first cheap attack, and everyone goes offline.

3. **A connection that died silently still counts as online** (`relay/src/lib.rs:96`, `relay/src/lib.rs:123-126`, `ios/MessengerKit/Sources/MessengerKit/Engine.swift:49`, `android/app/src/main/java/com/example/messenger/Engine.kt:45`)
   - **What this is:** The relay passes messages to a phone while its WebSocket exists, and only wakes the phone when there is none. Neither side ever sends a ping.
   - **Problem:** Phones often lose connections without closing them, for example in a lift or when switching from Wi-Fi to mobile data.
     - The relay keeps writing into the dead connection for 15 minutes or more and never wakes the phone.
     - The sender is not put on the waiting list, so when the phone comes back nobody re-sends. The message sits until the sender's app reconnects, which can be hours later.
   - **Fix:**
     - Relay: send a ping every 20 s, and drop connections that have been silent for 60 s.
     - Relay: when passing on a message, also put the sender on the waiting list. The phone's next connect then triggers a re-send; duplicates are already dropped.
     - Android: `OkHttpClient.Builder().pingInterval(20, SECONDS)`.
     - iOS: call `sendPing` every 20 s and reconnect if it fails.
   - **If we skip it:** Messages arrive hours late with no notification, mostly on mobile networks.

4. **One frame over 64 KiB locks a phone out for good** (`core/src/client.rs:263`, `core/src/client.rs:307-312`, `core/src/client.rs:397-404`)
   - **What this is:** The relay cuts any connection that sends a frame over 64 KiB. The phone keeps everything not yet acknowledged and re-sends it on every connect.
   - **Problem:** The core can build frames that big. Measured sizes:

     | What the phone sends | Frame size |
     |---|---|
     | Read receipt for about 1,800 unread messages | 67,692 bytes |
     | Subscription for 431 or more chats | 65,544 bytes |
     | 16 KiB text of control characters | 131,628 bytes |

     The text case happens because the length check runs before JSON encoding, which turns each control character into 6 bytes. After any of these, every reconnect sends the frame again and gets cut off, so the phone never stays online.
   - **Fix:** Send read receipts in groups of 500 ids and subscriptions in groups of 200 inboxes. Check `serde_json::to_string(text)?.len()` instead of `text.len()`.
   - **If we skip it:** A busy chat, or a contact who sends 2,000 short messages on purpose, breaks the app until the chat is deleted.

5. **One client can fill the relay's memory and use up the push quota** (`relay/src/lib.rs:114-139`, `relay/src/push.rs:30`)
   - **What this is:** For a phone that is offline, the relay keeps a "waiting" note under the inbox name it was sent to. It then wakes whatever push token the attached ticket names.
   - **Problem:** Several gaps add up:
     - Inbox names are never checked; a 60 KB name is accepted.
     - Nothing limits notes or subscriptions per connection, so memory grows by about what a client uploads.
     - Anyone can make a valid ticket, because the relay's public key ships inside the apps. Each ticket with a made-up token becomes a real request to Apple or Google, and enough of them hit Google's per-project limit or get the sender throttled by Apple.
     - Tickets marked "dev" are printed to the log even on a production relay, as attacker-chosen text.
   - **Fix:**
     - Refuse inbox names that aren't 43 base64url characters.
     - Cap each connection: for example 1,000 inboxes, 1,000 waiting notes and 20 wakes per minute.
     - Ignore dev tickets when APNs or FCM is set up.
   - **If we skip it:** One script can take the relay down, or use up the push quota so real wakes stop.

## Should fix

6. **Signature checks run while holding the lock everyone shares** (`relay/src/lib.rs:111-129`)
   - **What this is:** Every frame takes one global lock, so only one task at a time touches the relay's shared tables.
   - **Problem:** A subscription checks each inbox signature, and a send opens the ticket, while holding that lock. One full subscription is about 430 signature checks, roughly 20 ms, and no message moves for anyone meanwhile. After a relay restart every phone subscribes at once.
   - **Fix:** Check the proofs and open the ticket before `hub.lock()`. They need nothing from the shared tables.
   - **If we skip it:** Everyone gets delays at peak times, and stalling the relay is easy.

7. **Push requests can hang forever** (`relay/src/push.rs:59`, `relay/src/push.rs:134`)
   - **What this is:** Each wake is one request to Apple or Google, running in its own task.
   - **Problem:** `reqwest::Client::new()` has no time limit. If Apple or Google stops answering, every wake task waits forever and they pile up in memory.
   - **Fix:** Use `reqwest::Client::builder().timeout(Duration::from_secs(10)).build()?` in both places.
   - **If we skip it:** An outage at Apple or Google slowly eats the relay's memory.

8. **Undelivered messages are kept and re-sent forever** (`core/src/store.rs:30-35`, `core/src/client.rs:409-423`)
   - **What this is:** The outbox keeps each message until the other phone acknowledges it, and every connect re-sends all of it.
   - **Problem:** A contact who lost their phone, or deleted the chat, never acknowledges anything.
     - Every app start re-sends to them and wakes their phone for as long as their ticket is valid (30 days).
     - On the iPhone, every time you leave the app it stays awake 25 s waiting for them.
   - **Fix:** Add a timestamp column to the outbox, and delete entries older than 30 days in `purge`. Doing it now is cheap, because no installed database needs migrating yet.
   - **If we skip it:** Battery drain that grows over time, and pushes to someone who deleted the chat.

9. **A missing relay key file silently turns off every wake** (`relay/src/main.rs:103`)
   - **What this is:** At start the relay reads its ticket key, and quietly makes a new one if the file is missing.
   - **Problem:** The apps seal tickets to the old public key, which is built into them. After one redeploy without the file (for example a container without a volume), no ticket opens and no phone is ever woken. Nothing logs an error.
   - **Fix:** Make a new key only when an explicit `--new-key` flag is given; otherwise refuse to start if the file is missing.
   - **If we skip it:** One deploy mistake turns off all pushes until a new app release.

10. **The iPhone app can be suspended while holding the shared lock** (`ios/Messenger/AppModel.swift:26-33`, `ios/Messenger/AppModel.swift:58-62`)
    - **What this is:** When you leave the app, it asks iOS for background time, but only once any earlier start-up step has finished.
    - **Problem:** Tap a "New message" notification and leave again within a second, while the extension still holds the lock. The app may take the lock and open the database after it is already in the background, before it has asked for background time. iOS kills apps that go to sleep holding a lock in a shared folder (crash code 0xdead10cc).
    - **Fix:** Call `beginBackgroundTask` immediately in `setActive(false)`, and end it when the queued close finishes.
    - **If we skip it:** Rare crashes in the background. The data stays safe, because every write is a transaction.

11. **No test covers when the apps treat a chat as read** (`ios/Messenger/`, `android/app/src/main/`)
    - **What this is:** The core's read-once logic has tests, but the apps decide when a chat counts as "on screen".
    - **Problem:** That decision has no test, which is how finding 1 got through.
    - **Fix:** One UI test per app against the dev relay: open a chat, send the app to the background, deliver a message, come back, and check the message is there and unread.
    - **If we skip it:** The next change to the screens can lose messages again without anyone noticing.

## Nice to have

12. **Two copies of the same clock function** (`relay/src/lib.rs:144`, `relay/src/push.rs:210`)
    - **What this is:** Both files have their own `unix_now()`.
    - **Problem:** Two copies that must stay the same.
    - **Fix:** Make the one in `lib.rs` `pub(crate)` and delete the other.
    - **If we skip it:** Nothing breaks; it's 4 extra lines.

Verdict: not ready to deploy. Fix 1–5 first: message loss, relay crash, missed wakes, client lockout and relay abuse. Then do the planned deploy work: TLS in front of the relay, and the real relay address and key in both apps.

Lean: -4 lines, -0 dependencies possible.

Not checked:
- Real delivery through APNs and FCM.
- The notification extension on a real iPhone; the Simulator can't start it.
- Device signing and Keychain sharing between the app and the extension on a device.
- Android release builds.
- The relay under real load; no load test was run.
- The cryptography itself, which needs a specialist review.
- The generated binding files and the build scripts on Linux. The terminal client was only skimmed, since it's a dev tool.
