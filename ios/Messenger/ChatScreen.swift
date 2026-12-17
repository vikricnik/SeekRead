import MessengerKit
import SwiftUI

/// One chat. Messages on screen count as read; leaving deletes what was read.
struct ChatScreen: View {
    let chat: Int64
    @Environment(AppModel.self) private var model
    @State private var draft = ""
    @State private var renaming = false
    @State private var newName = ""

    private var current: Chat? { model.chats.first { $0.id == chat } }

    var body: some View {
        ScrollView {
            LazyVStack(spacing: 8) {
                ForEach(model.messages, id: \.id) { Bubble(message: $0) }
            }
            .padding()
        }
        .defaultScrollAnchor(.bottom)
        .overlay {
            if model.messages.isEmpty {
                ContentUnavailableView("Nothing here", systemImage: "eye.slash",
                                       description: Text("Messages are deleted once they're read."))
            }
        }
        .safeAreaInset(edge: .bottom) {
            HStack {
                TextField("Message", text: $draft, axis: .vertical).textFieldStyle(.roundedBorder)
                Button("Send", systemImage: "arrow.up.circle.fill") {
                    let text = draft
                    draft = ""
                    Task { await model.send(text, to: chat) }
                }
                .labelStyle(.iconOnly).font(.title2)
                .disabled(draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
            .padding()
            .background(.bar)
        }
        .navigationTitle(current?.name ?? current?.emoji ?? "Chat")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            // The emoji stay in view under a nickname: they are the safety check.
            if let name = current?.name {
                ToolbarItem(placement: .principal) {
                    VStack(spacing: 0) {
                        Text(name).font(.headline)
                        Text(current?.emoji ?? "").font(.caption)
                    }
                }
            }
            ToolbarItem(placement: .topBarTrailing) {
                Button("Rename", systemImage: "pencil") {
                    newName = current?.name ?? ""
                    renaming = true
                }
            }
        }
        .alert("Rename chat", isPresented: $renaming) {
            TextField("Name", text: $newName)
            Button("Save") { Task { await model.rename(chat, to: newName) } }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("Only on this phone. Leave empty to show the emoji.")
        }
        .task { await model.show(chat) }
        .onDisappear { Task { await model.hide(chat) } }
    }
}

struct Bubble: View {
    let message: MessageView

    var body: some View {
        VStack(alignment: message.outgoing ? .trailing : .leading, spacing: 2) {
            Text(message.text)
                .padding(.horizontal, 12).padding(.vertical, 8)
                .foregroundStyle(message.outgoing ? .white : .primary)
                .background(message.outgoing ? AnyShapeStyle(.blue) : AnyShapeStyle(.fill.secondary),
                            in: .rect(cornerRadius: 16))
            if message.outgoing {
                Text(message.readByPeer ? "✓✓ Read" : "✓ Sent").font(.caption2).foregroundStyle(.secondary)
            }
        }
        .frame(maxWidth: .infinity, alignment: message.outgoing ? .trailing : .leading)
    }
}
