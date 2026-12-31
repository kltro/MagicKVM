import AppKit
import Foundation
import MagicKVMCore
import QuartzCore

/// 文件传输模式边缘常驻浮窗控制器（@MainActor）：
/// 为每一个在线且在 5×3 拓扑中与本机相邻的对端设备，在对应物理屏幕边缘展示常驻通信浮窗：
/// - 上/左栏：我方发送区（拖入松手即发、点击选文件、实时进度与发送结果）
/// - 下/右栏：对方发来区（实时接收进度、完成后直接拖出使用、在访达中显示、清空已完成）
@MainActor
public final class FileTransferDockController {
    public var onDropFiles: ((_ peerID: String, _ urls: [URL], _ cleanupDirectory: URL?) -> Void)?
    public var onPickFilesRequested: ((_ peerID: String) -> Void)?
    public var onClearCompletedRequested: ((_ peerID: String) -> Void)?
    public var onOpenDropDirectoryRequested: (() -> Void)?
    public var onExitModeRequested: (() -> Void)?
    public var onOutgoingDragStarted: (() -> Void)?
    public var onOutgoingDragEnded: (() -> Void)?

    public private(set) var activeEdgesMask: UInt8 = 0

    private let displayGeometry: DisplayGeometry
    private var panelsByPeerID: [String: FileTransferDockPanel] = [:]
    private var collapsedPeerIDs: Set<String> = []
    private var currentDescriptors: [FileTransferDockDescriptor] = []
    private var currentRecords: [TransferProgressRecord] = []
    private var lastProgressRenderTime: CFTimeInterval = 0
    private var screenObserver: NSObjectProtocol?
    private var wakeObserver: NSObjectProtocol?

    public init(displayGeometry: DisplayGeometry) {
        self.displayGeometry = displayGeometry
        self.screenObserver = NotificationCenter.default.addObserver(
            forName: NSApplication.didChangeScreenParametersNotification,
            object: nil,
            queue: .main
        ) { [weak self] _ in
            Task { @MainActor in
                self?.repositionAllPanels()
            }
        }
        self.wakeObserver = NSWorkspace.shared.notificationCenter.addObserver(
            forName: NSWorkspace.screensDidWakeNotification,
            object: nil,
            queue: .main
        ) { [weak self] _ in
            Task { @MainActor in
                self?.repositionAllPanels()
            }
        }
    }

    deinit {
        if let screenObserver {
            NotificationCenter.default.removeObserver(screenObserver)
        }
        if let wakeObserver {
            NSWorkspace.shared.notificationCenter.removeObserver(wakeObserver)
        }
    }

    public func update(
        descriptors: [FileTransferDockDescriptor],
        records: [TransferProgressRecord],
        structuralChange: Bool = false
    ) {
        let descriptorsChanged = (descriptors != currentDescriptors)
        let statusOrCountChanged = structuralChange
            || descriptorsChanged
            || Self.didStructureChange(from: currentRecords, to: records)

        currentDescriptors = descriptors
        currentRecords = records

        if descriptors.isEmpty {
            hideAll()
            return
        }

        let now = CACurrentMediaTime()
        if !statusOrCountChanged && (now - lastProgressRenderTime) < 0.05 {
            return
        }
        lastProgressRenderTime = now

        let desiredIDs = Set(descriptors.map(\.peerID))
        for (peerID, panel) in panelsByPeerID where !desiredIDs.contains(peerID) {
            panel.orderOut(nil)
            panelsByPeerID.removeValue(forKey: peerID)
        }
        collapsedPeerIDs = collapsedPeerIDs.intersection(desiredIDs)

        var nextMask: UInt8 = 0
        for descriptor in descriptors {
            nextMask |= descriptor.edge.bitMask
            let panel = ensurePanel(for: descriptor.peerID)
            let isCollapsed = collapsedPeerIDs.contains(descriptor.peerID)
            let partition = FileTransferDockPartition.partition(records: records, forPeerID: descriptor.peerID)
            panel.applyState(
                descriptor: descriptor,
                outgoing: partition.outgoing,
                incoming: partition.incoming,
                collapsed: isCollapsed,
                displayGeometry: displayGeometry
            )
        }
        activeEdgesMask = nextMask
    }

    public func hideAll() {
        activeEdgesMask = 0
        currentDescriptors = []
        for panel in panelsByPeerID.values {
            panel.orderOut(nil)
        }
        panelsByPeerID.removeAll()
        collapsedPeerIDs.removeAll()
    }

    public func repositionAllPanels() {
        guard !currentDescriptors.isEmpty else { return }
        update(descriptors: currentDescriptors, records: currentRecords, structuralChange: true)
    }

    private func ensurePanel(for peerID: String) -> FileTransferDockPanel {
        if let existing = panelsByPeerID[peerID] {
            return existing
        }
        let panel = FileTransferDockPanel()
        panel.onDropFiles = { [weak self] urls, cleanupDir in
            self?.onDropFiles?(peerID, urls, cleanupDir)
        }
        panel.onPickFilesRequested = { [weak self] in
            self?.onPickFilesRequested?(peerID)
        }
        panel.onClearCompletedRequested = { [weak self] in
            self?.onClearCompletedRequested?(peerID)
        }
        panel.onOpenDropDirectoryRequested = { [weak self] in
            self?.onOpenDropDirectoryRequested?()
        }
        panel.onExitModeRequested = { [weak self] in
            self?.onExitModeRequested?()
        }
        panel.onToggleCollapseRequested = { [weak self] in
            guard let self else { return }
            if self.collapsedPeerIDs.contains(peerID) {
                self.collapsedPeerIDs.remove(peerID)
            } else {
                self.collapsedPeerIDs.insert(peerID)
            }
            self.update(descriptors: self.currentDescriptors, records: self.currentRecords, structuralChange: true)
        }
        panel.onExpandRequested = { [weak self] in
            guard let self, self.collapsedPeerIDs.contains(peerID) else { return }
            self.collapsedPeerIDs.remove(peerID)
            self.update(descriptors: self.currentDescriptors, records: self.currentRecords, structuralChange: true)
        }
        panel.onOutgoingDragStarted = { [weak self] in
            self?.onOutgoingDragStarted?()
        }
        panel.onOutgoingDragEnded = { [weak self] in
            self?.onOutgoingDragEnded?()
        }
        panelsByPeerID[peerID] = panel
        return panel
    }

    private static func didStructureChange(
        from oldRecords: [TransferProgressRecord],
        to newRecords: [TransferProgressRecord]
    ) -> Bool {
        if oldRecords.count != newRecords.count {
            return true
        }
        for (old, new) in zip(oldRecords, newRecords) {
            if old.id != new.id || old.status != new.status || old.savedURLs != new.savedURLs {
                return true
            }
        }
        return false
    }
}

// MARK: - 边缘常驻双向传输 NSPanel

@MainActor
private final class FileTransferDockPanel: NSPanel {
    var onDropFiles: (([URL], URL?) -> Void)?
    var onPickFilesRequested: (() -> Void)?
    var onClearCompletedRequested: (() -> Void)?
    var onOpenDropDirectoryRequested: (() -> Void)?
    var onExitModeRequested: (() -> Void)?
    var onToggleCollapseRequested: (() -> Void)?
    var onExpandRequested: (() -> Void)?
    var onOutgoingDragStarted: (() -> Void)?
    var onOutgoingDragEnded: (() -> Void)?

    private let rootView = FileTransferDockRootView()
    private var lastDescriptor: FileTransferDockDescriptor?
    private var lastCollapsed: Bool?
    private var isInternalDragActive = false

    init() {
        super.init(
            contentRect: NSRect(x: 0, y: 0, width: 276, height: 400),
            styleMask: [.borderless, .nonactivatingPanel],
            backing: .buffered,
            defer: false
        )
        isFloatingPanel = true
        isOpaque = false
        backgroundColor = .clear
        hasShadow = true
        level = .floating
        collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .ignoresCycle]
        hidesOnDeactivate = false
        isReleasedWhenClosed = false

