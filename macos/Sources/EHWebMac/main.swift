import AppKit
import EHWebCore
import Network
import WebKit

private final class WeakScriptMessageHandler: NSObject, WKScriptMessageHandler {
    private weak var target: WKScriptMessageHandler?

    init(_ target: WKScriptMessageHandler) {
        self.target = target
    }

    func userContentController(
        _ userContentController: WKUserContentController,
        didReceive message: WKScriptMessage
    ) {
        target?.userContentController(userContentController, didReceive: message)
    }
}

private final class LoginWindowController: NSObject, NSWindowDelegate, WKNavigationDelegate, WKUIDelegate {
    let window: NSWindow
    private let webView: WKWebView
    private var pollTimer: Timer?
    private let onComplete: (String) -> Void
    private let onClose: () -> Void
    private var completed = false

    init(
        proxy: String,
        title: String,
        onComplete: @escaping (String) -> Void,
        onClose: @escaping () -> Void
    ) throws {
        self.onComplete = onComplete
        self.onClose = onClose

        let parsedProxy = try EhWebPolicy.parseProxy(proxy)

        let config = WKWebViewConfiguration()
        let dataStore = WKWebsiteDataStore.nonPersistent()
        if #available(macOS 14.0, *), let parsedProxy {
            if let nwPort = NWEndpoint.Port(rawValue: parsedProxy.port) {
                let endpoint = NWEndpoint.hostPort(
                    host: NWEndpoint.Host(parsedProxy.host),
                    port: nwPort
                )
                dataStore.proxyConfigurations = [ProxyConfiguration(httpCONNECTProxy: endpoint)]
            }
        }
        config.websiteDataStore = dataStore

        let rect = NSRect(x: 0, y: 0, width: 800, height: 680)
        let webView = WKWebView(frame: rect, configuration: config)
        webView.autoresizingMask = [.width, .height]
        self.webView = webView

        let window = NSWindow(
            contentRect: rect,
            styleMask: [.titled, .closable, .miniaturizable, .resizable],
            backing: .buffered,
            defer: false
        )
        window.title = title
        window.minSize = NSSize(width: 420, height: 360)
        window.contentView = webView
        window.isReleasedWhenClosed = false
        window.center()
        self.window = window

        super.init()

        window.delegate = self
        webView.navigationDelegate = self
        webView.uiDelegate = self

        if let url = URL(string: EhWebPolicy.loginURLString) {
            webView.load(URLRequest(url: url))
        }

