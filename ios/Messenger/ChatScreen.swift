import MessengerKit
import SwiftUI

/// One chat. Messages on screen count as read; leaving deletes what was read.
struct ChatScreen: View {
    let chat: Int64
    @Environment(AppModel.self) private var model
    @State private var draft = ""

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
        .navigationTitle(model.chats.first { $0.id == chat }?.emoji ?? "Chat")
        .navigationBarTitleDisplayMode(.inline)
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
