@preconcurrency import AVFoundation
import CoreImage.CIFilterBuiltins
import MessengerKit
import SwiftUI

enum PairMode: String, Identifiable {
    case show, scan
    var id: Self { self }
}

/// Pairing in person. "show": show my code, then scan theirs. "scan": scan theirs, then show mine.
struct PairScreen: View {
    let mode: PairMode
    /// Shows the new chat once this screen is gone.
    let open: (Int64) -> Void
    @Environment(AppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @State private var offer: Offer?
    @State private var scanned: Scanned?
    @State private var scanning = false
    @State private var failure: String?

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(spacing: 20) {
                    if let failure, scanned == nil {
                        Label(failure, systemImage: "exclamationmark.triangle").foregroundStyle(.red)
                    }
                    if let scanned {
                        if let reply = scanned.reply {
                            CodeView(code: reply)
                            Text("Let them scan this code.")
                        }
                        Text(scanned.emoji).font(.system(size: 44))
                        Text("Both phones must show these emoji.").font(.headline)
                        if model.pairedChats.contains(scanned.chat) {
                            Label("Paired", systemImage: "checkmark.seal.fill").foregroundStyle(.green)
                            Button("Open chat") {
                                dismiss()
                                open(scanned.chat)
                            }
                            .buttonStyle(.borderedProminent)
                        } else {
                            ProgressView("Waiting for the other phone…")
                        }
                    } else if mode == .scan {
                        Scanner(found: scan)
                    } else if let offer {
                        CodeView(code: offer.code)
                        Text("Let them scan this, then scan theirs.")
                        Button("Scan their code", systemImage: "qrcode.viewfinder") { scanning = true }
                            .buttonStyle(.borderedProminent)
                    } else {
                        ProgressView()
                    }
                }
                .padding()
            }
            .navigationTitle(mode == .show ? "New chat" : "Scan a code")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(scanned == nil ? "Cancel" : "Done") { close() }
                }
            }
            .sheet(isPresented: $scanning) {
                Scanner(found: scan).presentationDetents([.large])
            }
            .task {
                if mode == .show, offer == nil { offer = await model.startPairing() }
            }
        }
        .interactiveDismissDisabled()
    }

    private func scan(_ code: String) {
        scanning = false
        Task {
            do {
                scanned = try await model.scan(code)
            } catch {
                failure = (error as? MessengerError)?.message ?? error.localizedDescription
            }
        }
    }

    /// A code nobody scanned back leaves no half-made chat behind.
    private func close() {
        if let offer, scanned == nil { Task { await model.delete(offer.chat) } }
        dismiss()
    }
}

/// A pairing code as a QR code. Debug builds can also copy it (the Simulator has no camera).
struct CodeView: View {
    let code: String

    var body: some View {
        if let image = Self.render(code) {
            Image(uiImage: image)
                .interpolation(.none).resizable().scaledToFit()
                .frame(maxWidth: 300)
                .accessibilityLabel("Pairing code")
        }
        #if DEBUG
        Button("Copy code", systemImage: "doc.on.doc") { UIPasteboard.general.string = code }
        #endif
    }

    static func render(_ code: String) -> UIImage? {
        let filter = CIFilter.qrCodeGenerator()
        filter.message = Data(code.utf8)
        filter.correctionLevel = "M"
        guard let qr = filter.outputImage?.transformed(by: CGAffineTransform(scaleX: 10, y: 10)),
              let image = CIContext().createCGImage(qr, from: qr.extent) else { return nil }
        return UIImage(cgImage: image)
    }
}

/// The camera, looking for a QR code. Debug builds can also paste a code.
struct Scanner: View {
    let found: (String) -> Void
    @State private var allowed: Bool?

    var body: some View {
        VStack(spacing: 16) {
            switch allowed {
            case true? where AVCaptureDevice.default(for: .video) != nil:
                CameraView(found: found).aspectRatio(1, contentMode: .fit).clipShape(.rect(cornerRadius: 16))
                Text("Point the camera at their code.")
            case true?:
                ContentUnavailableView("No camera", systemImage: "camera")
            case false?:
                ContentUnavailableView("Camera not allowed", systemImage: "camera",
                                       description: Text("Allow the camera in Settings to scan codes."))
            case nil:
                ProgressView()
            }
            #if DEBUG
            PasteButton(payloadType: String.self) { codes in
                if let code = codes.first { Task { @MainActor in found(code) } }
            }
            #endif
        }
        .padding()
        .task { allowed = await AVCaptureDevice.requestAccess(for: .video) }
    }
}

private struct CameraView: UIViewControllerRepresentable {
    let found: (String) -> Void
    func makeUIViewController(context: Context) -> CameraController { CameraController(found: found) }
    func updateUIViewController(_ controller: CameraController, context: Context) {}
}

final class CameraController: UIViewController, AVCaptureMetadataOutputObjectsDelegate {
    private let session = AVCaptureSession()
    private let found: (String) -> Void
    private var done = false

    init(found: @escaping (String) -> Void) {
        self.found = found
        super.init(nibName: nil, bundle: nil)
    }

    required init?(coder: NSCoder) { fatalError("not used") }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .black
        guard let camera = AVCaptureDevice.default(for: .video),
              let input = try? AVCaptureDeviceInput(device: camera), session.canAddInput(input) else { return }
        session.addInput(input)
        let output = AVCaptureMetadataOutput()
        guard session.canAddOutput(output) else { return }
        session.addOutput(output)
        output.setMetadataObjectsDelegate(self, queue: .main)
        output.metadataObjectTypes = [.qr]
        let preview = AVCaptureVideoPreviewLayer(session: session)
        preview.videoGravity = .resizeAspectFill
        view.layer.addSublayer(preview)
        let session = session
        DispatchQueue.global(qos: .userInitiated).async { session.startRunning() }
    }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        view.layer.sublayers?.first?.frame = view.bounds
    }

    override func viewDidDisappear(_ animated: Bool) {
        super.viewDidDisappear(animated)
        let session = session
        DispatchQueue.global(qos: .userInitiated).async { session.stopRunning() }
    }

    nonisolated func metadataOutput(
        _ output: AVCaptureMetadataOutput, didOutput objects: [AVMetadataObject], from connection: AVCaptureConnection
    ) {
        let code = (objects.first as? AVMetadataMachineReadableCodeObject)?.stringValue
        MainActor.assumeIsolated {  // the delegate queue is .main
            guard let code, !done else { return }
            done = true
            found(code)
        }
    }
}
