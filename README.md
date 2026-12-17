# Messenger

An end-to-end encrypted messenger. Phones pair in person by QR code, the relay stores nothing, pushes only wake the phone, and messages are deleted once read. Design: [docs/design.md](docs/design.md). Rules that don't bend: [CONSTITUTION.md](CONSTITUTION.md).

| Folder | What it is |
|---|---|
| `proto/`, `core/` | Rust: wire format, Double Ratchet sessions, the encrypted database, the client logic (no networking) |
| `relay/` | Rust: the relay server |
| `cli/` | Rust: a terminal client for trying the relay |
| `ffi/` | Rust: the core for Swift and Kotlin, through UniFFI |
| `ios/` | SwiftUI app (Swift 6) and its notification extension |
| `android/` | Jetpack Compose app |

## Run it

Needs Rust with the targets `aarch64-apple-ios`, `aarch64-apple-ios-sim` and `aarch64-linux-android`, Xcode, and the Android SDK with the NDK.

1. Relay: `cargo run -p messenger-relay -- --listen 127.0.0.1:8080`, adding `--new-key` the first time to create `relay.key`. It prints its public key. Without the key file it refuses to start, because a new key would silently stop every wake.
2. iOS: run `scripts/build-ios.sh`, set the `RELAY_KEY` build setting in `ios/Messenger.xcodeproj` to that key, and run the Messenger scheme in the Simulator.
3. Android: run `scripts/build-android.sh`, set `relayKey` in `android/gradle.properties`, start an emulator, then `cd android && ./gradlew installDebug`.
4. Tests: `cargo test --workspace`. The app tests need the relay running: `xcodebuild test -project ios/Messenger.xcodeproj -scheme Messenger -destination 'platform=iOS Simulator,name=iPhone 17 Pro'`, and, with an emulator running, `cd android && ./gradlew connectedDebugAndroidTest`.

Debug builds can copy and paste pairing codes, because a simulator's camera can't see another screen.
Without push credentials the relay prints each wake (`wake <token>`). Stand-ins for the push:

- iOS Simulator: `xcrun simctl push` never starts a notification extension, so
  `xcrun simctl launch booted com.example.messenger -fetch-once` runs the extension's job in the app.
- Android debug build: `adb shell am broadcast -n com.example.messenger/.DebugWake` does what an FCM wake does.

## Real pushes

Keep the APNs key and the service account file out of this repository: the relay only needs their paths.

**iPhone.** In the Apple Developer site, create a key with Apple Push Notifications enabled (Keys, +) and download `AuthKey_<KEY_ID>.p8`.
In `ios/Messenger.xcodeproj`, set `DEVELOPMENT_TEAM` to your team ID and `BUNDLE_ID` to an ID of your own; Xcode's automatic signing then registers the app, its App Group and push.
Set `RELAY_URL` to `ws://<your-mac>.local:8080`, run on the phone, and start the relay where the phone can reach it:

```
cargo run -p messenger-relay -- --listen 0.0.0.0:8080 \
    --apns-key AuthKey_KEY_ID.p8 --apns-key-id KEY_ID --apns-team TEAM_ID --apns-topic BUNDLE_ID --apns-sandbox
```

`--apns-sandbox` is for apps Xcode installs; leave it out for TestFlight and App Store builds.

**Android.** In the Firebase console, add an Android app with package `com.example.messenger` and put its `google-services.json` in `android/app/`. The build turns FCM on when that file is there.
Then, under Project settings, Service accounts, generate a private key and give its file to the relay: `--fcm-service-account service-account.json`.

## Not built yet

- Deployment: TLS in front of the relay (`wss://`), no access logs, rotating the relay key.
- Release signing for both apps.