        rootView.isInternalDragActiveProvider = { [weak self] in
            self?.isInternalDragActive ?? false
        }
        rootView.onDropFiles = { [weak self] urls, cleanupDir in
            self?.onDropFiles?(urls, cleanupDir)
        }
        rootView.onPickFilesRequested = { [weak self] in
            self?.onPickFilesRequested?()
        }
        rootView.onClearCompletedRequested = { [weak self] in
            self?.onClearCompletedRequested?()
        }
        rootView.onOpenDropDirectoryRequested = { [weak self] in
            self?.onOpenDropDirectoryRequested?()
        }
        rootView.onExitModeRequested = { [weak self] in
            self?.onExitModeRequested?()
        }
        rootView.onToggleCollapseRequested = { [weak self] in
            self?.onToggleCollapseRequested?()
        }
        rootView.onExpandRequested = { [weak self] in
            self?.onExpandRequested?()
        }
        rootView.onOutgoingDragStarted = { [weak self] in
            self?.isInternalDragActive = true
            self?.onOutgoingDragStarted?()
        }
        rootView.onOutgoingDragEnded = { [weak self] in
            self?.isInternalDragActive = false
            self?.onOutgoingDragEnded?()
        }
        contentView = rootView
    }

    func applyState(
        descriptor: FileTransferDockDescriptor,
        outgoing: [TransferProgressRecord],
        incoming: [TransferProgressRecord],
        collapsed: Bool,
        displayGeometry: DisplayGeometry
    ) {
        let edgeQuartz = displayGeometry.edgeBounds(for: descriptor.edge)
        let targetScreen = Self.screen(matchingQuartzBounds: edgeQuartz) ?? NSScreen.main
        let screenFrame = targetScreen?.frame ?? NSScreen.main?.frame ?? NSRect(x: 0, y: 0, width: 1440, height: 900)
        let visibleFrame = targetScreen?.visibleFrame ?? screenFrame

        let targetFrame = FileTransferDockGeometry.appKitPanelFrame(
            for: descriptor.edge,
            collapsed: collapsed,
            screenFrame: screenFrame,
            visibleFrame: visibleFrame
        )
        if !isVisible || frame != targetFrame || lastDescriptor != descriptor || lastCollapsed != collapsed {
            setFrame(targetFrame, display: true)
        }
        lastDescriptor = descriptor
        lastCollapsed = collapsed

        rootView.configure(
            descriptor: descriptor,
            outgoing: outgoing,
            incoming: incoming,
            collapsed: collapsed
        )
        orderFrontRegardless()
    }

    private static func screen(matchingQuartzBounds quartzRect: CGRect) -> NSScreen? {
        let center = CGPoint(x: quartzRect.midX, y: quartzRect.midY)
        let screens = NSScreen.screens
        guard !screens.isEmpty else { return nil }
        let mainHeight = screens.first(where: { $0.frame.origin == .zero })?.frame.height ?? screens[0].frame.height
        let appKitCenter = NSPoint(x: center.x, y: mainHeight - center.y)
        return screens.first(where: { $0.frame.contains(appKitCenter) }) ?? NSScreen.main ?? screens.first
    }
}

// MARK: - 面板主容器（毛玻璃外观 + 顶栏 + 展开双向区 / 折叠窄条）

@MainActor
private final class FileTransferDockRootView: NSView {
    var isInternalDragActiveProvider: (() -> Bool)?
    var onDropFiles: (([URL], URL?) -> Void)?
    var onPickFilesRequested: (() -> Void)?
    var onClearCompletedRequested: (() -> Void)?
    var onOpenDropDirectoryRequested: (() -> Void)?
    var onExitModeRequested: (() -> Void)?
    var onToggleCollapseRequested: (() -> Void)?
    var onExpandRequested: (() -> Void)?
    var onOutgoingDragStarted: (() -> Void)?
    var onOutgoingDragEnded: (() -> Void)?

    private let effectView = NSVisualEffectView()
    private let backdropTintView = NSView()
    private let expandedContainer = NSView()
    private let collapsedBar = FileTransferDockCollapsedView()

    // 顶栏控件
    private let headerView = NSView()
    private let onlineDot = NSView()
    private let directionLabel = NSTextField(labelWithString: "")
    private let peerNameLabel = NSTextField(labelWithString: "")
    private let platformBadge = NSTextField(labelWithString: "")
    private let collapseButton = NSButton()
    private let closeButton = NSButton()
    private let headerDivider = NSView()

    // 内容双区（满宽分体容器，不使用会压缩宽度的 NSStackView）
    private let bodyContainer = NSView()
    private let zoneDivider = NSView()
    private let sendSection = FileTransferDockSendSectionView()
    private let receiveSection = FileTransferDockReceiveSectionView()
    private var verticalSplitConstraints: [NSLayoutConstraint] = []
    private var horizontalSplitConstraints: [NSLayoutConstraint] = []
    private var currentIsHorizontalSplit: Bool?

