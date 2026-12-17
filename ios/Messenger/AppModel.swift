import MessengerKit
import SwiftUI

/// The app's state. Holds the engine while the app is in front, and hands the database to the
/// notification extension when it goes to the background.
@MainActor @Observable
final class AppModel {
    private(set) var chats: [Chat] = []
    private(set) var online = false
    /// The chat on screen and its messages. Showing them marks them read.
    private(set) var shown: Int64?
    private(set) var messages: [MessageView] = []
    private(set) var pairedChats: Set<Int64> = []
    /// Set from the scene phase. Only a chat on a visible screen counts as read: while inactive
    /// (Control Center, a call, the app switcher) the lock cover hides it.
    var onScreen = false
    var problem: String?
    /// Our push token, as the OS gives it; every ticket we hand out carries it.
    var wakeTarget: (Platform, String)? {
        didSet { Task { await applyWakeTarget() } }
    }

    private var engine: Engine?
    private var tasks: [Task<Void, Never>] = []
    private var wantsActive = false
    private var transition: Task<Void, Never>?
    private var backgroundTask = UIBackgroundTaskIdentifier.invalid

    /// Scene phase changes, applied one at a time.
    func setActive(_ active: Bool) {
        wantsActive = active
        // Asked for at once, not when earlier steps finish: iOS kills an app it suspends while it
        // holds the shared database (0xdead10cc). Ended once the database is closed.
        if !active, backgroundTask == .invalid {
            backgroundTask = UIApplication.shared.beginBackgroundTask(withName: "Close") { [weak self] in
                self?.endBackgroundTask()
            }
        }
        let previous = transition
        transition = Task {
            await previous?.value
            if active { await activate() } else { await deactivate() }
        }
    }

    private func activate() async {
        guard wantsActive else { return }
        if engine == nil {
            do {
                // Waits if the extension is fetching (at most ~30 s).
                guard let engine = try await Engine.open(try Config(), wait: true) else { return }
                self.engine = engine
                try await engine.purge()
                tasks = [
                    Task { await engine.run() },
                    Task { for await change in engine.changes { await self.apply(change) } },
                ]
            } catch {
                report(error)
                return
            }
        }
        await applyWakeTarget()
        await refresh()
    }

    /// Read messages go; then, while something waits for the other phone, stay connected for up
    /// to 25 s of background time; then close the database and release it to the extension.
    private func deactivate() async {
        defer { endBackgroundTask() }
        guard let engine else { return }
        try? await engine.purge()
        let app = UIApplication.shared
        let start = ContinuousClock.now
        while !wantsActive, ContinuousClock.now - start < .seconds(25), app.backgroundTimeRemaining > 5 {
            guard let pending = try? await engine.pending(), pending > 0 else { break }
            try? await Task.sleep(for: .seconds(1))
        }
        if !wantsActive {
            await engine.close()
            tasks.forEach { $0.cancel() }
            (self.engine, online, messages) = (nil, false, [])
        }
    }

    private func endBackgroundTask() {
        guard backgroundTask != .invalid else { return }
        UIApplication.shared.endBackgroundTask(backgroundTask)
        backgroundTask = .invalid
    }

    private func applyWakeTarget() async {
        guard let engine, let (platform, token) = wakeTarget else { return }
        do { try await engine.setWakeTarget(platform, token: token) } catch { report(error) }
    }

    private func apply(_ change: Change) async {
        switch change {
        case .online(let online):
            self.online = online
        case .event(let event):
            if case .paired(let chat) = event { pairedChats.insert(chat) }
            await refresh()
        }
    }

    private func refresh() async {
        guard let engine else { return }
        do {
            chats = try await engine.chats()
            // Opening marks messages read: only while the chat can be seen. Otherwise nobody sees
            // them, and the purge when the app leaves the front would delete them unseen.
            if let shown, onScreen { messages = try await engine.openChat(shown) }
        } catch {
            report(error)
        }
    }

    private func report(_ error: Error) {
        problem = (error as? MessengerError)?.message ?? error.localizedDescription
    }

    // MARK: For the views

    func show(_ chat: Int64) async {
        shown = chat
        await refresh()
    }

    /// The chat left the screen: what was read in it is deleted now.
    func hide(_ chat: Int64) async {
        guard shown == chat else { return }
        (shown, messages) = (nil, [])
        do { try await engine?.leaveChat(chat) } catch { report(error) }
        await refresh()
    }

    func send(_ text: String, to chat: Int64) async {
        do { try await engine?.sendText(text, to: chat) } catch { report(error) }
        await refresh()
    }

    func startPairing() async -> Offer? {
        do {
            let offer = try await engine?.startPairing()
            await refresh()
            return offer
        } catch {
            report(error)
            return nil
        }
    }

    /// Throws for a bad code, so the pairing screen can say so and keep scanning.
    func scan(_ code: String) async throws -> Scanned? {
        let scanned = try await engine?.scan(code)
        await refresh()
        return scanned
    }

    func delete(_ chat: Int64) async {
        do { try await engine?.deleteChat(chat) } catch { report(error) }
        await refresh()
    }

    func rename(_ chat: Int64, to name: String) async {
        do { try await engine?.renameChat(chat, to: name) } catch { report(error) }
        await refresh()
    }
}
