import MessengerKit
import XCTest
@testable import Messenger

/// A message that arrives while the app is in the background must still be there, unread, when the
/// user comes back to the open chat. Needs the dev relay running (see README).
@MainActor
final class ReadRuleTests: XCTestCase {
    func testAMessageThatArrivesInTheBackgroundIsStillThereWhenTheChatIsSeen() async throws {
        let config = try Config()
        // The host app's scene may still sit behind the notification permission prompt, inactive.
        model.onScreen = true
        model.setActive(true)
        try await waitFor("the app to connect") { model.online }

        let peer = try Peer(relayKey: config.relayKey)
        peer.connect(config.relayURL)
        try await Task.sleep(for: .milliseconds(500)) // the peer's challenge
        let started = await model.startPairing()
        let offer = try XCTUnwrap(started)
        let reply = try await peer.scan(offer.code)
        try await Task.sleep(for: .milliseconds(500)) // the peer's hello reaches the app
        _ = try await model.scan(reply)
        try await waitFor("pairing") { model.pairedChats.contains(offer.chat) }
        await model.show(offer.chat)

        // Covered (Control Center, a call): what arrives now stays unread until the chat is seen again.
        model.onScreen = false
        try await peer.say("still there?")
        try await waitFor("the message to arrive") { model.chats.first { $0.id == offer.chat }?.unread == 1 }
        try await Task.sleep(for: .milliseconds(500)) // time for a wrong open to finish
        await model.show(offer.chat) // refreshes the list; opens nothing while covered
        XCTAssertEqual(model.chats.first { $0.id == offer.chat }?.unread, 1, "covered, so not read")
        XCTAssertFalse(model.messages.contains { $0.text == "still there?" })
        model.onScreen = true
        await model.show(offer.chat)
        XCTAssert(model.messages.contains { $0.text == "still there?" })

        // The app sends while the peer is away, so after leaving the screen it stays connected, waiting.
        peer.disconnect()
        await model.send("are you there?", to: offer.chat)
        model.onScreen = false
        model.setActive(false)
        // The peer comes back and answers before it ACKs, while the app is still in the background.
        peer.holdingAcks = true
        peer.connect(config.relayURL)
        try await Task.sleep(for: .seconds(1))
        try await peer.say("yes, here")
        try await Task.sleep(for: .seconds(1))
        await peer.releaseAcks()
        try await waitFor("the app to close its connection") { !model.online }

        model.onScreen = true
        model.setActive(true)
        try await waitFor("the answer on screen") { model.messages.contains { $0.text == "yes, here" } }

        peer.disconnect()
        await model.hide(offer.chat)
        await model.delete(offer.chat)
    }

    private func waitFor(_ what: String, _ condition: () -> Bool) async throws {
        let start = ContinuousClock.now
        while !condition() {
            guard ContinuousClock.now - start < .seconds(15) else {
                XCTFail("Timed out waiting for \(what)")
                throw CancellationError()
            }
            try await Task.sleep(for: .milliseconds(100))
        }
    }
}

/// The other phone, inside the test: its own core and database, on the same relay.
@MainActor
private final class Peer {
    private let core: MessengerFFI.Messenger
    private var socket: URLSessionWebSocketTask?
    private var chat: Int64 = 0
    /// While set, what the peer answers to deliveries (its ACKs) is held back.
    var holdingAcks = false
    private var held: [String] = []

    init(relayKey: Data) throws {
        let path = FileManager.default.temporaryDirectory.appending(path: "peer-\(UUID().uuidString).db")
        let key = Data((0..<32).map { _ in UInt8.random(in: .min ... .max) })
        core = try MessengerFFI.Messenger.open(path: path.path(percentEncoded: false), dbKey: key, relayPublicKey: relayKey)
    }

    func connect(_ url: URL) {
        let socket = URLSession.shared.webSocketTask(with: url)
        self.socket = socket
        socket.resume()
        Task {
            while case .string(let frame)? = try? await socket.receive() {
                await handle(frame)
            }
        }
    }

    func disconnect() {
        socket?.cancel(with: .goingAway, reason: nil)
        socket = nil
    }

    func scan(_ code: String) async throws -> String {
        let scanned = try core.scan(code: code, now: now)
        chat = scanned.chat
        await send(scanned.output.frames)
        return try XCTUnwrap(scanned.reply)
    }

    func say(_ text: String) async throws {
        await send(try core.sendText(chat: chat, text: text, now: now).frames)
    }

    func releaseAcks() async {
        holdingAcks = false
        await send(held)
        held = []
    }

    private func handle(_ frame: String) async {
        guard let out = try? core.handle(frame: frame, now: now) else { return }
        if holdingAcks, frame.contains(#""type":"deliver""#) {
            held += out.frames
        } else {
            await send(out.frames)
        }
    }

    private func send(_ frames: [String]) async {
        for frame in frames {
            try? await socket?.send(.string(frame))
        }
    }

    private var now: UInt64 { UInt64(Date().timeIntervalSince1970) }
}
