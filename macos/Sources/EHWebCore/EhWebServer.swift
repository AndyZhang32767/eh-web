import CEhWebBridge
import Foundation

public struct EhWebError: LocalizedError {
    public let message: String

    public init(_ message: String) {
        self.message = message
    }

    public var errorDescription: String? {
        message
    }
}

public final class EhWebServer {
    public static let appURLString = "http://127.0.0.1:32178/"
    public static let appOrigin = "http://127.0.0.1:32178"

    private var handle: OpaquePointer?

    public init(dataDirectory: URL) throws {
        var errPtr: UnsafeMutablePointer<CChar>?
        let ptr = dataDirectory.path.withCString { cPath in
            eh_server_start(cPath, &errPtr)
        }
        if let ptr {
            self.handle = ptr
        } else {
            let msg = Self.consumeCString(errPtr) ?? "网页服务启动失败。"
            throw EhWebError(msg)
        }
    }

    deinit {
        stop()
    }

    public func stop() {
        if let h = handle {
            eh_server_stop(h)
            handle = nil
        }
    }

    public var exited: Bool {
        guard let h = handle else { return true }
        return eh_server_exited(h)
    }

    public var minimizeToTray: Bool {
        guard let h = handle else { return false }
        return eh_server_minimize_to_tray(h)
    }

    @discardableResult
    public func lockDesktop() -> Bool {
        guard let h = handle else { return false }
        return eh_server_lock_desktop(h)
    }

    public var language: String {
        guard let h = handle else { return "zh-CN" }
        return Self.consumeCString(eh_server_language(h)) ?? "zh-CN"
    }

    public func localized(cn: String, tw: String, en: String) -> String {
        switch language {
        case "en":
            return en
        case "zh-TW":
            return tw
        default:
            return cn
        }
    }

    public func traySnapshotJSON() -> String {
        guard let h = handle else { return "{}" }
        return Self.consumeCString(eh_server_tray_snapshot(h)) ?? "{}"
    }

    public func clearCache() throws {
        guard let h = handle else {
            throw EhWebError("服务未运行。")
        }
        var errPtr: UnsafeMutablePointer<CChar>?
        if !eh_server_clear_cache(h, &errPtr) {
            let msg = Self.consumeCString(errPtr) ?? "清理缓存失败。"
            throw EhWebError(msg)
        }
    }

    @discardableResult
    public func revokeAllSessions() -> Int {
        guard let h = handle else { return 0 }
        return Int(eh_server_revoke_all_sessions(h))
    }

    @discardableResult
    public func clearAllShares() -> Int {
        guard let h = handle else { return 0 }
        return Int(eh_server_clear_all_shares(h))
    }

    public static var version: String {
        consumeCString(eh_server_version()) ?? "1.4.2"
    }

    private static func consumeCString(_ ptr: UnsafeMutablePointer<CChar>?) -> String? {
        guard let ptr else { return nil }
        defer { eh_string_free(ptr) }
        return String(cString: ptr)
    }
}

public enum EhWebPolicy {
    public static let loginURLString = "https://forums.e-hentai.org/index.php?act=Login&CODE=00"

    public static func isAllowedLoginURL(_ url: URL) -> Bool {
        if url.absoluteString == "about:blank" { return true }
        guard let scheme = url.scheme?.lowercased(), let host = url.host, !host.isEmpty else { return false }
        return scheme == "https" || scheme == "http"
    }

    public static func isLoginCookieDomain(_ domain: String) -> Bool {
        let host = domain.lowercased()
        return host == "e-hentai.org" || host.hasSuffix(".e-hentai.org")
    }

    public static func isApprovedExternalURL(_ url: URL) -> Bool {
        if url.scheme == "https", let host = url.host {
            switch host {
            case "e-hentai.org", "exhentai.org", "nhentai.net", "ehwiki.org":
                return true
            case "github.com":
                let path = url.path
                return path == "/AndyZhang32767/eh-web"
                    || path == "/xiaojieonly/Ehviewer_CN_SXJ"
                    || path == "/EhTagTranslation/Database"
            default:
                break
            }
        }
        if (url.scheme == "http" || url.scheme == "https"),
           url.port != nil,
           (url.path.isEmpty || url.path == "/"),
           let host = url.host,
           isPrivateIPv4(host)
        {
            return true
        }
        return false
    }

    public static func loginSessionJSON(member: String?, hash: String?) -> String? {
        guard let member, !member.isEmpty,
              member.utf8.allSatisfy({ $0 >= 48 && $0 <= 57 }),
              let hash, !hash.isEmpty,
              hash.utf8.allSatisfy({
                  ($0 >= 48 && $0 <= 57) ||
                  ($0 >= 65 && $0 <= 90) ||
                  ($0 >= 97 && $0 <= 122) ||
                  $0 == 95 || $0 == 45
              })
        else {
            return nil
        }
        let payload: [String: String] = [
            "ipb_member_id": member,
            "ipb_pass_hash": hash
        ]
        guard let data = try? JSONSerialization.data(withJSONObject: payload),
              let json = String(data: data, encoding: .utf8)
        else {
            return nil
        }
        return json
    }

    public static func parseProxy(_ raw: String) throws -> (host: String, port: UInt16)? {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.isEmpty {
            return nil
        }
        let invalid = EhWebError("代理设置无效。请在「网络与站点」检查代理地址。")
        guard let url = URL(string: trimmed),
              let scheme = url.scheme,
              (scheme == "http" || scheme == "https"),
              let host = url.host, !host.isEmpty,
              url.user == nil,
              url.password == nil,
              (url.path.isEmpty || url.path == "/"),
              url.query == nil,
              url.fragment == nil
        else {
            throw invalid
        }
        let portNum = url.port ?? (scheme == "https" ? 443 : 80)
        guard portNum > 0 && portNum <= 65535 else {
            throw invalid
        }
        return (host, UInt16(portNum))
    }

    private static func isPrivateIPv4(_ host: String) -> Bool {
        let parts = host.split(separator: ".").compactMap { UInt8($0) }
        guard parts.count == 4 else { return false }
        if parts[0] == 10 { return true }
        if parts[0] == 172 && (16...31).contains(parts[1]) { return true }
        if parts[0] == 192 && parts[1] == 168 { return true }
        return false
    }
}