    override init(frame frameRect: NSRect) {
        super.init(frame: frameRect)
        setupUI()
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    private func setupUI() {
        wantsLayer = true
        layer?.cornerRadius = 16
        layer?.masksToBounds = true
        layer?.borderWidth = 0.8
        layer?.borderColor = NSColor.white.withAlphaComponent(0.18).cgColor

        effectView.material = .hudWindow
        effectView.blendingMode = .behindWindow
        effectView.state = .active
        effectView.translatesAutoresizingMaskIntoConstraints = false
        addSubview(effectView)

        backdropTintView.wantsLayer = true
        backdropTintView.layer?.backgroundColor = NSColor(calibratedRed: 0.08, green: 0.09, blue: 0.12, alpha: 0.34).cgColor
        backdropTintView.translatesAutoresizingMaskIntoConstraints = false
        addSubview(backdropTintView)

        expandedContainer.translatesAutoresizingMaskIntoConstraints = false
        addSubview(expandedContainer)

        collapsedBar.translatesAutoresizingMaskIntoConstraints = false
        collapsedBar.isHidden = true
        collapsedBar.onExpandRequested = { [weak self] in self?.onExpandRequested?() }
        collapsedBar.isInternalDragActiveProvider = { [weak self] in
            self?.isInternalDragActiveProvider?() ?? false
        }
        addSubview(collapsedBar)

        headerView.wantsLayer = true
        headerView.layer?.backgroundColor = NSColor.black.withAlphaComponent(0.18).cgColor
        headerView.translatesAutoresizingMaskIntoConstraints = false
        expandedContainer.addSubview(headerView)

        onlineDot.wantsLayer = true
        onlineDot.layer?.cornerRadius = 3.5
        onlineDot.layer?.backgroundColor = NSColor.systemGreen.cgColor
        onlineDot.translatesAutoresizingMaskIntoConstraints = false
        headerView.addSubview(onlineDot)

        directionLabel.font = .systemFont(ofSize: 12, weight: .bold)
        directionLabel.textColor = .controlAccentColor
        directionLabel.setContentHuggingPriority(.required, for: .horizontal)
        directionLabel.setContentCompressionResistancePriority(.required, for: .horizontal)
        directionLabel.translatesAutoresizingMaskIntoConstraints = false
        headerView.addSubview(directionLabel)

        peerNameLabel.font = .systemFont(ofSize: 12.5, weight: .semibold)
        peerNameLabel.textColor = .labelColor
        peerNameLabel.lineBreakMode = .byTruncatingMiddle
        peerNameLabel.maximumNumberOfLines = 1
        peerNameLabel.translatesAutoresizingMaskIntoConstraints = false
        headerView.addSubview(peerNameLabel)

        platformBadge.font = .systemFont(ofSize: 9.5, weight: .semibold)
        platformBadge.textColor = .secondaryLabelColor
        platformBadge.alignment = .center
        platformBadge.wantsLayer = true
        platformBadge.layer?.cornerRadius = 5
        platformBadge.layer?.backgroundColor = NSColor.labelColor.withAlphaComponent(0.10).cgColor
        platformBadge.setContentHuggingPriority(.required, for: .horizontal)
        platformBadge.setContentCompressionResistancePriority(.required, for: .horizontal)
        platformBadge.translatesAutoresizingMaskIntoConstraints = false
        headerView.addSubview(platformBadge)

        configureHeaderIconButton(collapseButton, symbolName: "chevron.right", tooltip: "收起为边缘细条", target: self, action: #selector(handleCollapseClicked))
        configureHeaderIconButton(closeButton, symbolName: "xmark", tooltip: "退出文件传输模式（双端同步关闭）", target: self, action: #selector(handleCloseClicked))
        headerView.addSubview(collapseButton)
        headerView.addSubview(closeButton)

        headerDivider.wantsLayer = true
        headerDivider.layer?.backgroundColor = NSColor.white.withAlphaComponent(0.12).cgColor
        headerDivider.translatesAutoresizingMaskIntoConstraints = false
        expandedContainer.addSubview(headerDivider)

        bodyContainer.translatesAutoresizingMaskIntoConstraints = false
        expandedContainer.addSubview(bodyContainer)

        sendSection.isInternalDragActiveProvider = { [weak self] in
            self?.isInternalDragActiveProvider?() ?? false
        }
        sendSection.onDropFiles = { [weak self] urls, cleanupDir in
            self?.onDropFiles?(urls, cleanupDir)
        }
        sendSection.onPickFilesRequested = { [weak self] in
            self?.onPickFilesRequested?()
        }
        sendSection.translatesAutoresizingMaskIntoConstraints = false

        zoneDivider.wantsLayer = true
        zoneDivider.layer?.backgroundColor = NSColor.white.withAlphaComponent(0.16).cgColor
        zoneDivider.translatesAutoresizingMaskIntoConstraints = false

        receiveSection.isInternalDragActiveProvider = { [weak self] in
            self?.isInternalDragActiveProvider?() ?? false
        }
        receiveSection.onOpenDropDirectoryRequested = { [weak self] in
            self?.onOpenDropDirectoryRequested?()
        }
        receiveSection.onClearCompletedRequested = { [weak self] in
            self?.onClearCompletedRequested?()
        }
        receiveSection.onOutgoingDragStarted = { [weak self] in
            self?.onOutgoingDragStarted?()
        }
        receiveSection.onOutgoingDragEnded = { [weak self] in
            self?.onOutgoingDragEnded?()
        }
        receiveSection.translatesAutoresizingMaskIntoConstraints = false

        bodyContainer.addSubview(sendSection)
        bodyContainer.addSubview(zoneDivider)
        bodyContainer.addSubview(receiveSection)

        verticalSplitConstraints = [
            sendSection.leadingAnchor.constraint(equalTo: bodyContainer.leadingAnchor),
            sendSection.trailingAnchor.constraint(equalTo: bodyContainer.trailingAnchor),
            sendSection.topAnchor.constraint(equalTo: bodyContainer.topAnchor),
            sendSection.heightAnchor.constraint(equalTo: bodyContainer.heightAnchor, multiplier: 0.48),

            zoneDivider.leadingAnchor.constraint(equalTo: bodyContainer.leadingAnchor),
            zoneDivider.trailingAnchor.constraint(equalTo: bodyContainer.trailingAnchor),
            zoneDivider.topAnchor.constraint(equalTo: sendSection.bottomAnchor),
            zoneDivider.heightAnchor.constraint(equalToConstant: 1),

            receiveSection.leadingAnchor.constraint(equalTo: bodyContainer.leadingAnchor),
            receiveSection.trailingAnchor.constraint(equalTo: bodyContainer.trailingAnchor),
            receiveSection.topAnchor.constraint(equalTo: zoneDivider.bottomAnchor),
            receiveSection.bottomAnchor.constraint(equalTo: bodyContainer.bottomAnchor),
        ]

        horizontalSplitConstraints = [
            sendSection.leadingAnchor.constraint(equalTo: bodyContainer.leadingAnchor),
            sendSection.topAnchor.constraint(equalTo: bodyContainer.topAnchor),
            sendSection.bottomAnchor.constraint(equalTo: bodyContainer.bottomAnchor),
            sendSection.widthAnchor.constraint(equalTo: bodyContainer.widthAnchor, multiplier: 0.50),

            zoneDivider.leadingAnchor.constraint(equalTo: sendSection.trailingAnchor),
            zoneDivider.topAnchor.constraint(equalTo: bodyContainer.topAnchor),
            zoneDivider.bottomAnchor.constraint(equalTo: bodyContainer.bottomAnchor),
            zoneDivider.widthAnchor.constraint(equalToConstant: 1),

            receiveSection.leadingAnchor.constraint(equalTo: zoneDivider.trailingAnchor),
            receiveSection.trailingAnchor.constraint(equalTo: bodyContainer.trailingAnchor),
            receiveSection.topAnchor.constraint(equalTo: bodyContainer.topAnchor),
            receiveSection.bottomAnchor.constraint(equalTo: bodyContainer.bottomAnchor),
        ]

        NSLayoutConstraint.activate([
            effectView.leadingAnchor.constraint(equalTo: leadingAnchor),
            effectView.trailingAnchor.constraint(equalTo: trailingAnchor),
            effectView.topAnchor.constraint(equalTo: topAnchor),
            effectView.bottomAnchor.constraint(equalTo: bottomAnchor),

            backdropTintView.leadingAnchor.constraint(equalTo: leadingAnchor),
            backdropTintView.trailingAnchor.constraint(equalTo: trailingAnchor),
            backdropTintView.topAnchor.constraint(equalTo: topAnchor),
            backdropTintView.bottomAnchor.constraint(equalTo: bottomAnchor),

            expandedContainer.leadingAnchor.constraint(equalTo: leadingAnchor),
            expandedContainer.trailingAnchor.constraint(equalTo: trailingAnchor),
            expandedContainer.topAnchor.constraint(equalTo: topAnchor),
            expandedContainer.bottomAnchor.constraint(equalTo: bottomAnchor),

            collapsedBar.leadingAnchor.constraint(equalTo: leadingAnchor),
            collapsedBar.trailingAnchor.constraint(equalTo: trailingAnchor),
            collapsedBar.topAnchor.constraint(equalTo: topAnchor),
            collapsedBar.bottomAnchor.constraint(equalTo: bottomAnchor),

            headerView.leadingAnchor.constraint(equalTo: expandedContainer.leadingAnchor),
            headerView.trailingAnchor.constraint(equalTo: expandedContainer.trailingAnchor),
            headerView.topAnchor.constraint(equalTo: expandedContainer.topAnchor),
            headerView.heightAnchor.constraint(equalToConstant: 38),

            onlineDot.leadingAnchor.constraint(equalTo: headerView.leadingAnchor, constant: 12),
            onlineDot.centerYAnchor.constraint(equalTo: headerView.centerYAnchor),
            onlineDot.widthAnchor.constraint(equalToConstant: 7),
            onlineDot.heightAnchor.constraint(equalToConstant: 7),

            directionLabel.leadingAnchor.constraint(equalTo: onlineDot.trailingAnchor, constant: 6),
            directionLabel.centerYAnchor.constraint(equalTo: headerView.centerYAnchor),

            peerNameLabel.leadingAnchor.constraint(equalTo: directionLabel.trailingAnchor, constant: 4),
            peerNameLabel.centerYAnchor.constraint(equalTo: headerView.centerYAnchor),

            platformBadge.leadingAnchor.constraint(equalTo: peerNameLabel.trailingAnchor, constant: 6),
            platformBadge.trailingAnchor.constraint(lessThanOrEqualTo: collapseButton.leadingAnchor, constant: -6),
            platformBadge.centerYAnchor.constraint(equalTo: headerView.centerYAnchor),
            platformBadge.heightAnchor.constraint(equalToConstant: 17),

            closeButton.trailingAnchor.constraint(equalTo: headerView.trailingAnchor, constant: -10),
            closeButton.centerYAnchor.constraint(equalTo: headerView.centerYAnchor),
            closeButton.widthAnchor.constraint(equalToConstant: 22),
            closeButton.heightAnchor.constraint(equalToConstant: 22),

            collapseButton.trailingAnchor.constraint(equalTo: closeButton.leadingAnchor, constant: -4),
            collapseButton.centerYAnchor.constraint(equalTo: headerView.centerYAnchor),
            collapseButton.widthAnchor.constraint(equalToConstant: 22),
            collapseButton.heightAnchor.constraint(equalToConstant: 22),

            headerDivider.leadingAnchor.constraint(equalTo: expandedContainer.leadingAnchor),
            headerDivider.trailingAnchor.constraint(equalTo: expandedContainer.trailingAnchor),
            headerDivider.topAnchor.constraint(equalTo: headerView.bottomAnchor),
            headerDivider.heightAnchor.constraint(equalToConstant: 1),

            bodyContainer.leadingAnchor.constraint(equalTo: expandedContainer.leadingAnchor),
            bodyContainer.trailingAnchor.constraint(equalTo: expandedContainer.trailingAnchor),
            bodyContainer.topAnchor.constraint(equalTo: headerDivider.bottomAnchor),
            bodyContainer.bottomAnchor.constraint(equalTo: expandedContainer.bottomAnchor),
        ])

        NSLayoutConstraint.activate(verticalSplitConstraints)
        currentIsHorizontalSplit = false
    }

    func configure(
        descriptor: FileTransferDockDescriptor,
        outgoing: [TransferProgressRecord],
        incoming: [TransferProgressRecord],
        collapsed: Bool
    ) {
        if collapsed {
            expandedContainer.isHidden = true
            collapsedBar.isHidden = false
            let activeCount = outgoing.filter { $0.status == .inProgress }.count
                + incoming.filter { $0.status == .inProgress }.count
            collapsedBar.configure(descriptor: descriptor, activeCount: activeCount)
            return
        }

        expandedContainer.isHidden = false
        collapsedBar.isHidden = true

        let arrow: String
        let collapseSymbol: String
        switch descriptor.edge {
        case .left:
            arrow = "←"
            collapseSymbol = "chevron.left"
        case .right:
            arrow = "→"
            collapseSymbol = "chevron.right"
        case .top:
            arrow = "↑"
            collapseSymbol = "chevron.up"
        case .bottom:
            arrow = "↓"
            collapseSymbol = "chevron.down"
        }

        directionLabel.stringValue = "⇄ \(arrow)"
        peerNameLabel.stringValue = descriptor.peerName
        platformBadge.stringValue = descriptor.peerPlatform == .windows ? " Win " : " Mac "
        collapseButton.image = NSImage(systemSymbolName: collapseSymbol, accessibilityDescription: "折叠")

        let isHorizontal = (descriptor.edge == .top || descriptor.edge == .bottom)
        if currentIsHorizontalSplit != isHorizontal {
            currentIsHorizontalSplit = isHorizontal
            if isHorizontal {
                NSLayoutConstraint.deactivate(verticalSplitConstraints)
                NSLayoutConstraint.activate(horizontalSplitConstraints)
            } else {
                NSLayoutConstraint.deactivate(horizontalSplitConstraints)
                NSLayoutConstraint.activate(verticalSplitConstraints)
            }
        }

        sendSection.configure(peerName: descriptor.peerName, records: outgoing)
        receiveSection.configure(peerName: descriptor.peerName, records: incoming)
    }

    @objc private func handleCollapseClicked() {
        onToggleCollapseRequested?()
    }

    @objc private func handleCloseClicked() {
        onExitModeRequested?()
    }
}

// MARK: - 折叠细条（可点击展开，拖文件悬停其上自动展开）

@MainActor
private final class FileTransferDockCollapsedView: NSView {
    var onExpandRequested: (() -> Void)?
    var isInternalDragActiveProvider: (() -> Bool)?

    private let arrowLabel = NSTextField(labelWithString: "⇄")
    private let nameLabel = NSTextField(labelWithString: "")
    private let badgeLabel = NSTextField(labelWithString: "")
    private lazy var stackView: NSStackView = {
        let sv = NSStackView(views: [arrowLabel, nameLabel, badgeLabel])
        sv.spacing = 4
        sv.alignment = .centerX
        sv.distribution = .gravityAreas
        sv.translatesAutoresizingMaskIntoConstraints = false
        return sv
    }()

    override init(frame frameRect: NSRect) {
        super.init(frame: frameRect)
        var types: [NSPasteboard.PasteboardType] = [.fileURL]
        types.append(contentsOf: NSFilePromiseReceiver.readableDraggedTypes.map { NSPasteboard.PasteboardType($0) })
        registerForDraggedTypes(types)

        arrowLabel.font = .systemFont(ofSize: 12, weight: .bold)
        arrowLabel.textColor = .controlAccentColor
        arrowLabel.alignment = .center
        arrowLabel.setContentCompressionResistancePriority(.required, for: .horizontal)
        arrowLabel.setContentHuggingPriority(.required, for: .horizontal)

        nameLabel.font = .systemFont(ofSize: 11, weight: .semibold)
        nameLabel.textColor = .labelColor
        nameLabel.alignment = .center
        nameLabel.lineBreakMode = .byTruncatingTail
        nameLabel.maximumNumberOfLines = 4
        nameLabel.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)

        badgeLabel.font = .systemFont(ofSize: 10, weight: .bold)
        badgeLabel.textColor = .white
        badgeLabel.alignment = .center
        badgeLabel.wantsLayer = true
        badgeLabel.layer?.cornerRadius = 8
        badgeLabel.layer?.backgroundColor = NSColor.controlAccentColor.cgColor
        badgeLabel.isHidden = true
        badgeLabel.setContentCompressionResistancePriority(.required, for: .horizontal)
        badgeLabel.setContentHuggingPriority(.required, for: .horizontal)
        badgeLabel.translatesAutoresizingMaskIntoConstraints = false

        addSubview(stackView)

        NSLayoutConstraint.activate([
            stackView.leadingAnchor.constraint(greaterThanOrEqualTo: leadingAnchor, constant: 4),
            stackView.trailingAnchor.constraint(lessThanOrEqualTo: trailingAnchor, constant: -4),
            stackView.topAnchor.constraint(greaterThanOrEqualTo: topAnchor, constant: 4),
            stackView.bottomAnchor.constraint(lessThanOrEqualTo: bottomAnchor, constant: -4),
            stackView.centerXAnchor.constraint(equalTo: centerXAnchor),
            stackView.centerYAnchor.constraint(equalTo: centerYAnchor),

            badgeLabel.widthAnchor.constraint(greaterThanOrEqualToConstant: 18),
            badgeLabel.heightAnchor.constraint(equalToConstant: 16),
        ])
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    func configure(descriptor: FileTransferDockDescriptor, activeCount: Int) {
        let isHorizontal = (descriptor.edge == .top || descriptor.edge == .bottom)
        stackView.orientation = isHorizontal ? .horizontal : .vertical
        stackView.alignment = isHorizontal ? .centerY : .centerX
        nameLabel.maximumNumberOfLines = isHorizontal ? 1 : 4

        arrowLabel.stringValue = "⇄"
        nameLabel.stringValue = descriptor.peerName
        if activeCount > 0 {
            badgeLabel.stringValue = " \(activeCount) "
            badgeLabel.isHidden = false
        } else {
            badgeLabel.isHidden = true
        }
    }

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    override func mouseUp(with event: NSEvent) {
        onExpandRequested?()
    }

    override func draggingEntered(_ sender: NSDraggingInfo) -> NSDragOperation {
        if sender.draggingSource != nil || isInternalDragActiveProvider?() == true {
            return []
        }
        guard EdgeDropPanel.hasSupportedDragContent(in: sender.draggingPasteboard) else {
            return []
        }
        onExpandRequested?()
        return .copy
    }
}

// MARK: - 我方发送区（通透冷调蓝 · 开放式投递面，无嵌套外框与虚线框）

@MainActor
private final class FileTransferDockSendSectionView: NSView {
    var isInternalDragActiveProvider: (() -> Bool)?
    var onDropFiles: (([URL], URL?) -> Void)?
    var onPickFilesRequested: (() -> Void)?

    private let promiseQueue: OperationQueue = {
        let q = OperationQueue()
        q.name = "com.magickvm.dock.sendpromise"
        q.maxConcurrentOperationCount = 1
        return q
    }()

    private let backgroundCanvasView = NSView()
    private let bgGradientLayer = CAGradientLayer()
    private let hoverBorderLayer = CAShapeLayer()
    private let accentStrip = NSView()
    private let titleLabel = NSTextField(labelWithString: "↑ 我方发送")
    private let pickButton = NSButton()
    private let emptyStateView = NSView()
    private let iconHaloView = NSView()
    private let dropIconView = NSImageView()
    private let dropPromptLabel = NSTextField(labelWithString: "")
    private let compactDropHintView = NSView()
    private let compactPromptLabel = NSTextField(labelWithString: "")
    private let scrollView = NSScrollView()
    private let documentView = FlippedDockDocumentView()
    private var rowViews: [FileTransferDockProgressRowView] = []

    private var peerName: String = "对端设备"
    private var records: [TransferProgressRecord] = []
    private var isDropHovered: Bool = false
    private var hasConfigured: Bool = false
    private var lastLayoutWidth: CGFloat = 0

    override init(frame frameRect: NSRect) {
        super.init(frame: frameRect)
        setupUI()
        var types: [NSPasteboard.PasteboardType] = [.fileURL]
        types.append(contentsOf: NSFilePromiseReceiver.readableDraggedTypes.map { NSPasteboard.PasteboardType($0) })
        registerForDraggedTypes(types)
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    private func setupUI() {
        wantsLayer = true

        backgroundCanvasView.wantsLayer = true
        backgroundCanvasView.translatesAutoresizingMaskIntoConstraints = false
        addSubview(backgroundCanvasView)

        bgGradientLayer.startPoint = CGPoint(x: 0.5, y: 1.0)
        bgGradientLayer.endPoint = CGPoint(x: 0.5, y: 0.0)
        backgroundCanvasView.layer?.addSublayer(bgGradientLayer)

        hoverBorderLayer.fillColor = NSColor.clear.cgColor
        hoverBorderLayer.lineWidth = 2.0
        hoverBorderLayer.strokeColor = NSColor.systemBlue.withAlphaComponent(0.80).cgColor
        hoverBorderLayer.isHidden = true
        backgroundCanvasView.layer?.addSublayer(hoverBorderLayer)

        accentStrip.wantsLayer = true
        accentStrip.layer?.backgroundColor = NSColor.systemBlue.withAlphaComponent(0.80).cgColor
        accentStrip.translatesAutoresizingMaskIntoConstraints = false
        addSubview(accentStrip)

        titleLabel.font = .systemFont(ofSize: 11.5, weight: .semibold)
        titleLabel.textColor = .systemBlue
        titleLabel.translatesAutoresizingMaskIntoConstraints = false
        addSubview(titleLabel)

        pickButton.title = "+ 选择"
        pickButton.font = .systemFont(ofSize: 10.5, weight: .semibold)
        pickButton.bezelStyle = .rounded
        pickButton.isBordered = false
        pickButton.wantsLayer = true
        pickButton.layer?.cornerRadius = 10
        pickButton.layer?.backgroundColor = NSColor.systemBlue.withAlphaComponent(0.22).cgColor
        pickButton.contentTintColor = NSColor(calibratedRed: 0.45, green: 0.72, blue: 1.0, alpha: 1.0)
        pickButton.target = self
        pickButton.action = #selector(handlePickClicked)
        pickButton.translatesAutoresizingMaskIntoConstraints = false
        addSubview(pickButton)

        emptyStateView.translatesAutoresizingMaskIntoConstraints = false
        addSubview(emptyStateView)

        iconHaloView.wantsLayer = true
        iconHaloView.layer?.cornerRadius = 19
        iconHaloView.layer?.backgroundColor = NSColor.systemBlue.withAlphaComponent(0.18).cgColor
        iconHaloView.translatesAutoresizingMaskIntoConstraints = false
        emptyStateView.addSubview(iconHaloView)

        dropIconView.image = NSImage(systemSymbolName: "tray.and.arrow.up.fill", accessibilityDescription: nil)
        dropIconView.contentTintColor = NSColor(calibratedRed: 0.45, green: 0.74, blue: 1.0, alpha: 1.0)
        dropIconView.symbolConfiguration = NSImage.SymbolConfiguration(pointSize: 16, weight: .semibold)
        dropIconView.translatesAutoresizingMaskIntoConstraints = false
        iconHaloView.addSubview(dropIconView)

        dropPromptLabel.font = .systemFont(ofSize: 11.5, weight: .medium)
        dropPromptLabel.textColor = .secondaryLabelColor
        dropPromptLabel.alignment = .center
        dropPromptLabel.maximumNumberOfLines = 2
        dropPromptLabel.lineBreakMode = .byWordWrapping
        dropPromptLabel.translatesAutoresizingMaskIntoConstraints = false
        emptyStateView.addSubview(dropPromptLabel)

        compactDropHintView.wantsLayer = true
        compactDropHintView.layer?.cornerRadius = 6
        compactDropHintView.layer?.backgroundColor = NSColor.systemBlue.withAlphaComponent(0.12).cgColor
        compactDropHintView.isHidden = true
        compactDropHintView.translatesAutoresizingMaskIntoConstraints = false
        addSubview(compactDropHintView)

        compactPromptLabel.font = .systemFont(ofSize: 10.5, weight: .medium)
        compactPromptLabel.textColor = NSColor(calibratedRed: 0.52, green: 0.77, blue: 1.0, alpha: 0.92)
        compactPromptLabel.alignment = .center
        compactPromptLabel.lineBreakMode = .byTruncatingTail
        compactPromptLabel.maximumNumberOfLines = 1
        compactPromptLabel.translatesAutoresizingMaskIntoConstraints = false
        compactDropHintView.addSubview(compactPromptLabel)

        scrollView.drawsBackground = false
        scrollView.borderType = .noBorder
        scrollView.hasVerticalScroller = true
        scrollView.hasHorizontalScroller = false
        scrollView.autohidesScrollers = true
        scrollView.scrollerStyle = .overlay
        scrollView.documentView = documentView
        scrollView.translatesAutoresizingMaskIntoConstraints = false
        addSubview(scrollView)

        NSLayoutConstraint.activate([
            backgroundCanvasView.leadingAnchor.constraint(equalTo: leadingAnchor),
            backgroundCanvasView.trailingAnchor.constraint(equalTo: trailingAnchor),
            backgroundCanvasView.topAnchor.constraint(equalTo: topAnchor),
            backgroundCanvasView.bottomAnchor.constraint(equalTo: bottomAnchor),

            accentStrip.leadingAnchor.constraint(equalTo: leadingAnchor),
            accentStrip.topAnchor.constraint(equalTo: topAnchor),
            accentStrip.bottomAnchor.constraint(equalTo: bottomAnchor),
            accentStrip.widthAnchor.constraint(equalToConstant: 2.5),

            titleLabel.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 14),
            titleLabel.topAnchor.constraint(equalTo: topAnchor, constant: 10),

            pickButton.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -12),
            pickButton.centerYAnchor.constraint(equalTo: titleLabel.centerYAnchor),
            pickButton.widthAnchor.constraint(equalToConstant: 52),
            pickButton.heightAnchor.constraint(equalToConstant: 21),

            emptyStateView.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 16),
            emptyStateView.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -16),
            emptyStateView.topAnchor.constraint(equalTo: titleLabel.bottomAnchor, constant: 8),
            emptyStateView.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -10),

            iconHaloView.centerXAnchor.constraint(equalTo: emptyStateView.centerXAnchor),
            iconHaloView.centerYAnchor.constraint(equalTo: emptyStateView.centerYAnchor, constant: -18),
            iconHaloView.widthAnchor.constraint(equalToConstant: 38),
            iconHaloView.heightAnchor.constraint(equalToConstant: 38),

            dropIconView.centerXAnchor.constraint(equalTo: iconHaloView.centerXAnchor),
            dropIconView.centerYAnchor.constraint(equalTo: iconHaloView.centerYAnchor),

            dropPromptLabel.leadingAnchor.constraint(equalTo: emptyStateView.leadingAnchor),
            dropPromptLabel.trailingAnchor.constraint(equalTo: emptyStateView.trailingAnchor),
            dropPromptLabel.topAnchor.constraint(equalTo: iconHaloView.bottomAnchor, constant: 8),

            compactDropHintView.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 12),
            compactDropHintView.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -12),
            compactDropHintView.topAnchor.constraint(equalTo: titleLabel.bottomAnchor, constant: 8),
            compactDropHintView.heightAnchor.constraint(equalToConstant: 22),

