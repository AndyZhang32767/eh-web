import AppKit
import EHWebCore
import Network
import WebKit

private final class LoginWindowController: NSObject, NSWindowDelegate, WKNavigationDelegate, WKUIDelegate {
    let window: NSWindow
    private let webView: WKWebView
    private var popups: [NSWindow] = []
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

    private func closePopups() {
        for popup in popups {
            popup.delegate = nil
            popup.close()
        }
        popups.removeAll()
    }

    func closeWindow() {
        closePopups()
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
                EhWebPolicy.isLoginCookieDomain(cookie.domain)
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
        guard let closing = notification.object as? NSWindow else { return }
        if closing !== window {
            popups.removeAll { $0 === closing }
            return
        }
        closePopups()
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
        guard let url = navigationAction.request.url, EhWebPolicy.isAllowedLoginURL(url) else {
            return nil
        }
        // WebKit supplies the opener's temporary website data store.
        let child = WKWebView(frame: webView.bounds, configuration: configuration)
        child.navigationDelegate = self
        child.uiDelegate = self
        child.autoresizingMask = [.width, .height]
        let popup = NSWindow(contentRect: child.frame, styleMask: [.titled, .closable, .resizable],
                             backing: .buffered, defer: false)
        popup.isReleasedWhenClosed = false
        popup.delegate = self
        popup.contentView = child
        popup.center()
        popups.append(popup)
        popup.makeKeyAndOrderFront(nil)
        return child
    }

    func webViewDidClose(_ webView: WKWebView) {
        if webView !== self.webView { webView.window?.close() }
    }
}

final class AppDelegate: NSObject, NSApplicationDelegate, NSWindowDelegate, WKScriptMessageHandler, WKNavigationDelegate, WKUIDelegate {
    private var server: ServiceStatus?
    private var agent: NSRunningApplication?
    private var observer: NSObjectProtocol?
    private var mainWindow: NSWindow!
    private var mainWebView: WKWebView!
    private var loginController: LoginWindowController?
    private var healthTimer: Timer?

    func applicationDidFinishLaunching(_ notification: Notification) {
        setupMainMenu()

        let helper = Bundle.main.bundleURL.appendingPathComponent("Contents/Helpers/EH Web Service.app")
        let options = NSWorkspace.OpenConfiguration()
        options.activates = false
        NSWorkspace.shared.openApplication(at: helper, configuration: options) { app, error in
            DispatchQueue.main.async {
                guard let app else {
                    self.showError(error?.localizedDescription ?? "无法启动菜单栏服务")
                    NSApp.terminate(nil)
                    return
                }
                self.agent = app
                self.waitForService()
            }
        }
    }

    private func waitForService() {
        let deadline = Date().addingTimeInterval(20)
        healthTimer = Timer.scheduledTimer(withTimeInterval: 0.25, repeats: true) { [weak self] timer in
            guard let self, let agent = self.agent else { timer.invalidate(); return }
            if agent.isTerminated || (self.server == nil && Date() > deadline) {
                timer.invalidate()
                NSApp.terminate(nil)
                return
            }
            // After startup, read settings only when the agent reports a change.
            guard self.server == nil else { return }
            self.readStatus()
        }
        observer = DistributedNotificationCenter.default().addObserver(
            forName: Desktop.event, object: nil, queue: .main
        ) { [weak self] note in
            guard let self else { return }
            switch note.object as? String {
            case "status": self.readStatus()
            case "lock": self.mainWebView?.evaluateJavaScript("window.lockEhWeb?.()")
            case "reload":
                self.loginController?.closeWindow()
                self.mainWebView?.reload()
            default: break
            }
        }
    }

    private func readStatus() {
        guard let agent, let data = try? Data(contentsOf: Desktop.status),
              let state = try? JSONDecoder().decode(ServiceStatus.self, from: data),
              state.pid == agent.processIdentifier else { return }
        let initial = server == nil
        server = state
        if initial {
            setupMainWindow()
            showMainWindow()
        }
    }

    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        if mainWindow != nil { showMainWindow() }
        return true
    }

    func applicationWillTerminate(_ notification: Notification) {
        healthTimer?.invalidate()
        if let observer { DistributedNotificationCenter.default().removeObserver(observer) }
        loginController?.closeWindow()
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

    private func showMainWindow() {
        mainWindow.deminiaturize(nil)
        mainWindow.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
        mainWebView.evaluateJavaScript("document.getElementById('gatePw')?.focus()", completionHandler: nil)
    }

    func windowShouldClose(_ sender: NSWindow) -> Bool {
        if sender === mainWindow, let server, server.minimizeToTray {
            loginController?.closeWindow()
            loginController = nil
            DistributedNotificationCenter.default().postNotificationName(Desktop.lock, object: nil, userInfo: nil, deliverImmediately: true)
            mainWindow.orderOut(nil)
            mainWebView.evaluateJavaScript("window.lockEhWeb?.()", completionHandler: nil)
            return false
        }
        agent?.terminate()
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
            agent?.terminate()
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
