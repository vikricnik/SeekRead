import MessengerKit
import SwiftUI

struct ContentView: View {
    @Environment(AppModel.self) private var model
    @State private var pairing: PairMode?
    @State private var path: [Int64] = []

    var body: some View {
        @Bindable var model = model
        NavigationStack(path: $path) {
            List {
                if !model.online {
                    Label("Connecting to the relay…", systemImage: "wifi.slash").foregroundStyle(.secondary)
                }
                ForEach(model.chats, id: \.id) { chat in
                    NavigationLink(value: chat.id) { ChatRow(chat: chat) }
                }
                .onDelete { rows in
                    let ids = rows.map { model.chats[$0].id }
                    Task { for id in ids { await model.delete(id) } }
                }
            }
            .overlay {
                if model.chats.isEmpty {
                    ContentUnavailableView(
                        "No chats yet", systemImage: "qrcode",
                        description: Text("Meet in person: one of you shows a code, the other scans it.")
                    )
                }
            }
            .navigationTitle("Chats")
            .navigationDestination(for: Int64.self) { ChatScreen(chat: $0) }
            .toolbar {
                ToolbarItemGroup(placement: .primaryAction) {
                    Button("Scan", systemImage: "qrcode.viewfinder") { pairing = .scan }
                    Button("New chat", systemImage: "plus") { pairing = .show }
                }
            }
            .sheet(item: $pairing) { PairScreen(mode: $0) { path = [$0] } }
            .alert("Something went wrong", isPresented: .constant(model.problem != nil)) {
                Button("OK") { model.problem = nil }
            } message: {
                Text(model.problem ?? "")
            }
        }
    }
}

struct ChatRow: View {
    let chat: Chat

    var body: some View {
        HStack {
            VStack(alignment: .leading) {
                Text(chat.name ?? (chat.emoji.isEmpty ? "New chat" : chat.emoji)).font(.title3)
                if !chat.paired {
                    Text("Waiting for the other phone").font(.caption).foregroundStyle(.secondary)
                } else if chat.name != nil {
                    Text(chat.emoji).font(.caption).foregroundStyle(.secondary)
                }
            }
            Spacer()
            if chat.unread > 0 {
                Text("\(chat.unread)")
                    .font(.caption.bold()).foregroundStyle(.white)
                    .padding(.horizontal, 8).padding(.vertical, 2)
                    .background(.blue, in: .capsule)
                    .accessibilityLabel("\(chat.unread) unread")
            }
        }
    }
}