            compactPromptLabel.leadingAnchor.constraint(equalTo: compactDropHintView.leadingAnchor, constant: 8),
            compactPromptLabel.trailingAnchor.constraint(equalTo: compactDropHintView.trailingAnchor, constant: -8),
            compactPromptLabel.centerYAnchor.constraint(equalTo: compactDropHintView.centerYAnchor),

            scrollView.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 10),
            scrollView.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -10),
            scrollView.topAnchor.constraint(equalTo: compactDropHintView.bottomAnchor, constant: 6),
            scrollView.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -8),
        ])
    }

    override func layout() {
        super.layout()
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        bgGradientLayer.frame = backgroundCanvasView.bounds
        let insetRect = backgroundCanvasView.bounds.insetBy(dx: 1, dy: 1)
        hoverBorderLayer.path = CGPath(roundedRect: insetRect, cornerWidth: 4, cornerHeight: 4, transform: nil)
        CATransaction.commit()

        let w = scrollView.bounds.width
        if w > 20, abs(w - lastLayoutWidth) > 1.0 {
            rebuildRowsIfNeeded(width: w)
        }
    }

    func configure(peerName: String, records: [TransferProgressRecord]) {
        if hasConfigured && peerName == self.peerName && records == self.records {
            return
        }
        hasConfigured = true
        self.peerName = peerName
        self.records = records

        let empty = records.isEmpty
        emptyStateView.isHidden = !empty
        compactDropHintView.isHidden = empty
        scrollView.isHidden = empty

        updateDropAppearance()
        rebuildRowsIfNeeded(width: max(180, scrollView.bounds.width))
    }

    private func updateDropAppearance() {
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        if isDropHovered {
            bgGradientLayer.colors = [
                NSColor.systemBlue.withAlphaComponent(0.34).cgColor,
                NSColor.systemBlue.withAlphaComponent(0.14).cgColor,
            ]
            hoverBorderLayer.isHidden = false
            iconHaloView.layer?.backgroundColor = NSColor.systemBlue.withAlphaComponent(0.32).cgColor
            dropPromptLabel.textColor = .white
            dropPromptLabel.stringValue = "松开立即发送至 \(peerName)"
            compactDropHintView.layer?.backgroundColor = NSColor.systemBlue.withAlphaComponent(0.28).cgColor
            compactPromptLabel.textColor = .white
            compactPromptLabel.stringValue = "松开立即发送至 \(peerName)"
        } else {
            bgGradientLayer.colors = [
                NSColor.systemBlue.withAlphaComponent(0.18).cgColor,
                NSColor.systemBlue.withAlphaComponent(0.03).cgColor,
            ]
            hoverBorderLayer.isHidden = true
            iconHaloView.layer?.backgroundColor = NSColor.systemBlue.withAlphaComponent(0.18).cgColor
            dropPromptLabel.textColor = .secondaryLabelColor
            dropPromptLabel.stringValue = "拖入文件或文件夹\n松手立即发送"
            compactDropHintView.layer?.backgroundColor = NSColor.systemBlue.withAlphaComponent(0.12).cgColor
            compactPromptLabel.textColor = NSColor(calibratedRed: 0.52, green: 0.77, blue: 1.0, alpha: 0.92)
            compactPromptLabel.stringValue = "＋ 拖入文件至此区任意位置立即发送"
        }
        CATransaction.commit()
    }

    private func rebuildRowsIfNeeded(width: CGFloat) {
        guard !records.isEmpty, width > 20 else {
            for v in rowViews { v.removeFromSuperview() }
            rowViews.removeAll()
            documentView.frame = .zero
            lastLayoutWidth = 0
            return
        }
        if rowViews.count == records.count && abs(width - lastLayoutWidth) <= 1.0 {
            for (row, rec) in zip(rowViews, records) {
                row.configure(record: rec, isSending: true)
            }
            return
        }
        lastLayoutWidth = width
        for v in rowViews { v.removeFromSuperview() }
        rowViews.removeAll()

        let rowH: CGFloat = 40
        let totalH = CGFloat(records.count) * rowH
        documentView.frame = NSRect(x: 0, y: 0, width: width, height: totalH)
        for (idx, rec) in records.enumerated() {
            let row = FileTransferDockProgressRowView(frame: NSRect(x: 0, y: CGFloat(idx) * rowH, width: width, height: rowH))
            row.configure(record: rec, isSending: true)
            documentView.addSubview(row)
            rowViews.append(row)
        }
    }

    @objc private func handlePickClicked() {
        onPickFilesRequested?()
    }

    override func draggingEntered(_ sender: NSDraggingInfo) -> NSDragOperation {
        if sender.draggingSource != nil || isInternalDragActiveProvider?() == true {
            isDropHovered = false
            updateDropAppearance()
            return []
        }
        guard EdgeDropPanel.hasSupportedDragContent(in: sender.draggingPasteboard) else {
            isDropHovered = false
            updateDropAppearance()
            return []
        }
        isDropHovered = true
        updateDropAppearance()
        return .copy
    }

    override func draggingUpdated(_ sender: NSDraggingInfo) -> NSDragOperation {
        if sender.draggingSource != nil || isInternalDragActiveProvider?() == true {
            return []
        }
        return EdgeDropPanel.hasSupportedDragContent(in: sender.draggingPasteboard) ? .copy : []
    }

    override func draggingExited(_ sender: NSDraggingInfo?) {
        isDropHovered = false
        updateDropAppearance()
    }

    override func performDragOperation(_ sender: NSDraggingInfo) -> Bool {
        if sender.draggingSource != nil || isInternalDragActiveProvider?() == true {
            return false
        }
        isDropHovered = false
        updateDropAppearance()
        return EdgeDropPanel.receiveDraggedFiles(from: sender.draggingPasteboard, promiseQueue: promiseQueue) { [weak self] urls, cleanupDir in
            self?.onDropFiles?(urls, cleanupDir)
        }
    }
}

