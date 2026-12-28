import CryptoKit
import Foundation

/// 基于 SHA-256 指纹的单槽剪贴板内容去重器：
/// 仅记录当前最新同步的内容摘要（文本 / 图片 / 文件互斥覆盖），同时区分本地/远端来源，
/// 既防回环又允许本机显式重新复制同一段文本或图片，避免跨类型覆盖与重新复制被误杀。
public struct ClipboardDeduplicator: Sendable {
    private enum ContentDigest: Equatable, Sendable {
        case text(Data)
        case image(Data)
        case files(Data)
    }

    private enum DigestOrigin: Equatable, Sendable {
        case local
        case remote
    }

    private var lastDigest: ContentDigest?
    private var lastOrigin: DigestOrigin?

    public init() {}

    /// 收到对端文本时调用：若与当前已同步摘要一致则拒绝回环，否则记录并返回 `true`。
    public mutating func shouldAcceptAndMark(text: String) -> Bool {
        shouldAcceptRemote(text: text, localPasteboardChanged: false)
    }

    /// 收到对端文本时调用：结合本机剪贴板变更序号，若系统剪贴板未被他人改动且摘要一致则跳过，否则写入并记录 `.remote`。
    public mutating func shouldAcceptRemote(text: String, localPasteboardChanged: Bool) -> Bool {
        guard !text.isEmpty else { return false }
        let entry = ContentDigest.text(Data(SHA256.hash(data: Data(text.utf8))))
        if !localPasteboardChanged, entry == lastDigest {
            return false
        }
        lastDigest = entry
        lastOrigin = .remote
        return true
    }

    /// 收到对端图片时调用：若与当前已同步摘要一致则拒绝回环，否则记录并返回 `true`。
    public mutating func shouldAcceptAndMark(imagePNG: Data) -> Bool {
        shouldAcceptRemote(imagePNG: imagePNG, localPasteboardChanged: false)
    }

    /// 收到对端图片时调用：结合本机剪贴板变更序号，若系统剪贴板未被他人改动且摘要一致则跳过，否则写入并记录 `.remote`。
    public mutating func shouldAcceptRemote(imagePNG: Data, localPasteboardChanged: Bool) -> Bool {
        guard !imagePNG.isEmpty else { return false }
        let entry = ContentDigest.image(Data(SHA256.hash(data: imagePNG)))
        if !localPasteboardChanged, entry == lastDigest {
            return false
        }
        lastDigest = entry
        lastOrigin = .remote
        return true
    }

    /// 本机主动变化待发送文本时调用：仅拦截刚刚由远端写入引起的回环，允许用户在本机显式重复制同一段文本。
    public mutating func shouldSendLocal(text: String) -> Bool {
        guard !text.isEmpty else { return false }
        let entry = ContentDigest.text(Data(SHA256.hash(data: Data(text.utf8))))
        if entry == lastDigest, lastOrigin == .remote {
            return false
        }
        lastDigest = entry
        lastOrigin = .local
        return true
    }

    /// 本机主动变化待发送图片时调用：仅拦截刚刚由远端写入引起的回环，允许用户在本机显式重复制同一张图片。
    public mutating func shouldSendLocal(imagePNG: Data) -> Bool {
        guard !imagePNG.isEmpty else { return false }
        let entry = ContentDigest.image(Data(SHA256.hash(data: imagePNG)))
        if entry == lastDigest, lastOrigin == .remote {
            return false
        }
        lastDigest = entry
        lastOrigin = .local
        return true
    }

    /// 强制推送本机文本前记录 `.local` 摘要。
    public mutating func forceMarkLocal(text: String) {
        guard !text.isEmpty else { return }
        lastDigest = .text(Data(SHA256.hash(data: Data(text.utf8))))
        lastOrigin = .local
    }

    /// 强制推送本机图片前记录 `.local` 摘要。
    public mutating func forceMarkLocal(imagePNG: Data) {
        guard !imagePNG.isEmpty else { return }
        lastDigest = .image(Data(SHA256.hash(data: imagePNG)))
        lastOrigin = .local
    }

    /// 向对端发送文本前记录其摘要（当返回 `false` 表示非强制模式下与当前已同步内容相同）。
    @discardableResult
    public mutating func markSent(text: String) -> Bool {
        guard !text.isEmpty else { return false }
        let entry = ContentDigest.text(Data(SHA256.hash(data: Data(text.utf8))))
        if entry == lastDigest {
            return false
        }
        lastDigest = entry
        lastOrigin = .local
        return true
    }

    /// 向对端发送图片前记录其摘要（当返回 `false` 表示非强制模式下与当前已同步图片相同）。
    @discardableResult
    public mutating func markSent(imagePNG: Data) -> Bool {
        guard !imagePNG.isEmpty else { return false }
        let entry = ContentDigest.image(Data(SHA256.hash(data: imagePNG)))
        if entry == lastDigest {
            return false
        }
        lastDigest = entry
        lastOrigin = .local
        return true
    }

    /// 发送或写入文件 URL 列表到剪贴板时调用，覆盖当前剪贴板摘要（避免旧文本/图片摘要残留）。
    public mutating func markFiles(_ urls: [URL]) {
        guard !urls.isEmpty else { return }
        let joined = urls
            .map { $0.standardizedFileURL.path }
            .sorted()
            .joined(separator: "\n")
        lastDigest = .files(Data(SHA256.hash(data: Data(joined.utf8))))
        lastOrigin = .local
    }

    public mutating func reset() {
        lastDigest = nil
        lastOrigin = nil
    }
}
