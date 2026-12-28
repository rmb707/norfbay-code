import AVFoundation
import SwiftUI

/// Reads the code from Settings, Phone and tablet.
struct ScannerView: View {
    let found: (HostAddress) -> Void
    @Environment(\.dismiss) private var dismiss
    @Environment(\.openURL) private var openURL
    @State private var access = AVCaptureDevice.authorizationStatus(for: .video)
    @State private var isOther = false

    var body: some View {
        NavigationStack {
            Group {
                if AVCaptureDevice.default(for: .video) == nil {
                    ContentUnavailableView("No camera", systemImage: "camera", description: Text("Type or paste the address instead."))
                } else if access == .authorized {
                    camera
                } else if access != .notDetermined {
                    ContentUnavailableView {
                        Label("The camera is off for NB Code", systemImage: "camera")
                    } actions: {
                        Button("Open Settings") { openURL(URL(string: UIApplication.openSettingsURLString)!) }.buttonStyle(.bordered)
                    }
                }
            }
            .navigationTitle("Scan QR Code")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { Button("Cancel") { dismiss() } }
        }
        .task {
            if access == .notDetermined { access = await AVCaptureDevice.requestAccess(for: .video) ? .authorized : .denied }
        }
    }

    private var camera: some View {
        CameraView { text in
            guard let address = HostAddress(text) else {
                isOther = true
                return false
            }
            found(address)
            return true
        }
        .ignoresSafeArea(edges: .bottom)
        .overlay(alignment: .bottom) {
            Text(isOther ? "This code isn’t from NB Code." : "On the computer: NB Code, Settings, Phone and tablet")
                .font(.subheadline)
                .padding(.horizontal, 16)
                .padding(.vertical, 10)
                .background(.regularMaterial, in: .capsule)
                .padding(24)
        }
    }
}

private struct CameraView: UIViewRepresentable {
    /// True ends the search.
    let read: (String) -> Bool

    func makeUIView(context _: Context) -> Preview { Preview(read: read) }
    func updateUIView(_: Preview, context _: Context) {}
    static func dismantleUIView(_ view: Preview, coordinator _: ()) { view.stop() }

    final class Preview: UIView, AVCaptureMetadataOutputObjectsDelegate {
        override static var layerClass: AnyClass { AVCaptureVideoPreviewLayer.self }
        private var preview: AVCaptureVideoPreviewLayer { layer as! AVCaptureVideoPreviewLayer }
        private let session = AVCaptureSession()
        /// Starting and stopping the camera takes a moment, and must not hold up the window.
        private let queue = DispatchQueue(label: "camera")
        private let read: (String) -> Bool
        private var isDone = false
        private var turning: (AVCaptureDevice.RotationCoordinator, NSKeyValueObservation)?

        init(read: @escaping (String) -> Bool) {
            self.read = read
            super.init(frame: .zero)
            preview.session = session
            preview.videoGravity = .resizeAspectFill
            let output = AVCaptureMetadataOutput()
            guard let camera = AVCaptureDevice.default(for: .video), let input = try? AVCaptureDeviceInput(device: camera),
                  session.canAddInput(input), session.canAddOutput(output)
            else { return }
            session.addInput(input)
            session.addOutput(output)
            output.setMetadataObjectsDelegate(self, queue: .main)
            output.metadataObjectTypes = [.qr]
            // Otherwise the picture stops beside another app.
            if session.isMultitaskingCameraAccessSupported { session.isMultitaskingCameraAccessEnabled = true }
            let turner = AVCaptureDevice.RotationCoordinator(device: camera, previewLayer: preview)
            turning = (turner, turner.observe(\.videoRotationAngleForHorizonLevelPreview, options: .initial) { [weak self] turner, _ in
                let angle = turner.videoRotationAngleForHorizonLevelPreview
                DispatchQueue.main.async {
                    if let connection = self?.preview.connection, connection.isVideoRotationAngleSupported(angle) { connection.videoRotationAngle = angle }
                }
            })
            queue.async { [session] in session.startRunning() }
        }

        @available(*, unavailable) required init?(coder _: NSCoder) { nil }

        func stop() { queue.async { [session] in session.stopRunning() } }

        func metadataOutput(_: AVCaptureMetadataOutput, didOutput codes: [AVMetadataObject], from _: AVCaptureConnection) {
            guard !isDone, let text = codes.lazy.compactMap({ ($0 as? AVMetadataMachineReadableCodeObject)?.stringValue }).first else { return }
            isDone = read(text)
        }
    }
}
