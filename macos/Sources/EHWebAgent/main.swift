import AppKit
import EHWebCore
import WebKit

private final class TrayPopoverController: NSObject, WKScriptMessageHandler, WKNavigationDelegate, WKUIDelegate {
    private let popover = NSPopover()
    private let webView: WKWebView
    private let onMessage: (String) -> Void
    private let menuWidth: CGFloat = 320
    private var menuHeight: CGFloat = 357

    init(onMessage: @escaping (String) -> Void) {
        self.onMessage = onMessage

        let contentController = WKUserContentController()
        let bridgeScript = WKUserScript(
            source: """
            if (window.top === window && location.origin === '\(EhWebServer.appOrigin)') {
              window.ipc = {
                postMessage: function(message) {
                  window.webkit.messageHandlers.ehTrayIpc.postMessage(String(message));
                }
              };
            }
            """,
            injectionTime: .atDocumentStart,
            forMainFrameOnly: true
        )
        contentController.addUserScript(bridgeScript)

        let config = WKWebViewConfiguration()
        config.userContentController = contentController

        let view = WKWebView(
            frame: NSRect(x: 0, y: 0, width: menuWidth, height: menuHeight),
            configuration: config
        )
        view.setValue(false, forKey: "drawsBackground")
        self.webView = view

        super.init()

        contentController.add(WeakScriptMessageHandler(self), name: "ehTrayIpc")
        view.navigationDelegate = self
        view.uiDelegate = self

        let vc = NSViewController()
        #if compiler(>=6.2)
        if #available(macOS 26, *) {
            let glass = NSGlassEffectView(frame: view.frame)
            glass.cornerRadius = 18
            view.autoresizingMask = [.width, .height]
            glass.contentView = view
            vc.view = glass
        } else {
            vc.view = view
        }
        #else
        vc.view = view
        #endif
        popover.contentViewController = vc
        popover.contentSize = NSSize(width: menuWidth, height: menuHeight)
        popover.behavior = .transient
        popover.animates = true

        loadPage()
    }

    func loadPage() {
        let trayURL = "\(EhWebServer.appURLString)tray.html?v=\(EhWebServer.version)"
        if let url = URL(string: trayURL) {
            webView.load(URLRequest(url: url))
        }
    }

    func reload() {
        webView.evaluateJavaScript("location.reload()", completionHandler: nil)
    }

    var isShown: Bool {
        popover.isShown
    }

    func show(relativeTo button: NSStatusBarButton, snapshotJSON: String) {
        webView.evaluateJavaScript("window.updateTrayMenu?.(\(snapshotJSON))", completionHandler: nil)
        popover.show(relativeTo: button.bounds, of: button, preferredEdge: .minY)
        if let popoverWindow = popover.contentViewController?.view.window {
            popoverWindow.makeKey()
            popoverWindow.makeFirstResponder(nil)
        }
        webView.evaluateJavaScript("document.activeElement?.blur?.()", completionHandler: nil)
    }

    func hide() {
        popover.performClose(nil)
    }

    func resizeHeight(_ height: Double) {
        let clamped = CGFloat(min(max(height, 200.0), 640.0))
        if abs(menuHeight - clamped) > 0.5 {
            menuHeight = clamped
            popover.contentSize = NSSize(width: menuWidth, height: clamped)
        }
    }

    func userContentController(
        _ userContentController: WKUserContentController,
        didReceive message: WKScriptMessage
    ) {
        guard let url = message.frameInfo.request.url?.absoluteString,
              url.hasPrefix(EhWebServer.appURLString),
              let body = message.body as? String
        else {
            return
        }
        onMessage(body)
    }

    func webView(
        _ webView: WKWebView,
        decidePolicyFor navigationAction: WKNavigationAction,
        decisionHandler: @escaping (WKNavigationActionPolicy) -> Void
    ) {
        if let url = navigationAction.request.url?.absoluteString,
           url.hasPrefix(EhWebServer.appURLString)
        {
            decisionHandler(.allow)
        } else {
            decisionHandler(.cancel)
        }
    }

    func webView(
        _ webView: WKWebView,
        createWebViewWith configuration: WKWebViewConfiguration,
        for navigationAction: WKNavigationAction,
        windowFeatures: WKWindowFeatures
    ) -> WKWebView? {
        nil
    }
}

final class AgentDelegate: NSObject, NSApplicationDelegate {
    private var server: EhWebServer?
    private var dataDirectory: URL!
    private var statusItem: NSStatusItem?
    private var trayController: TrayPopoverController?
    private var healthTimer: Timer?
    private var lastStatus: ServiceStatus?
    private var keyMonitor: Any?

    func applicationDidFinishLaunching(_ notification: Notification) {
        guard let appSupport = FileManager.default.urls(
            for: .applicationSupportDirectory,
            in: .userDomainMask
        ).first else {
            showError("找不到 macOS 应用数据目录。")
            NSApp.terminate(nil)
            return
        }
        dataDirectory = appSupport.appendingPathComponent("EH Web", isDirectory: true)
        try? FileManager.default.createDirectory(at: dataDirectory, withIntermediateDirectories: true)

        do {
            server = try EhWebServer(dataDirectory: dataDirectory)
        } catch {
            showError(error.localizedDescription)
            NSApp.terminate(nil)
            return
        }

        DistributedNotificationCenter.default().addObserver(
            self, selector: #selector(lockDesktop), name: Desktop.lock, object: nil
        )
        NSWorkspace.shared.notificationCenter.addObserver(
            self, selector: #selector(clientExited(_:)),
            name: NSWorkspace.didTerminateApplicationNotification, object: nil
        )
        setupStatusItem()
        publishStatus()
        startHealthMonitor()
        keyMonitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { event in
            if event.modifierFlags.intersection(.deviceIndependentFlagsMask) == .command,
               event.charactersIgnoringModifiers == "q" {
                NSApp.terminate(nil)
                return nil
            }
            return event
        }
    }

