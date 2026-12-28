import SwiftUI
import WebKit

/// The demo: NB Code's own page, built into the app, with made-up projects that the page brings along
/// (`apps/mobile/demo`). It asks nothing of any network.
enum Demo {
    static let scheme = "nbdemo"
    static let origin = "nbdemo://demo"
    static let start = URL(string: "\(origin)/index.html")!

    final class Files: NSObject, WKURLSchemeHandler {
        private static let types = [
            "html": "text/html", "js": "text/javascript", "mjs": "text/javascript", "css": "text/css", "json": "application/json",
            "svg": "image/svg+xml", "png": "image/png", "jpg": "image/jpeg", "ico": "image/x-icon", "woff2": "font/woff2",
            "webmanifest": "application/manifest+json", "wasm": "application/wasm",
        ]

        func webView(_: WKWebView, start task: WKURLSchemeTask) {
            let url = task.request.url!
            let root = Bundle.main.url(forResource: "demo", withExtension: nil)!.standardizedFileURL
            // The page puts other addresses into its own, and may load itself again from one.
            let file = root.appending(path: url.path.count > 1 ? url.path : "index.html").standardizedFileURL
            let data = file.path.hasPrefix(root.path + "/") ? try? Data(contentsOf: file) : nil
            let headers = ["Content-Type": Self.types[file.pathExtension] ?? "application/octet-stream", "Access-Control-Allow-Origin": "*"]
            task.didReceive(HTTPURLResponse(url: url, statusCode: data == nil ? 404 : 200, httpVersion: "HTTP/1.1", headerFields: headers)!)
            task.didReceive(data ?? Data())
            task.didFinish()
        }

        func webView(_: WKWebView, stop _: WKURLSchemeTask) {}
    }
}

/// Above the demo, so that nobody takes it for their own.
struct DemoBar: View {
    let studio: Studio

    var body: some View {
        HStack(spacing: 12) {
            VStack(alignment: .leading, spacing: 1) {
                Text("Demo").font(.subheadline.weight(.semibold))
                Text("Made-up projects. Nothing is sent.").font(.caption).foregroundStyle(.secondary)
            }
            Spacer(minLength: 0)
            Button("App") { studio.sheet = .computers }
            Button("Leave Demo") { studio.leaveDemo() }
        }
        .buttonStyle(.bordered)
        .controlSize(.small)
        .padding(.horizontal, 16)
        .padding(.vertical, 6)
        .background(.orange.opacity(0.18))
    }
}