// MARK: - 对方发来区（沉静深墨绿收件托盘，实时接收进度 + 完成后直接拖出）

@MainActor
private final class FileTransferDockReceiveSectionView: NSView {
    var isInternalDragActiveProvider: (() -> Bool)?
    var onOpenDropDirectoryRequested: (() -> Void)?
    var onClearCompletedRequested: (() -> Void)?
    var onOutgoingDragStarted: (() -> Void)?
    var onOutgoingDragEnded: (() -> Void)?

    private let backgroundCanvasView = NSView()
    private let bgGradientLayer = CAGradientLayer()
    private let accentStrip = NSView()
    private let titleLabel = NSTextField(labelWithString: "↓ 对方发来")
    private let openDirButton = NSButton()
    private let clearButton = NSButton()
    private let emptyStateView = NSView()
    private let iconHaloView = NSView()
    private let emptyIconView = NSImageView()
    private let emptyPromptLabel = NSTextField(labelWithString: "")
    private let scrollView = NSScrollView()
    private let documentView = FlippedDockDocumentView()
    private var rowViews: [NSView] = []

    private var records: [TransferProgressRecord] = []
    private var hasConfigured: Bool = false
    private var lastLayoutWidth: CGFloat = 0
    private var pendingRebuildAfterDrag: Bool = false

