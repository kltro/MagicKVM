import CoreGraphics
import Foundation

/// 屏幕边缘常驻文件通信浮窗所需的轻量对端描述
public struct FileTransferDockPeerInfo: Equatable, Sendable {
    public let deviceID: String
    public let deviceName: String
    public let platform: PeerPlatform

    public init(deviceID: String, deviceName: String, platform: PeerPlatform) {
        self.deviceID = deviceID
        self.deviceName = deviceName
        self.platform = platform
    }
}

/// 单个边缘常驻文件传输面板的规划结果
public struct FileTransferDockDescriptor: Identifiable, Equatable, Sendable {
    public var id: String { peerID }
    public let peerID: String
    public let peerName: String
    public let peerPlatform: PeerPlatform
    public let edge: ScreenEdge

    public init(peerID: String, peerName: String, peerPlatform: PeerPlatform, edge: ScreenEdge) {
        self.peerID = peerID
        self.peerName = peerName
        self.peerPlatform = peerPlatform
        self.edge = edge
    }
}

/// 根据「文件传输模式开关 + 5×3 拓扑 + 当前在线对端」规划每条相邻屏幕边缘的传输浮窗
public enum FileTransferDockPlanner {
    public static func plan(
        isEnabled: Bool,
        layoutGrid: LayoutGridConfiguration,
        connectedPeers: [FileTransferDockPeerInfo],
        fallbackEdge: ScreenEdge
    ) -> [FileTransferDockDescriptor] {
        guard isEnabled, !connectedPeers.isEmpty else {
            return []
        }

        let peerMap = Dictionary(uniqueKeysWithValues: connectedPeers.map { ($0.deviceID, $0) })
        var result: [FileTransferDockDescriptor] = []
        var assignedPeerIDs = Set<String>()

        for edge in ScreenEdge.allCases {
            guard let neighbor = layoutGrid.neighbor(of: LayoutGridConfiguration.localNodeID, towards: edge),
                  let peer = peerMap[neighbor.id],
                  !assignedPeerIDs.contains(peer.deviceID)
            else {
                continue
            }
            assignedPeerIDs.insert(peer.deviceID)
            result.append(
                FileTransferDockDescriptor(
                    peerID: peer.deviceID,
                    peerName: peer.deviceName,
                    peerPlatform: peer.platform,
                    edge: edge
                )
            )
        }

        // 单对端连接时若拓扑尚未同步入格，兜底落在当前设定方位
        if result.isEmpty, connectedPeers.count == 1, let single = connectedPeers.first {
            result.append(
                FileTransferDockDescriptor(
                    peerID: single.deviceID,
                    peerName: single.deviceName,
                    peerPlatform: single.platform,
                    edge: fallbackEdge
                )
            )
        }

        return result
    }
}

/// 将全局传输记录按目标/来源设备拆分为「我方发送」与「对方发来」两栏（排除内部剪贴板文件同步）
public enum FileTransferDockPartition {
    public static func partition(
        records: [TransferProgressRecord],
        forPeerID peerID: String,
        maxPerSection: Int = 20
    ) -> (outgoing: [TransferProgressRecord], incoming: [TransferProgressRecord]) {
        guard maxPerSection > 0 else { return ([], []) }

        var outgoing: [TransferProgressRecord] = []
        var incoming: [TransferProgressRecord] = []

        for record in records {
            guard record.purpose != .clipboardSync else { continue }
            if let recordPeerID = record.peerID, recordPeerID != peerID {
                continue
            }
            switch record.direction {
            case .sending:
                if outgoing.count < maxPerSection {
                    outgoing.append(record)
                }
            case .receiving:
                if incoming.count < maxPerSection {
                    incoming.append(record)
                }
            }
        }
        return (outgoing, incoming)
    }
}

/// 贴边文件通信浮窗纯几何计算（AppKit 屏幕坐标系：左下角原点，Y 轴向上；避开菜单栏与 Dock）
public enum FileTransferDockGeometry {
    public static let verticalPanelWidth: CGFloat = 276
    public static let horizontalPanelHeight: CGFloat = 224
    public static let collapsedThickness: CGFloat = 34
    public static let collapsedLength: CGFloat = 136
    public static let collapsedHorizontalWidth: CGFloat = 176
    public static let edgeInsetMargin: CGFloat = 6

    public static func appKitPanelFrame(
        for edge: ScreenEdge,
        collapsed: Bool,
        screenFrame: CGRect,
        visibleFrame: CGRect
    ) -> CGRect {
        let baseVisible = (visibleFrame.width > 40 && visibleFrame.height > 40) ? visibleFrame : screenFrame
        let margin = edgeInsetMargin

        let size: CGSize
        if collapsed {
            switch edge {
            case .left, .right:
                size = CGSize(
                    width: collapsedThickness,
                    height: min(collapsedLength, max(80, baseVisible.height - margin * 2))
                )
            case .top, .bottom:
                size = CGSize(
                    width: min(collapsedHorizontalWidth, max(120, baseVisible.width - margin * 2)),
                    height: collapsedThickness
                )
            }
        } else {
            switch edge {
            case .left, .right:
                let desiredH = min(460, max(340, baseVisible.height * 0.68))
                let clampedH = min(desiredH, max(220, baseVisible.height - margin * 2))
                let clampedW = min(verticalPanelWidth, max(200, baseVisible.width - margin * 2))
                size = CGSize(width: clampedW, height: clampedH)
            case .top, .bottom:
                let desiredW = min(620, max(480, baseVisible.width * 0.62))
                let clampedW = min(desiredW, max(320, baseVisible.width - margin * 2))
                let clampedH = min(horizontalPanelHeight, max(180, baseVisible.height - margin * 2))
                size = CGSize(width: clampedW, height: clampedH)
            }
        }

        let originX: CGFloat
        let originY: CGFloat

        switch edge {
        case .left:
            let minX = max(screenFrame.minX, baseVisible.minX) + margin
            let maxX = max(minX, baseVisible.maxX - size.width - margin)
            originX = min(minX, maxX)
            let centeredY = baseVisible.midY - size.height * 0.5
            let minY = baseVisible.minY + margin
            let maxY = max(minY, baseVisible.maxY - size.height - margin)
            originY = min(max(centeredY, minY), maxY)

        case .right:
            let minX = baseVisible.minX + margin
            let maxX = max(minX, min(screenFrame.maxX, baseVisible.maxX) - size.width - margin)
            originX = max(minX, maxX)
            let centeredY = baseVisible.midY - size.height * 0.5
            let minY = baseVisible.minY + margin
            let maxY = max(minY, baseVisible.maxY - size.height - margin)
            originY = min(max(centeredY, minY), maxY)

        case .top:
            let centeredX = baseVisible.midX - size.width * 0.5
            let minX = baseVisible.minX + margin
            let maxX = max(minX, baseVisible.maxX - size.width - margin)
            originX = min(max(centeredX, minX), maxX)
            let minY = baseVisible.minY + margin
            let maxY = max(minY, baseVisible.maxY - size.height - margin)
            originY = max(minY, maxY)

        case .bottom:
            let centeredX = baseVisible.midX - size.width * 0.5
            let minX = baseVisible.minX + margin
            let maxX = max(minX, baseVisible.maxX - size.width - margin)
            originX = min(max(centeredX, minX), maxX)
            let minY = baseVisible.minY + margin
            let maxY = max(minY, baseVisible.maxY - size.height - margin)
            originY = min(minY, maxY)
        }

        return CGRect(origin: CGPoint(x: originX, y: originY), size: size)
    }
}
