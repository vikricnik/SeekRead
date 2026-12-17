import Foundation
import Network
import os

public enum Change: Sendable {
    case event(Event)
    case online(Bool)
}

/// One process's side of the relay: the database (while it holds the lock) and one WebSocket,
/// driven by the Rust core. The Swift twin of `cli/src/lib.rs`.
public actor Engine {
    public nonisolated let changes: AsyncStream<Change>
    private let continuation: AsyncStream<Change>.Continuation
    private var messenger: Messenger?
    private var lock: FileLock?
    private let relayURL: URL
    private var socket: URLSessionWebSocketTask?
    private var heard = ContinuousClock.now
    private var online = false
    /// The wait between connection attempts, and whether a network change has cut it short.
    private var retry: Task<Void, Never>?
    private var retryNow = false

    /// Opens the shared database, waiting while the other process has it, unless `wait` is false.
    public static func open(_ config: Config, wait: Bool) async throws -> Engine? {
        let lockFile = config.folder.appending(path: "lock")
        var lock = try FileLock.acquire(lockFile)
        while lock == nil {
            guard wait else { return nil }
            try await Task.sleep(for: .milliseconds(250))
            lock = try FileLock.acquire(lockFile)
        }
        let key = try Keychain.databaseKey(group: config.group)
        let path = config.folder.appending(path: "messenger.db").path(percentEncoded: false)
        let messenger = try Messenger.open(path: path, dbKey: key, relayPublicKey: config.relayKey)
        return Engine(messenger: messenger, lock: lock!, relayURL: config.relayURL)
    }

    private init(messenger: Messenger, lock: FileLock, relayURL: URL) {
        (self.messenger, self.lock, self.relayURL) = (messenger, lock, relayURL)
        (changes, continuation) = AsyncStream.makeStream()
    }

    /// Connects and answers the relay until `close()`, reconnecting after about 1, 2, 4 … 30 s, or at
    /// once on a new network.
    public func run() async {
        let monitor = watchNetwork()
        defer { monitor.cancel() }
        var delay = Duration.seconds(1)
        while messenger != nil {
            let socket = URLSession.shared.webSocketTask(with: relayURL)
            self.socket = socket
            socket.resume()
            let pinger = Task { await Self.keepAlive(socket) }
            do {
                while true {
                    guard case .string(let frame) = try await socket.receive() else { continue }
                    heard = .now
                    // A frame the core can't use is dropped; anything lost is re-sent by its sender.
                    guard let out = try? messenger?.handle(frame: frame, now: Self.now) else { continue }
                    if !online { setOnline(true) }
                    delay = .seconds(1)
                    await send(out)
                }
            } catch {}
            pinger.cancel()
            socket.cancel(with: .goingAway, reason: nil)
            if self.socket === socket { self.socket = nil }
            setOnline(false)
            guard messenger != nil else { break }
            if !retryNow {
                // 50–100 % of the wait, so phones don't all reconnect in the same second after a relay restart.
                let wait = Task { [delay] in _ = try? await Task.sleep(for: delay * Double.random(in: 0.5...1)) }
                retry = wait
                await wait.value
            }
            delay = retryNow ? .seconds(1) : min(delay * 2, .seconds(30))
            retryNow = false
        }
    }

    /// A connection doesn't survive a switch of network (Wi-Fi to mobile data, a lift and back):
    /// reconnect at once instead of after a missed pong and the backoff.
    private func watchNetwork() -> NWPathMonitor {
        let monitor = NWPathMonitor()
        // The first update is the network we start on; later ones may be new.
        let last = OSAllocatedUnfairLock<(seen: Bool, interface: String?)>(initialState: (false, nil))
        monitor.pathUpdateHandler = { path in
            let interface = path.status == .satisfied ? path.availableInterfaces.first?.name : nil
            let isNew = last.withLock { last in
                defer { last = (true, interface) }
                return last.seen && interface != nil && interface != last.interface
            }
            if isNew { Task { await self.networkChanged() } }
        }
        monitor.start(queue: DispatchQueue(label: "Engine.network"))
        return monitor
    }

    private func networkChanged() {
        retryNow = true
        retry?.cancel()
        socket?.cancel(with: .goingAway, reason: nil)
    }

    /// A connection can die without failing (a lift, a network switch). Ping every 20 s; without a pong
    /// 10 s later the socket is cut, so `receive` fails and `run` reconnects.
    private static func keepAlive(_ socket: URLSessionWebSocketTask) async {
        while !Task.isCancelled {
            try? await Task.sleep(for: .seconds(20))
            let pong = OSAllocatedUnfairLock(initialState: false)
            socket.sendPing { error in pong.withLock { $0 = error == nil } }
            try? await Task.sleep(for: .seconds(10))
            if !Task.isCancelled, !pong.withLock({ $0 }) {
                socket.cancel(with: .goingAway, reason: nil)
                return
            }
        }
    }

    /// Closes the database, then gives the lock to the other process. The engine is done after this.
    public func close() {
        messenger = nil
        lock = nil
        socket?.cancel(with: .normalClosure, reason: nil)
        socket = nil
        continuation.finish()
    }

    /// True once connected and nothing has come from the relay for `quiet`.
    public func isQuiet(for quiet: Duration) -> Bool { online && ContinuousClock.now - heard > quiet }

    // MARK: The core's calls; each sends the frames it produced.

    public func setWakeTarget(_ platform: Platform, token: String) throws {
        try core().setWakeTarget(platform: platform, token: token)
    }

    public func chats() throws -> [Chat] { try core().chats() }

    public func startPairing() async throws -> Offer {
        let offer = try core().startPairing()
        await send(offer.output)
        return offer
    }

    public func scan(_ code: String) async throws -> Scanned {
        let scanned = try core().scan(code: code, now: Self.now)
        await send(scanned.output)
        return scanned
    }

    public func sendText(_ text: String, to chat: Int64) async throws {
        await send(try core().sendText(chat: chat, text: text, now: Self.now))
    }

    /// The chat as shown on screen: its incoming messages count as read now.
    public func openChat(_ chat: Int64) async throws -> [MessageView] {
        let opened = try core().openChat(chat: chat, now: Self.now)
        await send(opened.output)
        return opened.messages
    }

    public func leaveChat(_ chat: Int64) throws { try core().leaveChat(chat: chat) }
    public func deleteChat(_ chat: Int64) throws { try core().deleteChat(chat: chat) }
    public func renameChat(_ chat: Int64, to name: String) throws { try core().renameChat(chat: chat, name: name) }
    public func purge() throws { try core().purge(now: Self.now) }
    public func pending() throws -> UInt64 { try core().pending() }

    // MARK: -

    private func core() throws -> Messenger {
        guard let messenger else { throw SetupError("The database is closed.") }
        return messenger
    }

    /// Reports the events, sends the frames. Offline, frames are dropped: the outbox re-sends
    /// after the next challenge.
    private func send(_ out: Output) async {
        for event in out.events { continuation.yield(.event(event)) }
        guard let socket else { return }
        for frame in out.frames {
            try? await socket.send(.string(frame))
        }
    }

    private func setOnline(_ online: Bool) {
        self.online = online
        continuation.yield(.online(online))
    }

    static var now: UInt64 { UInt64(Date().timeIntervalSince1970) }
}

/// The notification extension's job: unless the app has the database, connect, take what is
/// waiting, and close again before the system's 30 s are up.
public enum Fetch {
    public static func run(_ config: Config, quiet: Duration = .seconds(3), limit: Duration = .seconds(25)) async {
        guard let engine = try? await Engine.open(config, wait: false) else { return }
        let runner = Task { await engine.run() }
        let start = ContinuousClock.now
        while ContinuousClock.now - start < limit {
            try? await Task.sleep(for: .milliseconds(250))
            if await engine.isQuiet(for: quiet) { break }
        }
        await engine.close()
        runner.cancel()
        await runner.value
    }
}