    override init(frame frameRect: NSRect) {
        super.init(frame: frameRect)
        setupUI()
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    private func setupUI() {
        wantsLayer = true

        backgroundCanvasView.wantsLayer = true
        backgroundCanvasView.layer?.backgroundColor = NSColor(calibratedRed: 0.03, green: 0.06, blue: 0.05, alpha: 0.34).cgColor
        backgroundCanvasView.translatesAutoresizingMaskIntoConstraints = false
        addSubview(backgroundCanvasView)

        bgGradientLayer.startPoint = CGPoint(x: 0.5, y: 1.0)
        bgGradientLayer.endPoint = CGPoint(x: 0.5, y: 0.0)
        bgGradientLayer.colors = [
            NSColor.systemGreen.withAlphaComponent(0.12).cgColor,
            NSColor.systemGreen.withAlphaComponent(0.02).cgColor,
        ]
        backgroundCanvasView.layer?.addSublayer(bgGradientLayer)

        accentStrip.wantsLayer = true
        accentStrip.layer?.backgroundColor = NSColor.systemGreen.withAlphaComponent(0.75).cgColor
        accentStrip.translatesAutoresizingMaskIntoConstraints = false
        addSubview(accentStrip)

        titleLabel.font = .systemFont(ofSize: 11.5, weight: .semibold)
        titleLabel.textColor = .systemGreen
        titleLabel.translatesAutoresizingMaskIntoConstraints = false
        addSubview(titleLabel)

        configureHeaderIconButton(openDirButton, symbolName: "folder", tooltip: "打开接收目录", target: self, action: #selector(handleOpenDirClicked))

        clearButton.title = "清空"
        clearButton.font = .systemFont(ofSize: 10.5, weight: .medium)
        clearButton.bezelStyle = .rounded
        clearButton.isBordered = false
        clearButton.wantsLayer = true
        clearButton.layer?.cornerRadius = 10
        clearButton.layer?.backgroundColor = NSColor.white.withAlphaComponent(0.08).cgColor
        clearButton.contentTintColor = .secondaryLabelColor
        clearButton.target = self
        clearButton.action = #selector(handleClearClicked)
        clearButton.translatesAutoresizingMaskIntoConstraints = false

        addSubview(openDirButton)
        addSubview(clearButton)

        emptyStateView.translatesAutoresizingMaskIntoConstraints = false
        addSubview(emptyStateView)

        iconHaloView.wantsLayer = true
        iconHaloView.layer?.cornerRadius = 19
        iconHaloView.layer?.backgroundColor = NSColor.systemGreen.withAlphaComponent(0.14).cgColor
        iconHaloView.translatesAutoresizingMaskIntoConstraints = false
        emptyStateView.addSubview(iconHaloView)

        emptyIconView.image = NSImage(systemSymbolName: "tray.and.arrow.down.fill", accessibilityDescription: nil)
        emptyIconView.contentTintColor = NSColor(calibratedRed: 0.34, green: 0.85, blue: 0.62, alpha: 1.0)
        emptyIconView.symbolConfiguration = NSImage.SymbolConfiguration(pointSize: 16, weight: .semibold)
        emptyIconView.translatesAutoresizingMaskIntoConstraints = false
        iconHaloView.addSubview(emptyIconView)

        emptyPromptLabel.font = .systemFont(ofSize: 11.5, weight: .medium)
        emptyPromptLabel.textColor = .secondaryLabelColor
        emptyPromptLabel.alignment = .center
        emptyPromptLabel.maximumNumberOfLines = 2
        emptyPromptLabel.lineBreakMode = .byWordWrapping
        emptyPromptLabel.stringValue = "等待对方发送文件\n收到后可直接拖出使用"
        emptyPromptLabel.translatesAutoresizingMaskIntoConstraints = false
        emptyStateView.addSubview(emptyPromptLabel)

        scrollView.drawsBackground = false
        scrollView.borderType = .noBorder
        scrollView.hasVerticalScroller = true
        scrollView.hasHorizontalScroller = false
        scrollView.autohidesScrollers = true
        scrollView.scrollerStyle = .overlay
        scrollView.documentView = documentView
        scrollView.translatesAutoresizingMaskIntoConstraints = false
        addSubview(scrollView)

        NSLayoutConstraint.activate([
            backgroundCanvasView.leadingAnchor.constraint(equalTo: leadingAnchor),
            backgroundCanvasView.trailingAnchor.constraint(equalTo: trailingAnchor),
            backgroundCanvasView.topAnchor.constraint(equalTo: topAnchor),
            backgroundCanvasView.bottomAnchor.constraint(equalTo: bottomAnchor),

            accentStrip.leadingAnchor.constraint(equalTo: leadingAnchor),
            accentStrip.topAnchor.constraint(equalTo: topAnchor),
            accentStrip.bottomAnchor.constraint(equalTo: bottomAnchor),
            accentStrip.widthAnchor.constraint(equalToConstant: 2.5),

            titleLabel.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 14),
            titleLabel.topAnchor.constraint(equalTo: topAnchor, constant: 10),

            clearButton.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -12),
            clearButton.centerYAnchor.constraint(equalTo: titleLabel.centerYAnchor),
            clearButton.widthAnchor.constraint(equalToConstant: 38),
            clearButton.heightAnchor.constraint(equalToConstant: 20),

            openDirButton.trailingAnchor.constraint(equalTo: clearButton.leadingAnchor, constant: -6),
            openDirButton.centerYAnchor.constraint(equalTo: titleLabel.centerYAnchor),
            openDirButton.widthAnchor.constraint(equalToConstant: 20),
            openDirButton.heightAnchor.constraint(equalToConstant: 20),

            emptyStateView.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 16),
            emptyStateView.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -16),
            emptyStateView.topAnchor.constraint(equalTo: titleLabel.bottomAnchor, constant: 8),
            emptyStateView.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -10),

            iconHaloView.centerXAnchor.constraint(equalTo: emptyStateView.centerXAnchor),
            iconHaloView.centerYAnchor.constraint(equalTo: emptyStateView.centerYAnchor, constant: -18),
            iconHaloView.widthAnchor.constraint(equalToConstant: 38),
            iconHaloView.heightAnchor.constraint(equalToConstant: 38),

            emptyIconView.centerXAnchor.constraint(equalTo: iconHaloView.centerXAnchor),
            emptyIconView.centerYAnchor.constraint(equalTo: iconHaloView.centerYAnchor),