    @objc private func clientExited(_ notification: Notification) {
        guard let app = notification.userInfo?[NSWorkspace.applicationUserInfoKey] as? NSRunningApplication,
              app.bundleIdentifier == Desktop.clientID, Desktop.running(Desktop.clientID) == nil else { return }
        lockDesktop()
    }

    @objc private func lockDesktop() {
        server?.lockDesktop()
    }

    private func publishStatus() {
        guard let server else { return }
        let status = ServiceStatus(server: server)
        guard status != lastStatus else { return }
        do {
            try JSONEncoder().encode(status).write(to: Desktop.status, options: .atomic)
            lastStatus = status
            notifyClient("status")
        } catch {
            showError(error.localizedDescription)
            NSApp.terminate(nil)
        }
    }

    private func notifyClient(_ action: String) {
        DistributedNotificationCenter.default().postNotificationName(
            Desktop.event, object: action, userInfo: nil, deliverImmediately: true
        )
    }

    func applicationWillTerminate(_ notification: Notification) {
        DistributedNotificationCenter.default().removeObserver(self)
        NSWorkspace.shared.notificationCenter.removeObserver(self)
        if let keyMonitor { NSEvent.removeMonitor(keyMonitor) }
        if lastStatus != nil {
            try? FileManager.default.removeItem(at: Desktop.status)
            Desktop.running(Desktop.clientID)?.terminate()
        }
        shutdownAll()
    }

    private func showMainWindow() {
        trayController?.hide()
        let outer = Bundle.main.bundleURL.deletingLastPathComponent()
            .deletingLastPathComponent().deletingLastPathComponent()
        NSWorkspace.shared.openApplication(at: outer, configuration: .init()) { _, error in
            if let error { DispatchQueue.main.async { self.showError(error.localizedDescription) } }
        }
    }

    private func setupStatusItem() {
        let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.squareLength)
        if let button = item.button {
            if let icon = NSApp.applicationIconImage?.copy() as? NSImage {
                icon.size = NSSize(width: 18, height: 18)
                icon.isTemplate = false
                button.image = icon
            } else {
                button.title = "EH"
            }
            button.toolTip = "Eh Web 控制台"
            button.target = self
            button.action = #selector(toggleTrayPopover)
        }
        statusItem = item
        trayController = TrayPopoverController { [weak self] message in
            self?.handleTrayMessage(message)
        }
    }

    @objc private func toggleTrayPopover() {
        guard let tray = trayController, let button = statusItem?.button else { return }
        if tray.isShown {
            tray.hide()
        } else {
            NSApp.activate(ignoringOtherApps: true)
            let snapshot = server?.traySnapshotJSON() ?? "{}"
            tray.show(relativeTo: button, snapshotJSON: snapshot)
        }
    }

    private func startHealthMonitor() {
        healthTimer = Timer.scheduledTimer(withTimeInterval: 1.0, repeats: true) { [weak self] _ in
            guard let self, let server = self.server else { return }
            if server.exited {
                self.healthTimer?.invalidate()
                self.healthTimer = nil
                self.shutdownAll()
                self.showError("本地网页服务已停止。请重新打开 Eh Web 控制台。")
                NSApp.terminate(nil)
            } else {
                self.publishStatus()
            }
        }
    }

    private func shutdownAll() {
        healthTimer?.invalidate()
        healthTimer = nil
        trayController?.hide()
        trayController = nil
        if let item = statusItem {
            NSStatusBar.system.removeStatusItem(item)
            statusItem = nil
        }
        server?.stop()
        server = nil
    }

    private func handleTrayMessage(_ message: String) {
        switch message {
        case "tray-open-main":
            showMainWindow()
        case "tray-hide":
            trayController?.hide()
        case "tray-clear-cache":
            trayController?.hide()
            do {
                try server?.clearCache()
            } catch {
                showError(error.localizedDescription)
            }
        case "tray-close-connections":
            trayController?.hide()
            server?.revokeAllSessions()
            notifyClient("lock")
        case "tray-delete-shares":
            trayController?.hide()
            server?.clearAllShares()
        case "tray-restart-server":
            trayController?.hide()
            server?.stop()
            server = nil
            do {
                server = try EhWebServer(dataDirectory: dataDirectory)
                notifyClient("reload")
                trayController?.reload()
            } catch {
                showError("重启本地网页服务失败：\(error.localizedDescription)")
                NSApp.terminate(nil)
            }
        case "tray-exit":
            NSApp.terminate(nil)
        default:
            if message.hasPrefix("tray-resize:"),
               let height = Double(message.dropFirst("tray-resize:".count)),
               height.isFinite
            {
                trayController?.resizeHeight(height)
            }
        }
    }

    private func showError(_ message: String) {
        let alert = NSAlert()
        alert.alertStyle = .critical
        alert.messageText = "Eh Web 控制台"
        alert.informativeText = message
        alert.addButton(withTitle: "好")
        alert.runModal()
    }
}

let app = NSApplication.shared
app.setActivationPolicy(.accessory)
let delegate = AgentDelegate()
app.delegate = delegate
app.run()
