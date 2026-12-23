import CoreGraphics
import Foundation

/// 跨系统修饰键与键码映射工具
public enum CrossPlatformKeyMap {
    public static let macLeftCommand: UInt16 = 55
    public static let macRightCommand: UInt16 = 54
    public static let macLeftControl: UInt16 = 59
    public static let macRightControl: UInt16 = 62

    /// 仅保留跨机注入所需的标准修饰键位（剥离 maskNonCoalesced 及主控端私有设备位，防止从机应用拒收组合键）
    public static func sanitizeFlagsForMacInjection(_ raw: UInt64) -> UInt64 {
        let allowed: CGEventFlags = [
            .maskAlphaShift,
            .maskShift,
            .maskControl,
            .maskAlternate,
            .maskCommand,
            .maskHelp,
            .maskSecondaryFn,
            .maskNumericPad
        ]
        return raw & allowed.rawValue
    }

    /// 根据对端平台与智能映射开关，将远端传来的按键与修饰键标志映射为本地 Mac 所需键值
    /// - 当对端是 Windows 且启用智能映射时：Windows Ctrl <-> Mac Command，Windows Win <-> Mac Control
    public static func remapForLocalMac(
        keyCode: UInt16,
        flags: UInt64,
        remotePlatform: PeerPlatform,
        smartMapping: Bool
    ) -> (keyCode: UInt16, flags: UInt64) {
        let cleanFlags = sanitizeFlagsForMacInjection(flags)
        guard remotePlatform == .windows, smartMapping else {
            return (keyCode, cleanFlags)
        }
        let mappedKey: UInt16
        switch keyCode {
        case macLeftControl: mappedKey = macLeftCommand
        case macRightControl: mappedKey = macRightCommand
        case macLeftCommand: mappedKey = macLeftControl
        case macRightCommand: mappedKey = macRightControl
        default: mappedKey = keyCode
        }
        return (mappedKey, swapControlAndCommandFlags(cleanFlags))
    }

    /// 仅映射修饰键标志（用于鼠标按键与滚轮随附的修饰键，如 Ctrl+Click -> Cmd+Click）
    public static func remapFlagsForLocalMac(
        _ flags: UInt64,
        remotePlatform: PeerPlatform,
        smartMapping: Bool
    ) -> UInt64 {
        let cleanFlags = sanitizeFlagsForMacInjection(flags)
        guard remotePlatform == .windows, smartMapping else {
            return cleanFlags
        }
        return swapControlAndCommandFlags(cleanFlags)
    }

    private static func swapControlAndCommandFlags(_ raw: UInt64) -> UInt64 {
        let ctrlBit = CGEventFlags.maskControl.rawValue
        let cmdBit = CGEventFlags.maskCommand.rawValue
        let hasCtrl = (raw & ctrlBit) != 0
        let hasCmd = (raw & cmdBit) != 0

        var out = raw & ~(ctrlBit | cmdBit)
        if hasCtrl { out |= cmdBit }
        if hasCmd { out |= ctrlBit }
        return out
    }
}
