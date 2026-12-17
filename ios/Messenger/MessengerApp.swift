import MessengerKit
import SwiftUI
import UserNotifications

@MainActor let model = AppModel()

#if targetEnvironment(simulator)
/// `simctl push` never starts a notification extension, so in the Simulator
/// `xcrun simctl launch booted com.example.messenger -fetch-once` runs the extension's job here, then quits.
private let fetchOnce = ProcessInfo.processInfo.arguments.contains("-fetch-once")
#else
private let fetchOnce = false
#endif

@main
struct MessengerApp: App {
    @UIApplicationDelegateAdaptor private var delegate: AppDelegate
    @Environment(\.scenePhase) private var phase

    var body: some Scene {
        WindowGroup {
            ContentView()
                .environment(model)
                // Hides the chats in the app switcher and whenever the app isn't in front.
                .overlay { if phase != .active { PrivacyCover() } }
        }
        .onChange(of: phase, initial: true) { _, phase in
            guard !fetchOnce else { return }
            model.onScreen = phase == .active
            switch phase {
            case .active: model.setActive(true)
            case .background: model.setActive(false)
            default: break
            }
        }
    }
}

final class AppDelegate: NSObject, UIApplicationDelegate {
    func application(
        _ application: UIApplication,
        didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]? = nil
    ) -> Bool {
        if fetchOnce {
            Task {
                if let config = try? Config() { await Fetch.run(config) }
                exit(0)
            }
            return true
        }
        // The wake push is a visible "New message"; the extension fetches while it shows.
        UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .sound]) { _, _ in }
        #if targetEnvironment(simulator)
        model.wakeTarget = (.dev, "ios-simulator")  // no APNs here: the relay just prints the wake
        #else
        application.registerForRemoteNotifications()
        #endif
        return true
    }

    func application(_ application: UIApplication, didRegisterForRemoteNotificationsWithDeviceToken token: Data) {
        model.wakeTarget = (.apns, token.map { String(format: "%02x", $0) }.joined())
    }
}

struct PrivacyCover: View {
    var body: some View {
        ZStack {
            Rectangle().fill(.background)
            Image(systemName: "lock.fill").font(.largeTitle).foregroundStyle(.secondary)
        }
        .ignoresSafeArea()
    }
}
