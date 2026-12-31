import AppKit
import WebKit

// Profile paths never come from JavaScript. The launcher can only run the
// signed helper and select one of the files bundled alongside it.
let profiles = [
    "A20N": "toliss-a320neo", "B738": "boeing-737-800",
    "C172": "cessna-172", "BE58": "beechcraft-baron-58",
    "SR22": "cirrus-sr22", "SF50": "cirrus-sf50",
    "EVOT": "lancair-evolution", "DR40": "robin-dr401"
]

final class Controller: NSObject, NSApplicationDelegate, WKNavigationDelegate, WKScriptMessageHandler {
    let resources = Bundle.main.resourceURL!
    var window: NSWindow!
    var web: WKWebView!
    var worker: Process?
    var input: FileHandle?
    var state: [String: Any] = [:]
    var selected = UserDefaults.standard.string(forKey: "profile") ?? "auto"
    var launched = false

    func applicationDidFinishLaunching(_ note: Notification) {
        let menu = NSMenu()
        let appMenu = NSMenu()
        appMenu.addItem(withTitle: "Hide RustDecks", action: #selector(NSApplication.hide(_:)), keyEquivalent: "h")
        appMenu.addItem(withTitle: "Quit RustDecks", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")
        let item = NSMenuItem()
        menu.addItem(item)
        item.submenu = appMenu
        NSApp.mainMenu = menu

        let config = WKWebViewConfiguration()
        config.userContentController.add(self, name: "deck")
        config.websiteDataStore = .nonPersistent()
        web = WKWebView(frame: .zero, configuration: config)
        web.navigationDelegate = self
        web.setValue(false, forKey: "drawsBackground")
        window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 584, height: 452),
                          styleMask: [.titled, .closable, .miniaturizable],
                          backing: .buffered, defer: false)
        window.title = "RustDecks"
        window.appearance = NSAppearance(named: .darkAqua)
        window.backgroundColor = NSColor(white: 0.08, alpha: 1)
        window.isReleasedWhenClosed = false
        window.contentView = web
        window.center()
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
        let folder = resources.appendingPathComponent("web")
        web.loadFileURL(folder.appendingPathComponent("index.html"), allowingReadAccessTo: folder)
    }

    func webView(_ view: WKWebView, decidePolicyFor action: WKNavigationAction,
                 decisionHandler: @escaping (WKNavigationActionPolicy) -> Void) {
        let url = action.request.url
        let page = resources.appendingPathComponent("web/index.html")
        decisionHandler(url?.isFileURL == true && url?.path == page.path ? .allow : .cancel)
    }

    func webViewWebContentProcessDidTerminate(_ webView: WKWebView) { webView.reload() }

    func userContentController(_ controller: WKUserContentController, didReceive message: WKScriptMessage) {
        guard message.frameInfo.isMainFrame, let command = message.body as? String else { return }
        switch command {
        case "ready":
            if !launched {
                launched = true
                start()
            } else { publish() }
        case "stop":
            stop()
            publish()
        case "start":
            if worker == nil { start() }
        default:
            guard command == "auto" || profiles[command] != nil else { return }
            let running = worker != nil
            if running { stop() }
            selected = command
            UserDefaults.standard.set(command, forKey: "profile")
            if running { start() } else { publish() }
        }
    }

    func publish() {
        let data: [String: Any] = ["selected": selected, "running": worker != nil, "status": state]
        web.callAsyncJavaScript("window.receive(data)", arguments: ["data": data],
                                in: nil, in: .page, completionHandler: nil)
    }

    func start() {
        let task = Process()
        let pipe = Pipe()
        let output = Pipe()
        task.executableURL = resources.appendingPathComponent("rustdecks")
        task.currentDirectoryURL = resources
        task.arguments = ["desktop"] + (profiles[selected].map { ["examples/\($0).yaml"] } ?? [])
        task.standardInput = pipe
        task.standardOutput = output
        do {
            try task.run()
        } catch {
            state = ["error": error.localizedDescription]
            publish()
            return
        }
        input = pipe.fileHandleForWriting
        worker = task
        state = [:]
        publish()
        // Consume complete JSON lines. A pipe read may split a UTF-8 character.
        DispatchQueue.global(qos: .utility).async {
            var buffer = Data()
            let reader = output.fileHandleForReading
            while true {
                let chunk = reader.availableData
                if chunk.isEmpty { break }
                buffer.append(chunk)
                while let end = buffer.firstIndex(of: 10) {
                    let line = buffer[..<end]
                    buffer.removeSubrange(...end)
                    guard let status = try? JSONSerialization.jsonObject(with: line) as? [String: Any] else { continue }
                    DispatchQueue.main.async {
                        guard self.worker === task else { return }
                        self.state = status
                        self.publish()
                    }
                }
            }
            DispatchQueue.main.async {
                guard self.worker === task else { return }
                self.worker = nil
                self.input = nil
                if self.state["error"] == nil { self.state = ["error": "Controller exited. Press Start to reconnect."] }
                self.publish()
            }
        }
    }

    func stop() {
        let task = worker
        worker = nil
        try? input?.close()
        input = nil
        // The helper monitors stdin even during simulator discovery.
        task?.waitUntilExit()
        state = [:]
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { true }
    func applicationWillTerminate(_ note: Notification) { stop() }
}

let app = NSApplication.shared
let controller = Controller()
app.delegate = controller
app.setActivationPolicy(.regular)
app.run()