            emptyPromptLabel.leadingAnchor.constraint(equalTo: emptyStateView.leadingAnchor),
            emptyPromptLabel.trailingAnchor.constraint(equalTo: emptyStateView.trailingAnchor),
            emptyPromptLabel.topAnchor.constraint(equalTo: iconHaloView.bottomAnchor, constant: 8),

            scrollView.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 10),
            scrollView.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -10),
            scrollView.topAnchor.constraint(equalTo: titleLabel.bottomAnchor, constant: 8),
            scrollView.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -8),
        ])
    }

    override func layout() {
        super.layout()
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        bgGradientLayer.frame = backgroundCanvasView.bounds
        CATransaction.commit()

        let w = scrollView.bounds.width
        if w > 20, abs(w - lastLayoutWidth) > 1.0, !(isInternalDragActiveProvider?() ?? false) {
            rebuildRows(width: w)
        }
    }

    func configure(peerName: String, records: [TransferProgressRecord]) {
        if hasConfigured && records == self.records {
            return
        }
        hasConfigured = true
        self.records = records

        if isInternalDragActiveProvider?() == true {
            pendingRebuildAfterDrag = true
            return
        }
        pendingRebuildAfterDrag = false
        emptyStateView.isHidden = !records.isEmpty
        scrollView.isHidden = records.isEmpty
        rebuildRows(width: max(180, scrollView.bounds.width))
    }

    private func rebuildRows(width: CGFloat) {
        for v in rowViews { v.removeFromSuperview() }
        rowViews.removeAll()
        guard !records.isEmpty, width > 20 else {
            documentView.frame = .zero
            lastLayoutWidth = 0
            return
        }
        lastLayoutWidth = width

        let handleDragEnded: () -> Void = { [weak self] in
            guard let self else { return }
            self.onOutgoingDragEnded?()
            if self.pendingRebuildAfterDrag {
                self.pendingRebuildAfterDrag = false
                self.emptyStateView.isHidden = !self.records.isEmpty
                self.scrollView.isHidden = self.records.isEmpty
                self.rebuildRows(width: max(180, self.scrollView.bounds.width))
            }
        }

        var y: CGFloat = 0
        for rec in records {
            switch rec.status {
            case .completed where !rec.savedURLs.isEmpty:
                if rec.savedURLs.count == 1, let fileURL = rec.savedURLs.first {
                    let row = FileTransferDockDraggableRowView(frame: NSRect(x: 0, y: y, width: width, height: 36))
                    row.configureSingleFile(url: fileURL)
                    row.onDragStarted = { [weak self] in self?.onOutgoingDragStarted?() }
                    row.onDragEnded = handleDragEnded
                    documentView.addSubview(row)
                    rowViews.append(row)
                    y += 38
                } else {
                    let batchRow = FileTransferDockDraggableRowView(frame: NSRect(x: 0, y: y, width: width, height: 28))
                    batchRow.configureBatchHeader(urls: rec.savedURLs)
                    batchRow.onDragStarted = { [weak self] in self?.onOutgoingDragStarted?() }
                    batchRow.onDragEnded = handleDragEnded
                    documentView.addSubview(batchRow)
                    rowViews.append(batchRow)
                    y += 30
                    for fileURL in rec.savedURLs {
                        let subRow = FileTransferDockDraggableRowView(frame: NSRect(x: 0, y: y, width: width, height: 34))
                        subRow.configureSingleFile(url: fileURL, indented: true)
                        subRow.onDragStarted = { [weak self] in self?.onOutgoingDragStarted?() }
                        subRow.onDragEnded = handleDragEnded
                        documentView.addSubview(subRow)
                        rowViews.append(subRow)
                        y += 36
                    }
                }
            default:
                let row = FileTransferDockProgressRowView(frame: NSRect(x: 0, y: y, width: width, height: 40))
                row.configure(record: rec, isSending: false)
                documentView.addSubview(row)
                rowViews.append(row)
                y += 42
            }
        }
        documentView.frame = NSRect(x: 0, y: 0, width: width, height: y)
    }

    @objc private func handleOpenDirClicked() {
        onOpenDropDirectoryRequested?()
    }

    @objc private func handleClearClicked() {
        onClearCompletedRequested?()
    }
}

// MARK: - 发送进度行 & 接收进行中/失败行

@MainActor
private final class FileTransferDockProgressRowView: NSView {
    private let iconView = NSImageView()
    private let titleLabel = NSTextField(labelWithString: "")
    private let metaLabel = NSTextField(labelWithString: "")
    private let trackView = NSView()
    private let fillView = NSView()

    private var fraction: Double = 0

    override init(frame frameRect: NSRect) {
        super.init(frame: frameRect)
        wantsLayer = true
        layer?.cornerRadius = 7
        layer?.backgroundColor = NSColor.labelColor.withAlphaComponent(0.05).cgColor

        iconView.symbolConfiguration = NSImage.SymbolConfiguration(pointSize: 13, weight: .semibold)
        iconView.translatesAutoresizingMaskIntoConstraints = false
        addSubview(iconView)

        titleLabel.font = .systemFont(ofSize: 11.5, weight: .medium)
        titleLabel.textColor = .labelColor
        titleLabel.lineBreakMode = .byTruncatingMiddle
        titleLabel.maximumNumberOfLines = 1
        titleLabel.translatesAutoresizingMaskIntoConstraints = false
        addSubview(titleLabel)

        metaLabel.font = .systemFont(ofSize: 10, weight: .regular)
        metaLabel.textColor = .secondaryLabelColor
        metaLabel.lineBreakMode = .byTruncatingTail
        metaLabel.maximumNumberOfLines = 1
        metaLabel.translatesAutoresizingMaskIntoConstraints = false
        addSubview(metaLabel)

        trackView.wantsLayer = true
        trackView.layer?.cornerRadius = 1.5
        trackView.layer?.backgroundColor = NSColor.labelColor.withAlphaComponent(0.12).cgColor
        trackView.translatesAutoresizingMaskIntoConstraints = false
        addSubview(trackView)

        fillView.wantsLayer = true
        fillView.layer?.cornerRadius = 1.5
        trackView.addSubview(fillView)

        NSLayoutConstraint.activate([
            iconView.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 7),
            iconView.centerYAnchor.constraint(equalTo: centerYAnchor, constant: -2),
            iconView.widthAnchor.constraint(equalToConstant: 18),
            iconView.heightAnchor.constraint(equalToConstant: 18),

            titleLabel.leadingAnchor.constraint(equalTo: iconView.trailingAnchor, constant: 6),
            titleLabel.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -7),
            titleLabel.topAnchor.constraint(equalTo: topAnchor, constant: 5),

            metaLabel.leadingAnchor.constraint(equalTo: titleLabel.leadingAnchor),
            metaLabel.trailingAnchor.constraint(equalTo: titleLabel.trailingAnchor),
            metaLabel.topAnchor.constraint(equalTo: titleLabel.bottomAnchor, constant: 1.5),

            trackView.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 7),
            trackView.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -7),
            trackView.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -4),
            trackView.heightAnchor.constraint(equalToConstant: 3),
        ])
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    override func layout() {
        super.layout()
        let w = trackView.bounds.width
        fillView.frame = NSRect(x: 0, y: 0, width: max(0, w * min(1, max(0, fraction))), height: 3)
    }

    func configure(record: TransferProgressRecord, isSending: Bool) {
        titleLabel.stringValue = record.title
        fraction = record.fractionCompleted
        let tint: NSColor = isSending ? .systemBlue : .systemGreen

        let doneStr = ByteCountFormatter.string(fromByteCount: Int64(clamping: record.completedBytes), countStyle: .file)
        let totalStr = ByteCountFormatter.string(fromByteCount: Int64(clamping: record.totalBytes), countStyle: .file)
        let pct = Int((record.fractionCompleted * 100).rounded())

        switch record.status {
        case .inProgress:
            iconView.image = NSImage(systemSymbolName: isSending ? "arrow.up.circle.fill" : "arrow.down.circle.fill", accessibilityDescription: nil)
            iconView.contentTintColor = tint
            metaLabel.textColor = .secondaryLabelColor
            metaLabel.stringValue = "\(pct)% · \(doneStr) / \(totalStr)"
            trackView.isHidden = false
            fillView.layer?.backgroundColor = tint.cgColor
        case .completed:
            iconView.image = NSImage(systemSymbolName: "checkmark.circle.fill", accessibilityDescription: nil)
            iconView.contentTintColor = .systemGreen
            metaLabel.textColor = .systemGreen
            metaLabel.stringValue = isSending ? "✓ 已发送 · \(totalStr)" : "✓ 已接收 · \(totalStr)"
            trackView.isHidden = true
        case .failed(let reason):
            iconView.image = NSImage(systemSymbolName: "exclamationmark.triangle.fill", accessibilityDescription: nil)
            iconView.contentTintColor = .systemRed
            metaLabel.textColor = .systemRed
            metaLabel.stringValue = "失败：\(reason)"
            trackView.isHidden = true
        }
        needsLayout = true
    }
}