        pollTimer = Timer.scheduledTimer(withTimeInterval: 0.6, repeats: true) { [weak self] _ in
            self?.checkCookies()
        }
    }

    func show() {
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
    }

    func closeWindow() {
        pollTimer?.invalidate()
        pollTimer = nil
        window.delegate = nil
        window.close()
    }

    private func checkCookies() {
        guard !completed else { return }
        webView.configuration.websiteDataStore.httpCookieStore.getAllCookies { [weak self] cookies in
            guard let self, !self.completed else { return }
            let relevant = cookies.filter { cookie in
                let domain = cookie.domain.lowercased()
                return domain.hasSuffix("e-hentai.org")
            }
            let member = relevant.first(where: { $0.name == "ipb_member_id" })?.value
            let hash = relevant.first(where: { $0.name == "ipb_pass_hash" })?.value
            if let json = EhWebPolicy.loginSessionJSON(member: member, hash: hash) {
                self.completed = true
                DispatchQueue.main.async {
                    self.closeWindow()
                    self.onComplete(json)
                }
            }
        }
    }

    func windowWillClose(_ notification: Notification) {
        pollTimer?.invalidate()
        pollTimer = nil
        if !completed {
            onClose()
        }
    }

    func webView(
        _ webView: WKWebView,
        decidePolicyFor navigationAction: WKNavigationAction,
        decisionHandler: @escaping (WKNavigationActionPolicy) -> Void
    ) {
        if let url = navigationAction.request.url, EhWebPolicy.isAllowedLoginURL(url) {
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

final class AppDelegate: NSObject, NSApplicationDelegate, NSWindowDelegate, WKScriptMessageHandler, WKNavigationDelegate, WKUIDelegate {
    private var server: EhWebServer?
    private var dataDirectory: URL!
    private var mainWindow: NSWindow!
    private var mainWebView: WKWebView!
    private var statusItem: NSStatusItem?
    private var trayController: TrayPopoverController?
    private var loginController: LoginWindowController?
    private var healthTimer: Timer?
    private var explicitQuit = false

    func applicationDidFinishLaunching(_ notification: Notification) {
        setupMainMenu()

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

        setupMainWindow()
        setupStatusItem()
        startHealthMonitor()

        mainWindow.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
    }

    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        showMainWindow()
        return true
    }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        shutdownAll()
        return .terminateNow
    }

    private func setupMainMenu() {
        let mainMenu = NSMenu()

        let appMenuItem = NSMenuItem()
        mainMenu.addItem(appMenuItem)
        let appMenu = NSMenu(title: "Eh Web")
        appMenu.addItem(withTitle: "隐藏 Eh Web", action: #selector(NSApplication.hide(_:)), keyEquivalent: "h")
        let hideOthers = appMenu.addItem(
            withTitle: "隐藏其他",
            action: #selector(NSApplication.hideOtherApplications(_:)),
            keyEquivalent: "h"
        )
        hideOthers.keyEquivalentModifierMask = [.command, .option]
        appMenu.addItem(withTitle: "显示全部", action: #selector(NSApplication.unhideAllApplications(_:)), keyEquivalent: "")
        appMenu.addItem(NSMenuItem.separator())
        appMenu.addItem(withTitle: "退出 Eh Web", action: #selector(quitFromMenu), keyEquivalent: "q")
        appMenuItem.submenu = appMenu

        let editMenuItem = NSMenuItem()
        mainMenu.addItem(editMenuItem)
        let editMenu = NSMenu(title: "编辑")
        editMenu.addItem(withTitle: "撤销", action: Selector(("undo:")), keyEquivalent: "z")
        editMenu.addItem(withTitle: "重做", action: Selector(("redo:")), keyEquivalent: "Z")
        editMenu.addItem(NSMenuItem.separator())
        editMenu.addItem(withTitle: "剪切", action: #selector(NSText.cut(_:)), keyEquivalent: "x")
        editMenu.addItem(withTitle: "拷贝", action: #selector(NSText.copy(_:)), keyEquivalent: "c")
        editMenu.addItem(withTitle: "粘贴", action: #selector(NSText.paste(_:)), keyEquivalent: "v")
        editMenu.addItem(withTitle: "全选", action: #selector(NSText.selectAll(_:)), keyEquivalent: "a")
        editMenuItem.submenu = editMenu

        let windowMenuItem = NSMenuItem()
        mainMenu.addItem(windowMenuItem)
        let windowMenu = NSMenu(title: "窗口")
        windowMenu.addItem(withTitle: "最小化", action: #selector(NSWindow.performMiniaturize(_:)), keyEquivalent: "m")
        windowMenu.addItem(withTitle: "关闭窗口", action: #selector(NSWindow.performClose(_:)), keyEquivalent: "w")
        windowMenuItem.submenu = windowMenu

        NSApp.mainMenu = mainMenu
    }

    @objc private func quitFromMenu() {
        explicitQuit = true
        NSApp.terminate(nil)
    }

    private func setupMainWindow() {
        let contentController = WKUserContentController()
        let initScript = WKUserScript(
            source: """
            if (window.top === window && location.origin === '\(EhWebServer.appOrigin)') {
              window.ehDesktopWebLogin = true;
              window.ipc = {
                postMessage: function(message) {
                  window.webkit.messageHandlers.ehIpc.postMessage(String(message));
                }
              };
            }
            """,
            injectionTime: .atDocumentStart,
            forMainFrameOnly: true
        )
        contentController.addUserScript(initScript)
        contentController.add(WeakScriptMessageHandler(self), name: "ehIpc")

        let config = WKWebViewConfiguration()
        config.userContentController = contentController

        let rect = NSRect(x: 0, y: 0, width: 1200, height: 820)
        mainWebView = WKWebView(frame: rect, configuration: config)
        mainWebView.autoresizingMask = [.width, .height]
        mainWebView.setValue(false, forKey: "drawsBackground")
        mainWebView.navigationDelegate = self
        mainWebView.uiDelegate = self

        mainWindow = NSWindow(
            contentRect: rect,
            styleMask: [.titled, .closable, .miniaturizable, .resizable],
            backing: .buffered,
            defer: false
        )
        mainWindow.styleMask.insert(.fullSizeContentView)
        mainWindow.titleVisibility = .hidden
        mainWindow.titlebarAppearsTransparent = true
        mainWindow.titlebarSeparatorStyle = .none
        mainWindow.title = "Eh Web 控制台"
        mainWindow.minSize = NSSize(width: 560, height: 420)
        mainWindow.backgroundColor = NSColor.windowBackgroundColor
        // The page leaves only its sidebar transparent over the system material.
        let material = NSVisualEffectView(frame: mainWindow.contentView?.bounds ?? rect)
        material.material = .sidebar
        material.blendingMode = .behindWindow
        mainWebView.frame = material.bounds
        material.addSubview(mainWebView)
        mainWindow.contentView = material
        mainWindow.delegate = self
        mainWindow.isReleasedWhenClosed = false
        mainWindow.center()

        if let url = URL(string: EhWebServer.appURLString) {
            mainWebView.load(URLRequest(url: url))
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
            }
        }
    }

    private func shutdownAll() {
        healthTimer?.invalidate()
        healthTimer = nil
        loginController?.closeWindow()
        loginController = nil
        trayController?.hide()
        trayController = nil
        if let item = statusItem {
            NSStatusBar.system.removeStatusItem(item)
            statusItem = nil
        }
        server?.stop()
        server = nil
    }

    private func showMainWindow() {
        trayController?.hide()
        mainWindow.deminiaturize(nil)
        mainWindow.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
        mainWebView.evaluateJavaScript("document.getElementById('gatePw')?.focus()", completionHandler: nil)
    }

    func windowShouldClose(_ sender: NSWindow) -> Bool {
        if sender === mainWindow && !explicitQuit, let server, server.minimizeToTray {
            loginController?.closeWindow()
            loginController = nil
            trayController?.hide()
            server.lockDesktop()
            mainWindow.orderOut(nil)
            mainWebView.evaluateJavaScript("window.lockEhWeb?.()", completionHandler: nil)
            return false
        }
        explicitQuit = true
        NSApp.terminate(nil)
        return true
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
        switch body {
        case "pick-download-directory":
            pickDownloadDirectory()
        case "cancel-web-login":
            loginController?.closeWindow()
            loginController = nil
        case "exit-app":
            explicitQuit = true
            NSApp.terminate(nil)
        default:
            if body.hasPrefix("open-web-login:") {
                let proxy = String(body.dropFirst("open-web-login:".count))
                openWebLogin(proxy: proxy)
            }
        }
    }

    private func pickDownloadDirectory() {
        let panel = NSOpenPanel()
        panel.title = server?.localized(
            cn: "选择下载位置",
            tw: "選擇下載位置",
            en: "Choose download folder"
        ) ?? "选择下载位置"
        panel.canChooseFiles = false
        panel.canChooseDirectories = true
        panel.canCreateDirectories = true
        panel.allowsMultipleSelection = false
        panel.beginSheetModal(for: mainWindow) { [weak self] response in
            guard let self, response == .OK, let url = panel.url else { return }
            if let data = try? JSONSerialization.data(withJSONObject: [url.path]),
               let arrayJSON = String(data: data, encoding: .utf8),
               arrayJSON.count >= 2
            {
                let jsonString = String(arrayJSON.dropFirst().dropLast())
                self.mainWebView.evaluateJavaScript(
                    "window.setDownloadDirectory?.(\(jsonString))",
                    completionHandler: nil
                )
            }
        }
    }

    private func openWebLogin(proxy: String) {
        if let existing = loginController {
            existing.show()
            return
        }
        let title = server?.localized(
            cn: "E-Hentai Web 登录",
            tw: "E-Hentai 網頁登入",
            en: "E-Hentai web sign-in"
        ) ?? "E-Hentai Web 登录"
        do {
            let controller = try LoginWindowController(
                proxy: proxy,
                title: title,
                onComplete: { [weak self] cookiesJSON in
                    guard let self else { return }
                    self.loginController = nil
                    self.mainWebView.evaluateJavaScript("window.completeEhWebLogin?.(\(cookiesJSON))") { _, error in
                        if error != nil {
                            let msg = self.server?.localized(
                                cn: "未能将登录结果传回主窗口，请重试。",
                                tw: "無法將登入結果傳回主視窗，請重試。",
                                en: "Could not send the sign-in result to the main window. Try again."
                            ) ?? "未能将登录结果传回主窗口，请重试。"
                            self.showError(msg)
                        }
                    }
                },
                onClose: { [weak self] in
                    self?.loginController = nil
                }
            )
            loginController = controller
            controller.show()
        } catch {
            let msg = server?.localized(
                cn: "无法打开 Web 登录窗口。",
                tw: "無法開啟網頁登入視窗。",
                en: "Could not open the web sign-in window."
            ) ?? "无法打开 Web 登录窗口。"
            showError("\(msg)\n\(error.localizedDescription)")
        }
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
            mainWebView.evaluateJavaScript("window.lockEhWeb?.()", completionHandler: nil)
        case "tray-delete-shares":
            trayController?.hide()
            server?.clearAllShares()
        case "tray-restart-server":
            trayController?.hide()
            loginController?.closeWindow()
            loginController = nil
            server?.stop()
            server = nil
            do {
                server = try EhWebServer(dataDirectory: dataDirectory)
                mainWebView.evaluateJavaScript("location.reload()", completionHandler: nil)
                trayController?.reload()
            } catch {
                showError("重启本地网页服务失败：\(error.localizedDescription)")
                explicitQuit = true
                NSApp.terminate(nil)
            }
        case "tray-exit":
            explicitQuit = true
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
        if let url = navigationAction.request.url, EhWebPolicy.isApprovedExternalURL(url) {
            NSWorkspace.shared.open(url)
        }
        return nil
    }

    func webView(
        _ webView: WKWebView,
        runJavaScriptAlertPanelWithMessage message: String,
        initiatedByFrame frame: WKFrameInfo,
        completionHandler: @escaping () -> Void
    ) {
        let alert = NSAlert()
        alert.messageText = "Eh Web 控制台"
        alert.informativeText = message
        alert.addButton(withTitle: "好")
        alert.runModal()
        completionHandler()
    }

    func webView(
        _ webView: WKWebView,
        runJavaScriptConfirmPanelWithMessage message: String,
        initiatedByFrame frame: WKFrameInfo,
        completionHandler: @escaping (Bool) -> Void
    ) {
        let alert = NSAlert()
        alert.messageText = "Eh Web 控制台"
        alert.informativeText = message
        alert.addButton(withTitle: "确定")
        alert.addButton(withTitle: "取消")
        completionHandler(alert.runModal() == .alertFirstButtonReturn)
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
app.setActivationPolicy(.regular)
let delegate = AppDelegate()
app.delegate = delegate
app.run()
