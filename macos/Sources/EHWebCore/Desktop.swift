import AppKit
import WebKit

public enum Desktop {
    public static let clientID = "com.andyzhang.eh-web"
    public static let lock = Notification.Name(clientID + ".lock")
    public static let event = Notification.Name(clientID + ".service")
    public static let status = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask)[0]
        .appendingPathComponent(clientID + ".service.json")

    public static func running(_ id: String) -> NSRunningApplication? {
        NSRunningApplication.runningApplications(withBundleIdentifier: id).first { !$0.isTerminated }
    }
}

public struct ServiceStatus: Codable, Equatable {
    public let pid: Int32
    public let minimizeToTray: Bool
    public let language: String

    public init(server: EhWebServer) {
        pid = ProcessInfo.processInfo.processIdentifier
        minimizeToTray = server.minimizeToTray
        language = server.language
    }

    public func localized(cn: String, tw: String, en: String) -> String {
        switch language {
        case "en": return en
        case "zh-TW": return tw
        default: return cn
        }
    }
}

public final class WeakScriptMessageHandler: NSObject, WKScriptMessageHandler {
    private weak var target: WKScriptMessageHandler?

    public init(_ target: WKScriptMessageHandler) {
        self.target = target
    }

    public func userContentController(
        _ userContentController: WKUserContentController,
        didReceive message: WKScriptMessage
    ) {
        target?.userContentController(userContentController, didReceive: message)
    }
}