// MARK: - 接收区可拖出使用条目（NSDraggingSource）

@MainActor
private final class FileTransferDockDraggableRowView: NSView, NSDraggingSource {
    var onDragStarted: (() -> Void)?
    var onDragEnded: (() -> Void)?

    private let hoverBg = NSView()
    private let iconView = NSImageView()
    private let titleLabel = NSTextField(labelWithString: "")
    private let metaLabel = NSTextField(labelWithString: "")
    private let revealButton = NSButton()
    private var hoverArea: NSTrackingArea?

    private var dragURLs: [URL] = []
    private var pendingMouseDownEvent: NSEvent?
    private var dragStartInWindow: NSPoint = .zero
    private var didBeginDragForCurrentDown: Bool = false

    override init(frame frameRect: NSRect) {
        super.init(frame: frameRect)
        hoverBg.wantsLayer = true
        hoverBg.layer?.cornerRadius = 7
        hoverBg.layer?.backgroundColor = NSColor.labelColor.withAlphaComponent(0.08).cgColor
        hoverBg.isHidden = true
        hoverBg.translatesAutoresizingMaskIntoConstraints = false
        addSubview(hoverBg)

        iconView.imageScaling = .scaleProportionallyUpOrDown
        iconView.translatesAutoresizingMaskIntoConstraints = false
        addSubview(iconView)

        titleLabel.font = .systemFont(ofSize: 11.5, weight: .medium)
        titleLabel.textColor = .labelColor
        titleLabel.lineBreakMode = .byTruncatingMiddle
        titleLabel.maximumNumberOfLines = 1
        titleLabel.translatesAutoresizingMaskIntoConstraints = false
        addSubview(titleLabel)

        metaLabel.font = .systemFont(ofSize: 10, weight: .regular)
        metaLabel.textColor = .secondaryLabelColor
        metaLabel.setContentHuggingPriority(.required, for: .horizontal)
        metaLabel.setContentCompressionResistancePriority(.required, for: .horizontal)
        metaLabel.translatesAutoresizingMaskIntoConstraints = false
        addSubview(metaLabel)

        configureHeaderIconButton(revealButton, symbolName: "folder", tooltip: "在访达中显示", target: self, action: #selector(handleRevealClicked))
        revealButton.alphaValue = 0.65
        addSubview(revealButton)

        NSLayoutConstraint.activate([
            hoverBg.leadingAnchor.constraint(equalTo: leadingAnchor),
            hoverBg.trailingAnchor.constraint(equalTo: trailingAnchor),
            hoverBg.topAnchor.constraint(equalTo: topAnchor, constant: 1),
            hoverBg.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -1),

            revealButton.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -6),
            revealButton.centerYAnchor.constraint(equalTo: centerYAnchor),
            revealButton.widthAnchor.constraint(equalToConstant: 18),
            revealButton.heightAnchor.constraint(equalToConstant: 18),

            metaLabel.trailingAnchor.constraint(equalTo: revealButton.leadingAnchor, constant: -4),
            metaLabel.centerYAnchor.constraint(equalTo: centerYAnchor),

            titleLabel.trailingAnchor.constraint(lessThanOrEqualTo: metaLabel.leadingAnchor, constant: -6),
            titleLabel.centerYAnchor.constraint(equalTo: centerYAnchor),
        ])
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    func configureSingleFile(url: URL, indented: Bool = false) {
        dragURLs = [url]
        let icon = NSWorkspace.shared.icon(forFile: url.path)
        icon.size = NSSize(width: 20, height: 20)
        iconView.image = icon
        titleLabel.stringValue = url.lastPathComponent

        let vals = try? url.resourceValues(forKeys: [.isDirectoryKey, .fileSizeKey])
        if vals?.isDirectory == true {
            metaLabel.stringValue = "文件夹"
        } else {
            let sz = Int64(max(0, vals?.fileSize ?? 0))
            metaLabel.stringValue = ByteCountFormatter.string(fromByteCount: sz, countStyle: .file)
        }

        let leftPad: CGFloat = indented ? 14 : 6
        NSLayoutConstraint.activate([
            iconView.leadingAnchor.constraint(equalTo: leadingAnchor, constant: leftPad),
            iconView.centerYAnchor.constraint(equalTo: centerYAnchor),
            iconView.widthAnchor.constraint(equalToConstant: 20),
            iconView.heightAnchor.constraint(equalToConstant: 20),
            titleLabel.leadingAnchor.constraint(equalTo: iconView.trailingAnchor, constant: 6),
        ])
    }

    func configureBatchHeader(urls: [URL]) {
        dragURLs = urls
        iconView.image = NSImage(systemSymbolName: "square.stack.3d.up.fill", accessibilityDescription: nil)
        iconView.contentTintColor = .systemGreen
        titleLabel.stringValue = "收到 \(urls.count) 项（拖此全选）"
        titleLabel.font = .systemFont(ofSize: 11, weight: .semibold)
        metaLabel.stringValue = "拖出"

        NSLayoutConstraint.activate([
            iconView.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 6),
            iconView.centerYAnchor.constraint(equalTo: centerYAnchor),
            iconView.widthAnchor.constraint(equalToConstant: 18),
            iconView.heightAnchor.constraint(equalToConstant: 18),
            titleLabel.leadingAnchor.constraint(equalTo: iconView.trailingAnchor, constant: 6),
        ])
    }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let existing = hoverArea {
            removeTrackingArea(existing)
        }
        let area = NSTrackingArea(
            rect: bounds,
            options: [.mouseEnteredAndExited, .activeAlways, .inVisibleRect],
            owner: self,
            userInfo: nil
        )
        addTrackingArea(area)
        hoverArea = area
    }

    override func mouseEntered(with event: NSEvent) {
        hoverBg.isHidden = false
        revealButton.alphaValue = 1.0
    }

    override func mouseExited(with event: NSEvent) {
        hoverBg.isHidden = true
        revealButton.alphaValue = 0.65
    }

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
    override func shouldDelayWindowOrdering(for event: NSEvent) -> Bool { true }

    override func mouseDown(with event: NSEvent) {
        guard !dragURLs.isEmpty else {
            super.mouseDown(with: event)
            return
        }
        pendingMouseDownEvent = event
        dragStartInWindow = event.locationInWindow
        didBeginDragForCurrentDown = false
    }

    override func mouseDragged(with event: NSEvent) {
        guard !dragURLs.isEmpty, !didBeginDragForCurrentDown else { return }
        let dist = hypot(event.locationInWindow.x - dragStartInWindow.x, event.locationInWindow.y - dragStartInWindow.y)
        guard dist >= 3.0 else { return }

        didBeginDragForCurrentDown = true
        let downEvent = pendingMouseDownEvent ?? event
        pendingMouseDownEvent = nil

        onDragStarted?()
        var items: [NSDraggingItem] = []
        items.reserveCapacity(dragURLs.count)
        let center = NSPoint(x: iconView.frame.midX, y: iconView.frame.midY)
        for (index, url) in dragURLs.enumerated() {
            let item = NSDraggingItem(pasteboardWriter: url as NSURL)
            let icon = NSWorkspace.shared.icon(forFile: url.path)
            icon.size = NSSize(width: 36, height: 36)
            let offset = CGFloat(min(index, 4)) * 3.0
            item.setDraggingFrame(
                NSRect(x: center.x - 18 + offset, y: center.y - 18 - offset, width: 36, height: 36),
                contents: icon
            )
            items.append(item)
        }
        let session = beginDraggingSession(with: items, event: downEvent, source: self)
        session.animatesToStartingPositionsOnCancelOrFail = true
    }

    override func mouseUp(with event: NSEvent) {
        pendingMouseDownEvent = nil
        didBeginDragForCurrentDown = false
    }

    @objc private func handleRevealClicked() {
        guard !dragURLs.isEmpty else { return }
        NSWorkspace.shared.activateFileViewerSelecting(dragURLs)
    }

    func draggingSession(_ session: NSDraggingSession, sourceOperationMaskFor context: NSDraggingContext) -> NSDragOperation {
        .copy
    }

    func draggingSession(_ session: NSDraggingSession, endedAt screenPoint: NSPoint, operation: NSDragOperation) {
        onDragEnded?()
    }
}

private final class FlippedDockDocumentView: NSView {
    override var isFlipped: Bool { true }
}

@MainActor
private func configureHeaderIconButton(
    _ btn: NSButton,
    symbolName: String,
    tooltip: String,
    target: AnyObject,
    action: Selector
) {
    btn.isBordered = false
    btn.bezelStyle = .regularSquare
    btn.image = NSImage(systemSymbolName: symbolName, accessibilityDescription: tooltip)
    btn.imagePosition = .imageOnly
    btn.contentTintColor = .secondaryLabelColor
    btn.symbolConfiguration = NSImage.SymbolConfiguration(pointSize: 11, weight: .semibold)
    btn.toolTip = tooltip
    btn.target = target
    btn.action = action
    btn.translatesAutoresizingMaskIntoConstraints = false
}
