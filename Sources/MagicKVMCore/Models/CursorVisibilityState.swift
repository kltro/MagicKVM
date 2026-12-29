import Foundation

/// 纯逻辑硬件光标隐藏计数与可见性恢复状态机：
/// 1. 严格维持局部最多 1 层隐藏（`hideDepth` 在 0 <-> 1 间切换），绝不反复累加 WindowServer 隐藏栈；
/// 2. 恢复显示时先清零已知隐藏计数，再借助真实可见性查询在受控上限内自动补齐 WindowServer 计数失步。
public struct CursorVisibilityState: Sendable {
    public struct ShowResult: Equatable, Sendable {
        public let showCalls: Int
        public let recoveryCalls: Int
        public let finalVisible: Bool?
        public let hadAPIError: Bool

        public init(showCalls: Int, recoveryCalls: Int, finalVisible: Bool?, hadAPIError: Bool) {
            self.showCalls = showCalls
            self.recoveryCalls = recoveryCalls
            self.finalVisible = finalVisible
            self.hadAPIError = hadAPIError
        }
    }

    public private(set) var hideDepth: Int = 0
    public let maxRecoveryShowCalls: Int

    public init(maxRecoveryShowCalls: Int = 8) {
        self.maxRecoveryShowCalls = max(1, maxRecoveryShowCalls)
    }

    @discardableResult
    public mutating func hide(performHide: () -> Bool) -> Bool {
        guard hideDepth == 0 else {
            return true
        }
        guard performHide() else {
            return false
        }
        hideDepth = 1
        return true
    }

    @discardableResult
    public mutating func show(performShow: () -> Bool, queryVisible: () -> Bool?) -> ShowResult {
        var showCalls = 0
        var recoveryCalls = 0
        var hadAPIError = false

        while hideDepth > 0 {
            guard performShow() else {
                hadAPIError = true
                break
            }
            showCalls += 1
            hideDepth -= 1
        }

        var visible = queryVisible()
        if visible == false && !hadAPIError {
            for _ in 0..<maxRecoveryShowCalls {
                guard performShow() else {
                    hadAPIError = true
                    break
                }
                recoveryCalls += 1
                visible = queryVisible()
                if visible != false {
                    break
                }
            }
        }

        return ShowResult(
            showCalls: showCalls,
            recoveryCalls: recoveryCalls,
            finalVisible: visible,
            hadAPIError: hadAPIError
        )
    }
}
