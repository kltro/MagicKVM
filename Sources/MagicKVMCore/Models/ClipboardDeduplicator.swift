import CryptoKit
import Foundation

/// 基于 SHA-256 指纹的单槽剪贴板内容去重器：
/// 仅记录当前最新同步的内容摘要（文本 / 图片 / 文件互斥覆盖），既防回环又避免跨类型覆盖后重复制旧文本被误杀。
public struct ClipboardDeduplicator: Sendable {
    private enum ContentDigest: Equatable, Sendable {
        case text(Data)
        case image(Data)
        case files(Data)
    }

    private var lastDigest: ContentDigest?

    public init() {}

    /// 收到对端文本时调用：若与当前已同步摘要一致则拒绝回环，否则记录并返回 `true`。
    public mutating func shouldAcceptAndMark(text: String) -> Bool {
        guard !text.isEmpty else { return false }
        let entry = ContentDigest.text(Data(SHA256.hash(data: Data(text.utf8))))
        if entry == lastDigest {
            return false
        }
        lastDigest = entry
        return true
    }

    /// 收到对端图片时调用：若与当前已同步摘要一致则拒绝回环，否则记录并返回 `true`。
    public mutating func shouldAcceptAndMark(imagePNG: Data) -> Bool {
        guard !imagePNG.isEmpty else { return false }
        let entry = ContentDigest.image(Data(SHA256.hash(data: imagePNG)))
        if entry == lastDigest {
            return false
        }
        lastDigest = entry
        return true
    }

    /// 向对端发送文本前记录其摘要（当返回 `false` 表示非强制模式下与当前已同步内容相同）。
    @discardableResult
    public mutating func markSent(text: String) -> Bool {
        shouldAcceptAndMark(text: text)
    }

    /// 向对端发送图片前记录其摘要（当返回 `false` 表示非强制模式下与当前已同步图片相同）。
    @discardableResult
    public mutating func markSent(imagePNG: Data) -> Bool {
        shouldAcceptAndMark(imagePNG: imagePNG)
    }

    /// 发送或写入文件 URL 列表到剪贴板时调用，覆盖当前剪贴板摘要（避免旧文本/图片摘要残留）。
    public mutating func markFiles(_ urls: [URL]) {
        guard !urls.isEmpty else { return }
        let joined = urls
            .map { $0.standardizedFileURL.path }
            .sorted()
            .joined(separator: "\n")
        lastDigest = .files(Data(SHA256.hash(data: Data(joined.utf8))))
    }

    public mutating func reset() {
        lastDigest = nil
    }
}
